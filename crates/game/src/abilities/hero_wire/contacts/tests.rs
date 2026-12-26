//! A projection is shared between connections, but the actor references
//! and controller grants in it are authorized on each delivery.
use super::*;
use halcyon_data::{EntityTemplate, GameData};
use halcyon_protocol::{BuffDefinition as Def, BuffPrefix, Fields, HeroSpawnBody};
use halcyon_sim::{ActiveSimBuff, Position};

mod settlements;

fn aral() -> World {
    let mut world = World::new(1, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Varya", GameData::builtin()).unwrap();
    world.use_aral_lane().unwrap();
    for i in 0..4 {
        world.entities.set_position(
            i,
            Position {
                x: -5. + i as f32,
                y: 3.,
            },
        );
    }
    world
}

fn roster(omit: Option<u32>) -> View {
    let mut view = View::default();
    for (actor, hero, team) in [
        (1, EntityTemplate::Varya, 1),
        (2, EntityTemplate::Idris, 2),
        (4, EntityTemplate::Lance, 2),
    ] {
        if omit != Some(actor) {
            view.declarations(&[HeroSpawnBody::new(
                hero.as_raw().into(),
                0,
                u32::from(super::super::wire_id(actor)),
                team,
                13 + actor as u8,
            )
            .encode()]);
        }
    }
    view
}

fn prefix(message: &Message) -> BuffPrefix {
    let Ok(Fields::BuffApplication(buff)) = message.fields() else {
        panic!("unexpected contact projection {message:?}");
    };
    buff.prefix
}

fn open() -> Event {
    Event::Combat(CombatEvent::ContactOpened {
        source: 1,
        target: 2,
        effect: ImpactEffect::VaryaSpear,
        revealed_to: None,
    })
}

fn project_at(
    plan: &Plan<'_>,
    world: &World,
    view: &mut View,
    seat: usize,
    hidden: &[u32],
) -> Vec<Message> {
    let mut sent = Vec::new();
    for step in plan.iter() {
        if let Step::Project(p) = step {
            p.seat(
                world,
                view,
                seat,
                Some(1),
                |id| !hidden.contains(&id),
                &mut sent,
            );
        }
    }
    sent
}

#[test]
fn last_rites_respawn_retires_only_the_witnessed_targets_indicator() {
    let mut world = World::from_data(1, 6, GameData::builtin()).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Caine", GameData::builtin()).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world.set_external_bot_driver(true);
    world.tick = 30 * super::super::TICK_HZ;
    world.entities.set_ability_ranks(0, [1, 1, 1]);
    for i in [1, 3] {
        world.entities.set_max_hp(i, 1000.);
        world.entities.set_hp(i, 100.);
    }
    world.step();
    let marks = [2, 4].map(|target| {
        *world
            .caine_markers(1)
            .iter()
            .find(|m| m.target == target && m.indicator.is_some())
            .unwrap()
    });
    let mut state = AbilityWireState::default();
    let death = [Event::Lifecycle(halcyon_sim::LifecycleEvent::Death {
        id: 2,
        killer: 1,
    })];
    Plan::for_events(&world, &mut state, &death, true, &[]);
    assert_eq!(state.fallen_last_rites, [marks[0]]);
    let events = [Event::Lifecycle(halcyon_sim::LifecycleEvent::Respawn {
        id: 2,
        position: world.entities.position(1),
    })];
    let respawn = Plan::for_events(&world, &mut state, &events, true, &[]);
    assert_eq!(state.fallen_last_rites, [marks[0]]);
    world.entities.set_hp(1, 900.);
    world.step();
    let plan = Plan::for_events(&world, &mut state, &[], true, &[]);
    assert!(state.fallen_last_rites.is_empty());
    for witnessed in [false, true] {
        let mut view = roster(None);
        view.caine_markers.extend(marks);
        view.declarations(&[super::super::packets::apply_buff(
            1501,
            1500,
            u32::from(super::super::wire_id(0)) + marks[0].indicator.unwrap(),
            Def::CaineCKillMarkerPfx,
            -1.,
        )
        .unwrap()]);
        if witnessed {
            view.declarations(&[Message::actor_death(1501, 1500)]);
        }
        assert!(project_at(&respawn, &world, &mut view, 0, &[2]).is_empty());
        assert_eq!(view.caine_markers, marks);
        assert!(project_at(&plan, &world, &mut view, 0, &[2]).is_empty());
        let mut expected = marks;
        if witnessed {
            expected[0].indicator = None;
        }
        assert_eq!(view.caine_markers, expected);
    }
}

#[test]
fn a_lethal_sight_grant_needs_the_matching_hit_close_and_defeat() {
    let mut world = aral();
    world.entities.set_hp(1, 0.);
    let impact = ImpactEffect::VaryaSpearHop { previous: 4 };
    let beam = Event::HeroAbility(Ability::VaryaSpearBeam {
        source: 1,
        target: 2,
        previous: 4,
    });
    let opening = |revealed_to| {
        Event::Combat(CombatEvent::ContactOpened {
            source: 1,
            target: 2,
            effect: impact,
            revealed_to,
        })
    };
    let hit = |effect, hp| {
        Event::Combat(CombatEvent::Damage {
            source: 1,
            target: 2,
            effect,
            hp,
            amount: 1.,
            projectile: None,
            presentation: None,
        })
    };
    let death = Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id: 2, killer: 1 });
    for reset in [
        Event::from(halcyon_sim::LifecycleEvent::Spawn { id: 2 }),
        halcyon_sim::LifecycleEvent::Respawn {
            id: 2,
            position: Position { x: -4., y: 3. },
        }
        .into(),
    ] {
        for boundary in 2..=4 {
            let mut events = vec![
                beam.clone(),
                opening(Some(0)),
                hit(impact, 0.),
                close(2, impact),
                death.clone(),
            ];
            events.insert(boundary, reset.clone());
            let plan =
                Plan::for_events(&world, &mut AbilityWireState::default(), &events, true, &[]);
            assert!(plan.fatal_sight.is_empty(), "{events:?}");
            assert!(project_at(&plan, &world, &mut roster(None), 0, &[2]).is_empty());
        }
    }
    for (grant, effect, hp, closed, fallen, allowed) in [
        (Some(0), impact, 0., true, true, true),
        (None, impact, 0., true, true, false),
        (Some(1), impact, 0., true, true, false),
        (Some(0), ImpactEffect::VaryaSpear, 0., true, true, false),
        (Some(0), impact, 4., true, true, false),
        (Some(0), impact, 0., false, true, false),
        (Some(0), impact, 0., true, false, false),
    ] {
        let mut events = vec![beam.clone(), opening(grant), hit(effect, hp)];
        if closed {
            events.push(close(2, impact));
        }
        if fallen {
            events.push(death.clone());
        }
        let next = events.len();
        events.extend([opening(None), hit(impact, 0.), close(2, impact)]);
        let plan = Plan::for_events(&world, &mut AbilityWireState::default(), &events, true, &[]);
        let index = 2;
        assert_eq!(plan.saw_fatal_impact(index, 0), allowed, "{events:?}");
        assert!(!plan.saw_fatal_impact(index, 1));
        assert!(!plan.saw_fatal_impact(next + 1, 0));
        let sent = project_at(&plan, &world, &mut roster(None), 0, &[2]);
        assert_eq!(sent.len(), if allowed { 4 } else { 0 }, "{events:?}");
        for (omit, seat, hidden) in [
            (Some(1), 0, &[2][..]),
            (Some(2), 0, &[2][..]),
            (None, 1, &[2][..]),
            (None, 0, &[1, 2][..]),
        ] {
            assert!(
                project_at(&plan, &world, &mut roster(omit), seat, hidden).is_empty(),
                "{events:?}"
            );
        }
    }
}

#[test]
fn a_lethal_hop_can_be_the_next_beams_origin_only_in_its_own_chain() {
    let mut world = aral();
    world.entities.set_hp(1, 0.);
    let primary = || {
        Event::HeroAbility(Ability::VaryaSpearHit {
            source: 1,
            target: 4,
            projectile: None,
        })
    };
    let beam = |target, previous| {
        Event::HeroAbility(Ability::VaryaSpearBeam {
            source: 1,
            target,
            previous,
        })
    };
    let effect = ImpactEffect::VaryaSpearHop { previous: 4 };
    for (previous, restart, first, second) in [
        (4, false, true, true),
        (4, true, true, false),
        (1, false, false, false),
    ] {
        let mut events = vec![
            primary(),
            beam(2, previous),
            Event::Combat(CombatEvent::ContactOpened {
                source: 1,
                target: 2,
                effect,
                revealed_to: Some(0),
            }),
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target: 2,
                effect,
                hp: 0.,
                amount: 1.,
                projectile: None,
                presentation: None,
            }),
            close(2, effect),
            Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id: 2, killer: 1 }),
        ];
        if restart {
            events.push(primary());
        }
        events.push(beam(4, 2));
        let plan = Plan::for_events(&world, &mut AbilityWireState::default(), &events, true, &[]);
        let beams = |sent: &[Message]| {
            sent.iter()
                .map(prefix)
                .filter_map(|p| (p.definition == Def::VaryaSpearBeam.as_raw()).then_some(p.target))
                .collect::<Vec<_>>()
        };
        let seen = beams(&project_at(&plan, &world, &mut roster(None), 0, &[2]));
        assert_eq!(seen.contains(&1501), first, "{events:?}");
        assert_eq!(seen.contains(&1503), second, "{events:?}");
        assert!(beams(&project_at(&plan, &world, &mut roster(Some(2)), 0, &[2])).is_empty());
    }
}

fn sigil_child(id: u64, actor: u32, slot: u8) -> super::super::ActiveReconnectChild {
    super::super::ActiveReconnectChild {
        mine: None,
        wait_target: None,
        ring: None,
        stage: super::super::field::Stage::Live,
        timed: Vec::new(),
        simulation_id: Some(id),
        armed_at: None,
        template: halcyon_data::CombatChildTemplate::LyraSigil,
        actor_id: actor,
        owner_id: 1,
        owner: 1500u32.into(),
        slot,
        team: 0,
        pos: Position { x: -4., y: 3. },
        dir: (0., 1.),
        primary_buff: None,
        secondary_buff: None,
        sigil_recast: None,
        visibility: None,
        expires_tick: 123,
    }
}

#[test]
fn devour_final_placement_outlives_the_eaten_mark() {
    let mut world = aral();
    world
        .select_hero(0, "Grumpjaw", GameData::builtin())
        .unwrap();
    let mut buff = ActiveSimBuff {
        source: world.entities[0].id,
        target: world.entities[1].id,
        kind: SimBuffKind::Silence,
        instance: 10,
        stacks: 1,
        remaining_seconds: 0.1,
    };
    assert!(devour_contact(&world, &buff));
    buff.source = world.entities[2].id;
    assert!(!devour_contact(&world, &buff));
}

#[test]
fn devour_tracks_the_carried_hero_without_disclosing_a_hidden_position() {
    let world = aral();
    let actor = 2;
    let mut view = roster(None);
    let start = view.mirror.get(actor).unwrap().last_known_pos;
    let mut out = Vec::new();
    for (distance, seen) in [(1.4, false), (0.2, true), (0.8, true)] {
        let action = Action::Devour {
            target: actor,
            position: Position {
                x: start.x + distance,
                y: start.y,
            },
        };
        Projection(&action, None, &[]).seat(&world, &mut view, 1, Some(1), |_| seen, &mut out);
    }
    assert_eq!(out, [Message::position(1501, start.x + 0.8, start.y)]);
    assert!(carry_position(&roster(Some(actor)), actor, start).is_none());
}

#[test]
fn rise_fountain_keeps_the_visible_pulse_after_its_owner_dies() {
    let mut world = World::from_data(1, 10, GameData::builtin()).unwrap();
    world
        .use_sovereigns_rise_5v5(Some(GameData::builtin()))
        .unwrap();
    world.entities.set_hp(0, 0.);
    let events = [Event::Combat(CombatEvent::Heal {
        source: 1,
        target: 2,
        amount: 66.566284,
        hp: 1996.5122,
        kind: halcyon_sim::HealKind::Item,
    })];
    let plan = Plan::for_events(
        &world,
        &mut AbilityWireState::default(),
        &events,
        false,
        &[],
    );
    assert!(matches!(
        plan.iter().collect::<Vec<_>>().as_slice(),
        [Step::Project(_)]
    ));
    for (hidden, source) in [(&[][..], 1500), (&[1][..], u32::MAX)] {
        let sent = project_at(&plan, &world, &mut roster(None), 1, hidden);
        assert_eq!(sent.len(), 1);
        let hit = halcyon_protocol::ImpactBody::read_body(&sent[0].body).unwrap();
        assert_eq!(
            (hit.target, hit.source, hit.operand),
            (1501, source, 66.566284)
        );
    }
    assert!(project_at(&plan, &world, &mut roster(None), 1, &[2]).is_empty());
}

#[test]
fn ability_heal_delivers_when_source_hidden_or_dead() {
    let mut world = aral();
    world.select_hero(0, "Lyra", GameData::builtin()).unwrap();
    let events = [Event::HeroAbility(Ability::AbilityHeal {
        source: 1,
        target: 2,
        amount: 42.,
    })];
    for dead in [false, true] {
        if dead {
            world.entities.set_hp(0, 0.);
        }
        let plan = Plan::for_events(&world, &mut AbilityWireState::default(), &events, true, &[]);
        for (omit, hidden, source) in [
            (None, &[][..], 1500),
            (None, &[1][..], u32::MAX),
            (Some(1), &[][..], u32::MAX),
        ] {
            let sent = project_at(&plan, &world, &mut roster(omit), 1, hidden);
            assert_eq!(sent.len(), 1);
            let hit = halcyon_protocol::ImpactBody::read_body(&sent[0].body).unwrap();
            assert_eq!((hit.target, hit.source, hit.operand), (1501, source, 42.));
        }
        assert!(project_at(&plan, &world, &mut roster(None), 1, &[2]).is_empty());
        assert!(project_at(&plan, &world, &mut roster(Some(2)), 1, &[]).is_empty());
        let mut bare = Vec::new();
        for step in plan.iter() {
            if let Step::Project(p) = step {
                p.observer(&mut roster(None), false, &mut bare);
            }
        }
        assert_eq!(bare, project_at(&plan, &world, &mut roster(None), 1, &[]));
    }
}

#[test]
fn sigil_feedback_requires_one_simulation_handle_and_the_current_child_slot() {
    let mut world = aral();
    world.select_hero(0, "Lyra", GameData::builtin()).unwrap();
    world.select_hero(1, "Idris", GameData::builtin()).unwrap();
    world.entities.set_ability_ranks(1, [1, 0, 0]);
    world.entities.set_hp(0, 0.);
    let mut state = AbilityWireState::default();
    let first = sigil_child(41, 40000, 153);
    let mut known = roster(None);
    let mut scene = Vec::new();
    first.declaration(&world, &mut scene);
    known.mirror.observe_child_lifecycle(&scene);
    let mut reused = roster(None);
    reused.mirror.observe_child_lifecycle(&scene);
    scene.clear();
    sigil_child(42, 40001, 153).declaration(&world, &mut scene);
    reused.mirror.observe_child_lifecycle(&scene);
    state.active_children.push(first);
    let harm = |field| {
        Event::HeroAbility(Ability::LyraSigilHarm {
            source: 1,
            target: 2,
            field,
        })
    };
    let payment = |field| {
        Event::HeroAbility(Ability::LyraSigilDrain {
            source: 1,
            field,
            debit: halcyon_sim::SigilDebit::Units(100.),
            exhausted: false,
        })
    };
    let effect = ImpactEffect::LyraSigilPulse { field: 41 };
    let events = [
        Event::Combat(CombatEvent::ContactOpened {
            source: 1,
            target: 2,
            effect,
            revealed_to: None,
        }),
        Event::HeroAbility(Ability::IdrisContactLockout { target: 2 }),
        harm(Some(41)),
        close(2, effect),
        payment(Some(41)),
    ];
    let plan = Plan::for_events(&world, &mut state, &events, true, &[]);
    let shown = project_at(&plan, &world, &mut known, 1, &[1]);
    assert_eq!(shown.len(), 5);
    assert_eq!(
        prefix(&shown[2]).definition,
        Def::IdrisABarrierLockout.as_raw()
    );
    assert_eq!(
        prefix(&shown[3]).definition,
        Def::LyraSpiritFlameHarm.as_raw()
    );
    assert!(project_at(&plan, &world, &mut reused, 1, &[1]).is_empty());
    assert!(project_at(&plan, &world, &mut roster(None), 1, &[1]).is_empty());
    assert!(state.rise_reveals.is_empty());
    let missing = ImpactEffect::LyraSigilPulse { field: 99 };
    let unknown = [
        Event::Combat(CombatEvent::ContactOpened {
            source: 1,
            target: 2,
            effect: missing,
            revealed_to: None,
        }),
        Event::HeroAbility(Ability::IdrisContactLockout { target: 2 }),
        harm(Some(99)),
        close(2, missing),
        payment(Some(99)),
    ];
    let skipped = Plan::for_events(&world, &mut state, &unknown, true, &[]);
    assert!(project_at(&skipped, &world, &mut known, 1, &[]).is_empty());
    let mut observed = Vec::new();
    for step in skipped.iter() {
        if let Step::Project(p) = step {
            p.observer(&mut known, true, &mut observed);
        }
    }
    assert!(observed.is_empty());
    for (field, count) in [(Some(99), 0), (None, 2), (Some(41), 2)] {
        let single = [harm(field), payment(field)];
        let plan = Plan::for_events(&world, &mut state, &single, true, &[]);
        assert_eq!(project_at(&plan, &world, &mut known, 1, &[1]).len(), count);
    }
    state.active_children.push(sigil_child(42, 40001, 154));
    for (field, count) in [(None, 0), (Some(42), 0), (Some(41), 2)] {
        let pair = [harm(field), payment(field)];
        let plan = Plan::for_events(&world, &mut state, &pair, true, &[]);
        assert_eq!(project_at(&plan, &world, &mut known, 1, &[1]).len(), count);
    }
    assert!(known.release_effect(1));
    let only_meter = project_at(&plan, &world, &mut known, 1, &[1]);
    assert_eq!(only_meter.len(), 1);
    assert_eq!(
        halcyon_protocol::ResourceChange::read(&only_meter[0])
            .unwrap()
            .actor,
        40000
    );
}

fn close(target: u32, effect: ImpactEffect) -> Event {
    Event::Combat(CombatEvent::ContactClosed {
        source: 1,
        target,
        effect,
    })
}

#[test]
fn nested_contacts_keep_their_own_tail_and_ignore_mismatched_closes() {
    let world = aral();
    let mut state = AbilityWireState::default();
    let end = || close(2, ImpactEffect::VaryaSpear);
    let events = [
        open(),
        open(),
        close(4, ImpactEffect::VaryaSpear),
        close(2, ImpactEffect::VaryaSpearHop { previous: 4 }),
        end(),
        end(),
        end(),
        open(),
    ];
    let mut view = roster(None);
    let mut sent = Vec::new();
    let mut boundaries = Vec::new();
    for step in Plan::for_events(&world, &mut state, &events, true, &[]).iter() {
        match step {
            Step::Project(p) => p.observer(&mut view, true, &mut sent),
            Step::Event(i, _) => boundaries.push((i, sent.len())),
        }
    }
    assert_eq!(
        boundaries,
        [
            (0, 2),
            (1, 4),
            (2, 4),
            (3, 4),
            (4, 5),
            (5, 6),
            (6, 6),
            (7, 8)
        ]
    );
    let a = prefix(&sent[4]);
    let b = prefix(&sent[5]);
    assert_eq!(a.definition, Def::RevealToBestowersTeamTrueSight.as_raw());
    assert_eq!(b.definition, a.definition);
    // The first contact owns the earlier instance, but ends last.
    assert!(prefix(&sent[1]).instance < b.instance && b.instance < prefix(&sent[2]).instance);
    assert!(prefix(&sent[3]).instance < a.instance);
    let next = [end()];
    let next_plan = Plan::for_events(&world, &mut state, &next, true, &[]);
    assert!(matches!(
        next_plan.iter().collect::<Vec<_>>().as_slice(),
        [Step::Event(0, _)]
    ));
}

#[test]
fn stun_and_sight_need_the_pair_but_only_the_beam_needs_the_previous_victim() {
    let world = aral();
    let mut state = AbilityWireState::default();
    let events = [
        Event::HeroAbility(Ability::VaryaSpearBeam {
            source: 1,
            target: 2,
            previous: 4,
        }),
        open(),
        Event::Combat(CombatEvent::StunMarker {
            buff: ActiveSimBuff {
                source: 1,
                target: 2,
                kind: SimBuffKind::Stun,
                instance: 0x126e,
                remaining_seconds: 0.5,
                stacks: 1,
            },
        }),
        close(2, ImpactEffect::VaryaSpear),
    ];
    let plan = Plan::for_events(&world, &mut state, &events, true, &[]);
    for (missing, hidden, ready, expected, observed) in [
        (None, None, true, 5, 5),
        (Some(4), None, true, 4, 4),
        (None, Some(4), true, 4, 5),
        (Some(1), None, true, 0, 0),
        (Some(2), None, true, 0, 0),
        (None, Some(1), true, 0, 5),
        (None, Some(2), true, 0, 5),
        (None, None, false, 0, 0),
    ] {
        let mut seat = roster(missing);
        let mut observer = roster(missing);
        let mut sent = Vec::new();
        let mut seen = Vec::new();
        for step in plan.iter() {
            if let Step::Project(p) = step {
                p.seat(
                    &world,
                    &mut seat,
                    0,
                    ready.then_some(1),
                    |id| Some(id) != hidden,
                    &mut sent,
                );
                p.observer(&mut observer, ready, &mut seen);
            }
        }
        for (messages, length) in [(&sent, expected), (&seen, observed)] {
            assert_eq!(messages.len(), length, "{missing:?} {hidden:?} {ready}");
            if length != 0 {
                let defs = messages
                    .iter()
                    .map(|m| prefix(m).definition)
                    .collect::<Vec<_>>();
                let full = [
                    Def::VaryaSpearBeam,
                    Def::RevealToBestowersTeam,
                    Def::RevealToBestowersTeam,
                    Def::Stunned,
                    Def::RevealToBestowersTeamTrueSight,
                ]
                .map(Def::as_raw);
                assert_eq!(defs, &full[full.len() - length..]);
            }
        }
    }
}

#[test]
fn storm_mark_requires_both_declarations_and_a_seen_victim_even_without_health_loss() {
    use halcyon_data::CombatChildTemplate as Child;
    let mut world = aral();
    let mut state = AbilityWireState::default();
    let strike = |template| {
        Event::HeroAbility(Ability::VaryaStrikeHit {
            source: 1,
            target: 2,
            template,
        })
    };
    let events = [strike(Child::LyraBulwark), strike(Child::VaryaStrikeA)];
    let plan = Plan::for_events(&world, &mut state, &events, true, &[]);
    for (missing, hidden, ready, expected, observed) in [
        (None, None, true, 1, 1),
        (None, Some(1), true, 1, 1),
        (None, Some(2), true, 0, 1),
        (Some(1), None, true, 0, 0),
        (Some(2), None, true, 0, 0),
        (None, None, false, 0, 0),
    ] {
        let mut seat = roster(missing);
        let mut observer = roster(missing);
        let mut sent = Vec::new();
        let mut seen = Vec::new();
        for step in plan.iter() {
            if let Step::Project(p) = step {
                p.seat(
                    &world,
                    &mut seat,
                    1,
                    ready.then_some(1),
                    |id| Some(id) != hidden,
                    &mut sent,
                );
                p.observer(&mut observer, ready, &mut seen);
            }
        }
        assert_eq!(
            (sent.len(), seen.len()),
            (expected, observed),
            "{missing:?} {hidden:?} {ready}"
        );
        for message in sent.iter().chain(&seen) {
            let b = prefix(message);
            assert_eq!(
                (b.source, b.target, b.definition),
                (1500, 1501, Def::VaryaStrikeHitA.as_raw())
            );
        }
    }
    // The retained slot alone does not authorize a hidden living target.
    world.entities.set_position(1, Position { x: 52., y: 3. });
    assert!(!world.visible_index(0, 1));
    let mut view = roster(None);
    let mut stale = Vec::new();
    for step in Plan::for_events(&world, &mut state, &events, true, &[]).iter() {
        if let Step::Project(p) = step {
            p.seat(&world, &mut view, 0, Some(1), |_| true, &mut stale);
        }
    }
    assert!(stale.is_empty());
}

#[test]
fn two_flights_end_in_contact_order_only_on_the_connection_that_saw_each_launch() {
    use halcyon_protocol::{Opcode, ProjectileAction};
    use halcyon_sim::{AbilitySlot, ProjectileDefinition, ProjectileEnd, ProjectileId};
    let world = aral();
    let mut state = AbilityWireState::default();
    let first = ProjectileId::Hero(41);
    let second = ProjectileId::Hero(42);
    let point = Position { x: 1., y: 3. };
    let launch = |projectile| {
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile,
            source: 1,
            slot: Some(AbilitySlot::A),
            kind: ProjectileLaunchKind::Point {
                destination: point,
                radius: 0.5,
            },
            origin_actor: None,
            def_override: Some(ProjectileDefinition::VaryaSpear),
        })
    };
    let start = [launch(first), launch(second)];
    let flash = |projectile| {
        Event::HeroAbility(Ability::VaryaSpearHit {
            source: 1,
            target: 2,
            projectile: Some(projectile),
        })
    };
    let end = |projectile| {
        Event::Combat(CombatEvent::ProjectileEnded {
            source: 1,
            target: Some(2),
            projectile,
            position: Some(point),
            reason: ProjectileEnd::Arrived,
        })
    };
    let stop = [
        flash(second),
        end(second),
        flash(first),
        end(first),
        end(first),
    ];
    let launches = Plan::for_events(&world, &mut state, &start, true, &[]);
    let finishes = Plan::for_events(&world, &mut state, &stop, true, &[]);
    let mut seat = roster(None);
    let mut observer = roster(None);
    let mut late = roster(None);
    let mut rejoined = roster(None);
    let mut hidden = roster(None);
    let project = |plan: &Plan<'_>, view: &mut View, generation, visible| {
        let mut sent = Vec::new();
        for step in plan.iter() {
            if let Step::Project(p) = step {
                if let Some(connection) = generation {
                    p.seat(
                        &world,
                        view,
                        1,
                        Some(connection),
                        |id| visible || id != 1,
                        &mut sent,
                    );
                } else {
                    p.observer(view, true, &mut sent);
                }
            }
        }
        sent
    };
    let emitted = project(&launches, &mut seat, Some(1), true);
    assert_eq!(project(&launches, &mut observer, None, true), emitted);
    assert_eq!(project(&launches, &mut rejoined, Some(1), true), emitted);
    assert!(project(&launches, &mut hidden, Some(1), false).is_empty());
    let ids = emitted
        .iter()
        .map(|m| {
            let Ok(Fields::Projectile(ProjectileAction::FirePoint(f))) = m.fields() else {
                panic!("missing fire")
            };
            f.projectile
        })
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    let closed = project(&finishes, &mut seat, Some(1), true);
    assert_eq!(closed.len(), 4);
    assert_eq!(project(&finishes, &mut observer, None, true), closed);
    for (chunk, &id) in closed.as_chunks::<2>().0.iter().zip(ids.iter().rev()) {
        assert_eq!(prefix(&chunk[0]).definition, Def::VaryaSpearImpact.as_raw());
        assert!(
            matches!(chunk[1].fields(),Ok(Fields::Projectile(ProjectileAction::Detonate{projectile,..})) if projectile==id)
        );
    }
    for records in [
        project(&finishes, &mut late, None, true),
        project(&finishes, &mut rejoined, Some(2), true),
        project(&finishes, &mut hidden, Some(1), true),
    ] {
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|m| m.is(Opcode::ApplyBuffCompact)));
    }
    assert!(
        seat.point_flights.is_empty()
            && observer.point_flights.is_empty()
            && rejoined.point_flights.is_empty()
    );
}

#[test]
fn only_a_launched_hero_shot_can_reorder_income_or_consume_its_stop() {
    use halcyon_sim::{
        AbilitySlot, ProgressionEvent, ProjectileDefinition, ProjectileEnd, ProjectileId,
    };
    let mut world = aral();
    world.select_hero(1, "Caine", GameData::builtin()).unwrap();
    let id = ProjectileId::Hero(37);
    let point = Position { x: 1., y: 3. };
    let launch = |projectile, source, slot, def_override, kind| {
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile,
            source,
            slot: Some(slot),
            kind,
            origin_actor: None,
            def_override: Some(def_override),
        })
    };
    let spear = ProjectileDefinition::VaryaSpear;
    let aim = ProjectileLaunchKind::Point {
        destination: point,
        radius: 0.5,
    };
    let start = launch(id, 1, AbilitySlot::A, spear, aim);
    let end = |source, projectile, reason| {
        Event::Combat(CombatEvent::ProjectileEnded {
            source,
            projectile,
            target: Some(2),
            position: Some(point),
            reason,
        })
    };
    let flash = |source, projectile| {
        Event::HeroAbility(Ability::VaryaSpearHit {
            source,
            target: 2,
            projectile: Some(projectile),
        })
    };
    let payment = Event::Progression(ProgressionEvent::PassiveIncomePulse {
        id: 1,
        gold: 1.5,
        xp: 0.18,
    });
    let order = |state: &mut AbilityWireState, events: &[Event]| {
        let plan = Plan::for_events(&world, state, events, true, &[]);
        plan.iter()
            .filter_map(|step| match step {
                Step::Event(i, _) => Some(i),
                Step::Project(_) => None,
            })
            .collect::<Vec<_>>()
    };
    let hit = end(1, id, ProjectileEnd::Arrived);
    let npc = ProjectileId::Npc(37);
    let mut state = AbilityWireState::default();
    let invalid = [
        launch(npc, 1, AbilitySlot::A, spear, aim),
        launch(id, 2, AbilitySlot::A, spear, aim),
        launch(id, 1, AbilitySlot::B, spear, aim),
        launch(
            id,
            1,
            AbilitySlot::A,
            ProjectileDefinition::BaptisteBadMojo,
            aim,
        ),
        launch(
            id,
            1,
            AbilitySlot::A,
            spear,
            ProjectileLaunchKind::Tracked { target: 2 },
        ),
    ];
    let ignored = Plan::for_events(&world, &mut state, &invalid, true, &[]);
    assert!(
        !ignored
            .iter()
            .any(|step| matches!(step,Step::Project(p) if p.launches()))
    );
    assert_eq!(
        order(&mut state, &[flash(1, id), hit.clone(), payment.clone()]),
        [0, 1, 2]
    );
    // A pre-launch flash from the same actor cannot bind to a later shot.
    let out_of_order = [flash(1, id), start.clone(), hit.clone(), payment.clone()];
    assert_eq!(order(&mut state, &out_of_order), [0, 1, 2, 3]);
    let mut seat = roster(None);
    let starts = [start.clone()];
    let launches = Plan::for_events(&world, &mut state, &starts, true, &[]);
    assert_eq!(project_at(&launches, &world, &mut seat, 0, &[]).len(), 1);
    let wrong = [
        flash(2, id),
        end(2, id, ProjectileEnd::Arrived),
        flash(1, npc),
        end(1, npc, ProjectileEnd::Arrived),
        payment.clone(),
    ];
    let plan = Plan::for_events(&world, &mut state, &wrong, true, &[]);
    assert!(
        plan.iter()
            .filter_map(|step| if let Step::Event(i, _) = step {
                Some(i)
            } else {
                None
            })
            .eq(0..5)
    );
    assert!(
        project_at(&plan, &world, &mut seat, 0, &[])
            .iter()
            .all(|m| !m.is(halcyon_protocol::Opcode::DetonateProjectile))
    );
    // A fully absorbed hit has a flash but no Damage event. The wrong
    // actor's end between the two must leave the real opening intact.
    let actual = [
        flash(1, id),
        end(2, id, ProjectileEnd::Arrived),
        hit.clone(),
        payment.clone(),
    ];
    let plan = Plan::for_events(&world, &mut state, &actual, true, &[]);
    assert!(matches!(plan.iter().next(), Some(Step::Event(3, _))));
    assert_eq!(
        project_at(&plan, &world, &mut seat, 0, &[])
            .iter()
            .filter(|m| m.is(halcyon_protocol::Opcode::DetonateProjectile))
            .count(),
        1
    );
    assert!(seat.point_flights.is_empty());
    assert_eq!(
        order(&mut state, &[flash(1, id), hit.clone(), payment.clone()]),
        [0, 1, 2]
    );
    let cancelled = [
        start,
        flash(1, id),
        end(1, id, ProjectileEnd::SourceLost),
        hit,
        payment,
    ];
    assert_eq!(order(&mut state, &cancelled), [0, 1, 2, 3, 4]);
    assert!(state.active_projectiles.is_empty());
}
