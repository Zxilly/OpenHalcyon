//! A top-up can be intentionally suppressed while the client's timer is
//! comfortably live. Its actual deadline can then precede the room's.
use super::*;

const INSTANCE: u32 = 4311;

#[test]
fn native_retirement_flags_apply_independently_of_reapplication() {
    use halcyon_protocol::NativeBuffFlags;
    for raw in 0..=halcyon_protocol::MAX_KINDRED_BUFF_DEF_ID {
        let Some(definition) = BuffDefinition::from_raw(raw) else {
            continue;
        };
        let flags = NativeBuffFlags::from_raw(raw).unwrap();
        let mut buff = ActiveSimBuffWire {
            attribute: None,
            target_wire: 1500,
            source_wire: 1500,
            wire_instance: INSTANCE,
            definition,
            baron_slow_amount: None,
            initial_seconds: 1.,
            timer: super::super::buff_clock::Timer::new(0, 2., 1.),
            last_sent_stacks: 1,
        };
        assert!(!buff.ended_locally(TICK_HZ - 1), "{definition:?}");
        assert_eq!(
            buff.ended_locally(TICK_HZ),
            flags.client_expires_on_timeout()
                && !packets::requires_cancel_on_timeout(definition)
                && !is_vision_reveal_buff(definition),
            "{definition:?}"
        );
        buff.last_sent_stacks = 0;
        assert_eq!(
            buff.ended_locally(0),
            flags.ends_on_zero_stacks() && definition != BuffDefinition::SkaarfBurn,
            "{definition:?}"
        );
    }
}

#[tokio::test]
async fn resonance_contacts_replace_the_mark_and_resume_the_latest_grant() {
    let (shared, ..) = setup_5v5_room_with_two_peers(EntityTemplate::Vox.as_raw(), 244, 245);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let buff = ActiveSimBuff {
        target: room.world.entities[5].id,
        source: room.world.entities[0].id,
        instance: INSTANCE,
        kind: SimBuffKind::VoxResonance,
        remaining_seconds: 6.,
        stacks: 1,
    };
    let mut previous = None;
    for _ in 0..2 {
        let messages = tick_messages(
            &room,
            &mut state,
            &[CombatEvent::BuffApplied {
                buff,
                projectile: None,
            }
            .into()],
        );
        let grant = messages
            .iter()
            .find_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(app))
                    if app.prefix.definition == BuffDefinition::VoxResonance.as_raw() =>
                {
                    Some(app.prefix)
                }
                _ => None,
            })
            .unwrap();
        if previous.is_none() {
            assert_eq!(grant.instance, INSTANCE);
        }
        assert_ne!(previous, Some(grant.instance));
        assert_eq!(grant.duration(), buff.remaining_seconds);
        assert!(!messages.iter().any(|m| m.is(Opcode::ModifyBuffDuration)));
        let mut snapshot = buff;
        state.resume_instance(room.world.tick, &mut snapshot, BuffDefinition::VoxResonance);
        assert_eq!(snapshot.instance, grant.instance);
        previous = Some(grant.instance);
        room.world.tick += TICK_HZ;
    }
}

#[tokio::test]
async fn silent_slot_replacement_rebinds_snapshot_and_later_cancel() {
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Reim.as_raw(),
        EntityTemplate::Grace.as_raw(),
        EntityTemplate::Sayoc.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let target = room.world.entities[5].id;
    for (kind, source, seconds, elapsed) in [
        (SimBuffKind::Stun, 1, 0.3, 6),
        (SimBuffKind::Slow, 1, 1.95, 39),
        (SimBuffKind::GraceHolyShield, 2, 1.8, 35),
        // Three ticks on the server, but 0.1500244 s on the client.
        (SimBuffKind::MoveSpeedBoost, 1, 0.15, 3),
    ] {
        let mut state = AbilityWireState::default();
        let mut buff = ActiveSimBuff {
            target,
            source,
            instance: halcyon_sim::sim_buff_instance(target, kind),
            kind,
            remaining_seconds: seconds,
            stacks: 1,
        };
        let apply = |buff| {
            Event::Combat(CombatEvent::BuffApplied {
                buff,
                projectile: None,
            })
        };
        let remove = |timed_out| {
            Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance: buff.instance,
                timed_out,
            })
        };
        tick_messages(&room, &mut state, &[apply(buff)]);
        let first = state.sim_buffs[&(target, buff.instance)].wire_instance;
        room.world.tick += elapsed;
        buff.remaining_seconds = 1.2;
        let messages = tick_messages(&room, &mut state, &[remove(true), apply(buff)]);
        let active = &state.sim_buffs[&(target, buff.instance)];
        let next = active.wire_instance;
        assert_ne!(first, next);
        assert!(
            messages
                .iter()
                .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.instance == next))
        );
        let mut snapshot = buff;
        state.resume_instance(room.world.tick, &mut snapshot, active.definition);
        assert_eq!(snapshot.instance, next);
        room.world.tick += 1;
        let ended = tick_messages(&room, &mut state, &[remove(false)]);
        assert!(
            ended
                .iter()
                .any(|m| m.is(Opcode::CancelBuff) && m.buff_mutation().unwrap().instance == next)
        );
    }
}

#[tokio::test]
async fn cancelling_a_rebound_slow_does_not_free_the_original_handle() {
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Karas.as_raw(),
        EntityTemplate::Lorelai.as_raw(),
        EntityTemplate::Sayoc.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let target = room.world.entities[5].id;
    let instance = halcyon_sim::sim_buff_instance(target, SimBuffKind::Slow);
    let apply = |source, remaining_seconds| {
        Event::Combat(CombatEvent::BuffApplied {
            buff: ActiveSimBuff {
                target,
                source,
                instance,
                kind: SimBuffKind::Slow,
                remaining_seconds,
                stacks: 1,
            },
            projectile: None,
        })
    };
    let remove = |timed_out| {
        Event::Combat(CombatEvent::BuffRemoved {
            target,
            instance,
            timed_out,
        })
    };
    tick_messages(&room, &mut state, &[apply(1, 2.5)]);
    let first = state.sim_buffs[&(target, instance)].wire_instance;
    room.world.tick += 29;
    tick_messages(&room, &mut state, &[remove(true), apply(1, 1.05)]);
    let second = state.sim_buffs[&(target, instance)].wire_instance;
    assert_ne!(first, second);
    room.world.tick += TICK_HZ;
    let messages = tick_messages(&room, &mut state, &[remove(false), apply(2, 0.15)]);
    assert!(
        messages
            .iter()
            .any(|m| m.is(Opcode::CancelBuff) && m.buff_mutation().unwrap().instance == second)
    );
    let third = state.sim_buffs[&(target, instance)].wire_instance;
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert!(
        messages
            .iter()
            .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
        if b.prefix.instance == third))
    );
}

#[tokio::test]
async fn fallback_slow_after_an_unpublished_owner_gets_its_own_handle() {
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Hero009.as_raw(),
        EntityTemplate::Ardan.as_raw(),
        EntityTemplate::Sayoc.as_raw(),
    );
    let room = shared.lock().unwrap();
    let target = room.world.entities[5].id;
    let instance = halcyon_sim::sim_buff_instance(target, SimBuffKind::Slow);
    let mut state = AbilityWireState::default();
    let buff = ActiveSimBuff {
        target,
        source: room.world.entities[0].id,
        instance,
        kind: SimBuffKind::Slow,
        remaining_seconds: 1.55,
        stacks: 1,
    };
    let sent = tick_messages(
        &room,
        &mut state,
        &[
            CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out: false,
            }
            .into(),
            CombatEvent::BuffApplied {
                buff,
                projectile: None,
            }
            .into(),
        ],
    );
    assert!(!sent.iter().any(|m| m.is(Opcode::CancelBuff)));
    assert!(sent.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
        if b.prefix.instance != instance && b.prefix.definition == BuffDefinition::KrulShadowsEmpowerMeSlow.as_raw())));
}

fn timer(
    room: &Room,
    state: &mut AbilityWireState,
    event: CombatEvent,
) -> Vec<(TargetedDelivery, Vec<Message>)> {
    let mut frames = collect_tick_frames(
        &room.world,
        state,
        &room.seats,
        &room.scene_views,
        &[event.into()],
    );
    frames
        .cast_and_launch
        .append(&mut frames.impact_and_cleanup);
    frames.cast_and_launch
}

fn open(room: &Room, state: &mut AbilityWireState, seconds: f32, stacks: u32) -> ActiveSimBuff {
    let buff = ActiveSimBuff {
        target: room.world.entities[1].id,
        source: room.world.entities[0].id,
        kind: SimBuffKind::Root,
        instance: INSTANCE,
        remaining_seconds: seconds,
        stacks,
    };
    let frames = timer(
        room,
        state,
        CombatEvent::BuffApplied {
            buff,
            projectile: None,
        },
    );
    assert!(
        frames
            .iter()
            .flat_map(|(_, ms)| ms)
            .any(|m| m.is(Opcode::ApplyBuffCompact))
    );
    buff
}

fn update(buff: ActiveSimBuff, remaining_seconds: Option<f32>, stacks: Option<u32>) -> CombatEvent {
    CombatEvent::BuffUpdated {
        target: buff.target,
        instance: buff.instance,
        remaining_seconds,
        stacks,
    }
}

#[tokio::test]
async fn cleanse_only_cancels_a_grant_still_live_on_the_client() {
    let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
    let mut room = shared.lock().unwrap();
    for (elapsed, zero_stacks, expect_cancel) in
        [(3, false, true), (4, false, false), (2, true, false)]
    {
        let mut state = AbilityWireState::default();
        let buff = open(&room, &mut state, 0.15, 1);
        room.world.tick += 1;
        let frames = timer(
            &room,
            &mut state,
            update(buff, Some(1.), zero_stacks.then_some(0)),
        );
        if zero_stacks {
            assert!(frames.iter().flat_map(|(_, msgs)| msgs).any(|m| {
                m.buff_stack()
                    .is_some_and(|stack| stack.instance == INSTANCE && stack.count == 0)
            }));
        } else {
            assert!(frames.is_empty());
        }
        room.world.tick += elapsed - 1;
        let frames = timer(
            &room,
            &mut state,
            CombatEvent::BuffRemoved {
                target: buff.target,
                instance: buff.instance,
                timed_out: false,
            },
        );
        assert_eq!(
            frames
                .iter()
                .flat_map(|(_, msgs)| msgs)
                .any(|m| m.is(Opcode::CancelBuff)),
            expect_cancel
        );
        assert!(state.sim_buffs.is_empty());
    }
}

#[tokio::test]
async fn a_suppressed_refresh_flushes_once_before_the_advertised_expiry() {
    let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let buff = open(&room, &mut state, 6., 1);
    room.world.tick += 50;
    assert!(timer(&room, &mut state, update(buff, Some(6.), None)).is_empty());
    for elapsed in 51..=170 {
        room.world.tick += 1;
        let frames =
            collect_tick_frames(&room.world, &mut state, &room.seats, &room.scene_views, &[]);
        assert!(frames.cast_and_launch.is_empty());
        if elapsed != 115 {
            assert!(frames.impact_and_cleanup.is_empty(), "tick {elapsed}");
            continue;
        }
        let [(delivery, batch)] = &frames.impact_and_cleanup[..] else {
            panic!("expected one renewal")
        };
        assert_eq!(
            *delivery,
            TargetedDelivery::VisibleTo {
                source: buff.target,
                target: None,
            }
        );
        let [message] = &batch[..] else {
            panic!("{batch:?}")
        };
        assert!(message.is(Opcode::ModifyBuffDuration));
        let mutation = message.buff_mutation().unwrap();
        assert_eq!(mutation.target, u32::from(wire_id(buff.target)));
        assert_eq!(mutation.instance, INSTANCE);
        assert_eq!(
            mutation.change,
            halcyon_protocol::BuffChange::Duration(2.75)
        );
    }
}

#[tokio::test]
async fn flush_respects_the_minimum_gap_and_dedicated_timer_paths() {
    let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
    let room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let buff = open(&room, &mut state, 2., 1);
    let active = state.sim_buffs.get_mut(&(buff.target, INSTANCE)).unwrap();
    let start = room.world.tick;
    let due = start + 35;
    assert!(
        active
            .update(
                buff.target,
                start + 4,
                Some(2.),
                None,
                room.world.is_aral_lane()
            )
            .is_none()
    );
    assert!(active.flush_due(buff.target, due).is_none());
    assert!(
        active
            .update(
                buff.target,
                start + 5,
                Some(2.),
                None,
                room.world.is_aral_lane()
            )
            .is_none()
    );
    for definition in [
        BuffDefinition::Revealed,
        BuffDefinition::AlphaCoreOverloadStacksBuff,
        BuffDefinition::SkaarfBurn,
    ] {
        let mut special = active.clone();
        special.definition = definition;
        assert!(special.flush_due(buff.target, due).is_none());
    }
    assert!(active.flush_due(buff.target, due).is_some());
    assert!(active.flush_due(buff.target, due + 1).is_none());
}

#[tokio::test]
async fn short_periodic_buffs_do_not_flood_flush_due() {
    let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let buff = open(&room, &mut state, 0.5, 1);
    for step in 1..=30 {
        room.world.tick += 1;
        let events = if step % 3 == 0 {
            vec![update(buff, Some(0.5), None).into()]
        } else {
            Vec::new()
        };
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &events,
        );
        assert!(
            frames
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch)
                .all(|m| !m.is(Opcode::ModifyBuffDuration)),
            "short 0.5s periodic buff should not spam 0x0441 at step {step}"
        );
    }
}

#[tokio::test]
async fn a_late_refresh_redeclares_the_timer_and_its_current_count_once() {
    for elapsed in [20, 21, 40] {
        let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
        let mut room = shared.lock().unwrap();
        let mut state = AbilityWireState::default();
        let buff = open(&room, &mut state, 1., 3);
        room.world.tick += elapsed;
        let outgoing = timer(&room, &mut state, update(buff, Some(1.5), None));
        let [(delivery, batch)] = &outgoing[..] else {
            panic!("{outgoing:?}")
        };
        assert_eq!(
            *delivery,
            TargetedDelivery::VisibleTo {
                source: buff.target,
                target: Some(buff.source)
            }
        );
        let [application, stacks] = &batch[..] else {
            panic!("{batch:?}")
        };
        let Fields::BuffApplication(grant) = application.fields().unwrap() else {
            panic!("{application:?}")
        };
        assert_eq!(
            (
                grant.prefix.target,
                grant.prefix.source,
                grant.prefix.instance,
                grant.prefix.duration_bits
            ),
            (
                wire_id(buff.target).into(),
                wire_id(buff.source).into(),
                INSTANCE,
                0x3e00
            )
        );
        let count = stacks.buff_stack().unwrap();
        assert_eq!(
            (count.target, count.instance, count.count),
            (grant.prefix.target, INSTANCE, 3)
        );
        assert!(timer(&room, &mut state, update(buff, Some(1.5), Some(3))).is_empty());
    }
}

#[tokio::test]
async fn a_stack_only_change_after_a_suppressed_top_up_carries_the_remaining_clock() {
    let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let buff = open(&room, &mut state, 2., 3);
    room.world.tick += 15;
    assert!(timer(&room, &mut state, update(buff, Some(2.), None)).is_empty());
    room.world.tick += 29;
    // The original timer ended at +40. The suppressed top-up runs
    // through +55. At +44 the replacement must carry exactly 11 ticks.
    let packets = timer(&room, &mut state, update(buff, None, Some(2)));
    let [(_, batch)] = &packets[..] else {
        panic!("{packets:?}")
    };
    let [application, stacks] = &batch[..] else {
        panic!("{batch:?}")
    };
    let Fields::BuffApplication(grant) = application.fields().unwrap() else {
        panic!("{application:?}")
    };
    assert_eq!(grant.prefix.duration_bits, 0x3866);
    assert_eq!(stacks.buff_stack().unwrap().count, 2);
    room.world.tick += 11;
    assert!(timer(&room, &mut state, update(buff, None, Some(1))).is_empty());
}

#[tokio::test]
async fn a_live_timer_still_accepts_deltas_and_permanent_grants_do_not_age() {
    for seconds in [1., -1.] {
        let (shared, ..) = setup_5v5_room_with_two_peers(243, 244, 245);
        let mut room = shared.lock().unwrap();
        let mut state = AbilityWireState::default();
        let buff = open(&room, &mut state, seconds, 3);
        room.world.tick += if seconds > 0. { 19 } else { 10000 };
        let updates = timer(&room, &mut state, update(buff, None, Some(2)));
        let [(_, messages)] = &updates[..] else {
            panic!("{updates:?}")
        };
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].buff_stack().unwrap().count, 2);
    }
}
