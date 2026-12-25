use super::*;

fn shroudstep_grants(records: &[Message]) -> Vec<halcyon_protocol::BuffPrefix> {
    records
        .iter()
        .filter_map(|message| match message.fields() {
            Ok(Fields::BuffApplication(app))
                if app.prefix.target == 1500
                    && app.prefix.source == 1500
                    && matches!(app.prefix.definition, 818 | 820 | 828 | 829) =>
            {
                Some(app.prefix)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn shroudstep_dash_orders_both_plays_around_the_native_buffs_and_expires_each_timer() {
    // ARAL 01 raw server records 9264..9273 and 27266..27276, projected
    // onto the two 0416 selectors, the 043E markers and the 0403 dash.
    for (crystal, consume) in [(false, false), (true, false), (true, true)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        if crystal {
            room.world.entities[0].item_stats.crystal = 100.;
        }
        room.tick();
        drain_deliveries(&mut owner);
        drain_deliveries(&mut ally);
        let request = RequestPointAbilityBody {
            coordinates: [12., 0., 0.],
            selector: 0,
        }
        .encode_padded();
        room.receive(0, 1, request).unwrap();
        room.tick();
        let live = drain_deliveries(&mut owner);
        let seen = drain_deliveries(&mut ally);
        let grants = shroudstep_grants(&live);
        let mut expected = vec![(828, 0x4400)];
        if crystal {
            expected.push((829, 0x4400));
        }
        expected.extend([(818, 0x38cc), (820, 0x4066)]);
        assert_eq!(
            grants
                .iter()
                .map(|p| (p.definition, p.duration_bits))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(shroudstep_grants(&seen), grants);
        for records in [&live, &seen] {
            let play = |selector| {
                records
                    .iter()
                    .position(|m| {
                        m.is(Opcode::PlayPointAbility)
                            && PlayPointAbilityBody::read_body(&m.body)
                                .is_ok_and(|p| p.actor == 1500 && p.selector == selector)
                    })
                    .unwrap()
            };
            let dash = records
                .iter()
                .position(|m| m.forced_move().is_some_and(|motion| motion.actor == 1500))
                .unwrap();
            let first = play(0);
            let follow = play(1);
            assert!(first < follow && follow < dash);
            let reveals: Vec<_> = records
                .iter()
                .enumerate()
                .filter_map(|(index, m)| self_reveal(m, 1500).then_some(index))
                .collect();
            assert_eq!(reveals, [first + 1, follow + 1]);
            assert_eq!(shroudstep_grants(&records[first + 2..follow]), grants);
        }
        if consume {
            let source = room.world.entities[0].id;
            let target = room.world.entities[5].id;
            room.world
                .command(source, halcyon_sim::Command::Attack(target))
                .unwrap();
        }
        let mut cancellations = Vec::new();
        for elapsed in 1..=80 {
            room.tick();
            for message in drain_deliveries(&mut owner) {
                if let Some(b) = message.buff_mutation()
                    && b.target == 1500
                    && b.change == halcyon_protocol::BuffChange::Cancel
                    && grants.iter().any(|p| p.instance == b.instance)
                {
                    cancellations.push(b.instance);
                }
            }
            if matches!(elapsed, 1 | 12 | 44 | 80) && !consume {
                let snapshot =
                    room.ability_wire
                        .reconnect_frames(&room.world, &room.scene_views[0], 0);
                let active = shroudstep_grants(&snapshot);
                for grant in &grants {
                    let lifetime = match grant.definition {
                        818 => 12,
                        820 => 44,
                        _ => 80,
                    };
                    let rem = active
                        .iter()
                        .find(|p| p.instance == grant.instance)
                        .map(|p| p.duration());
                    assert_eq!(rem.is_some(), elapsed < lifetime);
                    if let Some(seconds) = rem {
                        assert!(
                            (seconds - (lifetime - elapsed) as f32 / TICK_HZ as f32).abs() < 0.002
                        );
                    }
                }
            }
        }
        if consume {
            assert_eq!(cancellations, [grants[0].instance, grants[1].instance]);
        } else {
            assert!(cancellations.is_empty());
        }
    }
}

fn damage(source: u32, target: u32, amount: f32) -> Event {
    CombatEvent::Damage {
        source,
        target,
        amount,
        hp: 100.,
        projectile: None,
        effect: ImpactEffect::Standard,
        presentation: None,
    }
    .into()
}

fn marker(message: &Message) -> halcyon_protocol::BuffApplication<'_> {
    let Ok(Fields::BuffApplication(app)) = message.fields() else {
        panic!("expected Idris barrier lockout")
    };
    assert_eq!(app.prefix.definition, 826);
    assert_eq!(app.prefix.source, app.prefix.target);
    app
}

#[tokio::test]
async fn each_idris_hit_refreshes_barrier_lockout_after_impact_without_an_extra_cancel() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    room.world.tick = 700;
    let actor = room.world.entities[0].id;
    let enemy = room.world.entities[5].id;
    // c65272bb 35.020 s: two distinct impacts, each followed by a
    // self-targeted 7-second compact grant, before a single checkpoint row.
    let hits = [damage(enemy, actor, 7.2), damage(enemy, actor, 100.)];
    let project = |room: &mut Room, events: &[Event]| {
        room.build_replication_frames(
            events,
            &halcyon_sim::ActorDeltaBatch::default(),
            &[Vec::new(), Vec::new()],
            &[],
            &[],
        )
    };
    let frames = project(&mut room, &hits);
    let grants = |frame: &crate::replication::SeatTickFrame| {
        let rows = &frame.phase4_impacts_health;
        rows.windows(2)
            .filter(|pair| pair[0].is(Opcode::HealthImpact))
            .map(|pair| {
                let app = marker(&pair[1]);
                assert_eq!(app.prefix.target, u32::from(wire_id(actor)));
                assert_eq!(app.prefix.duration_bits, 0x4700);
                assert!(app.extras.is_none());
                assert_eq!(app.suffix, [0; 6]);
                app.prefix.instance
            })
            .collect::<Vec<_>>()
    };
    let first = grants(&frames[0]);
    assert_eq!(first.len(), 2);
    assert_ne!(first[0], first[1]);
    assert_eq!(grants(&frames[5]), first);
    room.world.tick += 100;
    let refresh = project(&mut room, &hits[..1]);
    assert_ne!(grants(&refresh[0])[0], first[0]);
    let active = &room.ability_wire.idris_lockouts[&actor];
    let snapshot = active.snapshot(actor, room.world.tick + 20).unwrap();
    let app = marker(&snapshot);
    assert_eq!(app.prefix.duration(), 6.);
    assert_eq!(app.prefix.instance, first[0]);
    assert_eq!(snapshot.body.len(), 34);
    assert_eq!(app.extras.unwrap().stacks, 1);
    assert_eq!(app.extras.unwrap().words, [0; 4]);
    assert!(active.snapshot(actor, room.world.tick + 140).is_none());
}

#[tokio::test]
async fn solar_storm_sight_precedes_the_impact_and_its_prepared_idris_lockout() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Idris.as_raw(),
        244,
        EntityTemplate::Celeste.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let target = room.world.entities[0].id;
    let source = room.world.entities[5].id;
    let hit = CombatEvent::Damage {
        source,
        target,
        amount: 50.,
        hp: 100.,
        projectile: None,
        effect: ImpactEffect::CelesteSolarStorm { reveal: 42 },
        presentation: None,
    }
    .into();
    let mut state = AbilityWireState::default();
    contacts::Plan::for_events(
        &room.world,
        &mut state,
        std::slice::from_ref(&hit),
        false,
        &[],
    );
    let snapshot = state.idris_lockouts[&target]
        .snapshot(target, room.world.tick)
        .unwrap();
    let mut batch = Vec::new();
    messages::append_combat(&mut batch, &room.world, &hit, |_| true);
    let impact = batch
        .iter()
        .position(|m| m.is(Opcode::HealthImpact))
        .unwrap();
    assert!(
        received_grant(
            &batch[..impact],
            wire_id(target).into(),
            BuffDefinition::RevealToBestowersTeam.as_raw()
        )
        .is_some()
    );
    let feedback = state
        .append_idris_lockout(&room.world, &hit, 0, &mut batch, 0)
        .unwrap();
    assert_eq!(feedback.offset, impact + 1);
    assert_eq!(
        marker(&batch[impact + 1]).prefix.instance,
        marker(&snapshot).prefix.instance
    );
    assert_eq!(batch[impact + 2], celeste::storm_marker(source, target, 42));
}

#[tokio::test]
async fn idris_hit_without_a_witness_keeps_subsequent_buff_handles_in_sync() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let actor = room.world.entities[0].id;
    let hit = damage(room.world.entities[5].id, actor, 5.);
    let next = |witnessed| {
        let mut state = AbilityWireState::default();
        contacts::Plan::for_events(
            &room.world,
            &mut state,
            std::slice::from_ref(&hit),
            false,
            &[],
        );
        let mut batch = Vec::new();
        messages::append_combat(&mut batch, &room.world, &hit, |_| witnessed);
        state.append_idris_lockout(&room.world, &hit, 0, &mut batch, 0);
        if witnessed {
            let snapshot = state.idris_lockouts[&actor]
                .snapshot(actor, room.world.tick)
                .unwrap();
            assert_eq!(
                marker(&batch[1]).prefix.instance,
                marker(&snapshot).prefix.instance
            );
        } else {
            assert!(batch.is_empty());
        }
        state.alloc_buff()
    };
    assert_eq!(next(true), next(false));
}

#[tokio::test]
async fn no_idris_marker_for_unlearned_or_filtered_damage_or_a_positive_impact() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let actor = room.world.entities[0].id;
    let enemy = room.world.entities[5].id;
    let hit = damage(enemy, actor, 5.);
    let mut state = AbilityWireState::default();
    let mut batch = Vec::new();
    room.world.entities.set_ability_ranks(0, [0, 1, 0]);
    messages::append_combat(&mut batch, &room.world, &hit, |_| true);
    state.append_idris_lockout(&room.world, &hit, 0, &mut batch, 0);
    assert_eq!(batch.len(), 1);
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    state.append_idris_lockout(&room.world, &hit, 1, &mut batch, 1);
    assert_eq!(batch.len(), 1);
    batch.push(Message::health_impact(
        u32::from(wire_id(actor)),
        u32::from(wire_id(enemy)),
        5.,
        5,
        0,
        0,
    ));
    state.append_idris_lockout(&room.world, &hit, 2, &mut batch, 1);
    assert_eq!(batch.len(), 2);
    assert!(state.idris_lockouts.is_empty());
    let mut hidden = Vec::new();
    messages::append_combat_damage_for_visible_target(
        &mut hidden,
        &room.world,
        &hit,
        |id| id == actor,
        |_| false,
    );
    state.append_idris_lockout(&room.world, &hit, 3, &mut hidden, 0);
    assert_eq!(marker(&hidden[1]).prefix.source, u32::from(wire_id(actor)));
}
