//! ARAL 07 recorded from another seat. Preserve the full aim and the
//! server's stop. Only the peer's own actor, slot and instances are local.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ImpactBody};
use halcyon_sim::{Command, ProjectileDefinition};

// A moving actor on the crystal ramp has a slightly different Y than
// a stationary navmesh sample at the same X/Z. Preserve the sub-step
// bound independently of the strict comparisons for flat ground,
// direction, speed, placement heights and launch-to-stop offset.
const RAMP_TOLERANCE: f32 = 0.020;

type Original = BTreeMap<usize, Message>;

fn original() -> Original {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/skaarf_goop.tsv"))
        .map(|(_, n, m)| (n, m))
        .collect()
}

fn shot(m: &Message) -> Option<ProjectileFire<'_, 8, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p)) => Some(p),
        _ => None,
    }
}

fn termination(m: &Message, id: u32) -> Option<([f32; 3], u8)> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::Detonate {
            projectile,
            position,
            flag,
            ..
        }) if projectile == id => Some((position, flag)),
        _ => None,
    }
}

fn pool(m: &Message) -> Option<EntitySpawnBody> {
    spawn(m).filter(|b| b.template == u32::from(Child::SkaarfGoop.as_raw()))
}

fn setup(r: &mut Room, rank: u8, slot: u8) {
    // Actor 1501's original 03F3 (#651). The default-skin case is
    // covered by mage_wire_skaarf_updates_goop_child_from_491_to_492.
    const HERO_SKIN: u32 = 0x53ff_7a49;
    r.scene_views[0].declarations(&[HeroSpawnBody::new(
        EntityTemplate::Skaarf.as_raw().into(),
        HERO_SKIN,
        1500,
        0,
        16,
    )
    .encode()]);
    r.world
        .set_named_talent(
            1,
            Some(("Talent_Skaarf_FlamingSludge", std::num::NonZeroU8::MIN)),
            GameData::builtin(),
        )
        .unwrap();
    let mut ranks = [3, 1, 0];
    ranks[usize::from(slot)] = rank;
    r.world.entities.set_ability_ranks(0, ranks);
    for i in 1..r.world.entities.len() {
        r.world.entities.set_position(i, Position { x: 48., y: 2. });
    }
}

fn apply(r: &mut Room, aim: PlayPointAbilityBody) {
    let request = RequestPointAbilityBody {
        coordinates: aim.coordinates,
        selector: aim.selector,
    }
    .encode_padded();
    assert_eq!(r.receive(0, 0, request.clone()).unwrap(), [request]);
}

fn effect(m: &Message, def: Def) -> Option<BuffApplication<'_>> {
    grant(m).filter(|b| b.prefix.definition == def.as_raw())
}

fn birth(
    sent: &[Message],
    sample: &EntitySpawnBody,
    orig: &Original,
    n: usize,
    fire: bool,
) -> EntitySpawnBody {
    let idx = sent
        .iter()
        .position(|m| pool(m).is_some())
        .unwrap_or_else(|| panic!("#{n} missing Goop"));
    let actor = pool(&sent[idx]).unwrap();
    assert_eq!(actor.skin, sample.skin);
    assert!(
        crate::transport::recording::is_recordable_message(sent[idx].clone()),
        "#{n}"
    );
    for k in 1..=if fire { 4 } else { 2 } {
        let expected = grant(&orig[&(n + k)]).unwrap().prefix;
        let fixed = expected.source == sample.actor;
        let marker = grant(&sent[idx + k]).unwrap().prefix;
        assert_eq!(
            (
                marker.target,
                marker.source,
                marker.definition,
                marker.duration_bits
            ),
            (
                actor.actor,
                if fixed { actor.actor } else { 1500 },
                expected.definition,
                expected.duration_bits
            ),
            "#{n}+{k}"
        );
    }
    actor
}

fn rank(original: &Original, at: usize, slot: Slot) -> u8 {
    let debit = original
        .range(..at)
        .rev()
        .find_map(|(_, m)| ResourceChange::read(m))
        .unwrap();
    1 + GameData::builtin()
        .ability_ranks_for_slot(
            EntityTemplate::Skaarf,
            slot,
            AbilityParameter::EnergyCost.as_str(),
        )
        .unwrap()
        .iter()
        .position(|&n| n == -debit.value)
        .unwrap() as u8
}

#[tokio::test]
async fn goop_replays_seven_direct_placements_including_the_one_that_expired_unlit() {
    let orig = original();
    let mut count = 0;
    for (&n, m) in &orig {
        if !m.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
        if aim.selector != 1 {
            continue;
        }
        let start = PositionBody::read_body(&orig[&(n + 1)].body).unwrap();
        let (&at, reference) = orig.range(n..).find(|(_, m)| pool(m).is_some()).unwrap();
        let sample = pool(reference).unwrap();
        aral(EntityTemplate::Skaarf, |r, rx| {
            setup(r, rank(&orig, n, Slot::B), 1);
            r.world.entities.set_position(
                0,
                Position {
                    x: start.x,
                    y: start.y,
                },
            );
            apply(r, aim);
            let mut sent = advance(r, rx, 5);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("#{n}"));
            assert_eq!(
                sent[play],
                Message::ability_point_used(1500, aim.coordinates, 1),
                "#{n}"
            );
            assert_eq!(sent[play + 1], Message::position(1500, start.x, start.y));
            assert!(effect(&sent[play + 2], Def::Revealed).is_some());
            assert!(!sent.iter().any(|m| pool(m).is_some()));
            sent.extend(advance(r, rx, 5));
            assert!(sent.iter().all(|m| shots(m).is_none() && shot(m).is_none()));
            let actor = birth(&sent, &sample, &orig, at, false);
            for (a, b) in actor.position.into_iter().zip(sample.position) {
                assert!((a - b).abs() < 0.001, "#{at} {a} vs {b}");
            }
            for (a, b) in actor.forward.into_iter().zip(sample.forward) {
                assert!((a - b).abs() < 0.003, "#{at} {a} vs {b}");
            }
            if n == 9544 {
                sent.extend(advance(r, rx, 9 * TICK_HZ));
                assert!(
                    !sent
                        .iter()
                        .any(|m| effect(m, Def::DelayedDestroy).is_some())
                );
                verify_cleanup(
                    &orig,
                    &[11041, 11049, 11050, 11051, 11063],
                    actor.actor,
                    &sent,
                );
            }
            count += 1;
        });
    }
    assert_eq!(count, 7);
}

#[tokio::test]
async fn flaming_sludge_replays_33_shots_and_only_ends_explicitly_at_contacts() {
    let orig = original();
    let mut totals = (0, 0);
    for (&n, m) in &orig {
        if !m.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
        if aim.selector != 0 {
            continue;
        }
        let launch = orig.range(n..).find_map(|(_, m)| shot(m)).unwrap();
        let (&at, reference) = orig.range(n..).find(|(_, m)| pool(m).is_some()).unwrap();
        let sample = pool(reference).unwrap();
        let terminal = orig
            .range(at..)
            .find_map(|(_, m)| termination(m, launch.projectile));
        aral(EntityTemplate::Skaarf, |r, rx| {
            setup(r, rank(&orig, n, Slot::A), 0);
            let [x, _, y, mx, my, dx, dy, _] = launch.values;
            let [px, ph, py] = sample.position;
            let placed = r.world.placement_height(Position { x: px, y: py }).unwrap();
            assert!((placed - ph).abs() < 0.0001, "#{at} {placed} != {ph}");
            // Supply a real movement heading independent of the flight ray.
            r.world
                .command(1, Command::MoveTo(Position { x: mx, y: 4. + my }))
                .unwrap();
            advance(r, rx, 2);
            r.world.command(1, Command::Stop).unwrap();
            r.world.entities.set_position(0, Position { x, y });
            if terminal.is_some() {
                // Reconstruct one stationary collision on this ray. The
                // server samples at 100 ms, so contact distances will
                // reflect fixed steps rather than the capture's jitter.
                r.world.entities.set_position(
                    1,
                    Position {
                        x: sample.position[0] + dx * 1.15,
                        y: sample.position[2] + dy * 1.15,
                    },
                );
            }
            apply(r, aim);
            let mut sent = advance(r, rx, 5);
            let play = sent
                .iter()
                .position(|m| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("#{n}"));
            assert_eq!(
                sent[play],
                Message::ability_point_used(1500, aim.coordinates, 0),
                "#{n}"
            );
            let reveal = effect(&sent[play + 1], Def::Revealed).unwrap();
            assert_eq!(
                reveal.prefix.duration_bits,
                grant(&orig[&(n + 1)]).unwrap().prefix.duration_bits
            );
            assert!(sent.iter().all(|m| pool(m).is_none()));
            let actual = sent
                .iter()
                .find_map(shot)
                .unwrap_or_else(|| panic!("#{n} no 040F"));
            assert_eq!(sent.iter().filter_map(shot).count(), 1);
            let id = actual.projectile;
            let muzzle_height = actual.values[1];
            assert_eq!(actual.slots, [16, 16]);
            assert_eq!(
                (actual.operand, actual.profile_word),
                (launch.operand, launch.profile_word),
                "#{n}"
            );
            assert_eq!(
                actual.operand,
                ProjectileDefinition::SkaarfFlamingSludge as u16
            );
            for (k, (a, b)) in actual.values.into_iter().zip(launch.values).enumerate() {
                let tolerance = if k == 1 && b.to_bits() != EntitySpawnBody::ARAL_FIELD_HEIGHT_BITS
                {
                    RAMP_TOLERANCE
                } else {
                    0.0001
                };
                assert!((a - b).abs() < tolerance, "#{n} [{k}] {a} != {b}");
            }
            sent.extend(advance(r, rx, TICK_HZ));
            let child = birth(&sent, &sample, &orig, at, true);
            let det = sent
                .iter()
                .filter_map(|m| termination(m, id))
                .collect::<Vec<_>>();
            assert_eq!(det.len(), usize::from(terminal.is_some()), "#{n}");
            let [cx, _, cy] = child.position;
            if let Some((expected, flag)) = terminal {
                let ([fx, h, fy], actual_flag) = det[0];
                assert_eq!((fx, fy, actual_flag), (cx, cy, flag));
                assert!(
                    ((h - muzzle_height) - (expected[1] - launch.values[1])).abs() < 0.0001,
                    "#{n} {h} != {}",
                    expected[1]
                );
                assert!((fx - expected[0]).hypot(fy - expected[2]) < 1.45, "#{n}");
                totals.0 += 1;
            } else {
                for (a, b) in child.position.into_iter().zip(sample.position) {
                    assert!((a - b).abs() < 0.001, "#{at} {a} {b}");
                }
                totals.1 += 1;
            }
            let snap = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(snap.iter().filter_map(pool).any(|b| b.actor == child.actor));
            let timer = snap
                .iter()
                .find_map(|m| effect(m, Def::DelayedDestroy))
                .unwrap();
            assert_eq!(timer.prefix.target, child.actor);
            assert!(
                timer.prefix.duration_bits < grant(&orig[&(at + 4)]).unwrap().prefix.duration_bits
            );
            if n == 3174 {
                sent.extend(advance(r, rx, 6 * TICK_HZ));
                assert!(sent.iter().any(|m| m.is(Opcode::DestroyEntity)
                    && m.body.starts_with(&child.actor.to_be_bytes())));
                assert!(!sent.iter().any(|m| matches!(
                    m.known_opcode(),
                    Some(Opcode::ActorDeath | Opcode::ActorDead)
                ) && m.body.starts_with(&child.actor.to_be_bytes())));
            }
        });
    }
    assert_eq!(totals, (17, 16));
}

fn damage(m: &Message) -> Option<ImpactBody> {
    if !m.is(Opcode::HealthImpact) {
        return None;
    }
    ImpactBody::read_body(&m.body)
        .ok()
        .filter(|h| h.source == 1500 && h.target == 1501 && h.operand < 0.)
}

fn marker(sent: &[Message], sample: &Message) -> u32 {
    let expected = grant(sample).unwrap();
    let actual = sent
        .iter()
        .filter_map(grant)
        .find(|b| b.prefix.definition == expected.prefix.definition && b.prefix.target == 1501)
        .unwrap_or_else(|| panic!("missing {}", expected.prefix.definition));
    assert_eq!(actual.prefix.source, 1500);
    assert_eq!(
        (actual.prefix.duration_bits, actual.extras),
        (expected.prefix.duration_bits, expected.extras)
    );
    actual.prefix.instance
}

#[tokio::test]
async fn goop_impact_triggers_a_single_burst_and_independent_refresh_and_perk_ticks() {
    let orig = original();
    aral(EntityTemplate::Skaarf, |r, rx| {
        setup(r, 3, 0);
        r.world.entities.set_position(1, Position { x: 5., y: 4. });
        r.world.entities.set_hp(1, 3000.);
        let aim = PlayPointAbilityBody {
            actor: 1500,
            coordinates: [7., 0., 4.],
            selector: 0,
        };
        apply(r, aim);
        let mut sent = vec![];
        for _ in 0..22 {
            sent.extend(advance(r, rx, 1));
            if sent.iter().any(|m| pool(m).is_some()) {
                break;
            }
        }
        let id = sent.iter().find_map(shot).unwrap().projectile;
        let hits = sent
            .iter()
            .enumerate()
            .filter_map(|(i, m)| Some((i, damage(m)?)))
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 2, "{hits:?}");
        let burn = marker(&sent, &orig[&5637]);
        let child = sent.iter().position(|m| pool(m).is_some()).unwrap();
        let first = sent
            .iter()
            .position(|m| effect(m, Def::SkaarfBurn).is_some())
            .unwrap();
        let stop = sent
            .iter()
            .position(|m| termination(m, id).is_some())
            .unwrap();
        let order = [hits[0].0, first, child, hits[1].0, stop];
        assert!(order.is_sorted(), "{order:?}");
        let oil = advance(r, rx, 2);
        marker(&oil, &orig[&5661]);
        assert!(oil.iter().all(|m| damage(m).is_none()));
        let hot = advance(r, rx, 4);
        let refresh = marker(&hot, &orig[&5707]);
        marker(&hot, &orig[&5708]);
        assert_ne!(burn, refresh);
        assert_eq!(hot.iter().filter_map(damage).count(), 1);
        let refresh_at = hot
            .iter()
            .position(|m| effect(m, Def::SkaarfBurn).is_some())
            .unwrap();
        let slow_at = hot
            .iter()
            .position(|m| effect(m, Def::SkaarfBurningGoopSlow).is_some())
            .unwrap();
        assert!(refresh_at < slow_at);
        let pulse = advance(r, rx, 4);
        let again = marker(&pulse, &orig[&5754]);
        assert_ne!(refresh, again);
        let single = ImpactBody::read_body(&orig[&5775].body).unwrap();
        let periodic = pulse
            .iter()
            .filter_map(damage)
            .filter(|h| (h.word, h.byte) == (single.word, single.byte))
            .count();
        assert_eq!(periodic, 1);
        let snapshot = r
            .ability_wire
            .reconnect_frames(&r.world, &r.scene_views[0], 0);
        let active = snapshot
            .iter()
            .filter_map(|m| effect(m, Def::SkaarfBurn))
            .filter(|b| b.prefix.target == 1501)
            .collect::<Vec<_>>();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].prefix.instance, again);
        let mut fallback = r
            .world
            .active_actor_buffs(r.world.entities[1].id)
            .into_iter()
            .find(|b| b.kind == halcyon_sim::SimBuffKind::SkaarfBurn)
            .unwrap();
        r.ability_wire
            .resume_instance(r.world.tick, &mut fallback, Def::SkaarfBurn);
        assert_eq!(fallback.instance, again);
        let away = Position { x: 10., y: 4. };
        r.world.entities.set_position(1, away);
        let rest = advance(r, rx, TICK_HZ * 5);
        assert!(!rest.iter().any(|m| {
            m.buff_mutation()
                .is_some_and(|b| [burn, refresh, again].contains(&b.instance))
        }));
        assert!(
            rest.iter()
                .filter_map(damage)
                .all(|h| h.word == single.word)
        );
    });
}
