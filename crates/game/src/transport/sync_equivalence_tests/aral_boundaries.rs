//! Deliver a boundary through the real route, then feed the next tick into
//! that handler. A standalone seek must also retain witnessed hidden slots.
use super::*;
use crate::abilities::hero_wire::packets::apply_buff;
use crate::modes::aral;
use crate::replication::SeatTickFrame;
use crate::transport::micro_trace_tests::{Observer as Peer, replay_client_until};
use halcyon_protocol::{CancelAbilityBody, EntityStatMask};
use halcyon_sim::{CombatEvent, DamageOrigin, DamagePresentation, DamageSchool};

async fn amael_tank_vamp(path: Route) {
    // b98d3255 #24029..24067. Pause after the alternate release but before
    // the impact. The compact retail handle 8076 is bound by the fixture.
    let (seat, start) = replay_client_until("aral_amael_tank_vamp_24029", 1, &[]);
    let b = &seat.history[start].1;
    let i = b
        .iter()
        .position(|m| m.is(Opcode::PlayTargetAbility))
        .unwrap();
    play(&b[i], OWNER, 2085, 9);
    grant_at(b, Def::Revealed, OWNER, 101404, 0x4066);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    assert_eq!(d.tick(), 309);
    let (opening, mut model) = view(&mut d, path).await;
    let (logical, wire) = match path {
        Live => (101404, 8443),
        Seek => (101404, 101404),
        Observer => (8450, 8450),
        Reconnect => (4194576, 8457),
    };
    let sight = |g: &BuffPrefix| g.target == OWNER && g.definition == Def::Revealed.as_raw();
    let grant = BuffPrefix {
        target: OWNER,
        source: OWNER,
        instance: logical,
        definition: 61,
        duration_bits: 0x4066,
    };
    assert_eq!(
        opening
            .iter()
            .filter_map(application)
            .filter(sight)
            .collect::<Vec<_>>(),
        [grant]
    );
    let next = d.seat.history.len();
    walk(&mut d, 4);
    let mut impacts = vec![];
    for (t, b) in &d.seat.history[next..] {
        assert!(!b.iter().filter_map(application).any(|g| sight(&g)));
        for h in b
            .iter()
            .filter_map(hit)
            .filter(|h| h.source == OWNER || h.target == OWNER)
        {
            impacts.push((
                *t,
                h.source,
                h.target,
                h.operand.to_bits(),
                h.word,
                h.byte,
                h.flag,
            ));
        }
        model.ingest(b, *t);
        let g = active(&model, OWNER, Def::Revealed).unwrap();
        assert_eq!(
            (g.prefix, g.wire_instance, g.expires),
            (grant, wire, Some(353))
        );
    }
    assert_eq!(
        impacts,
        [
            (313, OWNER, 2085, 0xc3310000, 5, 0, 0),
            (313, u32::MAX, OWNER, 0x418d999a, 5, 0, 0)
        ]
    );
}

async fn skaarf_lingering_structure(path: Route) {
    let mut d = Duel::new(CasualAral, "Hero010", 2.);
    let _peers: Vec<_> = (1..6).map(|i| Peer::join_wire(&d.seat, i)).collect();
    let target = {
        let mut r = d.seat.room.lock().unwrap();
        assert_eq!(
            r.world.entities[0].type_id,
            halcyon_data::EntityTemplate::Skaarf.as_raw()
        );
        let tower = r
            .world
            .entities
            .iter_views()
            .find(|u| u.kind == Kind::Tower && u.team == 1)
            .unwrap();
        let id = tower.id;
        let msg = aral::spawn::structure(&r.world, tower).unwrap();
        for v in &mut r.scene_views {
            v.declarations(std::slice::from_ref(&msg));
        }
        r.world.entities.set_hp(0, 0.);
        id
    };
    let wire = u32::from(wire_id(target));
    assert_eq!(wire, 2011);
    let (_, model) = view(&mut d, path).await;
    let mut room = d.seat.room.lock().unwrap();
    for v in &mut room.visible {
        v.clear();
    }
    let mut frames: Vec<_> = (0..6).map(|_| SeatTickFrame::default()).collect();
    let event = CombatEvent::Damage {
        source: 1,
        target,
        amount: 22.,
        hp: 2578.,
        projectile: None,
        effect: halcyon_sim::ImpactEffect::Standard,
        presentation: Some(DamagePresentation {
            origin: DamageOrigin::Ability,
            school: DamageSchool::Crystal,
            source_kind: Some(Kind::Hero),
            basic_projectile_release_tick: None,
            critical: false,
            unclamped_hp_damage: 22.,
            absorbed: 0.,
            shield_before: Default::default(),
            shield_after: Default::default(),
        }),
    }
    .into();
    // A second projection must not append the hit the first already queued.
    for _ in 0..2 {
        aral::finish_structure_shots(&room, std::slice::from_ref(&event), &mut frames);
    }
    let impact = ImpactBody {
        target: wire,
        source: OWNER,
        operand: -22.,
        word: 10,
        byte: 1,
        flag: 0,
    };
    for (seat, frame) in frames.iter().enumerate() {
        let ally = seat % 2 == 0;
        let b = &frame.phase4_impacts_health;
        assert_eq!(b.len(), usize::from(ally));
        if ally {
            assert_eq!(hit(&b[0]), Some(impact));
        }
        let mut handler = model.clone();
        handler.ingest(b, 702);
        assert_eq!(handler.actors[&wire].hp, if ally { 2578. } else { 2600. });
    }
}

async fn stunned_jump_jets(path: Route) {
    let mut d = rank_delivery::rank_two(CasualAral, "Baron");
    cast(&mut d, B, 8.);
    walk(&mut d, 10);
    let tick = d.tick();
    assert_eq!(tick, 712);
    let motion = ForcedMove {
        actor: OWNER,
        mode: ForcedMoveMode::Knockback,
        speed: 13.,
        destination: [8., f32::from_bits(0x3d192e1f), 0.],
    };
    let b = batch(&d.seat, 710);
    let i = b
        .iter()
        .position(|m| m.is(Opcode::AutoActorBounce))
        .unwrap();
    let duration = f32::from_bits(0x3f1d89d9);
    assert_eq!(
        ActorBounceBody::read_body(&b[i].body).unwrap(),
        ActorBounceBody {
            actor: OWNER,
            height: 3.5,
            duration,
            enabled: 1
        }
    );
    assert_eq!(b[i + 1].forced_move(), Some(motion));
    let mut group = vec![
        apply_buff(OWNER, ENEMY, 9040, Def::Stunned, 1.).unwrap(),
        Message::position(1500, 1.3, 0.),
    ];
    for reference in [0, 1, 2] {
        group.push(
            CancelAbilityBody {
                actor: OWNER,
                reference,
                cancel_shared: 0,
                is_item: 0,
            }
            .encode_padded(),
        );
    }
    // Prepare the live sweep before reconnect resets the old seat mirror.
    let mut frames = [SeatTickFrame::default()];
    frames[0].phase4_impacts_health.clone_from(&group);
    {
        let mut r = d.seat.room.lock().unwrap();
        for _ in 0..2 {
            aral::resume_visible_dashes(&mut r, &mut frames);
        }
    }
    group.push(motion.encode_padded());
    assert!(frames[0].phase2_movement.is_empty());
    assert_eq!(frames[0].phase4_impacts_health, group);
    let (_, mut model) = view(&mut d, path).await;
    model.ingest(&frames[0].phase4_impacts_health, tick);
    let actor = &model.actors[&OWNER];
    assert!(actor.dashing);
    assert_eq!(
        actor.position,
        [
            if path == Live { 0. } else { 1.3 },
            f32::from_bits(0x3d192e1f),
            0.
        ]
    );
    assert_eq!(
        actor.bounce,
        (path == Live).then_some(WireBounce {
            height: 3.5,
            duration,
            started_at: 710
        })
    );
    let g = active(&model, OWNER, Def::Stunned).unwrap();
    assert_eq!(
        (
            g.prefix.source,
            g.prefix.instance,
            g.prefix.duration_bits,
            g.expires
        ),
        (ENEMY, 9040, 0x3c00, Some(732))
    );
}

// +1093 1103a103. The last witnessed refresh is at 508.70, three seconds
// before expiry. The unit is masked at the 510-second independent chunk.
async fn masked_adrenaline(path: Route) {
    let mut d = opponents("Kestrel");
    let (opening, mut model) = view(&mut d, path).await;
    let mut history = vec![(d.tick(), opening)];
    let def = Def::KestrelAdrenaline;
    let mutation = |change| {
        BuffMutation {
            target: ENEMY,
            instance: 23008,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    let first = 503 * TICK_HZ - 1;
    let refresh = 509 * TICK_HZ - 6;
    let cut = 510 * TICK_HZ;
    let expiry = refresh + 3 * TICK_HZ;
    let grant = apply_buff(ENEMY, ENEMY, 23008, def, 6.).unwrap();
    model.ingest(std::slice::from_ref(&grant), first);
    history.push((first, vec![grant]));
    hide(&mut d);
    let lost = batch(&d.seat, d.tick()).to_vec();
    model.ingest(&lost, first + 1);
    history.push((first + 1, lost));
    let renew = vec![
        mutation(BuffChange::Duration(3.)),
        apply_buff(ENEMY, ENEMY, 23009, Def::Revealed, 4.).unwrap(),
        apply_buff(ENEMY, ENEMY, 23010, Def::Rooted, 4.).unwrap(),
    ];
    model.ingest(&renew, refresh);
    history.push((refresh, renew));
    let live = active(&model, ENEMY, def).unwrap();
    assert_eq!((live.wire_instance, live.expires), (23008, Some(expiry)));
    let r = d.seat.room.lock().unwrap();
    assert!(!r.world.visible_index(r.world.entities[0].team, 1));
    let snapshot = |tick, history: &[(u64, Batch)]| {
        keyframe::Snapshot::capture(&r, 0, tick).render_timeline(history)
    };
    let owned = |b: &[Message]| {
        b.iter()
            .filter_map(application)
            .filter(|p| (23008..=23010).contains(&p.instance))
            .collect::<Vec<_>>()
    };
    let chunk = snapshot(cut, &history);
    assert_eq!(
        owned(&chunk),
        [BuffPrefix {
            target: ENEMY,
            source: ENEMY,
            instance: 23008,
            definition: 665,
            duration_bits: 0x3ecd
        }]
    );
    let mut restored = WireClientModel::default();
    restored.ingest(&chunk, cut);
    // The 0x3ecd half represents 1.7001953125 seconds. Its handler
    // rounds up to 35 ticks, while the source clock has exactly 34 left.
    assert_eq!(
        active(&restored, ENEMY, def).unwrap().expires,
        Some(cut + 35)
    );
    assert!(owned(&snapshot(expiry, &history)).is_empty());
    let cancel = mutation(BuffChange::Cancel);
    for client in [&mut restored, &mut model] {
        client.ingest(std::slice::from_ref(&cancel), cut + 1);
        assert!(active(client, ENEMY, def).is_none());
    }
    history.push((cut + 1, vec![cancel]));
    assert!(owned(&snapshot(cut + 2, &history)).is_empty());
}

async fn pristine_lane_slots(path: Route) {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Amael", "Baptiste", "Ardan", "Lance", "Lyra", "Ringo"],
    );
    let mut d = Duel {
        seat: Client::from_room(CasualAral, rooms, room),
        source: 1,
        victim: 2,
        enemy: 1,
    };
    d.seat.step(&[]);
    let (opening, mut handler) = view(&mut d, path).await;
    let mut history = vec![(d.tick(), opening)];
    let mut r = d.seat.room.lock().unwrap();
    let mut slots = aral::spawn::WaveSlots::default();
    // Wait for native lane templates. Practice waves use generic units.
    for _ in 0..60 * TICK_HZ {
        r.world.step();
        if r.world
            .entities
            .iter()
            .filter(|e| e.kind == Kind::Minion && e.team == 1)
            .count()
            >= 3
        {
            break;
        }
    }
    let wave: Vec<_> = r
        .world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, u)| u.kind == Kind::Minion && u.team == 1)
        .map(|(i, _)| i)
        .take(3)
        .collect();
    assert_eq!(wave.len(), 3);
    let mut witnessed = vec![];
    let mut grants = vec![];
    let mut expected = vec![];
    for (i, instance) in wave.into_iter().zip(3325..=3327) {
        let msg = slots
            .declaration(
                &r.world,
                r.world.entities.view(i),
                &r.picks,
                r.data.as_deref(),
                0,
                true,
            )
            .unwrap();
        assert!(msg.is(Opcode::EntitySpawn));
        let mut spawn = EntitySpawnBody::read_body(&msg.body).unwrap();
        assert_eq!(spawn.stat_mask(), EntityStatMask::Pristine);
        r.scene_views[0].declarations(std::slice::from_ref(&msg));
        witnessed.push(msg);
        grants.push(apply_buff(spawn.actor, spawn.actor, instance, Def::MinionAce, 45.).unwrap());
        r.world.entities.set_hp(i, 17.);
        r.world.entities.set_position(i, Position { x: 56., y: 2. });
        spawn.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
        expected.push((spawn, instance));
    }
    let before = 510 * TICK_HZ;
    let first = 512 * TICK_HZ + 2;
    let after = 520 * TICK_HZ;
    handler.ingest(&witnessed, before - TICK_HZ);
    history.push((before - TICK_HZ, witnessed));
    let prior = keyframe::Snapshot::capture(&r, 0, before).render_timeline(&history);
    let mut resumed = WireClientModel::default();
    resumed.ingest(&prior, before);
    for (spawn, _) in &expected {
        assert_eq!(prior.iter().filter(|m| **m == spawn.encode()).count(), 1);
        for m in [&handler, &resumed] {
            assert_eq!(m.slots[&spawn.slot], spawn.actor);
            let a = &m.actors[&spawn.actor];
            assert_eq!((a.hp, a.position), (spawn.hp, spawn.position));
            assert!(active(m, spawn.actor, Def::MinionAce).is_none());
        }
    }
    for m in [&mut handler, &mut resumed] {
        m.ingest(&grants, first);
    }
    history.push((first, grants));
    let chunk = keyframe::Snapshot::capture(&r, 0, after).render_timeline(&history);
    let mut fresh = WireClientModel::default();
    fresh.ingest(&chunk, after);
    for (spawn, instance) in expected {
        let index = chunk.iter().position(|m| *m == spawn.encode()).unwrap();
        let grant = chunk
            .iter()
            .position(|m| application(m).is_some_and(|g| g.instance == instance))
            .unwrap();
        assert!(index < grant);
        for (m, bits) in [(&handler, 0x51a0), (&resumed, 0x51a0), (&fresh, 0x50a3)] {
            let g = active(m, spawn.actor, Def::MinionAce).unwrap();
            assert_eq!(
                (
                    g.prefix.source,
                    g.wire_instance,
                    g.prefix.duration_bits,
                    g.expires
                ),
                (spawn.actor, instance, bits, Some(first + 45 * TICK_HZ))
            );
        }
    }
}

delivery_routes!(
    amael_tank_vamp,
    skaarf_lingering_structure,
    stunned_jump_jets,
    masked_adrenaline,
    pristine_lane_slots
);
