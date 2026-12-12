use super::*;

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
