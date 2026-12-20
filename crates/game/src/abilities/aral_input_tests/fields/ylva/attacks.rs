//! ARAL 01, 07 and 08. These controls use Caine in seat one in place
//! of the original attackers. The mine keeps its own actor throughout.

use super::*;
use halcyon_protocol::{
    DeathBody, HealthImpactType, ModifyBasicAttackTargetBody, RequestModifyBasicAttackTargetBody,
    VisibilityBody,
};
use halcyon_sim::{AralStarter, Command};

fn recorded(game: u8) -> Samples {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/ylva_mine_attacks.tsv"
    ))
    .filter(|(n, ..)| *n == game)
    .map(|(_, n, m)| (n, m))
    .collect()
}

#[test]
fn ylva_all_recorded_mine_basics_take_twenty_and_credit_the_last_attacker() {
    use BuffDefinition as B;
    let mut totals = [0; 4];
    let mut total_hits = 0;
    for game in [1, 7, 8] {
        let f = recorded(game);
        let mut hits = BTreeMap::new();
        let mut armed = BTreeMap::new();
        for (&n, m) in &f {
            if let Some(b) = marker(m, B::YlvaTrapArmed) {
                armed.insert(b.target, b.instance);
            }
            if let Some(hit) = impact(m) {
                assert_eq!(hit.operand, -20.);
                assert_eq!(
                    (hit.word, hit.impact_type(), hit.flag),
                    (5, HealthImpactType::True, 0)
                );
                let entry = hits.entry(hit.target).or_insert((0usize, 0));
                entry.0 += 1;
                entry.1 = hit.source;
                total_hits += 1;
            }
            if !m.is(Opcode::ActorDeath) {
                continue;
            }
            let death = DeathBody::read_body(&m.body).unwrap();
            let (count, killer) = hits[&death.victim];
            assert_eq!(death.source, killer, "{game} #{n}");
            totals[count] += 1;
            let drain = ResourceChange::read(&f[&(n + 1)]).unwrap();
            assert_eq!((drain.actor, drain.value), (death.victim, -1.));
            let cancel = f[&(n + 2)].buff_mutation().unwrap();
            assert_eq!(cancel.instance, armed[&death.victim]);
            let aftermath = marker(&f[&(n + 3)], B::YlvaTrapAftermath).unwrap();
            assert_eq!(aftermath.target, death.victim);
            assert_ne!(aftermath.source, death.victim);
            let reveal = n + 4 + usize::from(f[&(n + 4)].buff_mutation().is_some());
            assert_eq!(
                marker(&f[&reveal], B::Revealed).unwrap().target,
                death.victim
            );
            assert!(f[&(reveal + 1)].is(Opcode::ActorDead));
            assert!(f.range(n..).any(|(_, m)| destroyed(m, death.victim)));
        }
    }
    assert_eq!(total_hits, 47);
    assert_eq!(totals, [0, 1, 2, 12]);
}

#[tokio::test]
async fn ylva_binding_mine_projects_the_request_in_3d_and_inherits_last_facing() {
    for (game, birth, previous, request) in [
        (1, 30536, 30352, None),
        (7, 16400, 16329, Some(16391)),
        (7, 25157, 25054, Some(25152)),
        (7, 37258, 37174, Some(37251)),
        (7, 42749, 42633, Some(42743)),
        (7, 49348, 49172, Some(49342)),
        (8, 20475, 20311, Some(20470)),
        (8, 26298, 26259, Some(26292)),
        (8, 35945, 35893, Some(35936)),
        (8, 42356, 42297, Some(42351)),
    ] {
        let f = recorded(game);
        aral(EntityTemplate::Ylva, |r, rx| {
            equip(r, game, 9);
            r.world.entities.set_ability_ranks(0, [3, 4, 1]);
            let expected = spawn(&f[&birth]).unwrap();
            let play_at = birth - 2;
            let aim = PlayPointAbilityBody::read_exact_or_padded(&f[&play_at].body).unwrap();
            let before = point(&f[&previous]);
            let origin = point(&f[&(birth - 1)]);
            let old_actor = PositionBody::read_body(&f[&previous].body).unwrap().actor;
            if old_actor == aim.actor {
                r.world.entities.set_position(0, before);
                r.world.command(1, Command::MoveTo(origin)).unwrap();
            } else {
                let prior = f
                    .range(previous..play_at)
                    .find_map(|(_, m)| play(m))
                    .unwrap();
                assert_eq!((prior.actor, prior.target), (aim.actor, old_actor));
                // Use a melee target on the same bearing as the prior shot.
                let distance = (origin.x - before.x).hypot(origin.y - before.y);
                r.world.entities.set_position(0, origin);
                r.world.entities.set_position(
                    1,
                    Position {
                        x: origin.x + (before.x - origin.x) / distance,
                        y: origin.y + (before.y - origin.y) / distance,
                    },
                );
                r.world.command(1, Command::Attack(2)).unwrap();
            }
            advance(r, rx, 2);
            r.world.command(1, Command::Stop).unwrap();
            r.world.entities.set_position(0, origin);
            let req = request.map_or_else(
                || {
                    RequestPointAbilityBody {
                        coordinates: aim.coordinates,
                        selector: aim.selector,
                    }
                    .encode_padded()
                },
                |n| f[&n].clone(),
            );
            assert_eq!(r.receive(0, 0, req.clone()).unwrap(), [req]);
            let sent = advance(r, rx, TICK_HZ);
            let got = sent
                .iter()
                .find(|m| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("{game} #{play_at}"));
            near(
                PlayPointAbilityBody::read_exact_or_padded(&got.body)
                    .unwrap()
                    .coordinates,
                aim.coordinates,
            );
            let placed = sent
                .iter()
                .filter_map(spawn)
                .find(|s| s.template == expected.template)
                .unwrap_or_else(|| panic!("{game} #{birth}"));
            near(placed.position, expected.position);
            near(placed.forward, expected.forward);
        });
    }
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect()
}

fn back(r: &Room, seat: usize) -> Vec<Message> {
    let mut out = Vec::new();
    r.ability_wire
        .resume_children(&r.world, &r.scene_views[seat], Some(seat as u8), &mut out);
    out
}

fn setup(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> (u32, u64, Position) {
    let f = recorded(7);
    equip(r, 7, 9);
    r.world.entities.set_ability_ranks(0, [3, 4, 1]);
    let original = spawn(&f[&37258]).unwrap();
    let pos = Position {
        x: original.position[0],
        y: original.position[2],
    };
    r.world.entities.set_position(0, point(&f[&37257]));
    r.world.entities.set_position(
        1,
        Position {
            x: pos.x - 4.,
            y: pos.y,
        },
    );
    let req = f[&37251].clone();
    assert_eq!(r.receive(0, 0, req.clone()).unwrap(), [req]);
    for _ in 0..TICK_HZ {
        if let Some(s) = advance(r, rx, 1)
            .iter()
            .filter_map(spawn)
            .find(|s| s.template == original.template)
        {
            near(s.position, original.position);
            return (s.actor, r.world.tick, pos);
        }
    }
    panic!("missing Binding Mine");
}

fn request(actor: u32) -> Message {
    let mut req =
        RequestModifyBasicAttackTargetBody::read_exact_or_padded(&recorded(7)[&37310].body)
            .unwrap();
    req.target = actor;
    req.encode_padded()
}

fn attack(r: &mut Room, actor: u32, expected: Option<u32>) {
    assert_eq!(
        r.receive(1, 1, request(actor)).unwrap(),
        [ModifyBasicAttackTargetBody { target: expected }.encode()]
    );
}

fn enemy_mask(sent: &[Message], actor: u32, original: &Message) {
    let mut expected = VisibilityBody::read_body(&original.body).unwrap();
    expected.actor = actor;
    expected.index = 2;
    assert!(
        sent.iter()
            .filter(|m| m.is(Opcode::ModifyVisibility))
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .any(|v| v == expected),
        "missing {expected:?}"
    );
}

#[tokio::test]
async fn ylva_arming_keeps_the_committed_hit_then_fuse_precludes_attack_death() {
    use BuffDefinition as B;
    let f = recorded(7);
    aral_with_opponent(
        EntityTemplate::Ylva,
        Some(EntityTemplate::Caine),
        |r, rx| {
            let mut enemy = watch_from(r, 1);
            let (actor, _, pos) = setup(r, rx);
            let sight = advance(r, rx, 2 * TICK_HZ - 5);
            enemy_mask(&sight, actor, &f[&37290]);
            attack(r, actor, Some(actor));
            let sent = advance(r, rx, 12);
            let play_at = sent
                .iter()
                .position(|m| play(m).is_some_and(|p| p.target == actor))
                .unwrap();
            let armed = sent
                .iter()
                .position(|m| marker(m, B::YlvaTrapArmed).is_some_and(|b| b.target == actor))
                .unwrap();
            let hit = sent
                .iter()
                .position(|m| impact(m).is_some_and(|h| h.target == actor))
                .unwrap();
            assert!(play_at < armed && armed < hit);
            enemy_mask(&sent, actor, &f[&37662]);
            attack(r, actor, None);
            assert_eq!(
                drain(&mut enemy)
                    .iter()
                    .filter(|m| destroyed(m, actor))
                    .count(),
                1
            );
            r.world.entities.set_position(1, pos);
            let trigger = advance(r, rx, 1);
            for group in [trigger, drain(&mut enemy)] {
                assert_eq!(
                    group
                        .iter()
                        .filter_map(play)
                        .filter(|p| p.actor == actor)
                        .count(),
                    1
                );
            }
            assert_eq!(
                back(r, 1)
                    .iter()
                    .filter_map(|m| marker(m, B::Untargetable))
                    .filter(|b| b.target == actor)
                    .count(),
                2
            );
            camera(r, pos);
            attack(r, actor, None);
            let end = advance(r, rx, 6 * TICK_HZ);
            assert_eq!(
                end.iter()
                    .filter_map(|m| marker(m, B::YlvaTrapAftermath))
                    .filter(|b| b.target == actor && b.source == actor)
                    .count(),
                1
            );
            assert!(!end.iter().any(|m| m.is(Opcode::ActorDeath)
                && DeathBody::read_body(&m.body).is_ok_and(|d| d.victim == actor)));
            assert_eq!(end.iter().filter(|m| destroyed(m, actor)).count(), 1);
        },
    );
}

fn camera(r: &mut Room, point: Position) {
    r.world
        .command(
            2,
            Command::DeployVisionTotem {
                point,
                instance: AralStarter::VisionTotem.grant().instance,
            },
        )
        .unwrap();
}

#[tokio::test]
async fn ylva_mine_hit_death_and_drain_death_retire_the_same_actor_once() {
    use BuffDefinition as B;
    for (game, death, strikes, age) in [(7, 37669, 3, 2), (1, 41110, 2, 33), (7, 33394, 1, 2)] {
        let f = recorded(game);
        aral_with_opponent(
            EntityTemplate::Ylva,
            Some(EntityTemplate::Caine),
            |r, rx| {
                let mut enemy = watch_from(r, 1);
                let (actor, born, pos) = setup(r, rx);
                camera(r, pos);
                let armed = advance(r, rx, 2 * TICK_HZ)
                    .iter()
                    .filter_map(|m| marker(m, B::YlvaTrapArmed))
                    .find(|b| b.target == actor)
                    .unwrap();
                r.world.tick = born + age * TICK_HZ;
                attack(r, actor, Some(actor));
                let mut sent = Vec::new();
                let mut count = 0;
                for _ in 0..5 * TICK_HZ {
                    let tick = advance(r, rx, 1);
                    count += tick
                        .iter()
                        .filter_map(impact)
                        .filter(|h| h.target == actor)
                        .count();
                    sent.extend(tick);
                    if count >= strikes {
                        break;
                    }
                }
                assert_eq!(count, strikes, "{game} #{death}");
                if strikes == 1 {
                    r.world.command(2, Command::Stop).unwrap();
                    r.world.tick = born + 40 * TICK_HZ - 1;
                    sent.extend(advance(r, rx, 1));
                }
                let first = sent
                    .iter()
                    .position(|m| play(m).is_some_and(|p| p.target == actor))
                    .unwrap();
                assert_eq!(play(&sent[first]).unwrap().actor, 1501);
                assert_eq!(point(&sent[first + 1]), r.world.entities.position(1));
                let caine = recorded(7);
                check_grant(&sent[first + 2], &caine[&37350], 1501, 1501);
                check_grant(&sent[first + 3], &caine[&37351], 1501, 1501);
                let mut expected = impact(&caine[&37646]).unwrap();
                expected.source = 1501;
                expected.target = actor;
                assert!(
                    sent.iter()
                        .filter_map(impact)
                        .filter(|h| h.target == actor)
                        .all(|h| h == expected)
                );
                let killed = sent
                    .iter()
                    .position(|m| *m == Message::actor_death(actor, 1501))
                    .unwrap_or_else(|| panic!("missing death {game} #{death}"));
                if strikes == 1 {
                    assert_eq!(ResourceChange::read(&sent[killed - 1]).unwrap().value, -1.);
                }
                let mut drain = ResourceChange::read(&f[&(death + 1)]).unwrap();
                drain.actor = actor;
                assert_eq!(ResourceChange::read(&sent[killed + 1]), Some(drain));
                let cancel = sent[killed + 2].buff_mutation().unwrap();
                assert_eq!((cancel.target, cancel.instance), (actor, armed.instance));
                check_grant(&sent[killed + 3], &f[&(death + 3)], actor, 1500);
                check_grant(&sent[killed + 4], &f[&(death + 4)], actor, actor);
                assert!(sent[killed + 5].is(Opcode::ActorDead));
                assert!(!sent.iter().any(|m| destroyed(m, actor)));
                for seat in [0, 1] {
                    assert!(
                        !back(r, seat)
                            .iter()
                            .filter_map(spawn)
                            .any(|s| s.actor == actor)
                    );
                }
                r.world.entities.set_position(1, pos);
                let after = advance(r, rx, 2 * TICK_HZ);
                assert_eq!(after.iter().filter(|m| destroyed(m, actor)).count(), 1);
                assert!(!after.iter().filter_map(play).any(|p| p.actor == actor));
                assert!(
                    !after
                        .iter()
                        .any(|m| marker(m, B::YlvaTrapAftermath).is_some())
                );
                assert_eq!(
                    self::drain(&mut enemy)
                        .iter()
                        .filter(|m| destroyed(m, actor))
                        .count(),
                    1
                );
            },
        );
    }
}

#[tokio::test]
async fn ylva_overlapping_fangs_have_independent_hp_and_replacement_skips_death() {
    let f = samples(8);
    aral_with_opponent(
        EntityTemplate::Ylva,
        Some(EntityTemplate::Caine),
        |r, rx| {
            equip(r, 8, 4);
            r.world.tick = 15 * TICK_HZ - 1;
            advance(r, rx, 1);
            let i = r
                .world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Minion && e.team == 1)
                .unwrap();
            r.world.entities.set_max_hp(i, 30_000.);
            r.world.entities.set_hp(i, 30_000.);
            let _enemy = watch_from(r, 1);
            let [x, _, y] = spawn(&f[&6237]).unwrap().position;
            r.world.entities.set_position(1, Position { x: x + 4., y });
            let mines = cast(r, rx, i, &f, 6149, 5947)
                .iter()
                .filter_map(spawn)
                .filter(|s| s.template == u32::from(Child::YlvaShatteredFangTrap.as_raw()))
                .map(|s| s.actor)
                .collect::<Vec<_>>();
            assert_eq!(mines.len(), 2);
            attack(r, mines[0], Some(mines[0]));
            let hits = advance(r, rx, TICK_HZ);
            r.world.command(2, Command::Stop).unwrap();
            assert_eq!(
                hits.iter()
                    .filter_map(impact)
                    .filter(|h| mines.contains(&h.target))
                    .map(|h| h.target)
                    .collect::<Vec<_>>(),
                [mines[0]]
            );
            let health = |actor| {
                back(r, 0)
                    .iter()
                    .filter_map(AttributeChange::read)
                    .find(|a| a.actor == actor)
                    .unwrap()
                    .value
            };
            assert_eq!(health(mines[1]) - health(mines[0]), 20.);
            advance(r, rx, 11 * TICK_HZ);
            let replaced = cast(r, rx, i, &f, 25126, 25091);
            assert_eq!(
                replaced.iter().filter(|m| destroyed(m, mines[0])).count(),
                1
            );
            assert!(!replaced.iter().any(|m| m.is(Opcode::ActorDeath)
                && DeathBody::read_body(&m.body).is_ok_and(|d| d.victim == mines[0])));
            assert!(
                back(r, 0)
                    .iter()
                    .filter_map(spawn)
                    .any(|s| s.actor == mines[1])
            );
            attack(r, mines[0], None);
        },
    );
}

#[tokio::test]
async fn ylva_skye_refreshes_target_lock_then_cancels_the_first_indicator_after_1054() {
    use BuffDefinition as B;
    let f = recorded(8);
    aral_with_opponent(EntityTemplate::Ylva, Some(EntityTemplate::Skye), |r, rx| {
        let _enemy = watch_from(r, 1);
        let (actor, _, pos) = setup(r, rx);
        camera(r, pos);
        advance(r, rx, 2 * TICK_HZ);
        r.world.entities.set_ability_ranks(1, [3, 2, 1]);
        attack(r, actor, Some(actor));
        let mut hits = 0;
        let mut first_ids = None;
        for _ in 0..5 * TICK_HZ {
            let sent = advance(r, rx, 1);
            let Some(n) = sent
                .iter()
                .position(|m| impact(m).is_some_and(|h| h.target == actor))
            else {
                continue;
            };
            let row = [16877, 17062, 17196][hits];
            hits += 1;
            let mark = check_grant(&sent[n + 1], &f[&(row + 1)], actor, 1501);
            let owner_at = if hits == 1 { 3 } else { 2 };
            let owner = check_grant(&sent[n + owner_at], &f[&(row + owner_at)], 1501, 1501);
            let strafe = check_grant(
                &sent[n + owner_at + 1],
                &f[&(row + owner_at + 1)],
                1501,
                1501,
            );
            if hits == 1 {
                let indicator = check_grant(&sent[n + 2], &f[&(row + 2)], actor, 1501);
                first_ids = Some((mark, indicator, owner, strafe));
            }
            let (first, indicator, owner, strafe) = first_ids.unwrap();
            if hits < 3 {
                for (def, instance) in [
                    (B::SkyeLockedOnTarget, first),
                    (B::SkyeHardLockIndicator, indicator),
                ] {
                    assert_eq!(
                        back(r, 1)
                            .iter()
                            .filter_map(|m| marker(m, def))
                            .filter(|b| b.target == actor)
                            .map(|b| b.instance)
                            .collect::<Vec<_>>(),
                        [instance]
                    );
                }
                continue;
            }
            let at = sent
                .iter()
                .position(|m| marker(m, B::YlvaTrapAftermath).is_some_and(|b| b.target == actor))
                .unwrap();
            let removed = sent[at + 1].buff_mutation().unwrap();
            assert_eq!((removed.target, removed.instance), (actor, indicator));
            check_grant(&sent[at + 2], &f[&17210], actor, actor);
            let after = advance(r, rx, TICK_HZ / 10);
            let cancels = after
                .iter()
                .filter_map(Message::buff_mutation)
                .filter(|m| m.target == 1501 && [owner, strafe].contains(&m.instance))
                .map(|m| m.instance)
                .collect::<Vec<_>>();
            assert_eq!(cancels, [owner, strafe]);
            break;
        }
        assert_eq!(hits, 3);
    });
}

#[tokio::test]
async fn ylva_mine_drops_out_of_sight_and_resumes_once_with_remaining_hp() {
    aral_with_opponent(
        EntityTemplate::Ylva,
        Some(EntityTemplate::Caine),
        |r, rx| {
            let mut enemy = watch_from(r, 1);
            let (actor, born, pos) = setup(r, rx);
            assert!(
                drain(&mut enemy)
                    .iter()
                    .filter_map(spawn)
                    .any(|s| s.actor == actor)
            );
            attack(r, actor, Some(actor));
            let attacks = advance(r, rx, TICK_HZ);
            assert_eq!(
                attacks
                    .iter()
                    .filter_map(impact)
                    .filter(|h| h.target == actor)
                    .count(),
                1
            );
            r.world.command(2, Command::Stop).unwrap();
            advance(r, rx, TICK_HZ + 1);
            assert_eq!(
                drain(&mut enemy)
                    .iter()
                    .filter(|m| destroyed(m, actor))
                    .count(),
                1
            );
            assert!(
                !back(r, 1)
                    .iter()
                    .filter_map(spawn)
                    .any(|s| s.actor == actor)
            );
            assert!(
                back(r, 0)
                    .iter()
                    .filter_map(spawn)
                    .any(|s| s.actor == actor)
            );
            let mut observer = Vec::new();
            r.ability_wire
                .resume_children(&r.world, &r.scene_views[1], None, &mut observer);
            check_mine_seek(r, 1, actor, &back(r, 1), false);
            check_mine_seek(r, 0, actor, &back(r, 0), true);
            check_mine_seek(r, 1, actor, &observer, true);
            attack(r, actor, None);
            camera(r, pos);
            advance(r, rx, 3);
            let restored = drain(&mut enemy);
            let health = 40. - ((r.world.tick - born) / TICK_HZ) as f32;
            for messages in [restored, back(r, 1)] {
                check_mine_seek(r, 1, actor, &messages, true);
                assert_eq!(
                    messages
                        .iter()
                        .filter_map(spawn)
                        .filter(|s| s.actor == actor)
                        .count(),
                    1
                );
                assert_eq!(
                    messages
                        .iter()
                        .filter_map(AttributeChange::read)
                        .filter(|h| h.actor == actor)
                        .map(|h| h.value)
                        .collect::<Vec<_>>(),
                    [health]
                );
                assert_eq!(
                    messages
                        .iter()
                        .filter_map(|m| marker(m, BuffDefinition::YlvaTrapArmed))
                        .filter(|b| b.target == actor)
                        .count(),
                    1
                );
                assert!(
                    !messages
                        .iter()
                        .filter_map(play)
                        .any(|p| p.actor == actor || p.target == actor)
                );
            }
        },
    );
}
