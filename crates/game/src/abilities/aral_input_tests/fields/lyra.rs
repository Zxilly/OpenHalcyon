//! ARAL 00 field lifetime, including a rank change while the sigil is active
//! and a field that outlives Lyra. Only the owner and actor handles change.
use super::*;
use halcyon_protocol::{BuffDefinition as Def, ModifyCooldownBody, VisibilityBody};

fn cooldown(m: &Message) -> Option<ModifyCooldownBody> {
    if !m.is(Opcode::ModifyCooldown) {
        return None;
    }
    let c = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
    (c.key == halcyon_data::fnv1a_32_const("Ability__Lyra__A")).then_some(c)
}

fn sigil(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    rank: u8,
    cdr: f32,
) -> (Vec<Message>, u32) {
    let f: BTreeMap<_, _> = fixtures::indexed(LYRA).map(|(_, i, m)| (i, m)).collect();
    let anchor = PositionBody::read_body(&f[&6023].body).unwrap();
    let p = Position {
        x: anchor.x,
        y: anchor.y,
    };
    r.world.entities.set_position(0, p);
    let expected = spawn(&f[&6137]).unwrap();
    for i in 1..6 {
        r.world.entities.set_position(
            i,
            if i == 1 {
                Position {
                    x: expected.position[0],
                    y: expected.position[2],
                }
            } else {
                Position { x: 50., y: 0. }
            },
        );
    }
    r.world.entities[0].item_stats.cooldown = cdr;
    r.world.entities.set_ability_ranks(0, [rank, 0, 0]);
    let request = &f[&6018];
    assert_eq!(
        r.receive(0, 0, request.clone()).unwrap(),
        std::slice::from_ref(request)
    );
    let mut sent = advance(r, rx, 15);
    assert!(sent.iter().any(|m| shots(m).is_some()));
    assert!(
        sent.iter()
            .filter_map(spawn)
            .all(|b| b.template != expected.template)
    );
    assert!(
        !sent
            .iter()
            .filter_map(grant)
            .any(|b| b.prefix.definition == Def::LyraSpiritFlameDetonateAvailable.as_raw())
    );
    let mut pending = vec![];
    r.ability_wire
        .resume_children(&r.world, &r.scene_views[0], Some(0), &mut pending);
    assert!(
        pending
            .iter()
            .filter_map(spawn)
            .all(|b| b.template != expected.template)
    );
    sent.extend(advance(r, rx, 1));
    let child = sent
        .iter()
        .filter_map(spawn)
        .find(|b| b.template == expected.template)
        .expect("landing at 0.2 + 0.6 s");
    assert_eq!(sent.iter().filter_map(cooldown).count(), 0);
    let masks = sent
        .iter()
        .filter(|m| m.is(Opcode::ModifyVisibility))
        .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
        .filter(|b| b.actor == child.actor)
        .collect::<Vec<_>>();
    assert_eq!(masks.len(), 8);
    for mask in masks {
        let viewer = match mask.index {
            1 => 2,
            2 => 1,
            index => index,
        };
        let b = VisibilityBody::read_body(&f[&(6156 + usize::from(viewer))].body).unwrap();
        assert_eq!((mask.state, mask.masks), (b.state, b.masks));
    }
    (sent, child.actor)
}

fn pulses() -> BTreeMap<usize, Message> {
    fixtures::indexed(include_str!("../../../modes/aral/fixtures/lyra_pulses.tsv"))
        .map(|(_, i, m)| (i, m))
        .collect()
}

fn compare_pulse(actual: &Message, fixture: &Message, target: u32, source: u32, field: u32) {
    let a = grant(actual).unwrap();
    let mut b = grant(fixture).unwrap();
    b.prefix.target = target;
    b.prefix.source = source;
    b.prefix.instance = a.prefix.instance;
    if let Some(extras) = b.extras.as_mut() {
        extras.words[2] = field;
    }
    assert_eq!(actual.opcode, fixture.opcode);
    assert_eq!(a.prefix, b.prefix);
    assert_eq!(a.extras, b.extras);
}

fn read_impact(m: &Message) -> halcyon_protocol::ImpactBody {
    assert!(m.is(Opcode::HealthImpact), "{m:?}");
    halcyon_protocol::ImpactBody::read_body(&m.body).unwrap()
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect()
}

fn death(m: &Message, actor: u32) -> bool {
    m.is(Opcode::ActorDeath) && m.body.starts_with(&actor.to_be_bytes())
}

fn is_grant(m: &Message, def: Def) -> bool {
    grant(m).is_some_and(|b| b.prefix.definition == def.as_raw())
}

fn field_payment(sent: &[Message], field: u32) -> ResourceChange {
    let mut payments = sent
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|v| v.actor == field);
    let debit = payments.next().expect("field payment");
    assert!(payments.next().is_none());
    debit
}

#[tokio::test]
async fn sigil_rejoin_preserves_the_positive_residue_through_the_next_sample() {
    let trace = pulses();
    aral(EntityTemplate::Lyra, |r, rx| {
        equip_at_base(r, 0, halcyon_sim::BasicItem::Crucible);
        let (_, field) = sigil(r, rx, 3, 0.175);
        let center = r.world.entities.position(1);
        r.world.entities.set_position(1, Position { x: 32., y: 4. });
        r.world.entities.set_position(0, center);
        r.world.entities.set_hp(0, 200.);
        let mut balance = 1000_f32;
        for (n, mut expected) in trace
            .range(77009..=77772)
            .filter_map(|(_, m)| ResourceChange::read(m))
            .enumerate()
        {
            if n == 4 {
                r.world.entities.set_ability_ranks(0, [4, 0, 0]);
            }
            expected.actor = field;
            let sent = advance(r, rx, 2);
            assert_eq!(field_payment(&sent, field), expected);
            balance += expected.value;
        }
        assert!(balance > 0. && balance < 0.001);
        // There is less than a tick's worth of charge but the 100 ms
        // sampler still owns one live update and a terminal burst.
        let between = advance(r, rx, 1);
        assert!(!between.iter().any(|m| cooldown(m).is_some()));
        let (scene, mut rejoined) = take_scene(r, 0);
        let declared = scene
            .iter()
            .filter_map(spawn)
            .find(|m| m.actor == field)
            .unwrap();
        assert!(r.scene_views[0].mirror.knows_child(declared.slot, field));
        assert!(!r.scene_views[0].knows(field - u32::from(wire_id(0))));
        let set = field_payment(&scene, field);
        assert_eq!((set.set_mode, set.value), (1, balance));
        assert_eq!(
            scene
                .iter()
                .filter(|m| is_grant(m, Def::LyraSpiritFlameDetonateAvailable))
                .count(),
            1
        );
        let sent = advance(r, &mut rejoined, 1);
        let cd = sent
            .iter()
            .position(|m| cooldown(m).is_some())
            .expect("cooldown on the terminal sample");
        assert_eq!(cooldown(&sent[cd]), Some(expected_cd(77819)));
        for (offset, i) in [(cd - 4, 77815), (cd + 1, 77820)] {
            let mut impact = read_impact(&trace[&i]);
            impact.target = 1500;
            impact.source = 1500;
            assert_eq!(read_impact(&sent[offset]), impact);
        }
        let mut last = ResourceChange::read(&trace[&77822]).unwrap();
        last.actor = field;
        assert_eq!(field_payment(&sent, field), last);
        let (after, _) = take_scene(r, 0);
        assert!(
            !after
                .iter()
                .any(|m| spawn(m).is_some_and(|c| c.actor == field)
                    || is_grant(m, Def::LyraSpiritFlameDetonateAvailable)
                    || ResourceChange::read(m).is_some_and(|v| v.actor == field))
        );
    });
}

#[tokio::test]
async fn sigil_two_injured_shares_make_three_impacts_before_all_three_speed_grants() {
    let trace = pulses();
    aral(EntityTemplate::Lyra, |r, rx| {
        equip_at_base(r, 0, halcyon_sim::BasicItem::Crucible);
        let (_, field) = sigil(r, rx, 4, 0.175);
        let center = r.world.entities.position(1);
        let outside = Position { x: 32., y: 4. };
        r.world.entities.set_position(0, center);
        let full = r.world.entities.max_hp(0);
        r.world.entities.set_hp(0, full);
        for i in [2, 4] {
            r.world.entities.set_hp(i, 100.);
            let hero = &r.world.entities[i];
            r.scene_views[0].declarations(&[HeroSpawnBody::new(
                hero.type_id.into(),
                0,
                u32::from(wire_id(hero.id)),
                hero.team.into(),
                16 + i as u8,
            )
            .encode()]);
            r.visible[0].insert(hero.id);
        }
        let mut last = Vec::new();
        for (packet, mut expected) in trace
            .range(90553..=91070)
            .filter_map(|(&i, m)| ResourceChange::read(m).map(|v| (i, v)))
        {
            // Match the 19 preceding sample counts and the final two
            // injured recipients. No target gets reset between pulses.
            expected.actor = field;
            let count = (-expected.value / 1000. * 30.).round() as usize;
            for (n, i) in [4, 2, 1].into_iter().enumerate() {
                r.world
                    .entities
                    .set_position(i, if n < count { center } else { outside });
            }
            last = advance(r, rx, 2);
            assert_eq!(field_payment(&last, field), expected, "#{packet}");
        }
        let timer = last
            .iter()
            .position(|m| cooldown(m).is_some())
            .expect("depletion");
        let batch = &last[timer - 6..=timer + 7];
        let mut granted = Vec::new();
        for (i, target) in [1504, 1502, 1500].into_iter().enumerate() {
            let mut impact = read_impact(&trace[&(91064 + i)]);
            impact.target = target;
            impact.source = 1500;
            assert_eq!(read_impact(&batch[7 + i]), impact);
            compare_pulse(&batch[10 + i], &trace[&(91067 + i)], target, 1500, field);
            granted.push(grant(&batch[10 + i]).unwrap().prefix);
            if i < 2 {
                let mut pulse = read_impact(&trace[&(91057 + 2 * i)]);
                pulse.target = target;
                pulse.source = 1500;
                assert_eq!(read_impact(&batch[2 * i]), pulse);
                compare_pulse(
                    &batch[2 * i + 1],
                    &trace[&(91058 + 2 * i)],
                    target,
                    1500,
                    field,
                );
            }
        }
        assert_eq!(r.world.entities.hp(0), full);
        assert_eq!(
            granted
                .iter()
                .map(|g| g.instance)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            3
        );
        assert_eq!(
            last.iter()
                .filter(|m| is_grant(m, Def::LyraSpiritFlameSpeedBoost))
                .count(),
            3
        );
        assert_eq!(
            ResourceChange::read(&batch[13]),
            Some(field_payment(&last, field))
        );
        let (restored, _) = take_scene(r, 0);
        let resumed = restored
            .iter()
            .filter_map(grant)
            .filter(|b| b.prefix.definition == Def::LyraSpiritFlameSpeedBoost.as_raw())
            .map(|b| b.prefix)
            .collect::<Vec<_>>();
        assert_eq!(resumed.len(), 3, "{resumed:?}");
        for g in granted {
            assert!(resumed.contains(&g), "{g:?} {resumed:?}");
        }
    });
}

fn compare_harm(
    sent: &[Message],
    trace: &BTreeMap<usize, Message>,
    base: usize,
    field: u32,
) -> usize {
    let end = sent
        .iter()
        .position(|m| is_grant(m, Def::LyraSpiritFlameHarm))
        .expect("714");
    compare_pulse(&sent[end - 3], &trace[&base], 1500, 1501, field);
    compare_pulse(&sent[end - 2], &trace[&(base + 1)], 1501, 1500, field);
    let actual = read_impact(&sent[end - 1]);
    let mut expected = read_impact(&trace[&(base + 2)]);
    expected.target = 1501;
    expected.source = 1500;
    assert!(actual.operand < 0.);
    expected.operand = actual.operand;
    assert_eq!(actual, expected);
    compare_pulse(&sent[end], &trace[&(base + 3)], 1501, 1500, field);
    let mut debit = ResourceChange::read(&trace[&(base + 4)]).unwrap();
    debit.actor = field;
    assert_eq!(ResourceChange::read(&sent[end + 1]), Some(debit));
    end
}

#[tokio::test]
async fn sigil_witnesses_see_detached_contacts_but_a_new_connection_needs_the_field() {
    let trace = pulses();
    aral(EntityTemplate::Lyra, |r, rx| {
        let mut opponent = watch_from(r, 1);
        r.visible[1].extend([1, 2]);
        let (_, field) = sigil(r, rx, 2, 0.075);
        assert!(
            drain(&mut opponent)
                .iter()
                .filter_map(spawn)
                .any(|b| b.actor == field)
        );
        let center = r.world.entities.position(1);
        let pos = r.world.entities.position(0);
        r.world.entities.set_position(
            1,
            Position {
                x: pos.x - 1.,
                y: pos.y,
            },
        );
        r.world.entities.set_hp(0, 1.);
        r.world.command(2, halcyon_sim::Command::Attack(1)).unwrap();
        let sent = advance(r, rx, TICK_HZ);
        for side in [sent, drain(&mut opponent)] {
            let dead = side.iter().position(|m| death(m, 1500)).unwrap();
            assert_eq!(cooldown(&side[dead + 1]), Some(expected_cd(55186)));
        }
        r.world.command(2, halcyon_sim::Command::Stop).unwrap();
        r.world.entities.set_position(1, center);
        let mut late = watch_from(r, 3);
        r.scene_views[3].declarations(&[HeroSpawnBody::new(
            r.world.entities[1].type_id.into(),
            0,
            1501,
            1,
            17,
        )
        .encode()]);
        for base in [55202, 55230] {
            let events = (0..2)
                .flat_map(|_| r.tick_capturing_events())
                .collect::<Vec<_>>();
            let sent = drain(rx);
            // A level and its HP scaling can follow the second impact.
            let hits = events
                .iter()
                .filter_map(|e| match e {
                    halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        effect: halcyon_sim::ImpactEffect::LyraSigilPulse { .. },
                        amount,
                        ..
                    }) => Some(*amount),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 1);
            for side in [sent, drain(&mut opponent)] {
                let marker = compare_harm(&side, &trace, base, field);
                assert_eq!(read_impact(&side[marker - 1]).operand, -hits[0]);
                assert!(
                    !side
                        .iter()
                        .any(|m| is_grant(m, Def::LyraSpiritFlameHeal) || cooldown(m).is_some())
                );
            }
            let omitted = drain(&mut late);
            assert!(
                !omitted
                    .iter()
                    .any(|m| is_grant(m, Def::RevealToBestowersTeam)
                        || is_grant(m, Def::LyraSpiritFlameHarm)
                        || ResourceChange::read(m).is_some_and(|v| v.actor == field))
            );
        }
        let (restored, _) = take_scene(r, 0);
        assert!(restored.iter().filter_map(spawn).any(|b| b.actor == field));
        assert!(
            !restored
                .iter()
                .any(|m| is_grant(m, Def::RevealToBestowersTeam)
                    || is_grant(m, Def::LyraSpiritFlameDetonateAvailable))
        );
    });
}

#[tokio::test]
async fn sigil_last_marker_depends_on_the_melee_kill_landing_in_the_sample_tick() {
    let trace = pulses();
    for (victim, opponent) in [(0, None), (1, None), (1, Some(EntityTemplate::Idris))] {
        let mut samples = 0;
        // Shift the windup by one tick. Only one of the two attacks
        // should share its impact with the next 100 ms sample.
        for delay in 0..=1 {
            aral_with_lineup(
                EntityTemplate::Lyra,
                opponent,
                Some(EntityTemplate::Blackfeather),
                |r, rx| {
                    let mut defender = watch_from(r, 1);
                    r.visible[1].extend([1, 2]);
                    let (_, field) = sigil(r, rx, 2, 0.075);
                    let landed = r.world.tick;
                    let center = r.world.entities.position(1);
                    r.world.entities.set_position(0, center);
                    r.world.entities.set_hp(0, 250.);
                    let attacker = if victim == 0 { 1 } else { 2 };
                    r.world.entities.set_position(
                        attacker,
                        Position {
                            x: center.x - 1.,
                            y: center.y,
                        },
                    );
                    let full = r.world.entities.max_hp(attacker);
                    r.world.entities.set_hp(attacker, full);
                    if opponent == Some(EntityTemplate::Idris) {
                        // #87862..72 samples three injured allies, then
                        // the fallen enemy. No bonus weapon on Idris.
                        r.world.entities.set_ability_ranks(1, [1, 0, 0]);
                        for i in [2, 4] {
                            r.world.entities.set_hp(i, 200.);
                        }
                        r.world.entities.set_position(4, center);
                    }
                    advance(r, rx, delay);
                    drain(&mut defender);
                    // Survive the small field pulses while the weapon winds up.
                    r.world
                        .entities
                        .set_hp(victim, if victim == 1 { 40. } else { 1. });
                    let actor = r.world.entities[victim].id;
                    let target = u32::from(wire_id(actor));
                    r.world
                        .command(
                            r.world.entities[attacker].id,
                            halcyon_sim::Command::Attack(actor),
                        )
                        .unwrap();
                    let (events, sides) = (0..TICK_HZ)
                        .find_map(|_| {
                            let events = r.tick_capturing_events();
                            let sides = [drain(rx), drain(&mut defender)];
                            (r.world.entities.hp(victim) <= 0.).then_some((events, sides))
                        })
                        .expect("melee impact");
                    let sampled = (r.world.tick - landed).is_multiple_of(2);
                    samples += usize::from(sampled);
                    assert!(events.iter().any(|e|matches!(e,halcyon_sim::Event::Lifecycle(
                    halcyon_sim::LifecycleEvent::Death {id,killer}) if *id==actor && *killer==r.world.entities[attacker].id)), "{events:?}");
                    for sent in sides {
                        let dead = sent.iter().position(|m| death(m, target)).unwrap();
                        let payment = sent.iter().position(|m| {
                            ResourceChange::read(m).is_some_and(|v| v.actor == field)
                        });
                        assert_eq!(payment.is_some(), sampled, "{events:?}");
                        if let Some(index) = payment {
                            assert!(index < dead, "{sent:?}");
                            if victim == 0 {
                                let harm = compare_harm(&sent, &trace, 55172, field);
                                compare_pulse(&sent[harm - 4], &trace[&55171], 1500, 1500, field);
                                assert_eq!(cooldown(&sent[dead + 1]), Some(expected_cd(55186)));
                            } else if opponent == Some(EntityTemplate::Idris) {
                                for (offset, packet, dst, src) in [
                                    (4, 87868, 1500, 1501),
                                    (3, 87869, 1501, 1500),
                                    (2, 87870, 1501, 1501),
                                    (1, 87871, 1501, 1500),
                                ] {
                                    compare_pulse(
                                        &sent[index - offset],
                                        &trace[&packet],
                                        dst,
                                        src,
                                        field,
                                    );
                                }
                                let mut expected = ResourceChange::read(&trace[&87872]).unwrap();
                                expected.actor = field;
                                assert_eq!(field_payment(&sent, field), expected);
                                // Both the weapon and the final pulse have
                                // distinct 826s, but only the weapon deals damage.
                                let grants = sent
                                    .iter()
                                    .filter(|m| is_grant(m, Def::IdrisABarrierLockout))
                                    .map(|m| grant(m).unwrap().prefix.instance)
                                    .collect::<std::collections::BTreeSet<_>>();
                                assert_eq!(grants.len(), 2, "{sent:?}");
                                assert_eq!(
                                    sent.iter()
                                        .filter(|m| m.is(Opcode::HealthImpact)
                                            && read_impact(m).target == 1501)
                                        .count(),
                                    1
                                );
                            } else {
                                for (offset, packet, dst, src) in [
                                    (4, 13170, 1500, 1500),
                                    (3, 13171, 1500, 1501),
                                    (2, 13172, 1501, 1500),
                                    (1, 13173, 1501, 1500),
                                ] {
                                    compare_pulse(
                                        &sent[index - offset],
                                        &trace[&packet],
                                        dst,
                                        src,
                                        field,
                                    );
                                }
                                let mut expected = ResourceChange::read(&trace[&13174]).unwrap();
                                expected.actor = field;
                                assert_eq!(field_payment(&sent, field), expected, "{events:?}");
                            }
                        }
                    }
                    if opponent == Some(EntityTemplate::Idris) {
                        let (scene, _) = take_scene(r, 1);
                        assert!(!scene.iter().any(|m| is_grant(m, Def::IdrisABarrierLockout)));
                    }
                },
            );
        }
        assert_eq!(samples, 1);
    }
}

#[tokio::test]
async fn sigil_debits_before_presenting_its_victims_defeat_and_reward() {
    let trace = pulses();
    aral(EntityTemplate::Lyra, |r, rx| {
        let mut opponent = watch_from(r, 1);
        r.visible[1].extend([1, 2]);
        let (_, field) = sigil(r, rx, 2, 0.075);
        drain(&mut opponent);
        r.world.entities.set_hp(1, 1.);
        let events = (0..2)
            .flat_map(|_| r.tick_capturing_events())
            .collect::<Vec<_>>();
        // Score and perk callbacks still see the original settlement.
        let fallen = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    halcyon_sim::Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id: 2, .. })
                )
            })
            .unwrap();
        let paid = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    halcyon_sim::Event::HeroAbility(
                        halcyon_sim::HeroAbilityEvent::LyraSigilDrain { .. }
                    )
                )
            })
            .unwrap();
        assert!(fallen < paid);
        assert_eq!(r.world.entities.hp(1), 0.);
        for side in [drain(rx), drain(&mut opponent)] {
            let dead = side.iter().position(|m| death(m, 1501)).unwrap();
            let pay = side
                .iter()
                .position(|m| ResourceChange::read(m).is_some_and(|v| v.actor == field))
                .unwrap();
            assert!(pay < dead, "{side:?}");
            let harm = compare_harm(&side, &trace, 55202, field);
            assert_eq!(harm + 1, pay);
            let coins = ResourceChange::read(&trace[&55272]).unwrap().index;
            for (i, m) in side.iter().enumerate() {
                if ResourceChange::read(m)
                    .is_some_and(|v| v.actor == 1500 && v.index == coins && v.value > 0.)
                {
                    assert!(i > dead);
                }
            }
        }
    });
}

#[tokio::test]
async fn lyra_sigil_pulses_keep_reciprocal_sight_and_feedback_on_both_connections() {
    let trace = pulses();
    for protected in [false, true] {
        aral(EntityTemplate::Lyra, |r, rx| {
            if protected {
                equip_at_base(r, 1, halcyon_sim::BasicItem::SeraphicShell);
            }
            let mut second = watch_from(r, 1);
            r.visible[1].extend([1, 2]);
            let (_, field) = sigil(r, rx, 1, 0.075);
            while second.try_recv().is_ok() {}
            let hp = r.world.entities.hp(1);
            let before = r.world.entities.position(1);
            r.world.entities.set_position(0, before);
            r.world.entities.set_hp(0, 250.);
            let events = (0..4)
                .flat_map(|_| r.tick_capturing_events())
                .collect::<Vec<_>>();
            let hits = events
                .iter()
                .filter_map(|event| match event {
                    halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        effect: halcyon_sim::ImpactEffect::LyraSigilPulse { .. },
                        amount,
                        ..
                    }) => Some(*amount),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), if protected { 0 } else { 2 });
            let owner = drain(rx);
            let victim = drain(&mut second);
            let loss = hp - r.world.entities.hp(1);
            assert_eq!(loss > 0., !protected);
            for sent in [&owner, &victim] {
                let pulses = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        grant(m)
                            .filter(|b| b.prefix.definition == Def::LyraSpiritFlameHarm.as_raw())
                            .map(|_| i)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(pulses.len(), 2, "{protected} {sent:?}");
                let mut instances = std::collections::BTreeSet::new();
                for (n, &end) in pulses.iter().enumerate() {
                    let start = end - 2 - usize::from(!protected);
                    let base = if n == 0 { 6145 } else { 6196 };
                    compare_pulse(&sent[start], &trace[&base], 1500, 1501, field);
                    compare_pulse(&sent[start + 1], &trace[&(base + 1)], 1501, 1500, field);
                    for i in [start, start + 1, end] {
                        assert!(instances.insert(grant(&sent[i]).unwrap().prefix.instance));
                    }
                    if !protected {
                        let hit = read_impact(&sent[start + 2]);
                        let mut expected = read_impact(&trace[&(base + 2)]);
                        // Natural regeneration between pulses changes net HP.
                        assert!(hit.operand < 0.);
                        assert_eq!(hit.operand, -hits[n]);
                        expected.target = 1501;
                        expected.source = 1500;
                        expected.operand = hit.operand;
                        assert_eq!(hit, expected);
                    }
                    compare_pulse(&sent[end], &trace[&(base + 3)], 1501, 1500, field);
                    let mut drain = ResourceChange::read(&trace[&(base + 4)]).unwrap();
                    drain.actor = field;
                    assert_eq!(ResourceChange::read(&sent[end + 1]), Some(drain));
                }
                let heals = sent
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| {
                        grant(m)
                            .filter(|b| b.prefix.definition == Def::LyraSpiritFlameHeal.as_raw())
                            .map(|_| i)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(heals.len(), 2);
                for (index, end) in heals.into_iter().zip(pulses) {
                    let mut heal = read_impact(&trace[&6143]);
                    heal.target = 1500;
                    heal.source = 1500;
                    assert_eq!(read_impact(&sent[index - 1]), heal);
                    compare_pulse(&sent[index], &trace[&6144], 1500, 1500, field);
                    assert!(index < end);
                }
                assert!(
                    !sent
                        .iter()
                        .filter_map(grant)
                        .any(|b| b.prefix.definition == Def::Revealed.as_raw()
                            && b.prefix.source == 1500
                            && b.prefix.target == 1500)
                );
            }
        });
    }
}

#[tokio::test]
async fn lyra_sigil_final_drain_follows_the_burst_and_both_cancellations() {
    let original = pulses();
    aral(EntityTemplate::Lyra, |r, rx| {
        let (_, field) = sigil(r, rx, 2, 0.075);
        let center = r.world.entities.position(1);
        r.world.entities.set_position(0, center);
        r.world.entities.set_hp(0, 200.);
        let sent = advance(r, rx, 4 * TICK_HZ);
        let cd = sent.iter().position(|m| cooldown(m).is_some()).unwrap();
        let drain = sent
            .iter()
            .rposition(|m| ResourceChange::read(m).is_some_and(|v| v.actor == field))
            .unwrap();
        let end = sent
            .iter()
            .position(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&field.to_be_bytes()))
            .unwrap();
        assert!(cd < drain && drain < end, "{:?}", &sent[cd - 4..=end]);
        let actual = &sent[cd - 6..=drain];
        for (offset, sample) in [(0, 30105), (1, 30106), (3, 30108)] {
            let (target, source) = if offset == 0 {
                (1500, 1501)
            } else {
                (1501, 1500)
            };
            compare_pulse(&actual[offset], &original[&sample], target, source, field);
        }
        assert_eq!(actual[4].buff_mutation().unwrap().target, field);
        assert_eq!(actual[5].buff_mutation().unwrap().target, 1500);
        let heal = read_impact(&actual[7]);
        assert_eq!((heal.target, heal.source), (1500, 1500));
        assert_eq!(heal.operand, read_impact(&original[&30112]).operand);
        compare_pulse(&actual[8], &original[&30113], 1500, 1500, field);
        let burst = actual
            .iter()
            .rposition(|m| m.is(Opcode::HealthImpact))
            .unwrap();
        compare_pulse(&actual[burst - 2], &original[&30114], 1500, 1501, field);
        compare_pulse(&actual[burst - 1], &original[&30115], 1501, 1500, field);
        assert!(read_impact(&actual[burst]).operand < read_impact(&actual[2]).operand);
        let mut spent = ResourceChange::read(&original[&30117]).unwrap();
        spent.actor = field;
        assert_eq!(ResourceChange::read(&sent[drain]), Some(spent));
    });
}

fn expected_cd(index: usize) -> ModifyCooldownBody {
    let mut cd = fixtures::indexed(LYRA)
        .find_map(|(_, n, m)| if n == index { cooldown(&m) } else { None })
        .unwrap();
    cd.owner = 1500;
    cd
}

#[tokio::test]
async fn lyra_sigil_closes_once_at_detonation_or_depletion_using_the_final_rank() {
    for (rank, cdr, index) in [(1, 0.075, 6307), (2, 0.075, 13251), (3, 0.175, 77819)] {
        aral(EntityTemplate::Lyra, |r, rx| {
            let (mut bare, _) = r.test_spectator_with(&[0], false);
            let (start, id) = sigil(r, rx, rank, cdr);
            let (mut late, _) = r.test_spectator_with(&[0], false);
            let marker = |def: Def| {
                start
                    .iter()
                    .filter_map(grant)
                    .find(|b| b.prefix.definition == def.as_raw())
                    .unwrap()
                    .prefix
                    .instance
            };
            let child_marker = marker(Def::LyraSpiritFlame);
            let available = marker(Def::LyraSpiritFlameDetonateAvailable);
            if rank == 1 {
                let recast = RequestTargetAbilityBody {
                    target: u32::MAX,
                    selector: 1,
                }
                .encode_padded();
                assert!(r.receive(0, 0, recast).unwrap().is_empty());
            } else if rank == 3 {
                r.world.entities.set_ability_ranks(0, [4, 0, 0]);
            }
            let sent = advance(r, rx, 4 * TICK_HZ);
            // Only the observer that saw the field land can retire its recast.
            let observed: Vec<_> = std::iter::from_fn(|| bare.try_recv().ok())
                .flatten()
                .collect();
            let recast = observed
                .iter()
                .filter_map(grant)
                .find(|b| b.prefix.definition == Def::LyraSpiritFlameDetonateAvailable.as_raw())
                .unwrap()
                .prefix;
            assert_eq!(
                observed
                    .iter()
                    .filter_map(Message::buff_mutation)
                    .filter(|b| {
                        b.target == recast.target
                            && b.instance == recast.instance
                            && b.change == halcyon_protocol::BuffChange::Cancel
                    })
                    .count(),
                1
            );
            assert!(
                !std::iter::from_fn(|| late.try_recv().ok())
                    .flatten()
                    .any(|m| cooldown(&m).is_some())
            );
            assert_eq!(
                sent.iter().filter_map(cooldown).collect::<Vec<_>>(),
                [expected_cd(index)]
            );
            let timer = sent.iter().position(|m| cooldown(m).is_some()).unwrap();
            for (n, actor, instance) in
                [(timer - 2, id, child_marker), (timer - 1, 1500, available)]
            {
                let end = sent[n].buff_mutation().unwrap();
                assert!(sent[n].is(Opcode::CancelBuff));
                assert_eq!((end.target, end.instance), (actor, instance));
            }
            let detonate = Message::ability_target_used(1500, u32::MAX, 1);
            assert_eq!(
                sent.iter().filter(|m| **m == detonate).count(),
                usize::from(rank == 1)
            );
            assert!(
                sent[timer + 1..]
                    .iter()
                    .any(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&id.to_be_bytes()))
            );
            assert!(!sent.iter().any(|m| shots(m).is_some()));
        });
    }
}

#[tokio::test]
async fn lyra_sigil_persists_after_the_owners_death_without_a_second_timer() {
    aral(EntityTemplate::Lyra, |r, rx| {
        let (_, id) = sigil(r, rx, 2, 0.075);
        let pos = r.world.entities.position(0);
        r.world.entities.set_position(
            1,
            Position {
                x: pos.x - 1.,
                y: pos.y,
            },
        );
        r.world.entities.set_hp(0, 1.);
        r.world.command(2, halcyon_sim::Command::Attack(1)).unwrap();
        let mut sent = advance(r, rx, TICK_HZ);
        let death = sent
            .iter()
            .position(|m| m.is(Opcode::ActorDeath) && m.body.starts_with(&1500u32.to_be_bytes()))
            .expect("melee hit");
        assert_eq!(cooldown(&sent[death + 1]), Some(expected_cd(55186)));
        let reveal = grant(&sent[death + 2]).unwrap().prefix;
        assert_eq!(
            (reveal.target, reveal.definition),
            (1500, Def::Revealed.as_raw())
        );
        let mut snapshot = vec![];
        r.ability_wire
            .resume_children(&r.world, &r.scene_views[0], Some(0), &mut snapshot);
        assert!(snapshot.iter().filter_map(spawn).any(|c| c.actor == id));
        assert!(
            snapshot
                .iter()
                .filter_map(ResourceChange::read)
                .any(|change| change.actor == id && change.set_mode == 1)
        );
        assert!(
            !snapshot
                .iter()
                .filter_map(grant)
                .any(|b| b.prefix.definition == Def::LyraSpiritFlameDetonateAvailable.as_raw())
        );
        sent.extend(advance(r, rx, 12 * TICK_HZ));
        assert_eq!(sent.iter().filter_map(cooldown).count(), 1);
        assert!(
            sent[death..]
                .iter()
                .filter_map(ResourceChange::read)
                .any(|change| change.actor == id && change.value < 0.)
        );
        assert!(
            sent.iter()
                .any(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&id.to_be_bytes()))
        );
    });
}
