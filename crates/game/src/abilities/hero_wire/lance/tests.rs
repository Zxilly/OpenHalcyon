use super::*;
use crate::modes::aral::fixtures;
use halcyon_protocol::{PlayPointAbilityBody, PlayTargetAbilityBody, PositionBody};

const WALL: &str = include_str!("../../../modes/aral/fixtures/lance_wall.tsv");
const ATTACKS: &str = include_str!("../../../modes/aral/fixtures/lance_attacks.tsv");
const GUARD: &str = include_str!("../../../modes/aral/fixtures/lance_guard.tsv");
const STRAFE_TARGET_WORD: usize = 2;

fn sim_id(wire: u32) -> u32 {
    wire - u32::from(wire_id(0))
}

fn prefix(m: &Message) -> Option<BuffPrefix> {
    match m.fields().ok()? {
        Fields::BuffApplication(b) => Some(b.prefix),
        _ => None,
    }
}

fn same_wire(mut generated: Message, original: &Message, g: u8, n: usize) {
    generated.pad_transport_body();
    assert_eq!(&generated, original, "ARAL {g:02} #{n}");
}

#[test]
fn lance_guard_angle_and_order_follow_the_incoming_attack() {
    let mut counts = [0; 3];
    for game in [0, 2] {
        let mut positions = BTreeMap::new();
        let mut state = AbilityWireState::default();
        let rows: BTreeMap<_, _> = fixtures::indexed(GUARD)
            .filter_map(|(g, n, m)| (game == g).then_some((n, m)))
            .collect();
        for (&n, m) in &rows {
            match m.known_opcode() {
                Some(Opcode::MoveToCorrection) => {
                    let p = PositionBody::read_body(&m.body).unwrap();
                    positions.insert(p.actor, (p.x, p.y));
                }
                Some(Opcode::StopActor) => {
                    let p = halcyon_protocol::StopActorBody::read_exact_or_padded(&m.body).unwrap();
                    positions.insert(p.actor, (p.values[0], p.values[2]));
                }
                Some(Opcode::ApplyBuffExtended) => {
                    counts[0] += 1;
                    let Fields::BuffApplication(b) = m.fields().unwrap() else {
                        unreachable!()
                    };
                    let angle = f32::from_bits(b.extras.unwrap().words[0]);
                    same_wire(
                        packets::grant_effect(
                            b.prefix.source,
                            b.prefix.source,
                            b.prefix.instance,
                            Def::LanceGuardImpact,
                            IMPACT_SECONDS,
                            Some([angle, 0.]),
                        ),
                        m,
                        game,
                        n,
                    );
                    let Some((_, damage)) = rows
                        .range(n + 1..n + 16)
                        .find(|(_, msg)| msg.is(Opcode::HealthImpact))
                    else {
                        continue;
                    };
                    let hit = ImpactBody::read_body(&damage.body).unwrap();
                    assert_eq!(hit.target, b.prefix.target);
                    counts[1] += 1;
                    if let (Some(&(x, z)), Some(&(ax, az))) =
                        (positions.get(&hit.target), positions.get(&hit.source))
                        && ((z - az).atan2(x - ax) - angle).abs() < 0.0001
                    {
                        counts[2] += 1;
                    }
                    let actor = sim_id(hit.target);
                    let attacker = sim_id(hit.source);
                    let event = Event::HeroAbility(HeroAbilityEvent::LanceGuardImpact {
                        source: actor,
                        attacker,
                        angle,
                    });
                    let generated = Contacts::collect(&mut state, &[event]);
                    let mut out = vec![damage.clone()];
                    generated.place(None, &mut out, |id| id == actor);
                    assert_eq!(out.len(), 1);
                    generated.place(None, &mut out, |_| true);
                    assert_eq!(out.len(), 2);
                    assert_eq!(prefix(&out[0]).unwrap().definition, b.prefix.definition);
                    assert_eq!(out[1], *damage);
                }
                _ => {}
            }
        }
    }
    assert_eq!(counts, [160, 159, 62]);
}

#[test]
fn lance_strafing_refreshes_keep_the_first_instance_until_interruption() {
    let mut state = AbilityWireState::default();
    let mut cast = false;
    let mut counts = [0; 2];
    let mut rows = fixtures::indexed(ATTACKS).peekable();
    while let Some((g, n, m)) = rows.next() {
        match m.known_opcode() {
            Some(Opcode::ApplyBuffExtended) => {
                let Fields::BuffApplication(b) = m.fields().unwrap() else {
                    unreachable!()
                };
                refresh_stance(
                    &mut state,
                    sim_id(b.prefix.source),
                    sim_id(b.extras.unwrap().words[STRAFE_TARGET_WORD]),
                    b.prefix.instance,
                    TICK_HZ * 4,
                );
            }
            Some(Opcode::PlayPointAbility) => cast = true,
            Some(Opcode::ActorDeath) => state.lance_strafing.clear(),
            Some(Opcode::CancelBuff) => {
                let origin = m.buff_mutation().unwrap();
                let actual = end_stance(&mut state, sim_id(origin.target), !cast).unwrap();
                counts[usize::from(cast)] += 1;
                let mut iter = actual.into_iter();
                same_wire(iter.next().unwrap(), &m, g, n);
                for generated in iter {
                    let (game, next, cancel) = rows.next().unwrap();
                    assert_eq!((game, next), (g, n + 1));
                    same_wire(generated, &cancel, game, next);
                }
                cast = false;
            }
            _ => {}
        }
    }
    assert_eq!(counts, [48, 34]);
}

#[tokio::test]
async fn lance_reconnect_uses_the_latest_declared_target_and_original_stance() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Lance, |room, _| {
        let world = &mut room.world;
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        let mut state = AbilityWireState::default();
        let mut frames = AbilityTickFrames::default();
        for victim in [world.entities[3].id, target] {
            let attack = CombatEvent::Attack {
                source,
                target: victim,
                projectile: None,
            };
            strafing(world, &mut state, &[attack.into()], &[], &[], &mut frames);
            world.tick += TICK_HZ;
        }
        let original = prefix(&frames.cast_and_launch[0].1[0]).unwrap();
        let restored = state.reconnect_frames(world, &room.scene_views[0], world.entities[0].team);
        let grant = restored
            .iter()
            .find_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b)
                    if b.prefix.definition == Def::LanceCircleStrafing.as_raw() =>
                {
                    Some(b)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(grant.prefix.instance, original.instance);
        assert_eq!(
            grant.extras.unwrap().words,
            [0, 0, wire_id(target).into(), 0]
        );
        assert_eq!(
            grant.prefix.duration_bits,
            BuffPrefix::truncated_duration_bits(STRAFE_SECONDS - 1.)
        );
        let mut omitted = Vec::new();
        for missing in [source, target] {
            state.resume_lance_strafing(world.tick, &|id| id != missing, &mut omitted);
        }
        state.resume_lance_strafing(state.lance_strafing[&source].end, &|_| true, &mut omitted);
        assert!(omitted.is_empty());
        let lost = HeroAbilityEvent::LanceStrafeLost { source };
        let mut end = AbilityTickFrames::default();
        strafing(world, &mut state, &[lost.into()], &[], &[], &mut end);
        let cancels = &end.cast_and_launch[0].1;
        assert_eq!(cancels.len(), 2);
        assert!(cancels.iter().all(|m| m.is(Opcode::CancelBuff)
            && m.buff_mutation().unwrap().instance == grant.prefix.instance));
    });
}

#[test]
fn lance_swing_targets_and_hit_effects_match_archived_bodies() {
    let mut plays = None;
    let mut counts = [0; 3];
    for (g, n, m) in fixtures::indexed(ATTACKS) {
        if m.is(Opcode::PlayTargetAbility) {
            plays = Some(PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap());
            continue;
        }
        let Some(b) = prefix(&m) else { continue };
        let def = Def::from_raw(b.definition).unwrap();
        let generated = match def {
            Def::LanceCircleStrafing => {
                let play = plays.take().unwrap();
                counts[0] += 1;
                strafe(play.actor, play.target, b.instance, STRAFE_SECONDS)
            }
            Def::LanceAutoAttackImpact | Def::LanceEmpoweredAutoAttackImpact => {
                counts[if def == Def::LanceAutoAttackImpact {
                    1
                } else {
                    2
                }] += 1;
                packets::grant_effect(b.target, b.source, b.instance, def, IMPACT_SECONDS, None)
            }
            _ => panic!("unexpected {def:?}"),
        };
        same_wire(generated, &m, g, n);
    }
    assert_eq!(counts, [181, 166, 40]);
}

#[test]
fn lance_wall_opens_both_sight_windows_before_749_in_all_fifty_contacts() {
    let mut classes = [0; 3];
    let mut schools = [0; 2];
    let mut idris = 0;
    for g in [0, 2] {
        let mut sight = Vec::new();
        let mut damage = Vec::new();
        let mut locks = Vec::new();
        for (_, n, m) in fixtures::indexed(WALL).filter(|(game, ..)| *game == g) {
            if m.is(Opcode::HealthImpact) {
                let h = ImpactBody::read_body(&m.body).unwrap();
                if h.operand < 0. {
                    damage.push((sight.len(), h));
                }
            }
            let Some(b) = prefix(&m) else { continue };
            match Def::from_raw(b.definition) {
                Some(Def::RevealToBestowersTeam) => sight.push((b.source, b.target)),
                Some(Def::IdrisABarrierLockout) => locks.push((sight.len(), b.target)),
                Some(Def::LanceBImpact) => {
                    let pair = (b.source, b.target);
                    let width = match b.target {
                        1500..=1505 => {
                            classes[0] += 1;
                            let reverse = (b.target, b.source);
                            assert_eq!(sight, [reverse, pair, reverse, pair], "{g} #{n}");
                            2
                        }
                        2004 | 2007 => {
                            classes[1] += 1;
                            assert_eq!(sight, [pair, pair], "{g} #{n}");
                            1
                        }
                        _ => {
                            classes[2] += 1;
                            assert!(sight.is_empty());
                            0
                        }
                    };
                    if g == 0 && b.target == 1500 {
                        idris += 1;
                        assert_eq!(locks, [(2, b.target), (4, b.target)], "#{n}");
                    } else {
                        assert!(locks.is_empty());
                    }
                    for (index, (at, hit)) in damage.iter().enumerate() {
                        assert_eq!((hit.source, hit.target), pair, "{g} #{n}");
                        assert_eq!(hit.word, crate::replication::impact::LANCE_WALL);
                        let weapon = index + 1 == damage.len();
                        assert_eq!(*at, width * (1 + usize::from(weapon)), "{g} #{n}");
                        assert_eq!(
                            hit.impact_type(),
                            if weapon {
                                HealthImpactType::Weapon
                            } else {
                                HealthImpactType::Crystal
                            }
                        );
                        schools[usize::from(weapon)] += 1;
                    }
                    assert_eq!(damage.is_empty(), g == 0 && matches!(n, 50338 | 71586));
                    sight.clear();
                    locks.clear();
                    damage.clear();
                }
                _ => {}
            }
        }
    }
    assert_eq!(classes, [31, 3, 16]);
    assert_eq!(schools, [10, 48]);
    assert_eq!(idris, 12);
}

#[test]
fn lance_wall_effects_and_parallel_motion_cover_all_recorded_contacts() {
    let mut counts = [0; 5];
    let mut stance = [0; 3];
    for g in [0, 2] {
        let rows: BTreeMap<_, _> = fixtures::indexed(WALL)
            .filter_map(|(game, index, m)| (game == g).then_some((index, m)))
            .collect();
        let mut direction = None;
        for (&n, m) in &rows {
            if m.is(Opcode::PlayPointAbility) {
                let play = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
                let origin = PositionBody::read_body(&rows[&(n + 1)].body).unwrap();
                let dx = play.coordinates[0] - origin.x;
                let dz = play.coordinates[2] - origin.y;
                let len = dx.hypot(dz);
                direction = Some((dx / len, dz / len));
                continue;
            }
            let Some(b) = prefix(m) else { continue };
            let def = Def::from_raw(b.definition).unwrap();
            match def {
                Def::LanceGuard | Def::LanceGuardOverdrive | Def::LanceReinforcedWallsBarrier => {
                    stance[match def {
                        Def::LanceGuard => 0,
                        Def::LanceGuardOverdrive => 1,
                        _ => 2,
                    }] += 1;
                    same_wire(
                        packets::apply_buff(b.target, b.source, b.instance, def, 2.).unwrap(),
                        m,
                        g,
                        n,
                    );
                }
                Def::LanceBImpact => {
                    counts[0] += 1;
                    let pushed = rows
                        .get(&(n + 1))
                        .and_then(prefix)
                        .filter(|b| b.definition == Def::DisplacementLock.as_raw());
                    let pending = rows
                        .get(&(n + 2))
                        .and_then(prefix)
                        .is_some_and(|b| b.definition == Def::LanceBStunPending.as_raw());
                    let mut ids = b.instance..;
                    let batch = wall(
                        b.source,
                        b.target,
                        pushed.map(BuffPrefix::duration),
                        pending,
                        || ids.next().unwrap(),
                    );
                    let move_at = n + batch.len();
                    for (k, generated) in batch.into_iter().enumerate() {
                        same_wire(generated, &rows[&(n + k)], g, n + k);
                    }
                    if pushed.is_none() {
                        continue;
                    }
                    counts[1] += 1;
                    counts[2] += usize::from(pending);
                    let movement = rows[&move_at].forced_move().unwrap();
                    assert_eq!(movement.actor, b.target);
                    assert_eq!(movement.speed, 15.);
                    let anchor = PositionBody::read_body(&rows[&(move_at + 1)].body).unwrap();
                    let px = movement.destination[0] - anchor.x;
                    let pz = movement.destination[2] - anchor.y;
                    let (dx, dz) = direction.unwrap();
                    if px == 0. && pz == 0. {
                        counts[3] += 1;
                    } else if (px * dz - pz * dx).abs() < 0.001 {
                        assert!(px * dx + pz * dz > 0.);
                        counts[4] += 1;
                    } else {
                        // Two displaced victims immediately acquire 19 in 00.
                        assert_eq!(g, 0);
                        assert!(matches!(n, 9294 | 23956));
                    }
                }
                _ => {}
            }
        }
    }
    assert_eq!(counts, [50, 45, 28, 1, 42]);
    assert_eq!(stance, [32, 19, 27]);
}
