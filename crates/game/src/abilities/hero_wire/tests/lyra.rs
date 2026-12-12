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
            && f.slots[0] == 16
        {
            assert_eq!(
                (f.profile_word, f.values, f.slots),
                (0x4a1d_b8d6, [0.], [16, 16, 21])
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
