use super::conditional_casts::tick_peers;
use super::*;
use crate::replication::{SeatTickFrame, npc_projectile};
use halcyon_protocol::{BuffApplication, BuffPrefix};

fn collect(room: &mut Room, events: &[Event]) -> AbilityTickFrames {
    let frames = collect_tick_frames(
        &room.world,
        &mut room.ability_wire,
        &room.seats,
        &room.scene_views,
        events,
    );
    for (route, batch) in &frames.impact_and_cleanup {
        if let TargetedDelivery::PrivateSeat(seat) = *route {
            room.scene_views[seat]
                .mirror
                .observe_batch(batch, room.world.tick);
        }
    }
    frames
}

fn messages(frames: &AbilityTickFrames, seat: usize) -> Vec<&Message> {
    frames
        .impact_and_cleanup
        .iter()
        .filter(|(route, _)| *route == TargetedDelivery::PrivateSeat(seat))
        .flat_map(|(_, batch)| batch)
        .collect()
}

fn app(message: &Message) -> BuffApplication<'_> {
    let Ok(Fields::BuffApplication(buff)) = message.fields() else {
        panic!("expected native Skye marker");
    };
    buff
}

fn mark(source: u32, target: u32, instance: u32, duration: f32) -> Event {
    CombatEvent::BuffApplied {
        projectile: None,
        buff: ActiveSimBuff {
            source,
            target,
            instance,
            remaining_seconds: duration,
            stacks: 1,
            kind: SimBuffKind::SkyeTargetLock,
        },
    }
    .into()
}

fn remove(target: u32, instance: u32) -> Event {
    CombatEvent::BuffRemoved {
        target,
        instance,
        timed_out: false,
    }
    .into()
}

#[tokio::test]
async fn lock_refresh_retains_cancel_keys_and_only_declares_the_indicator_once() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let source_wire = u32::from(wire_id(source));
    let target_wire = u32::from(wire_id(target));
    assert!(room.scene_views[1].release_effect(target));
    let first = collect(&mut room, &[mark(source, target, 9154, 4.)]);
    let first_apps: Vec<_> = messages(&first, 0).into_iter().map(app).collect();
    let signatures: Vec<_> = first_apps
        .iter()
        .map(|m| {
            assert!(m.extras.is_none());
            assert_eq!(m.suffix, [0; 6]);
            assert_eq!(m.prefix.source, source_wire);
            (m.prefix.target, m.prefix.definition, m.prefix.duration_bits)
        })
        .collect();
    // c65272bb segment 4, 43.670 s, immediately after the weapon impact.
    assert_eq!(
        signatures,
        [
            (target_wire, 602, 0x4400),
            (target_wire, 603, 0xbc00),
            (source_wire, 601, 0xbc00),
            (source_wire, 604, 0x3f33),
        ]
    );
    assert_eq!(
        messages(&first, 1)
            .into_iter()
            .map(|m| app(m).prefix.definition)
            .collect::<Vec<_>>(),
        [601, 604]
    );
    room.world.tick += 18;
    let refresh = collect(
        &mut room,
        &[CombatEvent::BuffUpdated {
            target,
            instance: 9154,
            remaining_seconds: Some(4.),
            stacks: None,
        }
        .into()],
    );
    let refreshed = messages(&refresh, 0);
    assert_eq!(
        refreshed
            .iter()
            .map(|m| app(m).prefix.definition)
            .collect::<Vec<_>>(),
        [602, 601, 604]
    );
    for (msg, idx) in refreshed.iter().zip([0, 2, 3]) {
        assert_ne!(app(msg).prefix.instance, first_apps[idx].prefix.instance);
    }
    room.world.tick += 10;
    let mut checkpoint = Vec::new();
    room.ability_wire.skye[&source].snapshot(source, room.world.tick, &|_| true, &mut checkpoint);
    assert_eq!(checkpoint.len(), 4);
    for (row, first) in checkpoint.iter().zip(&first_apps) {
        let entry = app(row);
        assert_eq!(row.body.len(), 34);
        assert_eq!(entry.prefix.instance, first.prefix.instance);
        assert_eq!(entry.extras.unwrap().stacks, 1);
        assert_eq!(entry.extras.unwrap().words, [0; 4]);
    }
    assert_eq!(app(&checkpoint[0]).prefix.duration(), 3.5);
    let ended = collect(&mut room, &[remove(target, 9154)]);
    let cancels: Vec<_> = messages(&ended, 0)
        .iter()
        .map(|m| {
            assert!(m.is(Opcode::CancelBuff));
            assert_eq!(m.body.len(), 14);
            m.buff_mutation().unwrap().instance
        })
        .collect();
    assert_eq!(
        cancels,
        first_apps
            .iter()
            .map(|m| m.prefix.instance)
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn switch_locks_new_target_before_cancelling_old_and_death_only_drops_the_indicator() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let old = room.world.entities[5].id;
    let next = room.world.entities[6].id;
    let mut body = super::messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(6),
        &room.picks,
        None,
    );
    body.slot = 22;
    room.scene_views[0].declarations(&[body.encode()]);
    let original = collect(&mut room, &[mark(source, old, 10654, 4.)]);
    let initial = messages(&original, 0);
    room.world.tick += 10;
    let switch = collect(
        &mut room,
        &[remove(old, 10654), mark(source, next, 10908, 4.5)],
    );
    let batch = messages(&switch, 0);
    // c65272bb 65.113 s: 602(new), cancel 602/603(old), 603(new), 601, 604.
    assert_eq!(batch.len(), 6);
    assert_eq!(app(batch[0]).prefix.definition, 602);
    assert_eq!(app(batch[0]).prefix.duration_bits, 0x4480);
    assert_eq!(app(batch[0]).prefix.target, u32::from(wire_id(next)));
    for (row, previous) in batch[1..3].iter().zip(&initial) {
        assert_eq!(
            row.buff_mutation().unwrap().instance,
            app(previous).prefix.instance
        );
    }
    assert_eq!(
        batch[3..]
            .iter()
            .map(|m| app(m).prefix.definition)
            .collect::<Vec<_>>(),
        [603, 601, 604]
    );
    room.world.entities.set_hp(6, 0.);
    let death = collect(&mut room, &[remove(next, 10908)]);
    let cancel: Vec<_> = messages(&death, 0)
        .iter()
        .map(|m| m.buff_mutation().unwrap().instance)
        .collect();
    assert_eq!(
        cancel,
        [
            app(batch[3]).prefix.instance,
            app(initial[2]).prefix.instance,
            app(initial[3]).prefix.instance
        ]
    );
}

#[tokio::test]
async fn pending_jet_follows_only_a_visible_shot_and_the_first_walk_consumes_it() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    room.world.tick = 400;
    assert!(room.scene_views[1].release_effect(target));
    let event = CombatEvent::Attack {
        source,
        target,
        projectile: Some(ProjectileId::Hero(40)),
    }
    .into();
    let mut frames = vec![SeatTickFrame::default(); room.seats.len()];
    npc_projectile::collect_into_frames(&mut room, &[event], &[false], &mut frames);
    let launch = &frames[0].phase3_cast_launch;
    assert_eq!(launch.len(), 2);
    assert!(launch[0].is(Opcode::FireProjectile));
    let pending = app(&launch[1]);
    let actor = u32::from(wire_id(source));
    assert_eq!(
        pending.prefix,
        BuffPrefix {
            target: actor,
            source: actor,
            instance: pending.prefix.instance,
            duration_bits: 0x3ecc,
            definition: 605,
        }
    );
    assert!(frames[1].phase3_cast_launch.is_empty());
    assert_eq!(frames[5].phase3_cast_launch, *launch);
    let fired = collect(&mut room, &[]);
    assert!(messages(&fired, 0).is_empty());
    room.world
        .command(
            source,
            halcyon_sim::Command::MoveTo(Position { x: 14., y: 0. }),
        )
        .unwrap();
    for _ in 0..8 {
        room.world.step();
        if room
            .world
            .entities
            .walked_position(0, room.world.tick)
            .is_some()
        {
            break;
        }
    }
    let moved = collect(&mut room, &[]);
    let jets = messages(&moved, 0);
    assert_eq!(jets.len(), 2);
    assert_eq!(
        jets[0].buff_mutation().unwrap().instance,
        pending.prefix.instance
    );
    assert_eq!(jets[1].body.len(), 38);
    let jet = app(jets[1]);
    assert_eq!(jet.prefix.definition, 606);
    assert_eq!(jet.prefix.duration_bits, 0x3ccc);
    assert_eq!(jet.extras.unwrap().words, [0x3f80_0000, 0, 0, 0]);
    let repeated = collect(&mut room, &[]);
    assert!(messages(&repeated, 0).is_empty());
}

#[tokio::test]
async fn suri_strike_updates_both_peers_only_when_it_shortens_forward_barrage() {
    // ARAL 08 #28498 and #40394. A starts at departure, then
    // receives a separate refund at the end of Suri Strike.
    const BARRAGE: u32 = 0x43a8_90d8;
    const STRIKE: u32 = 0x46a8_9591;
    for (cast_a, b_rank) in [(true, 1), (true, 5), (false, 1)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world.entities.set_ability_ranks(0, [1, b_rank, 0]);
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let [attacks, _] = tick_peers(&mut room, &mut owner, &mut ally, 25);
        assert!(attacks.iter().any(|m| matches!(m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.definition == 602
        )));
        room.world
            .command(source, halcyon_sim::Command::Stop)
            .unwrap();
        if cast_a {
            let aim = room.world.entities.position(5);
            mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(aim));
            tick_peers(&mut room, &mut owner, &mut ally, 6);
        }
        assert_eq!(room.world.actor_cooldowns(source).unwrap()[0], 0);
        assert_eq!(
            room.world.skye_barrage_remaining_ticks(source).is_some(),
            cast_a
        );
        mage_cast(
            &mut room,
            AbilitySlot::B,
            CastTarget::Point(Position { x: 11., y: -1. }),
        );
        let batches = tick_peers(&mut room, &mut owner, &mut ally, 1);
        let tick = room.world.tick;
        let [ready, strike, _] = room.world.actor_cooldowns(source).unwrap();
        assert!(strike > tick);
        assert_eq!(room.world.skye_barrage_remaining_ticks(source), None);
        assert_eq!(ready, if cast_a { tick + 6 * TICK_HZ } else { 0 });
        let mut expected = vec![(STRIKE, (strike - tick) as f32 / TICK_HZ as f32)];
        if cast_a {
            expected.push((BARRAGE, 6.0));
        }
        let updates = |batch: &[Message]| {
            let updates: Vec<_> = batch
                .iter()
                .filter(|m| m.is(Opcode::ModifyCooldown))
                .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|c| c.owner == 1500 && matches!(c.key, BARRAGE | STRIKE))
                .map(|c| {
                    assert_eq!(c.mode, CooldownMode::Set.raw());
                    (c.key, c.value)
                })
                .collect();
            updates
        };
        for batch in batches {
            assert_eq!(updates(&batch), expected);
        }
        let mut refunded = false;
        for _ in 0..15 {
            let batches = tick_peers(&mut room, &mut owner, &mut ally, 1);
            let now = room.world.tick;
            let after = room.world.actor_cooldowns(source).unwrap()[0];
            let mut expected = Vec::new();
            if after != ready && !refunded {
                assert!(cast_a);
                assert_eq!(after, if b_rank == 1 { ready - 48 } else { now });
                expected.push((BARRAGE, (after - now) as f32 / TICK_HZ as f32));
                refunded = true;
            }
            for batch in batches {
                assert_eq!(updates(&batch), expected);
            }
        }
        assert_eq!(refunded, cast_a);
    }
}

#[tokio::test]
async fn hidden_lock_is_declared_on_first_visible_refresh_before_death_cleanup() {
    for refresh in [false, true] {
        let (shared, _owner, _ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        let mut body = super::messages::hero_spawn_body(
            Some(&room.world),
            room.world.entities.view(5),
            &room.picks,
            None,
        );
        assert!(room.scene_views[1].release_effect(target));
        let opening = collect(&mut room, &[mark(source, target, 9154, 5.)]);
        let indicator = app(messages(&opening, 0)[1]).prefix.instance;
        assert_eq!(messages(&opening, 1).len(), 2);
        body.slot = 22;
        room.scene_views[1].declarations(&[body.encode()]);
        assert!(room.scene_views[1].knows(target));
        room.world.tick += TICK_HZ;
        if refresh {
            let hit = collect(
                &mut room,
                &[CombatEvent::BuffUpdated {
                    target,
                    instance: 9154,
                    remaining_seconds: Some(5.),
                    stacks: None,
                }
                .into()],
            );
            let late = messages(&hit, 1);
            assert_eq!(
                late.iter()
                    .map(|m| app(m).prefix.definition)
                    .collect::<Vec<_>>(),
                [602, 603, 601, 604]
            );
            assert_eq!(app(late[0]).prefix.instance, 9154);
            assert_eq!(app(late[1]).prefix.instance, indicator);
            assert_eq!(messages(&hit, 0).len(), 3);
        }
        room.world.tick += 7;
        room.world.entities.set_hp(5, 0.);
        let end = collect(&mut room, &[remove(target, 9154)]);
        for seat in [0, 1] {
            let cancelled = messages(&end, seat)
                .into_iter()
                .filter_map(|m| m.buff_mutation())
                .filter(|b| b.target == u32::from(wire_id(target)))
                .map(|b| b.instance)
                .collect::<Vec<_>>();
            assert_eq!(
                cancelled,
                if seat == 0 || refresh {
                    vec![indicator]
                } else {
                    vec![]
                }
            );
        }
    }
}

#[tokio::test]
async fn lock_granted_and_removed_in_one_frame_keeps_its_cancellations() {
    let (shared, _owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let frame = collect(
        &mut room,
        &[mark(source, target, 9154, 4.), remove(target, 9154)],
    );
    let batch = messages(&frame, 0);
    let (grants, ends) = batch.split_at(4);
    assert_eq!(ends.len(), grants.len());
    for (grant, end) in grants.iter().zip(ends) {
        let issued = app(grant).prefix;
        assert!(end.is(Opcode::CancelBuff));
        let cancelled = end.buff_mutation().unwrap();
        assert_eq!(
            (cancelled.target, cancelled.instance),
            (issued.target, issued.instance)
        );
    }
}
