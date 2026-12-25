use super::conditional_casts::tick_peers;
use super::*;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{ActorResource, ImpactBody, ReplayReader, ReplayWriter, ResourceChange};
use halcyon_sim::{Command, TICK_HZ};

fn lyra_slow(messages: &[Message]) -> Vec<(u32, u16)> {
    messages
        .iter()
        .filter_map(|m| {
            let Fields::BuffApplication(b) = m.fields().ok()? else {
                return None;
            };
            if b.prefix.definition != 701 {
                return None;
            }
            assert_eq!((b.prefix.target, b.prefix.source), (1505, 1500));
            assert!(b.extras.is_none());
            Some((b.prefix.instance, b.prefix.duration_bits))
        })
        .collect()
}

fn check_pair(messages: &[Message], cancelled: bool) {
    let mut plays = 0;
    let mut shots = Vec::new();
    let mut hits = Vec::new();
    let mut cost = Vec::new();
    let mut resets = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        if m.is(Opcode::PlayTargetAbility) {
            let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if play.actor == 1500 {
                assert!(matches!(play.selector, 8 | 9));
                plays += 1;
            }
        } else if let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields()
            && f.slots[0] == 14
        {
            assert_eq!(
                (f.profile_word, f.values, f.slots),
                (0x4a1d_b8d6, [0.], [14, 14, 19])
            );
            assert_eq!(f.padding, [0; 5]);
            shots.push((i, f.operand, f.projectile));
        } else if let Some(change) = ResourceChange::read(m)
            && change.actor == 1500
            && change.resource() == ActorResource::Energy
            && change.value < 0.
        {
            // ff8a37e1 7924, remapped to seat zero.
            assert_eq!(&m.body[4..], &[0xc1, 0x82, 0xcc, 0xcd, 2, 0, 1, 0, 0, 0]);
            cost.push(i);
        } else if m.is(Opcode::ModifyCooldown) {
            let c = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
            if c.owner == 1500 && c.key == 0xd60c_580b {
                assert_eq!(c.cooldown_mode(), Some(CooldownMode::Set));
                assert!((c.value - f32::from_bits(0x3f8b_c370)).abs() < 0.00001);
                resets.push(i);
            }
        } else if m.is(Opcode::HealthImpact) {
            let hit = ImpactBody::read_body(&m.body).unwrap();
            if (hit.source, hit.target) == (1500, 1505) {
                assert_eq!((hit.word, hit.byte), (5, 1));
                hits.push((i, -hit.operand));
            }
        }
    }
    assert_eq!(plays, 1);
    let count = if cancelled { 1 } else { 2 };
    assert_eq!(shots.len(), count, "{shots:?}");
    assert_eq!(shots[0].1, 63);
    assert_eq!(hits.len(), count, "{hits:?}");
    assert!(hits[0].0 > shots[0].0);
    let slows = lyra_slow(messages);
    if cancelled {
        assert!(slows.is_empty() && cost.is_empty() && resets.is_empty());
        return;
    }
    assert_eq!(shots[1].1, 64);
    assert_ne!(shots[0].2, shots[1].2);
    assert_eq!(cost, [shots[1].0 - 1]);
    assert_eq!(resets, [shots[1].0 + 1]);
    assert!(hits[1].0 > shots[1].0 && hits[1].1 > hits[0].1);
    assert_eq!(slows.len(), 1);
    assert_eq!(slows[0].1, 0x3c00);
    assert!(messages[hits[1].0 + 1..].iter().any(|m| {
        matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 701 && b.suffix == [0; 6])
    }));
}

#[tokio::test]
async fn lyra_fire_cost_and_slow_reach_both_peers_and_replay_only_when_committed() {
    for cancelled in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Lyra.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(0, "Lyra", halcyon_data::GameData::builtin())
            .unwrap();
        room.world.entities.set_level(0, 4);
        room.world.entities.set_energy(0, 300.);
        room.world.command(1, Command::Attack(6)).unwrap();
        let mut live = [Vec::new(), Vec::new()];
        let mut writer = ReplayWriter::new(Vec::new());
        for step in 0..31 {
            if cancelled && step == 7 {
                room.world.command(1, Command::Stop).unwrap();
            }
            let tick = tick_peers(&mut room, &mut owner, &mut ally, 1);
            let time = room.world.tick as f32 / TICK_HZ as f32;
            for m in &tick[0] {
                if is_recordable_message(m.clone()) {
                    writer.write_record(time, m).unwrap();
                }
            }
            for (stream, batch) in live.iter_mut().zip(tick) {
                stream.extend(batch);
            }
        }
        for (seat, stream) in live.iter().enumerate() {
            check_pair(stream, cancelled);
            let snapshot =
                room.ability_wire
                    .reconnect_frames(&room.world, &room.scene_views[seat], 0);
            let active = lyra_slow(&snapshot);
            if cancelled {
                assert!(active.is_empty());
            } else {
                assert_eq!(active.len(), 1);
                assert_eq!(lyra_slow(stream)[0].0, active[0].0);
                assert!((1..0x3c00).contains(&active[0].1));
            }
        }
        let bytes = writer.into_inner();
        let mut replay = Vec::new();
        let mut reader = ReplayReader::new(bytes.as_slice());
        while let Some(record) = reader.next_record().unwrap() {
            replay.push(record.message);
        }
        check_pair(&replay, cancelled);
        room.world.command(1, Command::Stop).unwrap();
        tick_peers(&mut room, &mut owner, &mut ally, TICK_HZ as usize);
        assert!(room.ability_wire.lyra_slows.is_empty());
    }
}

#[tokio::test]
async fn lyra_marker_only_owns_the_movement_slot_when_it_actually_slows() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Lyra.as_raw(), 244, 243);
    let room = shared.lock().unwrap();
    for movement_instance in [None, Some(70)] {
        let mut state = AbilityWireState::default();
        let events = [
            Event::HeroAbility(HeroAbilityEvent::LyraHeavySlow {
                source: 1,
                target: 6,
                movement_instance,
                seconds: 1.,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: 6,
                    source: 6,
                    instance: 70,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 1.,
                    stacks: 1,
                },
            }),
        ];
        let collect = |state: &mut AbilityWireState, events: &[Event]| {
            let frames =
                collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events);
            frames
                .cast_and_launch
                .into_iter()
                .chain(frames.impact_and_cleanup)
                .flat_map(|(_, batch)| batch)
                .collect::<Vec<_>>()
        };
        let live = collect(&mut state, &events);
        let markers = lyra_slow(&live);
        assert_eq!(markers.len(), 1);
        assert_eq!(live.len(), if movement_instance.is_some() { 1 } else { 2 });
        let end = collect(
            &mut state,
            &[Event::Combat(CombatEvent::BuffRemoved {
                target: 6,
                instance: 70,
                timed_out: false,
            })],
        );
        let cancel = end.iter().find_map(|m| m.buff_mutation()).unwrap();
        assert_eq!(cancel.instance == markers[0].0, movement_instance.is_some());
        let active = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
        assert_eq!(lyra_slow(&active).is_empty(), movement_instance.is_some());
    }
}

fn portal_applications<'a>(messages: impl Iterator<Item = &'a Message>) -> Vec<(u32, u16, f32)> {
    messages
        .filter_map(|msg| {
            let Fields::BuffApplication(buff) = msg.fields().ok()? else {
                return None;
            };
            let p = buff.prefix;
            matches!(p.definition, 66 | 702..=707).then_some((p.target, p.definition, p.duration()))
        })
        .collect()
}

#[tokio::test]
async fn lyra_passage_declares_both_ends_before_transit_activation_and_rejoin() {
    use crate::modes::aral::fixtures::bytes;
    use halcyon_protocol::{PositionBody, TeleportToBody};
    // ARAL: both recorded casts. Columns are 0416, 042E, four forming
    // effects, the initial 0409, three caster effects and both 703s.
    let archive = include_str!("../../../modes/aral/fixtures/aral_lyra_portals.tsv");
    let mut samples = Vec::new();
    for line in archive.lines() {
        let body: Vec<_> = line.split_whitespace().map(bytes).collect();
        let play = PlayPointAbilityBody::read_exact_or_padded(&body[0]).unwrap();
        let start = PositionBody::read_body(&body[1]).unwrap();
        let transit = TeleportToBody::read_exact_or_padded(&body[6]).unwrap();
        assert_eq!(
            (play.actor, play.selector, transit.actor, transit.flag),
            (start.actor, 3, start.actor, 0)
        );
        let [x, _, z] = play.coordinates;
        let (dx, dz) = (x - start.x, z - start.y);
        let length = dx.hypot(dz);
        assert!((transit.position[0] - x - dx / length).abs() < 0.001);
        assert!((transit.position[2] - z - dz / length).abs() < 0.001);
        let buffs: Vec<_> = body[2..6]
            .iter()
            .chain(&body[7..])
            .map(|b| Message::known(Opcode::ApplyBuffCompact, b.clone()))
            .collect();
        let applications = portal_applications(buffs.iter());
        let [a, b] = [applications[0].0, applications[2].0];
        assert_eq!(
            applications.iter().map(|p| p.0).collect::<Vec<_>>(),
            [a, a, b, b, start.actor, start.actor, start.actor, b, a]
        );
        samples.push(
            applications
                .into_iter()
                .map(|(_, def, sec)| (def, sec))
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0], samples[1]);

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let origin = room.world.entities.position(0);
    let exit = Position { x: 16.0, y: 0.0 };
    room.world.entities.set_position(1, origin);
    room.world.entities.set_position(5, exit);
    room.world.entities.set_ability_ranks(0, [1, 0, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::Point(exit));
    let mut born = None;
    let mut actual = Vec::new();
    let mut gates = Vec::new();
    for _ in 0..200 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        let messages = frames
            .cast_and_launch
            .iter()
            .chain(&frames.impact_and_cleanup)
            .flat_map(|(_, batch)| batch)
            .collect::<Vec<_>>();
        if messages.iter().any(|m| m.is(Opcode::PlayPointAbility)) {
            assert!(born.replace(room.world.tick).is_none());
        }
        let Some(birth) = born else {
            assert!(skin_checked_child(&frames, CombatChildTemplate::LyraPortal).is_none());
            continue;
        };
        let age = room.world.tick - birth;
        if age == 0 {
            let batch = frames
                .cast_and_launch
                .iter()
                .find(|(audience, batch)| {
                    matches!(audience, TargetedDelivery::AllDeclared { .. })
                        && batch[0].is(Opcode::EntitySpawn)
                })
                .unwrap()
                .1
                .as_slice();
            assert!(batch.iter().cloned().all(is_recordable_message));
            let [a, b] = [0, 3].map(|i| EntitySpawnBody::read_body(&batch[i].body).unwrap());
            assert_eq!((a.forward[0], b.forward[0]), (1., -1.));
            assert_eq!((a.position[0], b.position[0]), (origin.x, exit.x));
            assert_ne!(a.slot, b.slot);
            gates = vec![a.actor, b.actor];
            assert_eq!(
                batch
                    .iter()
                    .filter(|m| m.is(Opcode::ModifyVisibility))
                    .count(),
                16
            );
        }
        for (target, def, seconds) in portal_applications(messages.iter().copied()) {
            if gates.contains(&target) || (target == 1500 && matches!(def, 704 | 706 | 707)) {
                assert_eq!(
                    age,
                    match def {
                        702 | 66 => 0,
                        703 => 8,
                        _ => 4,
                    }
                );
                actual.push((def, seconds));
            }
        }
        if matches!(age, 0 | 4 | 8 | 13 | 178) {
            let join = state.reconnect_frames(&room.world, &room.scene_views[5], 1);
            let buffs = portal_applications(join.iter())
                .into_iter()
                .filter(|b| gates.contains(&b.0))
                .collect::<Vec<_>>();
            let mut expected = Vec::new();
            if age < 178 {
                for &gate in &gates {
                    expected.extend([(gate, 702, -1.), (gate, 66, -1.)]);
                }
                if age >= 8 {
                    for &gate in gates.iter().rev() {
                        expected.push((gate, 703, (178 - age) as f32 / TICK_HZ as f32));
                    }
                }
            }
            assert_eq!(buffs, expected);
        }
        match age {
            3 => assert_eq!(room.world.entities.position(0), origin),
            4 => assert_eq!(room.world.entities.position(0).x, exit.x + 1.0),
            7 => assert_eq!(room.world.entities.position(1), origin),
            8 => {
                assert_eq!(room.world.entities.position(1), origin);
                room.world
                    .entities
                    .set_position(1, Position { x: 13., y: 0. });
                room.world
                    .entities
                    .set_position(5, Position { x: 13., y: 0. });
            }
            9 => {
                room.world.entities.set_position(1, origin);
                room.world.entities.set_position(5, exit);
            }
            10 => assert_eq!(room.world.entities.position(1), exit),
            94 => assert_eq!(room.world.entities.position(0).x, exit.x + 1.0),
            27 => assert_eq!(room.world.entities.position(5), exit),
            28 => assert_eq!(room.world.entities.position(5), origin),
            29 => {
                room.world
                    .entities
                    .set_position(5, Position { x: 13., y: 0. });
            }
            30 => {
                room.world.entities.set_position(5, origin);
            }
            117 => assert_eq!(room.world.entities.position(5), origin),
            118 => assert_eq!(room.world.entities.position(5), exit),
            178 => {
                assert_eq!(
                    messages
                        .iter()
                        .filter(|m| m.is(Opcode::DestroyEntity))
                        .count(),
                    2
                );
                assert!(state.lyra_portals.is_empty());
                break;
            }
            _ => {}
        }
    }
    assert_eq!(actual, samples[0]);
    assert_eq!(room.world.tick, born.unwrap() + 178);
}

#[tokio::test]
async fn lyra_target_death_drops_portal_access_and_contacts_but_keeps_immunity() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let actor = u32::from(wire_id(target));
    let exit = Position { x: 16., y: 0. };
    room.world.entities.set_position(5, exit);
    room.world.entities.set_ability_ranks(0, [1, 0, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::Point(exit));
    let lock = BuffDefinition::LyraPortalRecentlyUsed.as_raw();
    let anti_snipe = BuffDefinition::LyraPortalAntiSnipe.as_raw();
    let immunity = BuffDefinition::LyraBulwarkImmunity.as_raw();
    let reconnect = |room: &Room, state: &AbilityWireState| {
        state.reconnect_frames(&room.world, &room.scene_views[5], 1)
    };
    let opening = (0..TICK_HZ)
        .find_map(|_| {
            let (_, frames) = mage_tick(&mut room, &mut state);
            wire_applied(&frames, actor, lock)?;
            Some(reconnect(&room, &state))
        })
        .expect("Arcane Passage opened");
    assert!(received_grant(&opening, actor, lock).is_some());
    let marker = received_grant(&opening, actor, anti_snipe).unwrap();

    // A reconnect can observe zero HP before the lifecycle event arrives.
    room.world.entities.set_hp(5, 0.);
    let dead = reconnect(&room, &state);
    assert!(received_grant(&dead, actor, lock).is_none());
    assert!(received_grant(&dead, actor, anti_snipe).is_none());

    let events = [
        Event::HeroAbility(HeroAbilityEvent::BulwarkPortalLock {
            source,
            target,
            duration: 2.,
        }),
        Event::HeroAbility(HeroAbilityEvent::BulwarkHit {
            source,
            target,
            immunity: 2.,
        }),
        Event::Lifecycle(LifecycleEvent::Death {
            id: target,
            killer: source,
        }),
    ];
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &events,
    );
    assert!(wire_applied(&frames, actor, lock).is_some());
    let retained = wire_applied(&frames, actor, immunity).unwrap();
    assert!(!cancelled_buffs(&frames, actor).any(|id| id == marker));
    let dead = reconnect(&room, &state);
    assert!(received_grant(&dead, actor, lock).is_none());
    assert!(received_grant(&dead, actor, anti_snipe).is_none());
    assert_eq!(received_grant(&dead, actor, immunity), Some(retained));

    // Restoring HP while the gates are still open must not restore old access markers.
    room.world.entities.set_hp(5, 100.);
    let alive = reconnect(&room, &state);
    assert!(received_grant(&alive, actor, lock).is_none());
    assert!(received_grant(&alive, actor, anti_snipe).is_none());
    assert_eq!(
        portal_applications(alive.iter())
            .iter()
            .filter(|(_, def, _)| *def == BuffDefinition::LyraPortal.as_raw())
            .count(),
        2
    );
}

#[test]
fn lyra_sigil_resource_and_extended_effects_match_the_recorded_field() {
    use crate::abilities::hero_wire::lyra;
    use crate::modes::aral::fixtures::bytes;
    let sample: Vec<_> = include_str!("../../../modes/aral/fixtures/aral_lyra_sigil.tsv")
        .lines()
        .map(|line| {
            let (code, body) = line.split_once('\t').unwrap();
            (u16::from_str_radix(code, 16).unwrap(), bytes(body))
        })
        .collect();
    let mut seen = Vec::new();
    for (code, body) in &sample {
        if *code == Opcode::ApplyBuffExtended as u16 || *code == Opcode::ApplyBuffCompact as u16 {
            let message = Message::known(
                if *code == Opcode::ApplyBuffExtended as u16 {
                    Opcode::ApplyBuffExtended
                } else {
                    Opcode::ApplyBuffCompact
                },
                body.clone(),
            );
            let Fields::BuffApplication(application) = message.fields().unwrap() else {
                panic!()
            };
            let p = application.prefix;
            seen.push((p.target, p.definition));
            match BuffDefinition::from_raw(p.definition).unwrap() {
                def @ (BuffDefinition::LyraSpiritFlameHeal
                | BuffDefinition::LyraSpiritFlameHarm) => {
                    let pulse = lyra::sigil_pulse(p.target, 1502, p.instance, 4761, def);
                    assert_eq!(&pulse.body, body);
                    assert!(is_recordable_message(pulse));
                }
                BuffDefinition::LyraSpiritFlameDetonateAvailable => {
                    let msg = lyra::detonate_available(1502, p.instance).unwrap();
                    assert_eq!(msg.body[..msg.body.len()], body[..msg.body.len()]);
                    assert_eq!(p.duration(), -1.);
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        seen,
        [
            (4761, 61),
            (4761, 712),
            (1502, 716),
            (1505, 715),
            (1501, 714),
            (1505, 713)
        ]
    );
    let drain = lyra::sigil_drain(4761, halcyon_sim::SigilDebit::Ticks(16.));
    assert_eq!(&drain.body, &sample[6].1);
    assert!(is_recordable_message(drain));
}

#[tokio::test]
async fn lyra_death_keeps_the_sigil_without_regranting_or_cancelling_its_recast() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let owner = room.world.entities[0].id;
    let actor = u32::from(wire_id(owner));
    let point = room.world.entities.position(1);
    room.world.entities.set_ability_ranks(0, [1, 0, 1]);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(point));
    let template = CombatChildTemplate::LyraSigil;
    let recast = BuffDefinition::LyraSpiritFlameDetonateAvailable.as_raw();
    let (sigil, instance) = (0..TICK_HZ)
        .find_map(|_| {
            let (_, frames) = mage_tick(&mut room, &mut state);
            let sigil = skin_checked_child(&frames, template)?;
            Some((sigil, wire_applied(&frames, actor, recast).unwrap()))
        })
        .expect("Imperial Sigil and its recast");
    let reconnect = |room: &Room, state: &AbilityWireState| {
        let mut opening = room.spawn_view(Some(0));
        state.append_reconnect_frames(&room.world, 0, &mut opening);
        assert_eq!(declared_child(&opening, template), Some(sigil));
        received_grant(&opening, actor, recast)
    };
    assert_eq!(reconnect(&room, &state), Some(instance));
    room.world.entities.set_hp(0, 0.);
    // A snapshot can see zero HP before the lifecycle event is projected.
    assert_eq!(reconnect(&room, &state), None);
    let death = Event::Lifecycle(LifecycleEvent::Death {
        id: owner,
        killer: room.world.entities[5].id,
    });
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[death],
    );
    assert!(!cancelled_buffs(&frames, actor).any(|id| id == instance));
    assert_eq!(reconnect(&room, &state), None);

    room.world.tick = state
        .active_children
        .iter()
        .find(|c| c.actor_id == sigil)
        .unwrap()
        .expires_tick;
    let mut expiry = AbilityTickFrames::default();
    expire_children(&room.world, &mut state, &mut expiry);
    assert!(
        expiry
            .impact_and_cleanup
            .iter()
            .any(|(_, batch)| batch.contains(&packets::destroy_entity(sigil)))
    );
    assert!(!cancelled_buffs(&expiry, actor).any(|id| id == instance));
}

#[tokio::test]
async fn lyra_sigil_heals_six_times_then_detonates_with_remaining_charge() {
    let (shared, mut caster, mut teammate, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let point = room.world.entities.position(1);
    room.world.entities.set_hp(1, 1500.);
    room.world.entities.set_ability_ranks(0, [1, 0, 1]);
    let owner = room.world.entities[0].id;
    let ally = room.world.entities[1].id;
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(point));
    let mut field = None;
    let mut pulses = 0;
    let mut end = false;
    for _ in 0..35 {
        let events = room.tick_capturing_events();
        let messages = drain_deliveries(&mut caster);
        let friendly = drain_deliveries(&mut teammate);
        if let Some(id) = declared_child(&messages, CombatChildTemplate::LyraSigil) {
            assert!(field.replace(id).is_none());
            assert!(received_grant(&messages, id, 61).is_some());
            assert!(received_grant(&messages, id, 712).is_some());
            assert!(received_grant(&messages, 1500, 716).is_some());
        }
        let Some(sigil) = field else {
            continue;
        };
        let heals: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Heal {
                    source,
                    target,
                    amount,
                    ..
                }) if *source == owner && *target == ally => Some(*amount),
                _ => None,
            })
            .collect();
        let drain = messages
            .iter()
            .filter_map(ResourceChange::read)
            .find(|r| r.actor == sigil);
        if let Some(delta) = drain {
            pulses += 1;
            assert_eq!(delta.resource(), ActorResource::Hp);
            assert_eq!(delta.set_mode, 0);
            assert_eq!(delta.value.to_bits(), 0xc285_5555);
            assert_eq!(heals, [2.5]);
            for (target, def) in [(1501, 715), (1505, 714)] {
                assert_eq!(
                    received_grant(&messages, target, def),
                    received_grant(&friendly, target, def)
                );
                assert!(messages.iter().any(
                    |m| matches!(m.fields(),Ok(Fields::BuffApplication(b))
                    if b.prefix.target == target && b.prefix.definition == def &&
                    b.extras.is_some_and(|extra| extra.words == [0,0,sigil,0]))
                ));
            }
            if pulses == 6 {
                let snapshot =
                    room.ability_wire
                        .reconnect_frames(&room.world, &room.scene_views[0], 0);
                assert!(
                    snapshot
                        .iter()
                        .filter_map(ResourceChange::read)
                        .any(|r| r.actor == sigil
                            && r.set_mode == 1
                            && (r.value - 600.).abs() < 0.01)
                );
                mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
            }
        }
        if messages
            .iter()
            .any(|m| m.is(Opcode::DestroyEntity) && m.body.starts_with(&sigil.to_be_bytes()))
        {
            assert_eq!(heals.len(), 1);
            assert!((heals[0] - 13.5).abs() < 0.001);
            assert!(received_grant(&messages, 1501, 713).is_some());
            end = true;
            break;
        }
    }
    assert!(end);
    assert_eq!(pulses, 6);
    assert!(
        !room
            .world
            .active_combat_children()
            .any(|c| c.template == CombatChildTemplate::LyraSigil)
    );
}

#[tokio::test]
async fn loading_elapsed_time_is_removed_from_the_rejoining_portal_cooldown() {
    use halcyon_protocol::{CooldownMode, ModifyCooldownBody};
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [4, 3, 2]);
    mage_cast(
        &mut room,
        AbilitySlot::C,
        CastTarget::Point(Position { x: 16., y: 0. }),
    );
    for _ in 0..TICK_HZ {
        room.world.step();
    }
    let snapshot = room.world.tick;
    let ready = room.world.actor_cooldowns(1).unwrap()[2];
    let mut out = vec![];
    resume_owner(&room.world, 0, snapshot, &mut out);
    assert!(out.is_empty());
    room.world.tick += 25 * TICK_HZ;
    assert!(ready > room.world.tick);
    resume_owner(&room.world, 0, snapshot, &mut out);
    let cooldown = ModifyCooldownBody::read_exact_or_padded(&out[0].body).unwrap();
    assert_eq!(cooldown.owner, 1500);
    assert_eq!(cooldown.key, fnv1a_32("Ability__Lyra__C"));
    assert_eq!(cooldown.cooldown_mode(), Some(CooldownMode::Set));
    assert_eq!(
        cooldown.value,
        (ready - room.world.tick) as f32 / TICK_HZ as f32
    );
    room.world.tick = ready;
    out.clear();
    resume_owner(&room.world, 0, snapshot, &mut out);
    assert_eq!(
        ModifyCooldownBody::read_exact_or_padded(&out[0].body)
            .unwrap()
            .value,
        0.
    );
}
