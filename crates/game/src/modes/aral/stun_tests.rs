use super::*;
use crate::host::manager::Rooms;
use halcyon_protocol::{HeroSpawnBody, Opcode};
use halcyon_types::{MatchHost, Reservation};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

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
    run(&mut room);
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
async fn inara_minion_wall_stun_waits_for_the_witnessed_kick_and_expires_if_cleansed() {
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
                origin,
                destination: end,
                speed: 30.,
                height: 0.,
                duration_seconds: 0.155,
            }),
            Event::Combat(CombatEvent::BuffApplied {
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
        assert_eq!(
            frame.into_combined(),
            [
                movement,
                Message::position(wire_id(target), origin.x, origin.y)
            ]
        );
        assert_eq!(room.scene_views[0].landing_stuns.len(), 1);
        let mut frames = [SeatTickFrame::default()];
        room.world.tick += 3;
        collect(room, &[], &mut frames);
        assert_eq!(room.scene_views[0].landing_stuns.len(), 1);
        // The synthetic event has no surviving status in the world.
        room.world.tick += 1;
        collect(room, &[], &mut frames);
        assert!(room.scene_views[0].landing_stuns.is_empty());
        let [frame] = frames;
        assert!(frame.into_combined().is_empty());
    });
}

#[tokio::test]
async fn all_observed_controllers_cancel_through_the_final_attack_selector() {
    room_test(|room| {
        // Counts from the three ARAL previews, independent of the selector table.
        for (template, count) in [
            (273, 17),
            (268, 12),
            (409, 10),
            (266, 10),
            (436, 14),
            (915, 11),
            (285, 10),
            (440, 12),
            (925, 11),
            (243, 11),
            (275, 11),
            (249, 12),
        ] {
            room.world.entities[0].type_id = template;
            let messages = opening(&room.world, stun()).unwrap();
            assert!(messages[0].is(Opcode::ApplyBuffCompact));
            assert_eq!(
                &messages[0].body[..16],
                &[0, 0, 5, 220, 0, 0, 5, 224, 0x38, 0, 0, 0, 0x12, 0x6e, 0, 22]
            );
            assert!(messages[1].is(Opcode::MoveToCorrection));
            assert_eq!(messages.len(), 2 + count + 2, "template {template}");
            for (selector, message) in messages[2..count + 2].iter().enumerate() {
                assert!(message.is(Opcode::CancelAbility));
                assert_eq!(
                    &message.body[..10],
                    &[0, 0, 5, 220, 0, 0, 0, selector as u8, 0, 0]
                );
            }
            assert_eq!(
                &messages[count + 2].body[..10],
                &[0, 0, 5, 220, 0, 0, 7, 208, 0, 1]
            );
            assert_eq!(
                &messages[count + 3].body[..10],
                &[0, 0, 5, 220, 0, 0, 7, 209, 0, 1]
            );
        }
    });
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
        for template in [485, 487, 488, 489, 493, 497] {
            assert!(cancellable_item(&AralItem {
                template,
                stacks: 1,
                instance: 2100,
            }));
        }
        assert!(!cancellable_item(&AralItem {
            template: 481,
            stacks: 1,
            instance: u32::MAX
        }));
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
            Event::Combat(CombatEvent::BuffApplied { buff: stun() }),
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
        let apply = receive(room, CombatEvent::BuffApplied { buff: stun() });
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
        let apply = Event::Combat(CombatEvent::BuffApplied { buff: stun() });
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
async fn a_stun_during_an_earlier_dash_cancels_at_the_travelled_point() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Position;
    room_test(|room| {
        // b98d3255 #27716..27717 Glaive catches Lance during his dash.
        // The original #27784 point is 0.29964s into the 0403.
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
        room.world.tick += 6;
        let mut frames = [SeatTickFrame::default()];
        collect(
            room,
            &[Event::Combat(CombatEvent::BuffApplied { buff: stun() })],
            &mut frames,
        );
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
                origin: start,
                destination: end,
                speed,
                height: 0.,
                duration_seconds: 0.25,
            });
            let apply = Event::Combat(CombatEvent::BuffApplied { buff: stun() });
            let events = if stun_first {
                [apply, knockback]
            } else {
                [knockback, apply]
            };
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
