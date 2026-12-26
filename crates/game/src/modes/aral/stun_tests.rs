use super::*;
use crate::host::manager::Rooms;
use halcyon_protocol::{HeroSpawnBody, Opcode};
use halcyon_sim::BasicItem;
use halcyon_types::{MatchHost, Reservation};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

#[test]
fn a_delayed_windup_end_belongs_only_to_the_previous_witnessed_sweep() {
    let cancel = |reference| {
        CancelAbilityBody {
            actor: 1505,
            reference,
            cancel_shared: 0,
            is_item: 0,
        }
        .encode()
    };
    let mut seen = Witnesses::default();
    let original = vec![cancel(3), cancel(4)];
    let mut next = original.clone();
    seen.retire_windups(21, &mut next);
    assert_eq!(next, original);
    seen.sweep(20, &[cancel(3)]);
    seen.retire_windups(21, &mut next);
    assert_eq!(next, [cancel(4)]);
    let mut later = original.clone();
    seen.retire_windups(22, &mut later);
    assert_eq!(later, original);
}

fn stun() -> ActiveSimBuff {
    ActiveSimBuff {
        target: 1,
        source: 5,
        kind: SimBuffKind::Stun,
        instance: 0x126e,
        remaining_seconds: 0.5,
        stacks: 1,
    }
}

// Exercise the same grant and reconciliation passes as the room tick,
// keeping the movement and cancellation records supplied by each test.
fn collect(room: &mut Room, events: &[Event], frames: &mut [SeatTickFrame]) {
    collect_with_cleanup(room, events, frames, &Interruptions::default());
}

fn collect_with_cleanup(
    room: &mut Room,
    events: &[Event],
    frames: &mut [SeatTickFrame],
    interruptions: &Interruptions,
) {
    let plan = contacts::Plan::prepare(room, events);
    for step in plan.iter() {
        if let contacts::Step::Project(p) = step {
            for (i, frame) in frames.iter_mut().enumerate() {
                let viewer = &room.world.entities[i];
                let seat = &room.seats[i];
                let generation = seat
                    .gameplay_peer()
                    .filter(|_| seat.scene_events_ready())
                    .map(|peer| peer.generation);
                p.seat(
                    &room.world,
                    &mut room.scene_views[i],
                    i,
                    generation,
                    |id| viewer.id == id || room.visible[usize::from(viewer.team)].contains(&id),
                    &mut frame.phase4_impacts_health,
                );
            }
        }
    }
    collect_plan(room, &plan, frames, interruptions);
}

fn room_test(run: impl FnOnce(&mut Room)) {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: players.clone(),
            teams: Vec::new(),
            mode: "casual_aral".into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    let mut streams = Vec::new();
    for (index, player) in players.iter().enumerate() {
        let (tx, rx) = mpsc::channel(16);
        room.attach(*player, tx, watch::channel(false).0).unwrap();
        let actor = 1500 + index as u32;
        for frame in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            Message::known(
                Opcode::ConfirmSceneOwner,
                [actor.to_be_bytes().as_slice(), &[1, 0]].concat(),
            ),
            Message::known(Opcode::SceneReadyConfirm, [0; 6]),
        ] {
            room.seats[index].preamble.observe(&frame, actor);
        }
        room.seats[index].world_actor_written = true;
        streams.push(rx);
    }
    room.phase(crate::RoomPhase::Running);
    room.world.entities[0].type_id = 273;
    room.world.entities[4].type_id = 413;
    for seen in &mut room.visible {
        seen.insert(stun().source);
    }
    run(&mut room);
}

fn application(m: &Message) -> halcyon_protocol::BuffPrefix {
    let Ok(halcyon_protocol::Fields::BuffApplication(b)) = m.fields() else {
        panic!("expected stun, got {m:?}")
    };
    b.prefix
}

#[tokio::test]
async fn carried_step_precedes_the_overlapping_stun_marker() {
    use halcyon_sim::{AbilitySlot, CastTarget, Command, LifecycleEvent};
    crate::abilities::aral_input_tests::aral(EntityTemplate::Grumpjaw, |room, _| {
        room.world.entities.set_ability_ranks(0, [2, 2, 1]);
        room.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Entity(2),
                },
            )
            .unwrap();
        assert!((0..40).any(|_| {
            room.world.step();
            room.world
                .active_actor_buffs(2)
                .iter()
                .any(|b| b.kind == SimBuffKind::GrumpjawEaten)
        }));
        let pos = Position { x: 2., y: 4. };
        let lock = marker(ActiveSimBuff {
            source: 1,
            target: 2,
            ..stun()
        });
        for visible in [false, true] {
            let actor = room.scene_views[0].mirror.get_mut(2).unwrap();
            actor.visible = visible;
            actor.last_known_pos = Position { x: 0., y: 4. };
            let mut frames = [SeatTickFrame::default()];
            frames[0].phase4_impacts_health.push(lock.clone());
            projection::finish(
                room,
                &[Event::Lifecycle(LifecycleEvent::Move {
                    id: 2,
                    position: pos,
                })],
                &mut frames,
            );
            let [frame] = frames;
            let mut expected = Vec::new();
            if visible {
                expected.push(Message::position(1501, pos.x, pos.y));
            }
            expected.push(lock.clone());
            assert_eq!(frame.into_combined(), expected);
        }
    });
}

#[tokio::test]
async fn reappearing_attacker_reopens_only_an_expired_seat_lock() {
    room_test(|room| {
        let first = stun();
        let second = ActiveSimBuff {
            instance: first.instance + 1,
            ..first
        };
        for elapsed in [9, 10] {
            let tick = room.world.tick;
            let view = &mut room.scene_views[0];
            view.declarations(&[
                HeroSpawnBody::new(273, 0, 1500, 1, 14).encode(),
                HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
            ]);
            view.aral_stuns.forget(first.target);
            view.aral_stuns.remember(first.target, first.instance);
            view.aral_stuns
                .deadline(first.target, first.instance, tick, first.remaining_seconds);
            room.world.tick += elapsed;
            let mut frames = [SeatTickFrame::default()];
            collect(
                room,
                &[
                    CombatEvent::StunMarker { buff: second }.into(),
                    CombatEvent::BuffRemoved {
                        target: first.target,
                        instance: first.instance,
                        timed_out: false,
                    }
                    .into(),
                ],
                &mut frames,
            );
            let batch = &frames[0].phase4_impacts_health;
            assert_eq!(batch[0], marker(second));
            if elapsed == 10 {
                assert!(batch.starts_with(&opening(&room.world, second).unwrap()));
            } else {
                assert!(batch[1].is(Opcode::CancelBuff));
            }
        }
    });
}

#[tokio::test]
async fn reveal_and_reapplication_share_only_the_same_live_handle() {
    room_test(|room| {
        let compact = |instance, seconds| {
            let mut prefix = application(&marker(stun()));
            prefix.definition = BuffDefinition::Silence.as_raw();
            prefix.instance = instance;
            prefix.set_duration(seconds);
            BuffApplication {
                prefix,
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let mut frames = [SeatTickFrame::default()];
        let old = compact(42, 0.05);
        let other = compact(43, 0.05);
        let renewed = compact(42, 0.1);
        frames[0].phase1_declare_aoi.extend([old, other.clone()]);
        frames[0].phase5_cleanup_clock.push(renewed.clone());
        collect(room, &[], &mut frames);
        assert_eq!(frames[0].phase1_declare_aoi, [other]);
        assert_eq!(frames[0].phase5_cleanup_clock, [renewed]);
    });
}

#[tokio::test]
async fn reveal_restores_hp_only_after_public_sight_returns() {
    use halcyon_protocol::{ActorResource, ResourceChange, VisibilityBody};
    room_test(|room| {
        let team = room.world.entities[0].team;
        room.world.entities[4].team = 1 - team;
        let pos = room.world.entities.position(0);
        room.world.entities.set_position(4, pos);
        room.world.entities.set_hp(4, 450.);
        room.scene_views[0].declarations(&[HeroSpawnBody::new(413, 0, 1504, 2, 18).encode()]);
        for mask in [VisibilityBody::MASK_HIDDEN, VisibilityBody::MASK_FULL] {
            let mut frames = [SeatTickFrame::default()];
            frames[0].phase1_declare_aoi.extend([
                Message::position(1504, pos.x, pos.y),
                Message::actor_visibility(
                    1504,
                    team + 1,
                    VisibilityBody::VISIBILITY_BIT_NORMAL,
                    [mask, 0],
                ),
            ]);
            collect(room, &[], &mut frames);
            let restores = &frames[0].phase5_cleanup_clock;
            if mask == VisibilityBody::MASK_HIDDEN {
                assert!(restores.is_empty());
            } else {
                assert_eq!(restores.len(), 1);
                let hp = ResourceChange::read(&restores[0]).unwrap();
                assert_eq!(
                    (hp.actor, hp.resource(), hp.set_mode, hp.value),
                    (1504, ActorResource::Hp, 1, 450.)
                );
            }
        }
    });
}

#[tokio::test]
async fn interrupted_minion_swing_keeps_the_stun_position_once() {
    use halcyon_protocol::{EntitySpawnBody, PlayTargetAbilityBody};
    room_test(|room| {
        let victim = &mut room.world.entities[6];
        victim.kind = Kind::Minion;
        victim.type_id = EntityTemplate::RangedMinion.as_raw();
        let target = victim.id;
        let actor = wire_id(target).into();
        let buff = ActiveSimBuff { target, ..stun() };
        let group = opening(&room.world, buff).unwrap();
        let play = PlayTargetAbilityBody {
            actor,
            target: 1500,
            selector: 0,
        }
        .encode();
        let view = &mut room.scene_views[0];
        view.declarations(&[EntitySpawnBody::new(287, 0, actor, 80, 1).encode()]);
        let mut frame = SeatTickFrame::default();
        frame
            .phase3_cast_launch
            .extend([play.clone(), group[1].clone()]);
        frame.phase4_impacts_health.push(marker(buff));
        interrupt(
            &mut frame,
            group.clone(),
            None,
            target,
            view,
            room.world.tick,
            0,
        );
        assert_eq!(frame.phase3_cast_launch, [play]);
        assert_eq!(frame.phase4_impacts_health, group);
    });
}

#[tokio::test]
async fn clipped_knockback_uses_lane_elevation_without_overwriting_known_height() {
    use halcyon_protocol::ForcedMove;
    room_test(|room| {
        room.world
            .install_map_data(halcyon_data::GameData::builtin())
            .unwrap();
        let goal = Position { x: -86.13, y: 5.49 };
        let height = room.world.dash_height(goal).unwrap();
        assert_ne!(height, 0.);
        let movement = |y| {
            ForcedMove {
                actor: 1500,
                speed: 24.,
                mode: ForcedMoveMode::Knockback,
                destination: [goal.x, y, goal.y],
            }
            .encode_padded()
        };
        let mut frames = [SeatTickFrame::default()];
        frames[0]
            .phase2_movement
            .extend([movement(0.), movement(1.)]);
        collect(room, &[], &mut frames);
        assert_eq!(frames[0].phase2_movement, [movement(height), movement(1.)]);
    });
}

#[tokio::test]
async fn arcane_fire_tracks_rank_across_seats_without_retiming_another_grant() {
    room_test(|room| {
        room.world.entities[0].type_id = EntityTemplate::Adagio.as_raw();
        let cast = Event::Combat(CombatEvent::Cast {
            source: 1,
            slot: halcyon_sim::AbilitySlot::A,
            target: halcyon_sim::CastTarget::SelfCast,
            projectiles: Vec::new(),
        });
        // 1101a101, 559.1s. Two rank-five burns still tick at 566.1s.
        let original = Message::known(
            Opcode::ApplyBuffCompact,
            [
                0, 0, 5, 223, 0, 0, 5, 220, 0x42, 0, 0, 0, 0x63, 0xfa, 1, 0x83,
            ],
        );
        for (rank, expected) in [(1, 5.), (4, 6.5), (5, 7.)] {
            room.world.entities.set_ability_ranks(0, [rank, 0, 0]);
            let mut frames = [SeatTickFrame::default(), SeatTickFrame::default()];
            frames[0]
                .phase3_cast_launch
                .extend([original.clone(), marker(stun())]);
            frames[1].phase4_impacts_health.push(original.clone());
            collect(room, std::slice::from_ref(&cast), &mut frames);
            let mut prefix = application(&original);
            prefix.set_duration(expected);
            assert_eq!(application(&frames[0].phase3_cast_launch[0]), prefix);
            assert_eq!(application(&frames[1].phase4_impacts_health[0]), prefix);
            assert_eq!(frames[0].phase3_cast_launch[1], marker(stun()));
        }
    });
}

fn observed_stun(prefix: BuffPrefix) -> ActiveSimBuff {
    let offset = u32::from(wire_id(0));
    ActiveSimBuff {
        target: prefix.target - offset,
        source: prefix.source - offset,
        instance: prefix.instance,
        remaining_seconds: prefix.duration(),
        kind: SimBuffKind::Stun,
        stacks: 1,
    }
}

#[tokio::test]
async fn four_lance_spear_overlaps_emit_an_independent_marker_only_for_witnesses() {
    let samples = super::super::fixtures::indexed(include_str!("fixtures/varya_stuns.tsv"))
        .map(|(_, index, message)| (index, message))
        .collect::<std::collections::BTreeMap<_, _>>();
    room_test(|room| {
        for (initial, second) in [
            (46617, 46742),
            (53503, 53679),
            (75916, 76231),
            (87622, 87680),
        ] {
            let primary = observed_stun(application(&samples[&initial]));
            let prefix = application(&samples[&second]);
            let overlay = observed_stun(prefix);
            assert_eq!(primary.target, overlay.target);
            assert_ne!(primary.instance, overlay.instance);
            assert_ne!(primary.source, overlay.source);
            assert!(samples[&(initial + 1)].is(Opcode::MoveToCorrection));
            assert!(samples[&(second + 1)].is(Opcode::HealthImpact));
            let events = [Event::Combat(CombatEvent::StunMarker { buff: overlay })];
            let plan = contacts::Plan::prepare(room, &events);
            for source_seen in [false, true] {
                let mut viewer = View::default();
                let mut observer = View::default();
                let seats = [
                    (273, prefix.target, 14),
                    (275, 1505, 15),
                    (413, prefix.source, 18),
                ];
                for (template, actor, slot) in seats {
                    if actor == prefix.source && !source_seen {
                        continue;
                    }
                    let batch = [HeroSpawnBody::new(template, 0, actor, 1, slot).encode()];
                    viewer.declarations(&batch);
                    observer.declarations(&batch);
                }
                let mut sent = Vec::new();
                let mut seen = Vec::new();
                for step in plan.iter() {
                    let contacts::Step::Project(action) = step else {
                        panic!("unprojected overlap")
                    };
                    action.seat(&room.world, &mut viewer, 0, Some(1), |_| true, &mut sent);
                    action.observer(&mut observer, true, &mut seen);
                }
                assert_eq!(sent, seen);
                if source_seen {
                    assert_eq!(sent.len(), 1);
                    assert_eq!(application(&sent[0]), prefix);
                    assert_eq!(sent[0].opcode, samples[&second].opcode);
                } else {
                    assert!(sent.is_empty());
                    assert!(viewer.aral_stuns.0.is_empty());
                }
            }
        }
    });
}

#[tokio::test]
async fn reconnect_tracks_each_stun_and_retires_only_its_own_instance() {
    room_test(|room| {
        let target = HeroSpawnBody::new(273, 0, 1500, 1, 14).encode();
        let first = stun();
        let second = ActiveSimBuff {
            source: 6,
            instance: 0x126f,
            remaining_seconds: 1.,
            ..first
        };
        let mut snapshot = vec![
            target,
            HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
            HeroSpawnBody::new(413, 0, 1505, 2, 19).encode(),
        ];
        for buff in [first, second] {
            crate::replication::mirror::encode_active_sim_buff(&buff, &mut snapshot);
        }
        room.scene_views[0].restore_scene(&room.world, &snapshot);
        assert_eq!(room.scene_views[0].aral_stuns.0.len(), 2);
        for (buff, expected) in [(second, 1), (second, 0), (first, 1), (first, 0)] {
            let event = Event::Combat(CombatEvent::BuffRemoved {
                target: buff.target,
                instance: buff.instance,
                timed_out: false,
            });
            let mut frames = vec![SeatTickFrame::default(); super::super::SEATS];
            collect(room, &[event], &mut frames);
            assert_eq!(frames[0].phase4_impacts_health.len(), expected);
            if expected == 1 {
                let message = &frames[0].phase4_impacts_health[0];
                assert!(message.is(Opcode::CancelBuff));
                let expected = BuffMutation {
                    target: u32::from(wire_id(buff.target)),
                    instance: buff.instance,
                    change: BuffChange::Cancel,
                    padding: &[],
                }
                .to_message()
                .unwrap();
                assert_eq!(message, &expected);
            }
            assert!(
                frames[1..]
                    .iter()
                    .all(|f| f.phase4_impacts_health.is_empty())
            );
        }
        assert!(room.scene_views[0].aral_stuns.0.is_empty());
    });
}

#[tokio::test]
async fn lane_contact_interrupts_once_and_forgets_grants_on_timeout_or_slot_reuse() {
    use halcyon_protocol::EntitySpawnBody;
    use halcyon_sim::ProjectileId;
    room_test(|room| {
        let victim = &mut room.world.entities[6];
        victim.kind = Kind::Minion;
        victim.type_id = EntityTemplate::RangedMinion.as_raw();
        let target = victim.id;
        let actor = u32::from(wire_id(target));
        let minion = EntitySpawnBody::new(287, 0, actor, 80, 1).encode();
        let source = HeroSpawnBody::new(413, 0, 1504, 2, 18).encode();
        let known = [source.clone(), minion.clone()];
        let first = ActiveSimBuff { target, ..stun() };
        let second = ActiveSimBuff {
            instance: first.instance + 1,
            ..first
        };
        let events = [
            CombatEvent::BuffApplied {
                buff: first,
                projectile: Some(ProjectileId::Hero(9)),
            }
            .into(),
            CombatEvent::StunMarker { buff: second }.into(),
        ];
        let plan = contacts::Plan::prepare(room, &events);
        let mut observer = View::default();
        observer.declarations(&known);
        let mut seen = Vec::new();
        room.scene_views[0].declarations(&known);
        room.scene_views[1].declarations(std::slice::from_ref(&minion));
        let mut frames = [SeatTickFrame::default(), SeatTickFrame::default()];
        for step in plan.iter() {
            if let contacts::Step::Project(p) = step {
                p.observer(&mut observer, true, &mut seen);
                for (seat, frame) in frames.iter_mut().enumerate() {
                    p.seat(
                        &room.world,
                        &mut room.scene_views[seat],
                        seat,
                        Some(1),
                        |_| true,
                        &mut frame.phase4_impacts_health,
                    );
                }
            }
        }
        finish_observer(
            &room.world,
            &plan,
            &mut observer,
            &Interruptions::default(),
            &mut seen,
        );
        collect_plan(room, &plan, &mut frames, &Interruptions::default());
        let [witness, hidden] = frames;
        let mut expected = opening(&room.world, first).unwrap();
        expected.push(marker(second));
        assert_eq!(witness.into_combined(), expected);
        assert_eq!(seen, expected);
        assert!(hidden.into_combined().is_empty());
        assert!(room.scene_views[1].aral_stuns.0.is_empty());
        assert_eq!(room.scene_views[0].aral_stuns.0.len(), 2);
        let mut frames = [SeatTickFrame::default()];
        collect(
            room,
            &[CombatEvent::BuffRemoved {
                target,
                instance: first.instance,
                timed_out: true,
            }
            .into()],
            &mut frames,
        );
        assert!(frames[0].phase4_impacts_health.is_empty());
        assert_eq!(room.scene_views[0].aral_stuns.0.len(), 1);
        room.scene_views[0]
            .declarations(&[EntitySpawnBody::new(287, 0, actor + 300, 80, 1).encode()]);
        assert!(room.scene_views[0].aral_stuns.0.is_empty());
        assert!(!room.scene_views[0].knows(target));
        let mut snapshot = known.to_vec();
        snapshot.push(marker(second));
        let mut restored = View::default();
        restored.restore_scene(&room.world, &snapshot);
        assert_eq!(restored.aral_stuns.0.len(), 1);
        assert!(restored.release_effect(target));
        assert!(restored.aral_stuns.0.is_empty());
        // A partial observer scene may lose the target, or its source,
        // when the slot allocator cannot fit the original declaration.
        for declaration in [minion, source] {
            let mut partial = View::default();
            partial.restore_scene(&room.world, &[declaration, marker(first)]);
            assert!(partial.aral_stuns.0.is_empty());
        }
    });
}

#[tokio::test]
async fn structure_stun_markers_never_authorize_an_update_on_an_observer() {
    use halcyon_protocol::EntitySpawnBody;
    room_test(|room| {
        let tower = room
            .world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Tower)
            .unwrap();
        let buff = ActiveSimBuff {
            target: tower.id,
            ..stun()
        };
        let mut observer = View::default();
        let declarations = [
            HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
            EntitySpawnBody::new(tower.type_id.into(), 0, wire_id(tower.id).into(), 8, 1).encode(),
        ];
        observer.declarations(&declarations);
        let mut seen = Vec::new();
        Contact::mark(&room.world, buff).observer(
            &mut observer,
            true,
            &Interruptions::default(),
            &mut seen,
        );
        assert_eq!(seen, [marker(buff)]);
        observer.declarations(&seen);
        assert!(observer.aral_stuns.0.is_empty());
        observer.restore_scene(&room.world, &seen);
        assert!(observer.aral_stuns.0.is_empty());
    });
}

#[tokio::test]
async fn only_live_lane_minions_cancel_the_measured_non_item_slots() {
    room_test(|room| {
        room.world.entities[0].kind = Kind::Minion;
        for (template, count) in [(287, 4), (288, 4), (289, 5)] {
            room.world.entities[0].type_id = template;
            let messages = opening(&room.world, stun()).unwrap();
            assert_eq!(messages.len(), count + 2);
            assert_eq!(
                &messages[0].body[..16],
                &[0, 0, 5, 220, 0, 0, 5, 224, 0x38, 0, 0, 0, 0x12, 0x6e, 0, 22]
            );
            assert!(messages[1].is(Opcode::MoveToCorrection));
            for (i, msg) in messages[2..].iter().enumerate() {
                assert!(msg.is(Opcode::CancelAbility));
                assert_eq!(&msg.body[..10], &[0, 0, 5, 220, 0, 0, 0, i as u8, 0, 0]);
            }
        }
        room.world.entities[0].type_id = 292;
        assert!(opening(&room.world, stun()).is_none());
        room.world.entities[0].type_id = 287;
        room.world.entities.set_hp(0, 0.);
        assert!(opening(&room.world, stun()).is_none());
    });
}

#[tokio::test]
async fn lane_stun_and_knockback_keep_independent_positions_in_either_order() {
    room_test(|room| {
        let victim = &mut room.world.entities[6];
        victim.kind = Kind::Minion;
        victim.type_id = EntityTemplate::RangedMinion.as_raw();
        let target = victim.id;
        let actor = wire_id(target);
        let group = opening(&room.world, ActiveSimBuff { target, ..stun() }).unwrap();
        let kick = halcyon_protocol::ForcedMove {
            actor: actor.into(),
            speed: 22.,
            destination: [-62., 0., 13.],
            mode: ForcedMoveMode::Knockback,
        }
        .encode_padded();
        let origin = Message::position(actor, -63., 8.);
        for stun_first in [true, false] {
            let mut frame = SeatTickFrame::default();
            // Also force an unrelated same-tick deduplication pass.
            frame.phase2_movement.extend([
                Message::position(2222, 3., 2.),
                Message::position(2222, 4., 2.),
            ]);
            let motion = vec![kick.clone(), origin.clone()];
            let sequence = if stun_first {
                [group.clone(), motion].concat()
            } else {
                [motion, group.clone()].concat()
            };
            frame.phase2_movement.extend(sequence.clone());
            let out = frame.into_combined();
            assert_eq!(&out[1..], sequence);
        }
    });
}

#[tokio::test]
async fn a_same_tick_stun_does_not_infer_a_delay_from_the_caster_or_slide() {
    use halcyon_protocol::{EntitySpawnBody, ForcedMove};
    use halcyon_sim::Position;
    room_test(|room| {
        let team = room.world.entities[0].team;
        let victim = &mut room.world.entities[6];
        victim.kind = Kind::Minion;
        victim.type_id = EntityTemplate::RangedMinion.as_raw();
        victim.team = team;
        let target = victim.id;
        let actor = u32::from(wire_id(target));
        let tick = room.world.tick;
        let origin = Position { x: -39.5, y: 4.5 };
        let end = Position {
            x: -34.934,
            y: 3.581,
        };
        room.world.entities.set_position(6, end);
        room.world.entities[4].type_id = EntityTemplate::Inara.as_raw();
        room.visible[usize::from(team)].insert(target);
        let view = &mut room.scene_views[0];
        view.declarations(&[
            EntitySpawnBody::new(287, 0, actor, 80, team).encode(),
            HeroSpawnBody::new(440, 0, 1504, 2, 18).encode(),
        ]);
        view.mirror.mark_forced_move(
            target,
            ForcedMoveKind::Knockback,
            origin,
            end,
            30.,
            0.155,
            tick,
        );
        let events = [
            Event::Combat(CombatEvent::ForcedMove {
                actor: target,
                source: 5,
                kind: ForcedMoveKind::Knockback,
                lock: None,
                origin,
                destination: end,
                speed: 30.,
                height: 0.,
                duration_seconds: 0.155,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff { target, ..stun() },
            }),
        ];
        let mut frames = [SeatTickFrame::default()];
        let movement = ForcedMove {
            actor,
            speed: 30.,
            destination: [end.x, 0., end.y],
            mode: ForcedMoveMode::Knockback,
        }
        .encode_padded();
        frames[0].phase2_movement.push(movement.clone());
        collect(room, &events, &mut frames);
        let [frame] = frames;
        let anchor = Message::position(wire_id(target), origin.x, origin.y);
        let actual = frame.into_combined();
        assert_eq!(
            &actual[..4],
            [
                movement,
                anchor.clone(),
                marker(ActiveSimBuff { target, ..stun() }),
                anchor
            ]
        );
        assert_eq!(actual.len(), 8);
        for (selector, message) in actual[4..].iter().enumerate() {
            assert!(message.is(Opcode::CancelAbility));
            let body = CancelAbilityBody::read_exact_or_padded(&message.body).unwrap();
            assert_eq!((body.actor, body.reference), (actor, selector as u32));
        }
        // An immediate grant does not schedule a second interruption.
        room.world.tick += 4;
        let mut frames = [SeatTickFrame::default()];
        collect(room, &[], &mut frames);
        let [frame] = frames;
        assert!(frame.into_combined().is_empty());
    });
}

#[test]
fn all_observed_controllers_cancel_through_the_final_attack_selector() {
    use halcyon_protocol::{ConsumeItemBody, ItemGrantBody, ItemStack, ItemStacks};
    use std::collections::BTreeMap;

    // The excerpt keeps the original server ordinals. Only the first
    // three words of each declaration are needed to identify controllers.
    let rows = super::super::fixtures::indexed(include_str!("fixtures/stun_groups.tsv"))
        .map(|(game, index, m)| ((game, index), m))
        .collect::<BTreeMap<_, _>>();
    let mut declarations = BTreeMap::new();
    let mut inventories = BTreeMap::<_, ItemStacks>::new();
    let (mut heroes, mut lanes, mut markers, mut cancellations) = (0, 0, 0, 0);
    for (&(game, row), m) in &rows {
        match m.known_opcode().unwrap() {
            Opcode::EntitySpawn | Opcode::HeroSpawn => {
                let ([template, _, actor], []) = m.body.as_chunks::<4>() else {
                    panic!()
                };
                let template = u16::try_from(u32::from_be_bytes(*template)).unwrap();
                let kind = if m.is(Opcode::HeroSpawn) {
                    Kind::Hero
                } else {
                    match EntityTemplate::from_raw(template).unwrap() {
                        EntityTemplate::VainCrystalHome3v3 => Kind::Crystal,
                        EntityTemplate::Turret | EntityTemplate::VainTurret => Kind::Tower,
                        _ => Kind::Minion,
                    }
                };
                let key = (game, u32::from_be_bytes(*actor));
                declarations.insert(key, (kind, template));
                inventories.insert(key, ItemStacks::new());
            }
            Opcode::ItemGrant => {
                let (grant, _) = ItemGrantBody::read_with_padding(&m.body).unwrap();
                grant
                    .apply_to(inventories.get_mut(&(game, grant.actor)).unwrap())
                    .unwrap();
            }
            Opcode::ConsumeItem => {
                let (use_one, _) = ConsumeItemBody::read_with_padding(&m.body).unwrap();
                assert!(use_one.apply_to(inventories.get_mut(&(game, use_one.actor)).unwrap()));
            }
            Opcode::ItemActivated => {
                if let Some((actor, instance)) = m.self_targeted_item() {
                    ItemStack::consume_self_targeted(
                        inventories.get_mut(&(game, actor)).unwrap(),
                        instance,
                    );
                }
            }
            Opcode::ApplyBuffCompact => {
                let grant = application(m);
                let key = (game, grant.target);
                let (kind, template) = declarations[&key];
                let buff = observed_stun(grant);
                let next = &rows[&(game, row + 1)];
                if next.is(Opcode::HealthImpact) {
                    assert!(
                        matches!(kind, Kind::Tower | Kind::Crystal)
                            || game == 0 && kind == Kind::Hero
                    );
                    let mut actual = marker(buff);
                    actual.pad_transport_body();
                    assert_eq!(&actual, m);
                    markers += 1;
                    continue;
                }
                assert!(next.is(Opcode::MoveToCorrection));
                let pos = PositionBody::read_body(&next.body).unwrap();
                let held = inventories[&key]
                    .iter()
                    .rev()
                    .map(|(&instance, stack)| AralItem {
                        instance,
                        template: stack.template,
                        stacks: stack.count.try_into().unwrap(),
                    });
                let batch = controller(buff, kind, template, Position { x: pos.x, y: pos.y }, held)
                    .unwrap();
                let mut index = row;
                for mut actual in batch {
                    if actual.is(Opcode::CancelAbility) {
                        // Ylva and Amael finish a charge before selector zero.
                        if rows[&(game, index)].is(Opcode::CancelBuff) {
                            assert!(rows[&(game, index + 1)].is(Opcode::CancelBuff));
                            assert!(rows[&(game, index + 2)].is(Opcode::ModifyCooldown));
                            index += 3;
                        }
                        cancellations += 1;
                    }
                    actual.pad_transport_body();
                    assert_eq!(actual, rows[&(game, index)], "{game} #{index}");
                    index += 1;
                }
                assert!(
                    !rows
                        .get(&(game, index))
                        .is_some_and(|e| e.is(Opcode::CancelAbility))
                );
                match kind {
                    Kind::Hero => heroes += 1,
                    Kind::Minion => lanes += 1,
                    _ => panic!("structure interrupted"),
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        (heroes, lanes, markers, cancellations),
        (73, 41, 22, 950 + 182 + 202)
    );
}

#[tokio::test]
async fn current_usable_inventory_handles_replace_consumed_ones() {
    room_test(|room| {
        let handles = |room: &Room| {
            opening(&room.world, stun())
                .unwrap()
                .into_iter()
                .filter(|m| m.is(Opcode::CancelAbility) && m.body[9] == 1)
                .map(|m| u32::from_be_bytes(m.body[4..8].try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        let boots = room
            .world
            .purchase(1, BasicItem::SprintBoots)
            .unwrap()
            .granted
            .instance;
        room.world.purchase(1, BasicItem::WeaponBlade).unwrap();
        assert_eq!(handles(room), [2000, 2001, boots]);
        let upgraded = room
            .world
            .purchase(1, BasicItem::TravelBoots)
            .unwrap()
            .granted
            .instance;
        assert_eq!(handles(room), [2000, 2001, upgraded]);
        room.world.entities.set_gold(0, 50_000);
        let fountain = room
            .world
            .purchase(1, BasicItem::FountainOfRenewal)
            .unwrap()
            .granted
            .instance;
        let journey = room
            .world
            .purchase(1, BasicItem::JourneyBoots)
            .unwrap()
            .granted
            .instance;
        assert!(room.world.reorder_aral_items(1, [0, 1]));
        assert_eq!(handles(room), [2000, 2001, fountain, journey]);
        // ARAL 08 #19027 includes Flaregun instance 2004. Its other uses
        // in the same inventory do not consume the physical item.
        for template in [518, 485, 487, 488, 489, 493, 497] {
            assert!(
                AralItem {
                    template,
                    stacks: 1,
                    instance: 2100,
                }
                .has_activation()
            );
        }
        assert!(
            !AralItem {
                template: 481,
                stacks: 1,
                instance: u32::MAX
            }
            .has_activation()
        );
    });
}

#[tokio::test]
async fn stun_replaces_only_the_matching_interrupted_cast_on_its_receivers() {
    room_test(|room| {
        room.world.entities[0].type_id = 285;
        let target = HeroSpawnBody::new(285, 0, 1500, 1, 14).encode();
        let source = HeroSpawnBody::new(413, 0, 1504, 2, 18).encode();
        room.scene_views[0].declarations(&[target.clone(), source]);
        room.scene_views[1].declarations(&[target]);
        let events = [
            Event::Combat(CombatEvent::CastCancelled {
                source: 1,
                slot: halcyon_sim::AbilitySlot::A,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            }),
        ];
        let mut frames: Vec<_> = (0..super::super::SEATS)
            .map(|_| SeatTickFrame::default())
            .collect();
        crate::abilities::hero_wire::collect_aral(room, &events, &mut frames);
        let cancel = frames[0]
            .phase5_cleanup_clock
            .iter()
            .find(|m| m.is(Opcode::CancelAbility))
            .unwrap()
            .clone();
        let swing = CancelAbilityBody {
            actor: 1500,
            reference: 7,
            is_item: 0,
            cancel_shared: 0,
        }
        .encode();
        let other = CancelAbilityBody {
            actor: 1504,
            reference: 7,
            is_item: 0,
            cancel_shared: 0,
        }
        .encode();
        for frame in &mut frames[..2] {
            frame
                .phase3_cast_launch
                .extend([swing.clone(), other.clone()]);
        }
        frames[1].phase5_cleanup_clock = vec![cancel.clone()];
        collect(room, &events, &mut frames);
        assert_eq!(frames[1].phase5_cleanup_clock, [cancel]);
        assert_eq!(frames[1].phase3_cast_launch, [swing, other.clone()]);
        assert_eq!(frames[0].phase3_cast_launch, [other]);
        assert!(
            !frames[0]
                .phase5_cleanup_clock
                .iter()
                .any(|m| m.is(Opcode::CancelAbility))
        );
        assert_eq!(
            frames[0].phase4_impacts_health,
            opening(&room.world, stun()).unwrap()
        );
    });
}

#[tokio::test]
async fn spectator_suppresses_individual_cancels_only_after_a_witnessed_sweep() {
    room_test(|room| {
        let mut present = room.test_spectator(&[0, 4]);
        let mut victim = room.test_spectator(&[0]);
        let mut missing = room.test_spectator(&[4]);
        let events = [
            Event::Combat(CombatEvent::AttackSwingCancelled {
                source: 1,
                target: 5,
            }),
            Event::Combat(CombatEvent::CastCancelled {
                source: 1,
                slot: halcyon_sim::AbilitySlot::A,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            }),
            Event::Combat(CombatEvent::CastCancelled {
                source: 5,
                slot: halcyon_sim::AbilitySlot::A,
            }),
        ];
        let plan = contacts::Plan::prepare(room, &events);
        let releases = crate::replication::npc_attack::Releases::prepare(room, &plan, &[], &[]);
        let announcements = room.aral_announcements.prepare(&room.world, &events);
        let observer = room
            .prepare_observers(&plan, &releases, &announcements)
            .unwrap();
        let mut frames = vec![SeatTickFrame::default(); room.seats.len()];
        let reactions = crate::abilities::hero_wire::prepare_aral(room, &plan, &frames);
        room.publish_observer_frame(observer, Some(&reactions));
        crate::abilities::hero_wire::route_aral(room, reactions, &mut frames);
        let drain = |rx: &mut mpsc::Receiver<Batch>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flatten()
                .filter(|m| m.is(Opcode::CancelAbility))
                .map(|m| CancelAbilityBody::read_exact_or_padded(&m.body).unwrap())
                .collect::<Vec<_>>()
        };
        let full = drain(&mut present);
        let omitted = drain(&mut victim);
        let other = drain(&mut missing);
        let expected = opening(&room.world, stun())
            .unwrap()
            .into_iter()
            .filter(|m| m.is(Opcode::CancelAbility))
            .map(|m| CancelAbilityBody::read_exact_or_padded(&m.body).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            full.iter()
                .copied()
                .filter(|c| c.actor == 1500)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(omitted.len(), 2, "keep both individual cancellations");
        assert!(
            omitted
                .iter()
                .all(|c| c.actor == 1500 && expected.contains(c))
        );
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].actor, 1504);
        assert_eq!(
            full.iter()
                .filter(|c| c.actor == 1504)
                .copied()
                .collect::<Vec<_>>(),
            other
        );
    });
}

#[tokio::test]
async fn only_witnesses_get_the_opening_and_the_same_instance_updates() {
    room_test(|room| {
        let target = HeroSpawnBody::new(273, 0, 1500, 1, 14).encode();
        let source = HeroSpawnBody::new(413, 0, 1504, 2, 18).encode();
        let team = usize::from(room.world.entities[0].team);
        let ally = (1..6)
            .find(|&i| usize::from(room.world.entities[i].team) == team)
            .unwrap();
        for (index, view) in room.scene_views.iter_mut().enumerate() {
            view.declarations(std::slice::from_ref(&target));
            if index == 0 || index == ally || usize::from(room.world.entities[index].team) != team {
                view.declarations(std::slice::from_ref(&source));
            }
        }
        room.visible[team].insert(1);
        room.visible[1 - team].remove(&1);
        let receive = |room: &mut Room, event: CombatEvent| {
            let mut frames: Vec<_> = (0..super::super::SEATS)
                .map(|_| SeatTickFrame::default())
                .collect();
            collect(room, &[Event::Combat(event)], &mut frames);
            frames
                .into_iter()
                .map(SeatTickFrame::into_combined)
                .collect::<Vec<_>>()
        };
        let apply = receive(
            room,
            CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            },
        );
        assert_eq!(apply[0].len(), 21);
        assert_eq!(apply[ally], apply[0]);
        assert_eq!(apply.iter().filter(|v| !v.is_empty()).count(), 2);
        let update = || CombatEvent::BuffUpdated {
            target: 1,
            instance: stun().instance,
            remaining_seconds: Some(0.8),
            stacks: None,
        };
        let refreshed = receive(room, update());
        assert_eq!(refreshed[0].len(), 1);
        assert!(refreshed[0][0].is(Opcode::ModifyBuffDuration));
        assert_eq!(refreshed.iter().filter(|v| !v.is_empty()).count(), 2);
        let end = receive(
            room,
            CombatEvent::BuffRemoved {
                target: 1,
                instance: stun().instance,
                timed_out: false,
            },
        );
        assert!(end[ally][0].is(Opcode::CancelBuff));
        assert!(receive(room, update()).iter().all(Vec::is_empty));
    });
}

#[tokio::test]
async fn a_prior_correction_prevents_a_second_snap() {
    room_test(|room| {
        let view = &mut room.scene_views[0];
        view.declarations(&[
            HeroSpawnBody::new(273, 0, 1500, 1, 14).encode(),
            HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
        ]);
        let mut frames = [SeatTickFrame::default()];
        frames[0]
            .phase2_movement
            .push(Message::position(1500, 3., 4.));
        let apply = Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: stun(),
        });
        collect(room, &[apply], &mut frames);
        let [frame] = frames;
        let stream = frame.into_combined();
        assert!(stream[0].is(Opcode::ApplyBuffCompact));
        assert_eq!(stream[1], Message::position(1500, 3., 4.));
        assert!(stream[2].is(Opcode::CancelAbility));
        assert_eq!(
            stream
                .iter()
                .filter(|m| m.is(Opcode::MoveToCorrection))
                .count(),
            1
        );
        assert_eq!(
            stream
                .iter()
                .filter(|m| m.is(Opcode::CancelAbility))
                .count(),
            19
        );
    });
}

#[tokio::test]
async fn a_lane_stun_uses_the_point_reached_on_this_seats_knockback() {
    use halcyon_protocol::{EntitySpawnBody, ForcedMove};
    use halcyon_sim::Position;
    room_test(|room| {
        // ff8a37e1 #60022..23, #60105..10. The ranged minion is 100.45 ms
        // into a 135 ms flight. Its position is still short of the wall.
        let team = room.world.entities[0].team;
        let victim = &mut room.world.entities[6];
        victim.kind = Kind::Minion;
        victim.type_id = EntityTemplate::RangedMinion.as_raw();
        victim.team = team;
        let target = victim.id;
        let actor = wire_id(target);
        let tick = room.world.tick;
        let origin = Position { x: -37.5, y: 5.5 };
        let end = Position {
            x: f32::from_bits(0xc212_f787),
            y: f32::from_bits(0x4067_88bf),
        };
        room.world.entities.set_position(6, end);
        room.world.entities[4].type_id = EntityTemplate::Lance.as_raw();
        room.visible[usize::from(team)].insert(target);
        let view = &mut room.scene_views[0];
        view.declarations(&[
            EntitySpawnBody::new(287, 0, actor.into(), 80, team).encode(),
            HeroSpawnBody::new(275, 0, 1504, 2, 18).encode(),
        ]);
        view.mirror.mark_forced_move(
            target,
            ForcedMoveKind::Knockback,
            origin,
            end,
            15.,
            0.135,
            tick,
        );
        view.mirror.observe_batch(
            &[
                ForcedMove {
                    actor: actor.into(),
                    speed: 15.,
                    destination: [end.x, f32::from_bits(0x3d19_2e1f), end.y],
                    mode: ForcedMoveMode::Knockback,
                }
                .encode_padded(),
                Message::position(actor, origin.x, origin.y),
            ],
            tick,
        );
        room.world.tick += 2;
        let mut frames = [SeatTickFrame::default()];
        collect(
            room,
            &[Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff { target, ..stun() },
            })],
            &mut frames,
        );
        let [frame] = frames;
        let stream = frame.into_combined();
        assert_eq!(stream.len(), 6, "{stream:?}");
        assert!(stream[0].is(Opcode::ApplyBuffCompact));
        assert!(stream[1].is(Opcode::MoveToCorrection));
        let p = PositionBody::read_body(&stream[1].body).unwrap();
        assert_eq!(p.actor, u32::from(actor));
        assert!((p.x - f32::from_bits(0xc213_bf76)).abs() < 0.007);
        assert!((p.y - f32::from_bits(0x4083_46c9)).abs() < 0.007);
        for (i, msg) in stream[2..].iter().enumerate() {
            let cancel = CancelAbilityBody::read_exact_or_padded(&msg.body).unwrap();
            assert_eq!((cancel.actor, cancel.reference), (p.actor, i as u32));
        }
    });
}

#[tokio::test]
async fn a_stationary_knockback_and_a_clipped_dash_still_anchor_their_stun() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Position;
    // Local b98d3255 #15200, #15221. Other projections can place
    // the launch with its hit before the cancellation group is assembled.
    for (kind, speed, distance, duration, elapsed) in [
        (ForcedMoveKind::Knockback, 15., 0., 0., 0),
        (ForcedMoveKind::Dash, 0.03609776, 0.02526843, 0.7, 10),
    ] {
        room_test(|room| {
            let tick = room.world.tick;
            let target = EntityTemplate::Lance.as_raw();
            let source = EntityTemplate::Glaive.as_raw();
            room.world.entities[0].type_id = target;
            room.world.entities[4].type_id = source;
            let mut lance = HeroSpawnBody::new(target.into(), 0, 1500, 1, 14);
            lance.hp = 1000.;
            lance.max_hp = 1000.;
            let view = &mut room.scene_views[0];
            view.declarations(&[
                lance.encode(),
                HeroSpawnBody::new(source.into(), 0, 1504, 2, 18).encode(),
            ]);
            let origin = Position { x: 2., y: 3. };
            let end = Position {
                x: origin.x + distance,
                ..origin
            };
            let mut launch = Vec::new();
            crate::replication::mirror::encode_forced_move(
                &room.world,
                1,
                kind,
                origin,
                end,
                speed,
                0.,
                duration,
                &mut launch,
            );
            let motion = launch[0].forced_move().unwrap();
            if distance > 0. {
                assert_eq!(motion.speed, 6.);
            }
            view.mirror
                .mark_forced_move(1, kind, origin, end, speed, duration, tick);
            if elapsed > 0 {
                view.mirror.observe_batch(&launch, tick);
            }
            room.world.tick += elapsed;
            let mut frames = [SeatTickFrame::default()];
            collect(
                room,
                &[Event::Combat(CombatEvent::BuffApplied {
                    projectile: None,
                    buff: stun(),
                })],
                &mut frames,
            );
            let [frame] = frames;
            let stream = frame.into_combined();
            assert!(stream[0].is(Opcode::ApplyBuffCompact));
            assert_eq!(stream[1], Message::position(1500, end.x, end.y));
            assert!(stream[2..].iter().all(|m| m.is(Opcode::CancelAbility)));
            assert_eq!(stream.len(), 2 + 11 + 2);
        });
    }
}

#[tokio::test]
async fn a_bounce_during_a_timed_dash_does_not_erase_the_stun_anchor() {
    use halcyon_sim::Position;
    room_test(|room| {
        // Local b98d3255 at 497.70 s. The roll takes 12 ticks. Its 0403
        // speed includes terrain height while a t+3 kick reports planar
        // progress. At t+10 the controller is still in flight.
        let start = room.world.tick;
        let origin = Position {
            x: f32::from_bits(0x426b_9706),
            y: f32::from_bits(0xbd26_702f),
        };
        let goal = Position {
            x: f32::from_bits(0x4260_25aa),
            y: f32::from_bits(0x3fbb_9a59),
        };
        let speed = f32::from_bits(0x40ac_70a2);
        let victim = EntityTemplate::Lance.as_raw();
        room.world.entities[0].type_id = victim;
        room.world.entities.set_position(0, goal);
        let mut lance = HeroSpawnBody::new(victim.into(), 0, 1500, 1, 14);
        lance.hp = 1000.;
        lance.max_hp = 1000.;
        lance.position = [origin.x, 0., origin.y];
        let view = &mut room.scene_views[0];
        view.declarations(&[
            lance.encode(),
            HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
        ]);
        let motion = halcyon_protocol::ForcedMove {
            actor: 1500,
            speed,
            destination: [goal.x, f32::from_bits(0x3d19_2e1f), goal.y],
            mode: ForcedMoveMode::Dash,
        };
        let mirror = &mut view.mirror;
        mirror.mark_forced_move(1, ForcedMoveKind::Dash, origin, goal, speed, 0.6, start);
        mirror.observe_batch(
            &[
                motion.encode_padded(),
                Message::position(1500, origin.x, origin.y),
            ],
            start,
        );
        let kick = Position {
            x: f32::from_bits(0x4268_baaf),
            y: f32::from_bits(0x3eab_ffd4),
        };
        assert_ne!(mirror.get(1).unwrap().slide_position(start + 3), Some(kick));
        let (point, expected_motion) = mirror.get(1).unwrap().slide_snapshot(start + 10).unwrap();
        assert_eq!(expected_motion, motion);
        assert_ne!(point, goal);
        mirror.observe_batch(
            &[
                Message::actor_bounce(1500, 6., 5.),
                Message::position(1500, kick.x, kick.y),
            ],
            start + 3,
        );
        room.world.tick += 10;
        let mut frames = [SeatTickFrame::default()];
        collect(
            room,
            &[Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            })],
            &mut frames,
        );
        let [frame] = frames;
        let stream = frame.into_combined();
        assert_eq!(stream[1], Message::position(1500, point.x, point.y));
        assert!(stream[2..].iter().all(|m| m.is(Opcode::CancelAbility)));
        assert_eq!(stream.len(), 2 + 11 + 2);
        let mirror = &mut room.scene_views[0].mirror;
        assert_eq!(
            mirror.get(1).unwrap().slide_snapshot(start + 10),
            Some((point, motion))
        );
        // A real correction one tick later must supersede the route.
        mirror.observe_batch(&[Message::position(1500, kick.x, kick.y)], start + 11);
        assert_eq!(mirror.get(1).unwrap().slide_snapshot(start + 11), None);
    });
}

#[tokio::test]
async fn a_stun_during_an_earlier_dash_cancels_at_the_travelled_point() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Position;
    room_test(|room| {
        // b98d3255 #27716..27717 Glaive catches Lance during his dash.
        // The original #27784 point is 0.29964s into the 0403.
        room.world.tick = 73;
        let tick = room.world.tick;
        let view = &mut room.scene_views[0];
        let target = EntityTemplate::Lance.as_raw();
        let source = EntityTemplate::Glaive.as_raw();
        room.world.entities[0].type_id = target;
        room.world.entities[4].type_id = source;
        let mut lance = HeroSpawnBody::new(u32::from(target), 0, 1500, 1, 14);
        lance.hp = 1000.;
        lance.max_hp = 1000.;
        view.declarations(&[
            lance.encode(),
            HeroSpawnBody::new(u32::from(source), 0, 1504, 2, 18).encode(),
        ]);
        let origin = Position {
            x: f32::from_bits(0xc21a_cf16),
            y: f32::from_bits(0x40d5_f580),
        };
        let end = Position {
            x: f32::from_bits(0xc235_745e),
            y: f32::from_bits(0x410a_62d2),
        };
        let speed = f32::from_bits(0x4139_311a);
        room.world.entities.set_position(0, end);
        view.mirror
            .mark_forced_move(1, ForcedMoveKind::Dash, origin, end, speed, 0.6, tick);
        view.mirror.observe_batch(
            &[
                halcyon_protocol::ForcedMove {
                    actor: 1500,
                    speed,
                    destination: [end.x, 0., end.y],
                    mode: ForcedMoveMode::Dash,
                }
                .encode_padded(),
                Message::position(1500, origin.x, origin.y),
            ],
            tick,
        );
        let mut spectator = room.test_spectator(&[0, 4]);
        let mut partial = room.test_spectator(&[4]);
        room.tick_observers(&[Event::Combat(CombatEvent::ForcedMove {
            actor: 1,
            source: 1,
            kind: ForcedMoveKind::Dash,
            lock: None,
            origin,
            destination: end,
            speed,
            height: 0.,
            duration_seconds: 0.6,
        })]);
        room.world.tick += 6;
        let events = [Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: stun(),
        })];
        room.tick_observers(&events);
        let mut frames = [SeatTickFrame::default()];
        collect(room, &events, &mut frames);
        let [frame] = frames;
        let stream = frame.into_combined();
        assert!(stream[0].is(Opcode::ApplyBuffCompact));
        assert!(stream[1].is(Opcode::MoveToCorrection));
        let corr = PositionBody::read_body(&stream[1].body).unwrap();
        assert_eq!(corr.actor, 1500);
        assert!((corr.x - f32::from_bits(0xc228_1db4)).abs() < 0.005);
        assert!((corr.y - f32::from_bits(0x40f5_5415)).abs() < 0.005);
        assert!(stream[2..].iter().all(|m| m.is(Opcode::CancelAbility)));
        assert_eq!(stream.len(), 2 + 11 + 2);
        let seen = std::iter::from_fn(|| spectator.try_recv().ok())
            .flatten()
            .collect::<Batch>();
        let group = seen.iter().position(|m| m == &stream[0]).unwrap();
        assert_eq!(
            seen.get(group..group + stream.len()),
            Some(stream.as_slice())
        );
        assert!(
            std::iter::from_fn(|| partial.try_recv().ok())
                .flatten()
                .all(|m| m.forced_move().is_none() && m != stream[0])
        );
        let mirror = &mut room.scene_views[0].mirror;
        assert_eq!(mirror.get(1).unwrap().slide_position(tick + 13), None);
        mirror.mark_forced_move(
            1,
            ForcedMoveKind::Knockback,
            end,
            origin,
            15.,
            0.4,
            tick + 7,
        );
        assert_eq!(mirror.get(1).unwrap().slide_position(tick + 7), Some(end));
        mirror.mark_respawn_emitted(1, origin, tick + 8, None);
        assert_eq!(mirror.get(1).unwrap().slide_position(tick + 8), None);
    });
}

#[tokio::test]
async fn launch_and_stun_each_anchor_at_the_origin_in_the_observed_order() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Position;
    // Glaive -> Inara b98d3255 i=15369, Lance -> Alpha ff8a37e1 i=46617.
    for (source, target, stun_first, speed, x, y) in [
        (
            EntityTemplate::Glaive,
            EntityTemplate::Inara,
            true,
            22.,
            0xc21a_7085,
            0x40ce_0e0e,
        ),
        (
            EntityTemplate::Lance,
            EntityTemplate::Alpha,
            false,
            15.,
            0x41a2_fc47,
            0x407d_b7b9,
        ),
    ] {
        room_test(|room| {
            room.world.entities[0].type_id = target.as_raw();
            room.world.entities[4].type_id = source.as_raw();
            let start = Position {
                x: f32::from_bits(x),
                y: f32::from_bits(y),
            };
            let end = Position {
                x: start.x + 4.,
                y: start.y,
            };
            room.world.entities.set_position(0, end);
            let view = &mut room.scene_views[0];
            view.declarations(&[
                HeroSpawnBody::new(target.as_raw().into(), 0, 1500, 1, 16).encode(),
                HeroSpawnBody::new(source.as_raw().into(), 0, 1504, 2, 20).encode(),
            ]);
            view.mirror.mark_forced_move(
                1,
                ForcedMoveKind::Knockback,
                start,
                end,
                speed,
                0.25,
                room.world.tick,
            );
            let knockback = Event::Combat(CombatEvent::ForcedMove {
                actor: 1,
                source: 5,
                kind: ForcedMoveKind::Knockback,
                lock: None,
                origin: start,
                destination: end,
                speed,
                height: 0.,
                duration_seconds: 0.25,
            });
            let apply = Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            });
            let events = if stun_first {
                [apply, knockback]
            } else {
                [knockback, apply]
            };
            let mut spectator = room.test_spectator(&[0, 4]);
            room.tick_observers(&events);
            let mut frames = [SeatTickFrame::default()];
            let launch = halcyon_protocol::ForcedMove {
                actor: 1500,
                speed,
                destination: [end.x, 0., end.y],
                mode: ForcedMoveMode::Knockback,
            }
            .encode_padded();
            frames[0].phase2_movement.push(launch.clone());
            collect(room, &events, &mut frames);
            let [frame] = frames;
            let stream = frame.into_combined();
            let (group, movement) = if stun_first {
                stream.split_at(stream.len() - 2)
            } else {
                (&stream[2..], &stream[..2])
            };
            let origin = Message::position(1500, start.x, start.y);
            assert_eq!(movement, [launch, origin.clone()]);
            assert!(group[0].is(Opcode::ApplyBuffCompact));
            assert_eq!(group[1], origin);
            assert_eq!(group.len(), 2 + 12 + 2);
            let seen = std::iter::from_fn(|| spectator.try_recv().ok())
                .flatten()
                .filter(|m| {
                    m.is(Opcode::ApplyBuffCompact)
                        || m.forced_move().is_some()
                        || m.is(Opcode::MoveToCorrection)
                        || m.is(Opcode::CancelAbility)
                })
                .collect::<Batch>();
            assert_eq!(seen.len(), stream.len(), "{source:?} {seen:?}");
            for (player, spectator) in stream.iter().zip(seen) {
                if let Some(motion) = player.forced_move() {
                    let actual = spectator.forced_move().unwrap();
                    assert_eq!(actual.actor, motion.actor);
                    assert_eq!(actual.speed, motion.speed);
                    assert_eq!(actual.mode, motion.mode);
                    assert_eq!(
                        [actual.destination[0], actual.destination[2]],
                        [end.x, end.y]
                    );
                } else {
                    assert_eq!(*player, spectator);
                }
            }
            for (selector, cancel) in group[2..14].iter().enumerate() {
                assert!(cancel.is(Opcode::CancelAbility));
                assert_eq!(
                    &cancel.body[..10],
                    &[0, 0, 5, 220, 0, 0, 0, selector as u8, 0, 0]
                );
            }
        });
    }
}

#[tokio::test]
async fn a_retained_attacker_slot_does_not_authorize_an_unseen_interruption() {
    room_test(|room| {
        let view = &mut room.scene_views[0];
        view.declarations(&[
            HeroSpawnBody::new(273, 0, 1500, 1, 14).encode(),
            HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
        ]);
        assert!(view.knows(5));
        room.visible[usize::from(room.world.entities[0].team)].remove(&5);
        let charge = BuffMutation {
            target: 1500,
            instance: 0x1255,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap();
        let mut interruptions = Interruptions::default();
        interruptions.open(stun());
        interruptions.active(1).unwrap().push(charge.clone());
        let mut frames = [SeatTickFrame::default()];
        let events = [
            CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            }
            .into(),
            CombatEvent::BuffUpdated {
                target: 1,
                instance: stun().instance,
                remaining_seconds: Some(0.75),
                stacks: None,
            }
            .into(),
        ];
        collect_with_cleanup(room, &events, &mut frames, &interruptions);
        let [frame] = frames;
        assert_eq!(frame.into_combined(), [charge]);
        assert!(room.scene_views[0].aral_stuns.0.is_empty());
    });
}

#[tokio::test]
async fn charge_cleanup_reaches_the_victim_without_declaring_a_hidden_attacker() {
    room_test(|room| {
        room.world.entities[0].type_id = EntityTemplate::Ylva.as_raw();
        let victim =
            HeroSpawnBody::new(EntityTemplate::Ylva.as_raw().into(), 0, 1500, 1, 14).encode();
        room.scene_views[0].declarations(&[victim]);
        assert!(!room.scene_views[0].knows(5));
        let clean = [0x1254, 0x1255].map(|instance| {
            BuffMutation {
                target: 1500,
                instance,
                change: BuffChange::Cancel,
                padding: &[],
            }
            .to_message()
            .unwrap()
        });
        let mut interruptions = Interruptions::default();
        interruptions.open(stun());
        interruptions.active(1).unwrap().extend_from_slice(&clean);
        let mut frames = (0..super::super::SEATS)
            .map(|_| SeatTickFrame::default())
            .collect::<Vec<_>>();
        collect_with_cleanup(
            room,
            &[CombatEvent::BuffApplied {
                projectile: None,
                buff: stun(),
            }
            .into()],
            &mut frames,
            &interruptions,
        );
        assert_eq!(frames.remove(0).into_combined(), clean);
        assert!(frames.into_iter().all(|f| f.into_combined().is_empty()));
        assert!(room.scene_views[0].aral_stuns.0.is_empty());
    });
}

#[tokio::test]
async fn dead_hero_stun_removal_retires_witness_without_cancel_buff() {
    room_test(|room| {
        let buff = stun();
        let mut snapshot = vec![
            HeroSpawnBody::new(273, 0, 1500, 1, 14).encode(),
            HeroSpawnBody::new(413, 0, 1504, 2, 18).encode(),
        ];
        crate::replication::mirror::encode_active_sim_buff(&buff, &mut snapshot);
        let removed = Event::Combat(CombatEvent::BuffRemoved {
            target: buff.target,
            instance: buff.instance,
            timed_out: false,
        });
        for (hp, cancels) in [(500., 1), (0., 0)] {
            room.world.entities.set_hp(0, hp);
            room.scene_views[0].restore_scene(&room.world, &snapshot);
            let view = &room.scene_views[0];
            assert!(view.aral_stuns.contains(buff.target, buff.instance));
            let mut frames = vec![SeatTickFrame::default(); super::super::SEATS];
            collect(room, std::slice::from_ref(&removed), &mut frames);
            let sent = &frames[0].phase4_impacts_health;
            assert_eq!(sent.len(), cancels, "hp {hp}");
            assert!(sent.iter().all(|m| m.is(Opcode::CancelBuff)));
            let view = &room.scene_views[0];
            assert!(!view.aral_stuns.contains(buff.target, buff.instance));
        }
    });
}

#[tokio::test]
async fn same_tick_double_dash_preserves_second_slide_and_stun_correction() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Position;
    room_test(|room| {
        // Reproduces ff8a37e1 t=547.45s -> t=547.60s: Alpha fires Prime Directive
        // dash and Core Charge dash in the same tick, then Varya stuns Alpha 3 ticks later.
        let tick = room.world.tick;
        let view = &mut room.scene_views[0];
        let target = EntityTemplate::Alpha.as_raw();
        let source = EntityTemplate::Varya.as_raw();
        room.world.entities[0].type_id = target;
        room.world.entities[4].type_id = source;
        let mut alpha = HeroSpawnBody::new(u32::from(target), 0, 1500, 1, 14);
        alpha.hp = 1000.;
        alpha.max_hp = 1000.;
        view.declarations(&[
            alpha.encode(),
            HeroSpawnBody::new(u32::from(source), 0, 1504, 2, 18).encode(),
        ]);

        let origin = Position {
            x: -17.605,
            y: 4.358,
        };
        let first_end = Position {
            x: -9.401,
            y: 4.494,
        };
        let first_speed = 41.0242;
        let second_end = Position {
            x: -13.098,
            y: 4.433,
        };
        let second_speed = 16.0;

        view.mirror.mark_forced_move(
            1,
            ForcedMoveKind::Dash,
            origin,
            first_end,
            first_speed,
            0.2,
            tick,
        );
        view.mirror.mark_forced_move(
            1,
            ForcedMoveKind::Dash,
            origin,
            second_end,
            second_speed,
            0.2817,
            tick,
        );
        view.mirror.observe_batch(
            &[
                halcyon_protocol::ForcedMove {
                    actor: 1500,
                    speed: first_speed,
                    destination: [first_end.x, 0.037, first_end.y],
                    mode: ForcedMoveMode::Dash,
                }
                .encode_padded(),
                Message::position(1500, origin.x, origin.y),
                halcyon_protocol::ForcedMove {
                    actor: 1500,
                    speed: second_speed,
                    destination: [second_end.x, 0.037, second_end.y],
                    mode: ForcedMoveMode::Dash,
                }
                .encode_padded(),
                Message::position(1500, origin.x, origin.y),
            ],
            tick,
        );

        room.world.entities.set_position(0, second_end);
        room.world.tick += 3;
        let events = [Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: stun(),
        })];
        let mut frames = [SeatTickFrame::default()];
        collect(room, &events, &mut frames);
        let [frame] = frames;
        let stream = frame.into_combined();
        assert!(stream[0].is(Opcode::ApplyBuffCompact));
        assert!(
            stream[1].is(Opcode::MoveToCorrection),
            "initial stun after same-tick double dash must retain 0x042E correction"
        );
        let corr = PositionBody::read_body(&stream[1].body).unwrap();
        assert_eq!(corr.actor, 1500);
        // 3 ticks at 16.0 u/s = 2.4u along the 4.508u second dash from origin toward second_end.
        let dist = (second_end.x - origin.x).hypot(second_end.y - origin.y);
        let frac = (second_speed * 3.0 / 20.0) / dist;
        let expected_x = origin.x + (second_end.x - origin.x) * frac;
        let expected_y = origin.y + (second_end.y - origin.y) * frac;
        assert!((corr.x - expected_x).abs() < 0.005);
        assert!((corr.y - expected_y).abs() < 0.005);
        assert!(stream[2..].iter().all(|m| m.is(Opcode::CancelAbility)));
    });
}

#[tokio::test]
async fn stun_during_non_horizontal_forced_move_retains_initial_correction() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Position;
    room_test(|room| {
        let tick = room.world.tick;
        let view = &mut room.scene_views[0];
        let target = EntityTemplate::Alpha.as_raw();
        let source = EntityTemplate::Varya.as_raw();
        room.world.entities[0].type_id = target;
        room.world.entities[4].type_id = source;
        let mut alpha = HeroSpawnBody::new(u32::from(target), 0, 1500, 1, 14);
        alpha.hp = 1000.;
        alpha.max_hp = 1000.;
        view.declarations(&[
            alpha.encode(),
            HeroSpawnBody::new(u32::from(source), 0, 1504, 2, 18).encode(),
        ]);
        let landed = Position { x: -12.0, y: 3.5 };
        room.world.entities.set_position(0, landed);
        view.mirror
            .mark_forced_move(1, ForcedMoveKind::Blink, landed, landed, 0.0, 0.0, tick);
        assert!(view.mirror.in_forced_move(1, tick));
        assert_eq!(view.mirror.get(1).unwrap().slide_position(tick), None);

        let events = [Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: stun(),
        })];
        let mut frames = [SeatTickFrame::default()];
        collect(room, &events, &mut frames);
        let [frame] = frames;
        let stream = frame.into_combined();
        assert!(stream[0].is(Opcode::ApplyBuffCompact));
        assert!(stream[1].is(Opcode::MoveToCorrection));
        let corr = PositionBody::read_body(&stream[1].body).unwrap();
        assert_eq!(corr.actor, 1500);
        assert_eq!((corr.x, corr.y), (landed.x, landed.y));
        assert!(stream[2..].iter().all(|m| m.is(Opcode::CancelAbility)));
    });
}

#[test]
fn overlapping_stun_keeps_the_interrupted_slide_origin_with_its_own_launch() {
    use halcyon_protocol::ForcedMove;
    let buff = stun();
    let origin = Position {
        x: -39.350258,
        y: 8.338711,
    };
    let destination = Position { x: -34., y: 7. };
    let events = [Event::Combat(CombatEvent::ForcedMove {
        actor: buff.target,
        source: buff.source,
        kind: ForcedMoveKind::Knockback,
        origin,
        destination,
        speed: 22.,
        height: 0.,
        duration_seconds: 0.25,
        lock: None,
    })];
    let movement = ForcedMove {
        actor: 1500,
        speed: 22.,
        destination: [destination.x, 0., destination.y],
        mode: ForcedMoveMode::Knockback,
    }
    .encode_padded();
    let anchor = Message::position(1500, origin.x, origin.y);
    let interrupted = crate::abilities::hero_wire::packets::apply_buff(
        1500,
        1500,
        1234,
        BuffDefinition::DisplacementInterruption,
        0.5,
    )
    .unwrap();
    let mut frame = SeatTickFrame::default();
    let hits = vec![marker(buff), anchor.clone(), interrupted.clone()];
    frame.phase4_impacts_health.clone_from(&hits);
    anchor_interrupted_slide(&mut frame, &events, 0, buff);
    assert_eq!(frame.phase4_impacts_health, hits);
    frame.phase2_movement.push(movement.clone());
    anchor_interrupted_slide(&mut frame, &events, 0, buff);
    assert_eq!(frame.phase2_movement, [movement, anchor, interrupted]);
    assert_eq!(frame.phase4_impacts_health, [marker(buff)]);
}
