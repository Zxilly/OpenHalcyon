use super::*;
use crate::replication::SeatTickFrame;
use halcyon_protocol::{BuffApplication, BuffExtras};

fn damage(source: u32, target: u32, effect: ImpactEffect) -> Event {
    CombatEvent::Damage {
        source,
        target,
        amount: 78.,
        hp: 100.,
        projectile: None,
        effect,
        presentation: None,
    }
    .into()
}

fn buff(message: &Message) -> BuffApplication<'_> {
    let Ok(Fields::BuffApplication(b)) = message.fields() else {
        panic!("expected reveal")
    };
    b
}

use crate::replication::impact::Delivered;

fn attack(source: u32, target: u32, offset: usize) -> Delivered {
    Delivered {
        source,
        target,
        offset,
        first: offset,
        sight: offset,
        effect: ImpactEffect::Standard,
        component: halcyon_sim::DamageOrigin::BasicAttack,
    }
}

fn spell(source: u32, target: u32, effect: ImpactEffect, offset: usize) -> Delivered {
    Delivered {
        source,
        target,
        offset,
        first: offset,
        sight: offset,
        effect,
        component: halcyon_sim::DamageOrigin::Ability,
    }
}

fn project(
    room: &mut Room,
    state: &mut AbilityWireState,
    events: &[Event],
    impacts: &[Message],
    delivered: &[Delivered],
) -> Vec<SeatTickFrame> {
    assert!(room.world.is_5v5_enabled());
    let mut frames = vec![SeatTickFrame::default(); room.seats.len()];
    for frame in &mut frames {
        frame.phase4_impacts_health.extend_from_slice(impacts);
        frame.delivered.extend_from_slice(delivered);
    }
    let ability = collect_tick_frames_for_seats(
        &room.world,
        state,
        &room.seats,
        &room.scene_views,
        events,
        &frames,
    );
    room.route_ability_tick_frames(ability, &mut frames);
    frames
}

#[tokio::test]
async fn rise_spear_reveals_both_heroes_before_damage_then_only_the_victim() {
    let (shared, _rx0, _rx1, _rx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    assert!(room.scene_views[1].release_effect(6));
    // Solo 40.166s, 966, two compact reciprocal 62s, 041E, then 63.
    let hit: Event = HeroAbilityEvent::VaryaSpearHit {
        source: 1,
        target: 6,
        projectile: None,
    }
    .into();
    let impact = Message::health_impact(1505, 1500, -138.8, 10, 1, 0);
    let frames = project(
        &mut room,
        &mut state,
        std::slice::from_ref(&hit),
        std::slice::from_ref(&impact),
        &[spell(1, 6, ImpactEffect::VaryaSpear, 0)],
    );
    for seat in [0, 5] {
        let messages = &frames[seat].phase4_impacts_health;
        assert_eq!(messages.len(), 5);
        assert_eq!(buff(&messages[0]).prefix.definition, 966);
        assert_eq!(messages[3].body, impact.body);
        for (index, src, tgt, definition, duration) in [
            (1, 1505, 1500, 62, 0x3e00),
            (2, 1500, 1505, 62, 0x3e00),
            (4, 1500, 1505, 63, 0x3c00),
        ] {
            let message = &messages[index];
            assert!(message.is(Opcode::ApplyBuffCompact));
            assert_eq!(message.body.len(), 22);
            let prefix = buff(message).prefix;
            assert_eq!(
                (
                    prefix.source,
                    prefix.target,
                    prefix.definition,
                    prefix.duration_bits
                ),
                (src, tgt, definition, duration)
            );
        }
    }
    assert_eq!(frames[1].phase4_impacts_health.len(), 1);
    assert!(
        state
            .reconnect_frames(&room.world, &room.scene_views[1], 0)
            .is_empty()
    );
    room.world.tick += TICK_HZ / 2;
    let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert_eq!(snapshot.len(), 3);
    assert_eq!(snapshot[2].body.len(), 34);
    let sight = buff(&snapshot[2]);
    assert_eq!(
        sight.prefix.instance,
        buff(&frames[0].phase4_impacts_health[4]).prefix.instance
    );
    assert_eq!(sight.prefix.duration(), 0.5);
    assert_eq!(
        sight.extras,
        Some(BuffExtras {
            stacks: 1,
            words: [0; 4]
        })
    );
    room.world
        .entities
        .set_position(5, Position { x: 500., y: 500. });
    assert!(!room.world.visible_index(0, 5));
    assert!(
        state
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .is_empty()
    );
    let frames = project(
        &mut room,
        &mut state,
        &[hit],
        &[impact],
        &[spell(1, 6, ImpactEffect::VaryaSpear, 0)],
    );
    assert_eq!(frames[0].phase4_impacts_health.len(), 1);
}

#[tokio::test]
async fn rise_lethal_beam_requires_actual_previous_sight_and_a_delivered_impact() {
    for (visible, held, delivered) in [
        (true, false, true),
        (true, true, true),
        (false, false, true),
        (true, false, false),
    ] {
        let (shared, _rx0, _rx1, _rx5) =
            setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let mut state = AbilityWireState::default();
        room.world.tick = 900;
        room.world.entities.set_hp(5, 0.);
        if !visible {
            room.visible[0].remove(&6);
        }
        if held {
            room.visibility_hold_until[0].insert(6, 920);
        }
        let events = [
            HeroAbilityEvent::VaryaBasicHit {
                source: 1,
                target: 6,
            }
            .into(),
            damage(1, 6, ImpactEffect::Standard),
            Event::Lifecycle(LifecycleEvent::Death { id: 6, killer: 1 }),
        ];
        let mut frames = room.build_replication_frames(
            &events,
            &halcyon_sim::ActorDeltaBatch::default(),
            &[vec![], vec![]],
            &[],
            &[],
        );
        if !delivered {
            for frame in &mut frames {
                frame
                    .phase4_impacts_health
                    .retain(|m| !m.is(Opcode::HealthImpact));
            }
        }
        let ability = collect_tick_frames_for_seats(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &events,
            &frames,
        );
        room.route_ability_tick_frames(ability, &mut frames);
        let messages = &frames[0].phase4_impacts_health;
        let sight = messages.iter().position(
            |m| matches!(m.fields(),Ok(Fields::BuffApplication(b)) if b.prefix.definition==63),
        );
        assert_eq!(sight.is_some(), visible && !held && delivered);
        if let Some(i) = sight {
            // Solo 45.403 s. The beam finishes before the death notification.
            assert_eq!(buff(&messages[i - 2]).prefix.definition, 961);
            assert!(messages[i - 1].is(Opcode::HealthImpact));
            assert_eq!(buff(&messages[i + 1]).prefix.definition, 962);
            assert!(messages[i + 2..].iter().any(|m| m.is(Opcode::ActorDeath)));
        }
        assert!(state.rise_reveals.is_empty());
    }
}

#[tokio::test]
async fn rise_sight_never_declares_a_stealthed_target_even_for_the_targets_team() {
    let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(
        EntityTemplate::Kestrel.as_raw(),
        244,
        EntityTemplate::Varya.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    for i in 0..10 {
        room.world.entities[i].bot = false;
    }
    room.world
        .entities
        .set_position(0, Position { x: -40., y: 30. });
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
    for _ in 0..50 {
        room.world.step();
        if room.world.is_stealthed(0) {
            break;
        }
    }
    assert!(room.world.is_stealthed(0));
    room.world
        .entities
        .set_position(5, Position { x: -39., y: 30. });
    assert!(room.world.visible_index(0, 5));
    let mut state = AbilityWireState::default();
    let hit = HeroAbilityEvent::VaryaSpearHit {
        source: 6,
        target: 1,
        projectile: None,
    }
    .into();
    let frames = project(
        &mut room,
        &mut state,
        &[hit],
        &[Message::health_impact(1500, 1505, -78., 10, 1, 0)],
        &[spell(6, 1, ImpactEffect::VaryaSpear, 0)],
    );
    for seat in [0, 5] {
        assert_eq!(frames[seat].phase4_impacts_health.len(), 1);
    }
    assert!(state.rise_reveals.is_empty());
}

#[tokio::test]
async fn rise_chain_hops_interleave_true_sight_and_accept_a_primary_with_no_hp_change() {
    let (shared, _rx0, _rx1, _rx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities[1].team = 1;
    let mut state = AbilityWireState::default();
    let mark = |target, kind| {
        CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target,
                source: 1,
                instance: 730 + target,
                kind,
                remaining_seconds: 0.4,
                stacks: 1,
            },
        }
        .into()
    };
    let primary: Event = mark(6, SimBuffKind::VaryaChainBeamPrimary);
    let secondary = mark(2, SimBuffKind::VaryaChainBeamSecondary);
    let frames = project(
        &mut room,
        &mut state,
        &[primary.clone(), secondary],
        &[
            Message::health_impact(1505, 1500, -78., 1, 1, 0),
            Message::health_impact(1505, 1500, -1., 5, 0, 0),
            Message::health_impact(1501, 1500, -78., 0, 1, 0),
        ],
        &[
            spell(1, 6, ImpactEffect::VaryaChainPrimary, 0),
            spell(1, 6, ImpactEffect::Standard, 1),
            spell(1, 2, ImpactEffect::VaryaChainSecondary, 2),
        ],
    );
    let messages = &frames[0].phase4_impacts_health;
    assert_eq!(messages.len(), 7);
    assert!(messages[2].is(Opcode::HealthImpact));
    for (hop, reveal, expected, target) in [(0, 3, 963, 1505), (4, 6, 964, 1501)] {
        assert_eq!(buff(&messages[hop]).prefix.definition, expected);
        assert!(messages[hop + 1].is(Opcode::HealthImpact));
        let sight = buff(&messages[reveal]).prefix;
        assert_eq!((sight.definition, sight.target), (63, target));
    }
    // c65272bb groups the regular beam and the primary chain on 11672
    // at 107.874s. Even when projected together each owns a separate 63.
    room.world.tick += TICK_HZ;
    let basic = HeroAbilityEvent::VaryaBasicHit {
        source: 1,
        target: 6,
    }
    .into();
    let hits = [
        Message::health_impact(1505, 1500, -122.25, 5, 1, 0),
        Message::health_impact(1505, 1500, -90., 1, 1, 0),
        Message::health_impact(1505, 1500, -1., 5, 0, 0),
    ];
    let frames = project(
        &mut room,
        &mut state,
        &[basic, primary.clone()],
        &hits,
        &[
            attack(1, 6, 0),
            spell(1, 6, ImpactEffect::VaryaChainPrimary, 1),
            spell(1, 6, ImpactEffect::Standard, 2),
        ],
    );
    let messages = &frames[0].phase4_impacts_health;
    assert_eq!(buff(&messages[0]).prefix.definition, 961);
    assert_eq!(messages[1].body, hits[0].body);
    assert_eq!(buff(&messages[2]).prefix.definition, 63);
    let tail = &messages[messages.len() - 4..];
    assert_eq!(buff(&tail[0]).prefix.definition, 963);
    assert_eq!(tail[1].body, hits[1].body);
    assert_eq!(tail[2].body, hits[2].body);
    assert_eq!(buff(&tail[3]).prefix.definition, 63);
    room.world.tick += TICK_HZ;
    let frames = project(&mut room, &mut state, &[primary], &[], &[]);
    let launch = &frames[0].phase3_cast_launch;
    assert_eq!(
        launch
            .iter()
            .map(|m| buff(m).prefix.definition)
            .collect::<Vec<_>>(),
        [963, 63]
    );
    assert!(frames[0].phase4_impacts_health.is_empty());
}

#[tokio::test]
async fn rise_varya_repeated_primary_contacts_keep_distinct_reveals_and_companions() {
    let (shared, _a, _b, _c) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    // Deliberately repeat the same source, victim and presentation in one
    // frame. Each primary owns just its own optional weapon companion.
    let primary = |instance| {
        CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: 6,
                source: 1,
                instance,
                kind: SimBuffKind::VaryaChainBeamPrimary,
                remaining_seconds: 0.4,
                stacks: 1,
            },
        }
        .into()
    };
    let events = [primary(910), primary(911)];
    let impacts = [
        Message::health_impact(1505, 1500, -78., 1, 1, 0),
        Message::health_impact(1505, 1500, -1., 5, 0, 0),
        Message::health_impact(1505, 1500, -26., 1, 1, 0),
    ];
    let frames = project(
        &mut room,
        &mut state,
        &events,
        &impacts,
        &[
            spell(1, 6, ImpactEffect::VaryaChainPrimary, 0),
            spell(1, 6, ImpactEffect::Standard, 1),
            spell(1, 6, ImpactEffect::VaryaChainPrimary, 2),
        ],
    );
    for seat in [0, 5] {
        let stream = &frames[seat].phase4_impacts_health;
        assert_eq!(stream.len(), 7);
        assert_eq!(stream[1..=2], impacts[..2]);
        assert_eq!(stream[5], impacts[2]);
        assert_eq!(
            [0, 3, 4, 6].map(|i| buff(&stream[i]).prefix.definition),
            [963, 63, 963, 63]
        );
        assert_ne!(
            buff(&stream[0]).prefix.instance,
            buff(&stream[4]).prefix.instance
        );
        assert_ne!(
            buff(&stream[3]).prefix.instance,
            buff(&stream[6]).prefix.instance
        );
    }
}

#[tokio::test]
async fn rise_varya_live_attack_projects_a_refresh_before_the_shared_cooldown() {
    use halcyon_sim::Command;
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let world = &mut room.world;
    world.entities.set_level(0, 1);
    world
        .select_hero(0, "Varya", halcyon_data::GameData::builtin())
        .unwrap();
    world.set_external_bot_driver(true);
    world.tick = 60 * TICK_HZ;
    world.command(1, Command::Attack(6)).unwrap();
    let mut state = AbilityWireState::default();
    let mut observed = Vec::new();
    let mut first = None;
    let mut next = None;
    for _ in 0..40 {
        let (events, frame) = mage_tick(&mut room, &mut state);
        let tick = room.world.tick;
        if events.iter().any(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: 6,
                    ..
                })
            )
        }) {
            if first.is_some() {
                next = Some(tick);
                break;
            }
            first = Some(tick);
        }
        for message in frame.project_observer_launches(&room.scene_views[0]) {
            match message.fields() {
                Ok(Fields::BuffApplication(b)) if b.prefix.source == 1500 => {
                    observed.push((tick, Some(b.prefix.definition)));
                }
                _ if message.is(Opcode::ModifyCooldown) => {
                    let cd = ModifyCooldownBody::read_body(&message.body).unwrap();
                    assert_eq!(
                        (cd.owner, cd.key, cd.value, cd.cooldown_mode()),
                        (1500, 0xd60c_580b, 1.1, Some(CooldownMode::Set))
                    );
                    assert_eq!(room.world.basic_attack_recovery_ticks(1), Some(22));
                    observed.push((tick, None));
                }
                _ => {}
            }
        }
    }
    let play = first.unwrap();
    assert_eq!(
        observed,
        [
            (play + 1, Some(961)),
            (play + 1, Some(962)),
            (play + 7, Some(962)),
            (play + 11, Some(55)),
            (play + 11, None),
            (play + 11, Some(963)),
        ]
    );
    assert_eq!(next, Some(play + 33));
}

#[tokio::test]
async fn rise_varya_hop_uses_the_fallen_actor_only_for_views_that_still_know_it() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    room.world.entities.retain(|actor| actor.id != 6);
    let mut deliveries = vec![SeatTickFrame::default(); room.seats.len()];
    let impact = Message::health_impact(1505, 1500, -116.25, 5, 1, 0);
    deliveries[0].visible_deaths.push(6);
    deliveries[0].phase4_impacts_health.push(impact.clone());
    deliveries[0].delivered.push(attack(1, 6, 0));
    deliveries[1].visible_deaths.push(6); // Missing the hit.
    deliveries[5].delivered.push(attack(1, 6, 0));
    deliveries[5].phase4_impacts_health.push(impact); // Missing the death.
    let first = collect_tick_frames_for_seats(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[HeroAbilityEvent::VaryaBasicHit {
            source: 1,
            target: 6,
        }
        .into()],
        &deliveries,
    );
    room.route_ability_tick_frames(first, &mut deliveries);
    let messages = &deliveries[0].phase4_impacts_health;
    assert_eq!(messages.len(), 4);
    assert_eq!(buff(&messages[0]).prefix.definition, 961);
    assert!(messages[1].is(Opcode::HealthImpact));
    assert_eq!(buff(&messages[2]).prefix.definition, 63);
    assert_eq!(buff(&messages[3]).prefix.definition, 962);
    assert!(deliveries[1].phase4_impacts_health.is_empty());
    assert_eq!(deliveries[5].phase4_impacts_health.len(), 1);
    room.scene_views[0]
        .mirror
        .observe_sent(&Message::actor_death(1505, 1500), 1);
    room.world.tick += 10;
    assert!(room.scene_views[1].release_effect(6));
    // Origin 8410 in c65272bb is already dead when 963 and the first
    // 964 arrive at 58.49 s. There is no new damage to that actor.
    let events = [
        HeroAbilityEvent::VaryaFallenPrimary {
            source: 1,
            target: 6,
        }
        .into(),
        CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: 2,
                source: 1,
                instance: 732,
                kind: SimBuffKind::VaryaChainBeamSecondary,
                remaining_seconds: 0.4,
                stacks: 1,
            },
        }
        .into(),
    ];
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &events,
    );
    let launch = frames.project_observer_launches(&room.scene_views[0]);
    assert_eq!(launch.len(), 2);
    assert_eq!(buff(&launch[0]).prefix.definition, 963);
    let secondary = buff(&launch[1]);
    assert_eq!(secondary.prefix.definition, 964);
    assert_eq!(secondary.extras.unwrap().words, [0, 0, 1505, 0]);
    let received = |seat| {
        frames
            .cast_and_launch
            .iter()
            .filter(|(delivery, _)| *delivery == TargetedDelivery::PrivateSeat(seat))
            .flat_map(|(_, batch)| batch)
            .map(|message| buff(message).prefix.definition)
            .collect::<Vec<_>>()
    };
    assert_eq!(received(0), [963, 63, 964]);
    assert!(received(1).is_empty()); // Slot already released.
    assert!(received(5).is_empty()); // Slot known but no witnessed death.
    assert!(
        frames
            .project_observer_launches(&room.scene_views[1])
            .is_empty()
    );
    let mut deliveries = vec![SeatTickFrame::default(); room.seats.len()];
    room.route_ability_tick_frames(frames, &mut deliveries);
    let launch = &deliveries[0].phase3_cast_launch;
    assert_eq!(buff(&launch[0]).prefix.definition, 963);
    assert_eq!(buff(&launch[1]).prefix.definition, 63);
    assert_eq!(buff(&launch[2]).prefix.definition, 964);
    assert!(deliveries[0].phase4_impacts_health.is_empty());
    assert!(deliveries[5].phase3_cast_launch.is_empty());
    assert!(state.rise_reveals.is_empty());
}

fn project_damage(
    room: &mut Room,
    state: &mut AbilityWireState,
    events: &[Event],
) -> Vec<SeatTickFrame> {
    let plan = contacts::Plan::for_events(&room.world, state, events, false, &room.seats);
    let mut frames = vec![SeatTickFrame::default(); room.seats.len()];
    for step in plan.iter() {
        for (seat, frame) in frames.iter_mut().enumerate() {
            let out = &mut frame.phase4_impacts_health;
            match step {
                contacts::Step::Project(action) => action.seat(
                    &room.world,
                    &mut room.scene_views[seat],
                    seat,
                    Some(1),
                    |_| true,
                    out,
                ),
                contacts::Step::Event(_, hit @ Event::Combat(CombatEvent::Damage { .. })) => {
                    messages::append_combat(out, &room.world, hit, |_| true)
                }
                _ => {}
            }
        }
    }
    let ability = collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events);
    room.route_ability_tick_frames(ability, &mut frames);
    frames
}

#[tokio::test]
async fn rise_mortar_sight_stays_with_each_spell_between_identical_attacks() {
    let (shared, _a, _b, _c) =
        setup_5v5_room_with_two_peers(EntityTemplate::Baron.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let basic = damage(1, 6, ImpactEffect::Standard);
    let spell = damage(1, 6, ImpactEffect::BaronMortar);
    let events = [basic.clone(), spell.clone(), basic, spell];
    let frames = project_damage(&mut room, &mut AbilityWireState::default(), &events);
    for seat in [0, 5] {
        let out = &frames[seat].phase4_impacts_health;
        assert_eq!(out.len(), 8);
        for group in out.as_chunks::<4>().0 {
            let word = |m: &Message| {
                halcyon_protocol::ImpactBody::read_body(&m.body)
                    .unwrap()
                    .word
            };
            assert_eq!(word(&group[0]), 5);
            assert_eq!(buff(&group[1]).prefix.target, 1500);
            assert_eq!(buff(&group[2]).prefix.target, 1505);
            assert_eq!(word(&group[3]), 74);
        }
        assert_ne!(buff(&out[1]).prefix.instance, buff(&out[5]).prefix.instance);
    }
}

#[tokio::test]
async fn rise_camp_both_attack_directions_refresh_only_the_neutral() {
    let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(245, 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities[5].kind = Kind::Neutral;
    room.world.entities[5].type_id = EntityTemplate::BigBear.as_raw();
    let mut state = AbilityWireState::default();
    let mut ids = vec![];
    for (source, target) in [(1, 6), (6, 1)] {
        let frames = project_damage(
            &mut room,
            &mut state,
            &[damage(source, target, ImpactEffect::Standard)],
        );
        let messages = &frames[0].phase4_impacts_health;
        assert_eq!(messages.len(), 2);
        let prefix = buff(&messages[0]).prefix;
        assert_eq!(
            (
                prefix.source,
                prefix.target,
                prefix.definition,
                prefix.duration_bits
            ),
            (1500, 1505, 62, 0x4066)
        );
        ids.push(prefix.instance);
        room.world.tick += TICK_HZ;
    }
    assert_ne!(ids[0], ids[1]);
    let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert_eq!(snapshot.len(), 1);
    let prefix = buff(&snapshot[0]).prefix;
    assert_eq!(prefix.instance, ids[0]);
    assert!((prefix.duration() - 1.2).abs() < 0.001);
    room.world.tick += seconds_to_ticks(1.2);
    assert!(
        state
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .is_empty()
    );
}

#[tokio::test]
async fn rise_dance_and_mortar_emit_the_recorded_area_impact_class_on_release() {
    for (hero, class) in [(EntityTemplate::Inara, 0), (EntityTemplate::Baron, 1)] {
        let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let aim = if hero == EntityTemplate::Baron {
            CastTarget::Point(room.world.entities.position(5))
        } else {
            // Give Dance of Leaves a nonzero bonus-weapon component.
            let home = room.world.entities.position(2);
            let pos = room.world.entities.position(0);
            room.world.entities.set_position(0, home);
            room.world.entities.set_gold(0, 1000);
            room.world
                .purchase(1, halcyon_sim::BasicItem::WeaponBlade)
                .unwrap();
            room.world.entities.set_position(0, pos);
            CastTarget::SelfCast
        };
        mage_cast(&mut room, AbilitySlot::A, aim);
        let is_hit = |event: &Event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 6,
                    ..
                })
            )
        };
        let events = (0..40)
            .map(|_| room.world.step())
            .find(|tick| tick.iter().any(is_hit))
            .expect("A hits the stationary hero");
        let mut impacts = Vec::new();
        for hit in events.iter().filter(|e| is_hit(e)) {
            messages::append_combat_damage_for_visible_target(
                &mut impacts,
                &room.world,
                hit,
                |_| true,
                |_| true,
            );
        }
        let body = halcyon_protocol::ImpactBody::read_body(&impacts[0].body).unwrap();
        assert_eq!((body.word, body.byte), (74, class));
        if hero == EntityTemplate::Inara {
            assert_eq!(impacts.len(), 2);
            let second = halcyon_protocol::ImpactBody::read_body(&impacts[1].body).unwrap();
            assert_eq!((second.word, second.byte), (66, 1));
        } else {
            assert_eq!(impacts.len(), 1);
        }
        let frames = project_damage(&mut room, &mut AbilityWireState::default(), &events);
        let messages = &frames[0].phase4_impacts_health;
        assert_eq!(messages.len(), 2 + impacts.len());
        assert_eq!(buff(&messages[0]).prefix.target, 1500);
        assert_eq!(buff(&messages[1]).prefix.target, 1505);
        if hero == EntityTemplate::Inara {
            let is_slow = |message: &Message| {
                matches!(message.fields(), Ok(Fields::BuffApplication(b))
                    if (b.prefix.source, b.prefix.target, b.prefix.definition) == (1500, 1505, 1161))
            };
            assert!(!frames[0].phase3_cast_launch.iter().any(is_slow));
            assert_eq!(
                frames[0]
                    .phase5_cleanup_clock
                    .iter()
                    .filter(|m| is_slow(m))
                    .count(),
                1
            );
        }
    }
}

#[tokio::test]
async fn rise_dance_impact_pair_matches_the_two_native_041e_bodies() {
    use halcyon_sim::{DamageOrigin, DamagePresentation, DamageSchool};

    let (shared, _rx0, _rx1, _rx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Inara.as_raw(), 244, 243);
    let room = shared.lock().unwrap();
    // c65272bb at 35.020s. Native Inara 1515 -> Idris 1522, after mitigation.
    let mut impacts = Vec::new();
    for (school, amount) in [
        (DamageSchool::Weapon, f32::from_bits(0x40e66667)),
        (DamageSchool::Crystal, 100.),
    ] {
        let event = CombatEvent::Damage {
            source: 16,
            target: 23,
            amount,
            hp: 500.,
            projectile: None,
            effect: ImpactEffect::InaraDanceOfLeaves,
            presentation: Some(DamagePresentation {
                origin: DamageOrigin::Ability,
                school,
                source_kind: Some(Kind::Hero),
                critical: false,
                basic_projectile_release_tick: None,
                unclamped_hp_damage: amount,
                absorbed: 0.,
                shield_before: Default::default(),
                shield_after: Default::default(),
            }),
        };
        messages::append_combat_damage_for_visible_target(
            &mut impacts,
            &room.world,
            &event.into(),
            |_| true,
            |_| true,
        );
    }
    assert_eq!(impacts.len(), 2);
    assert!(impacts.iter().all(|m| m.is(Opcode::HealthImpact)));
    assert_eq!(
        impacts[0].body,
        [
            0, 0, 5, 242, 0, 0, 5, 235, 192, 230, 102, 103, 0, 74, 0, 0, 0, 0, 0, 0, 0, 0
        ]
    );
    assert_eq!(
        impacts[1].body,
        [
            0, 0, 5, 242, 0, 0, 5, 235, 194, 200, 0, 0, 0, 66, 1, 0, 0, 0, 0, 0, 0, 0
        ]
    );
}

#[tokio::test]
async fn rise_only_observed_area_impacts_reveal_heroes_and_towers() {
    for (hero, effect) in [
        (EntityTemplate::Inara, ImpactEffect::InaraDanceOfLeaves),
        (EntityTemplate::Baron, ImpactEffect::BaronMortar),
    ] {
        let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        for (kind, tag, count) in [
            (Kind::Hero, effect, 2),
            (Kind::Hero, ImpactEffect::Standard, 0),
            (Kind::Minion, effect, 0),
            (Kind::Tower, effect, 1),
        ] {
            room.world.entities[5].kind = kind;
            let mut state = AbilityWireState::default();
            let frames = project_damage(&mut room, &mut state, &[damage(1, 6, tag)]);
            let messages = &frames[0].phase4_impacts_health;
            assert_eq!(messages.len(), count + 1);
            if count > 0 {
                let last = buff(&messages[count - 1]).prefix;
                assert_eq!((last.definition, last.target), (62, 1505));
            }
        }
    }
}

/// Sight grants written before one impact, as source, target and duration.
fn short_sight(world: &World, effect: ImpactEffect, target: u32) -> Vec<(u32, u32, u16)> {
    let mut state = AbilityWireState::default();
    let Some(envelope) =
        reveal::Contacts::default().damage(world, &mut state, &damage(1, target, effect))
    else {
        return Vec::new();
    };
    assert!(envelope.after.is_none());
    envelope
        .before
        .iter()
        .map(|message| {
            assert!(message.is(Opcode::ApplyBuffCompact));
            assert_eq!(message.body.len(), 22);
            let prefix = buff(message).prefix;
            assert_eq!(
                prefix.definition,
                BuffDefinition::RevealToBestowersTeam.as_raw()
            );
            (prefix.source, prefix.target, prefix.duration_bits)
        })
        .collect()
}

#[test]
fn caine_bullet_and_lance_impale_emit_def62_on_heroes_and_turrets() {
    for (hero, effect) in [
        (EntityTemplate::Caine, ImpactEffect::CaineBullet),
        (EntityTemplate::Lance, ImpactEffect::LanceImpale),
    ] {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities[0].type_id = hero.as_raw();
        let enemy = |kind| {
            world
                .entities
                .iter()
                .position(|e| e.kind == kind && e.team != world.entities[0].team)
                .unwrap()
        };
        let (rival, turret) = (enemy(Kind::Hero), enemy(Kind::Tower));
        let at = world.entities.position(0);
        for index in [rival, turret] {
            world.entities.set_position(index, at);
        }
        let [rival, turret] = [rival, turret].map(|index| world.entities[index].id);
        let [rival_wire, turret_wire] = [rival, turret].map(|id| u32::from(wire_id(id)));
        // The victim's grant on the attacker comes first in every pair.
        assert_eq!(
            short_sight(&world, effect, rival),
            [(rival_wire, 1500, 0x3e00), (1500, rival_wire, 0x3e00)],
            "{effect:?}"
        );
        assert_eq!(
            short_sight(&world, effect, turret),
            [(1500, turret_wire, 0x3e00)],
            "{effect:?}"
        );
    }
}

/// 8033dd36 #11184, Caine 1500 against turret 2015.
#[test]
fn turret_short_sight_matches_the_recorded_compact_grant() {
    let recorded = Message::new(
        Opcode::ApplyBuffCompact.into(),
        vec![
            0, 0, 7, 0xdf, 0, 0, 5, 0xdc, 0x3e, 0, 0, 0, 0x14, 0xee, 0, 0x3e, 0, 0, 0, 0, 0, 0,
        ],
    );
    let mut out = Vec::new();
    impact_sight(&mut out, 1, 516, 0x14ee, Kind::Tower);
    let [grant]: [Message; 1] = out.try_into().unwrap();
    let (sent, original) = (buff(&grant).prefix, buff(&recorded).prefix);
    assert_eq!(
        (
            sent.source,
            sent.target,
            sent.duration_bits,
            sent.definition
        ),
        (
            original.source,
            original.target,
            original.duration_bits,
            original.definition
        )
    );
}

#[tokio::test]
async fn inara_dance_of_leaves_and_idris_chakram_emit_def62_on_solo_rise_turrets() {
    for (hero, effect) in [
        (EntityTemplate::Inara, ImpactEffect::InaraDanceOfLeaves),
        (EntityTemplate::Inara, ImpactEffect::InaraBanishingKick),
        (EntityTemplate::Idris, ImpactEffect::IdrisChakram),
        (EntityTemplate::Lance, ImpactEffect::LanceImpale),
        (EntityTemplate::Lance, ImpactEffect::LanceWall),
        (EntityTemplate::Lance, ImpactEffect::LanceRollout),
        (EntityTemplate::Ringo, ImpactEffect::RingoAchillesShot),
        (EntityTemplate::Caine, ImpactEffect::CaineBullet),
    ] {
        let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        assert!(room.world.impact_sight(effect).is_short(), "{effect:?}");
        for (kind, pairs) in [
            (Kind::Hero, vec![(1505, 1500), (1500, 1505)]),
            (Kind::Tower, vec![(1500, 1505)]),
            (Kind::Minion, vec![]),
        ] {
            room.world.entities[5].kind = kind;
            let mut state = AbilityWireState::default();
            let frames = project_damage(&mut room, &mut state, &[damage(1, 6, effect)]);
            let messages = &frames[0].phase4_impacts_health;
            let (impact, grants) = messages.split_last().unwrap();
            assert!(impact.is(Opcode::HealthImpact), "{effect:?} {kind:?}");
            assert_eq!(
                grants
                    .iter()
                    .map(|message| {
                        let prefix = buff(message).prefix;
                        assert_eq!((prefix.definition, prefix.duration_bits), (62, 0x3e00));
                        (prefix.source, prefix.target)
                    })
                    .collect::<Vec<_>>(),
                pairs,
                "{effect:?} {kind:?}"
            );
        }
    }
}

#[tokio::test]
async fn rise_casts_grant_reciprocal_short_sight_on_the_release_hit() {
    use halcyon_protocol::ImpactBody;
    use halcyon_sim::Command;
    for (hero, slot, effect, word) in [
        (
            EntityTemplate::Lance,
            AbilitySlot::B,
            ImpactEffect::LanceWall,
            10,
        ),
        (
            EntityTemplate::Ringo,
            AbilitySlot::A,
            ImpactEffect::RingoAchillesShot,
            8,
        ),
        (
            EntityTemplate::Inara,
            AbilitySlot::B,
            ImpactEffect::InaraBanishingKick,
            10,
        ),
    ] {
        let (shared, _caster, _ally, _victim) =
            setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let target = if hero == EntityTemplate::Ringo {
            CastTarget::Entity(room.world.entities[5].id)
        } else {
            CastTarget::Point(room.world.entities.position(5))
        };
        room.world.command(1, Command::Learn(slot)).unwrap();
        room.world
            .command(1, Command::Cast { slot, target })
            .unwrap();
        let events = (0..TICK_HZ)
            .map(|_| room.world.step())
            .find(|events| {
                events.iter().any(|event| {
                    matches!(event, Event::Combat(CombatEvent::CastReleased {
                        source: 1, slot: released, ..
                    }) if *released == slot)
                })
            })
            .unwrap_or_else(|| panic!("missing {hero:?} release"));
        assert!(
            events.iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::Damage {
                    source: 1, target: 6, effect: actual, projectile: None, ..
                }) if *actual == effect)
            }),
            "{hero:?} {events:?}"
        );
        let frames = project_damage(&mut room, &mut AbilityWireState::default(), &events);
        for seat in [0, 5] {
            let messages = &frames[seat].phase4_impacts_health;
            let [first, second, impact] = messages.as_slice() else {
                panic!("{hero:?} seat {seat}: {messages:?}");
            };
            for (grant, pair) in [(first, (1505, 1500)), (second, (1500, 1505))] {
                assert!(grant.is(Opcode::ApplyBuffCompact));
                let prefix = buff(grant).prefix;
                assert_eq!((prefix.source, prefix.target), pair);
                assert_eq!((prefix.definition, prefix.duration_bits), (62, 0x3e00));
            }
            assert!(impact.is(Opcode::HealthImpact));
            let body = ImpactBody::read_body(&impact.body).unwrap();
            assert_eq!((body.source, body.target, body.word), (1500, 1505, word));
        }
    }
}

#[tokio::test]
async fn rise_gythian_wall_components_share_one_pair_of_grants() {
    let (shared, _rx0, _rx1, _rx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Lance.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let hit = damage(1, 6, ImpactEffect::LanceWall);
    let frames = project_damage(&mut room, &mut state, &[hit.clone(), hit]);
    let messages = &frames[0].phase4_impacts_health;
    assert_eq!(messages.len(), 4);
    assert!(
        messages[..2]
            .iter()
            .all(|m| buff(m).prefix.definition == 62)
    );
    assert!(messages[2..].iter().all(|m| m.is(Opcode::HealthImpact)));
}
