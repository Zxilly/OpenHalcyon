//! #45256..45380. Both heroes are level nine. Rona starts at zero
//! bloodrage. The opening 25 determines both rounded follow-up amounts.
//! Ardan's independent Julia's Gift heals are outside this comparison.
use super::*;
use halcyon_protocol::{AttributeChange, BuffPrefix};
use halcyon_sim::{BasicItem, NativeItemStat};

type Samples = BTreeMap<usize, Message>;

fn mirror(actor: u32) -> u32 {
    match actor {
        1500 => 1501,
        1501 => 1500,
        _ => panic!("unexpected recorded actor {actor}"),
    }
}

fn impact_on(message: &Message, target: u32) -> Option<ImpactBody> {
    message
        .is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&message.body).unwrap())
        .filter(|hit| hit.source == 1500 && hit.target == target && hit.operand < 0.)
}

fn relevant(message: &Message, window: Option<u32>) -> bool {
    if message.is(Opcode::ModifyCooldown) {
        let cd = ModifyCooldownBody::read_exact_or_padded(&message.body).unwrap();
        return cd.owner == 1500 && cd.value < 0.;
    }
    if let Some(attr) = AttributeChange::read(message) {
        // The initial fountain speed change belongs to the shop visit.
        return attr.actor == 1501
            && attr.index != NativeItemStat::MoveSpeedAmplifier.wire_index()
            && attr.value < 0.;
    }
    if let Some(change) = ResourceChange::read(message) {
        return change.actor == 1500 && change.resource() == ActorResource::SecondaryResource;
    }
    if let Some(buff) = grant(message) {
        return [
            Def::RevealToBestowersTeam,
            Def::RonaSecondHitAvailable,
            Def::RonaAttackFasterAfterSecondB,
            Def::MortalWound,
        ]
        .into_iter()
        .any(|def| buff.prefix.definition == def.as_raw());
    }
    impact_on(message, 1501).is_some()
        || message
            .buff_mutation()
            .is_some_and(|change| Some(change.instance) == window)
}

fn check_part(actual: &Message, sample: &Message, n: usize, window: Option<u32>) {
    assert_eq!(
        actual.opcode, sample.opcode,
        "#{n}: {actual:?} vs {sample:?}"
    );
    if sample.is(Opcode::HealthImpact) {
        let got = impact_on(actual, 1501).unwrap();
        let mut expected = ImpactBody::read_body(&sample.body).unwrap();
        expected.target = mirror(expected.target);
        expected.source = mirror(expected.source);
        assert!(
            (got.operand - expected.operand).abs() < 0.0001,
            "#{n}: {got:?} vs {expected:?}"
        );
        expected.operand = got.operand;
        assert_eq!(got, expected, "#{n}");
    } else if let Some(buff) = grant(sample) {
        let got = grant(actual).unwrap();
        let expected = BuffPrefix {
            source: mirror(buff.prefix.source),
            target: mirror(buff.prefix.target),
            instance: got.prefix.instance,
            ..buff.prefix
        };
        assert_eq!(got.prefix, expected, "#{n}");
        assert_eq!(got.extras, buff.extras);
    } else if let Some(mut change) = ResourceChange::read(sample) {
        change.actor = mirror(change.actor);
        assert_eq!(actual, &change.message(), "#{n}");
    } else if let Some(mut attr) = AttributeChange::read(sample) {
        attr.actor = mirror(attr.actor);
        assert_eq!(AttributeChange::read(actual), Some(attr), "#{n}");
    } else if let Some(cancel) = sample.buff_mutation() {
        let got = actual.buff_mutation().unwrap();
        assert_eq!(got.instance, window.unwrap());
        assert_eq!(got.target, mirror(cancel.target));
        assert_eq!(got.change, cancel.change);
    } else {
        assert!(sample.is(Opcode::ModifyCooldown));
        let mut timer = ModifyCooldownBody::read_exact_or_padded(&sample.body).unwrap();
        timer.owner = mirror(timer.owner);
        assert_eq!(actual, &timer.encode_padded());
    }
}

fn ordered(sent: &[Message], f: &Samples, indices: &[usize], window: Option<u32>) {
    let actual = sent
        .iter()
        .filter(|m| relevant(m, window))
        .collect::<Vec<_>>();
    assert_eq!(actual.len(), indices.len(), "{actual:?}");
    for (&seq, got) in indices.iter().zip(actual) {
        check_part(got, &f[&seq], seq, window);
    }
}

fn witness(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut messages = Vec::new();
    while let Ok(batch) = rx.try_recv() {
        messages.extend(batch.into_records());
    }
    messages
}

fn samples() -> Samples {
    let mut f: Samples = records().collect();
    for fixture in [
        include_str!("../../../../../modes/aral/fixtures/rona_contacts.tsv"),
        include_str!("../../../../../modes/aral/fixtures/rona_recovery.tsv"),
    ] {
        f.extend(fixtures::indexed(fixture).map(|(_, n, m)| (n, m)));
    }
    f
}

#[tokio::test]
async fn rona_foesplitter_separates_both_schools_and_places_sight_at_the_recorded_hit() {
    let f = samples();
    aral_with_opponent(
        EntityTemplate::Rona,
        Some(EntityTemplate::Ardan),
        |r, rx| {
            let home = r.world.entities.position(3);
            r.world.entities.set_position(1, home);
            for (seq, item, stat) in [
                (1740, BasicItem::LightShield, NativeItemStat::Shield),
                (1767, BasicItem::LightArmor, NativeItemStat::Armor),
            ] {
                let attr = AttributeChange::read(&f[&seq]).unwrap();
                assert_eq!(
                    (attr.actor, attr.index, attr.value),
                    (1500, stat.wire_index(), 25.)
                );
                r.world.purchase(2, item).unwrap();
            }
            r.world.entities.set_level(0, 4);
            for level in 4..9 {
                let xp = r.world.native_xp_required(level).unwrap();
                r.world.award_mode_pace(0, xp);
            }
            assert_eq!(r.world.entities.level(1), 9);
            assert_eq!(r.world.entities.level(0), 9);
            r.world.entities.set_ability_ranks(0, [2, 5, 2]);
            r.world.entities.set_position(1, Position { x: 3., y: 4. });
            assert_eq!(r.world.kit_resource(1), 0.);
            let mut enemy = watch_from(r, 1);
            r.visible[1].extend([1, 2]);
            let first = cast(r, rx, play(&f[&45256]).unwrap(), 1501);
            for sent in [&first, &witness(&mut enemy)] {
                ordered(sent, &f, &[45314, 45315, 45316, 45318, 45320, 45321], None);
            }
            assert_eq!(r.ability_wire.active_aa_override_selector(1), Some(3));
            let window = grant(contacts(&first, Def::RonaSecondHitAvailable)[0])
                .unwrap()
                .prefix
                .instance;
            assert_eq!(r.world.kit_resource(1), 25.);
            let second = cast(r, rx, play(&f[&45357]).unwrap(), 1501);
            for sent in [&second, &witness(&mut enemy)] {
                ordered(
                    sent,
                    &f,
                    &[
                        45365, 45366, 45367, 45369, 45370, 45371, 45373, 45374, 45375, 45376,
                        45377, 45378,
                    ],
                    Some(window),
                );
            }
            assert_eq!(r.ability_wire.active_aa_override_selector(1), None);
            for (seat, team) in [(0, 0), (1, 1)] {
                let rejoin = r
                    .ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[seat], team);
                assert!(contacts(&rejoin, Def::RonaSecondHitAvailable).is_empty());
                assert_eq!(
                    contacts(&rejoin, Def::RonaAttackFasterAfterSecondB).len(),
                    1
                );
            }
            assert_eq!(r.world.kit_resource(1), 0.);
        },
    );
}

#[tokio::test]
async fn rona_foesplitter_finishes_the_minion_contact_before_one_death_and_reverses_the_wound() {
    use halcyon_protocol::DeathBody;

    let f = samples();
    aral(EntityTemplate::Rona, |r, rx| {
        r.world.entities.set_level(0, 4);
        r.world.entities.set_ability_ranks(0, [1, 2, 0]);
        r.world.tick = 15 * TICK_HZ - 1;
        advance(r, rx, 2 * TICK_HZ + 2);
        let minion = r
            .world
            .entities
            .iter()
            .position(|a| a.team == 1 && a.type_id == EntityTemplate::LeadMinion.as_raw())
            .unwrap();
        assert_eq!(r.world.entities.max_hp(minion), 794.);
        // Earn enough rage on a durable target to reach 100 with the opener.
        r.world.entities.set_max_hp(1, 10000.);
        r.world.entities.set_hp(1, 10000.);
        r.world.entities.set_position(1, Position { x: 1.5, y: 4. });
        r.world.command(1, Command::Attack(2)).unwrap();
        for _ in 0..400 {
            advance(r, rx, 1);
            if r.world.kit_resource(1) >= 96. {
                break;
            }
        }
        r.world.command(1, Command::Stop).unwrap();
        r.world.entities.set_position(1, Position { x: 45., y: 4. });
        r.world.entities.set_position(0, Position { x: 0., y: 4. });
        let position = Position { x: 1., y: 4. };
        r.world.entities.set_position(minion, position);
        declare_victim(r, minion, 52);
        let victim = u32::from(wire_id(r.world.entities[minion].id));
        let first = cast(r, rx, play(&f[&4995]).unwrap(), victim);
        let window = grant(contacts(&first, Def::RonaSecondHitAvailable)[0])
            .unwrap()
            .prefix
            .instance;
        assert_eq!(r.world.kit_resource(1), 100.);
        // All previous 041E values are in targeted_strike/lethal.tsv.
        r.world.entities.set_position(minion, position);
        r.world.entities.set_hp(minion, 11.54);
        let sent = cast(r, rx, play(&f[&5346]).unwrap(), victim);
        let at = sent
            .iter()
            .position(|m| impact_on(m, victim).is_some())
            .unwrap();
        let group = &sent[at..];
        for (index, seq) in [(0, 5361), (3, 5364)] {
            let mut expected = ImpactBody::read_body(&f[&seq].body).unwrap();
            expected.source = 1500;
            expected.target = victim;
            assert_eq!(
                impact_on(&group[index], victim),
                Some(expected),
                "#{seq}: {group:?}"
            );
        }
        for (index, seq) in [(1, 5362), (2, 5363), (7, 5368), (8, 5369), (9, 5370)] {
            check_part(&group[index], &f[&seq], seq, Some(window));
        }
        check_contact(&group[4], &f[&5365], victim);
        let speed = grant(&group[9]).unwrap().prefix;
        let mut delta = AttributeChange::read(&f[&5371]).unwrap();
        assert_eq!(delta.source, grant(&f[&5370]).unwrap().prefix.instance);
        delta.source = speed.instance;
        delta.actor = speed.target;
        assert_eq!(AttributeChange::read(&group[10]), Some(delta));
        super::recovery::check_timer(&group[11], &f[&5372], 5372);
        assert_eq!(contacts(group, Def::RonaAttackFasterAfterSecondB).len(), 1);
        let mut death = DeathBody::read_body(&f[&5381].body).unwrap();
        death.victim = victim;
        death.source = 1500;
        let deaths = group
            .iter()
            .enumerate()
            .filter(|(_, m)| m.is(Opcode::ActorDeath))
            .map(|(i, m)| (i, DeathBody::read_body(&m.body).unwrap()))
            .collect::<Vec<_>>();
        let [(end, got)] = deaths.as_slice() else {
            panic!("{group:?}")
        };
        assert_eq!(*got, death);
        assert!(*end > 11);
        for (index, seq) in [(5, 5366), (6, 5367), (end + 1, 5382), (end + 2, 5383)] {
            let mut expected = AttributeChange::read(&f[&seq]).unwrap();
            expected.actor = victim;
            assert_eq!(
                AttributeChange::read(&group[index]),
                Some(expected),
                "#{seq}: {group:?}"
            );
        }
    });
}

#[tokio::test]
async fn rona_foesplitter_matches_only_the_immediately_preceding_recovery_sample() {
    use crate::abilities::hero_wire::contacts::{Plan, Step};
    use halcyon_sim::{ActiveSimBuff, CombatEvent, Event, HeroAbilityEvent, SimBuffKind};

    let f = samples();
    let prefix = grant(&f[&5018]).unwrap().prefix;
    let seconds = ModifyCooldownBody::read_exact_or_padded(&f[&5022].body)
        .unwrap()
        .value;
    let window = SimBuffKind::RonaSecondHitAvailable;
    let sample = |source, grant| {
        Event::HeroAbility(HeroAbilityEvent::AttackRecoveryOnGrant {
            source,
            grant,
            seconds,
        })
    };
    aral(EntityTemplate::Rona, |r, _| {
        for (mut events, paired) in [
            (vec![sample(2, window)], false),
            (
                vec![sample(1, SimBuffKind::RonaAttackFasterAfterSecondB)],
                false,
            ),
            (vec![sample(1, window), sample(2, window)], false),
            (vec![sample(1, window)], true),
        ] {
            events.push(Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: 1,
                    source: 1,
                    kind: window,
                    instance: prefix.instance,
                    remaining_seconds: 3.,
                    stacks: 1,
                },
            }));
            events.push(Event::Combat(CombatEvent::BuffRemoved {
                target: 1,
                instance: prefix.instance,
                timed_out: false,
            }));
            let mut batch = Vec::new();
            for step in Plan::prepare(r, &events).iter() {
                if let Step::Project(action) = step {
                    action.observer(&mut r.scene_views[0], true, &mut batch);
                }
            }
            assert_eq!(batch.len(), 5 + usize::from(paired));
            check_contact(&batch[0], &f[&5018], 1500);
            assert!(batch[1..4].iter().all(|m| m.is(Opcode::OverrideAbility)));
            if paired {
                super::recovery::check_timer(&batch[4], &f[&5022], 5022);
            }
            let closed = batch.last().unwrap().buff_mutation().unwrap();
            assert_eq!(closed.instance, prefix.instance);
            assert_eq!(closed.change, halcyon_protocol::BuffChange::Cancel);
            assert_eq!(r.ability_wire.active_aa_override_selector(1), None);
        }
    });
}

#[tokio::test]
async fn rona_foesplitter_consumes_only_the_known_window_for_each_view() {
    use crate::abilities::hero_wire::contacts::{Plan, Step};
    use crate::replication::slots::tower_aggro::View;
    use halcyon_sim::{CombatEvent, Event};

    let (_, first) = records().find(|(n, _)| *n == 4995).unwrap();
    aral(EntityTemplate::Rona, |r, rx| {
        r.world.entities.set_ability_ranks(0, [1, 2, 1]);
        let sent = cast(r, rx, play(&first).unwrap(), 1501);
        let window = grant(contacts(&sent, Def::RonaSecondHitAvailable)[0])
            .unwrap()
            .prefix;
        let removed = |instance, timed_out| {
            Event::Combat(CombatEvent::BuffRemoved {
                target: 1,
                instance,
                timed_out,
            })
        };
        let unrelated = [
            removed(window.instance + 1, false),
            removed(window.instance, true),
        ];
        assert!(
            Plan::prepare(r, &unrelated)
                .iter()
                .all(|step| matches!(step, Step::Event(..)))
        );
        assert_eq!(r.ability_wire.active_aa_override_selector(1), Some(3));

        let events = [
            removed(window.instance, false),
            removed(window.instance, false),
        ];
        let plan = Plan::prepare(r, &events);
        let actions = plan
            .iter()
            .filter_map(|step| match step {
                Step::Project(action) => Some(action),
                Step::Event(..) => None,
            })
            .collect::<Vec<_>>();
        let [action] = actions.as_slice() else {
            panic!("expected one closure")
        };
        let mut batch = Vec::new();
        let mut view = View::default();
        action.observer(&mut view, true, &mut batch);
        action.observer(&mut view, false, &mut batch);
        action.seat(
            &r.world,
            &mut r.scene_views[0],
            0,
            Some(1),
            |_| false,
            &mut batch,
        );
        assert!(batch.is_empty());
        let mut bare = Vec::new();
        action.observer(&mut r.scene_views[0], false, &mut bare);
        action.observer(&mut r.scene_views[0], true, &mut batch);
        assert_eq!(bare, batch);
        let [message] = batch.as_slice() else {
            panic!("observer must close 578 once")
        };
        let cancelled = message.buff_mutation().unwrap();
        assert_eq!(
            (cancelled.target, cancelled.instance),
            (window.target, window.instance)
        );
        assert_eq!(cancelled.change, halcyon_protocol::BuffChange::Cancel);
        assert_eq!(r.ability_wire.active_aa_override_selector(1), None);
    });
}
