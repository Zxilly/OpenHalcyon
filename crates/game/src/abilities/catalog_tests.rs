use super::*;
use crate::Peer;
use crate::host::manager::Rooms;
use crate::replication::messages;
use halcyon_protocol::ce::KnownQueue;
use halcyon_sim::{CombatEvent, ProgressionEvent};
use halcyon_types::{MatchHost, Reservation};
use std::collections::BTreeSet;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn drain_deliveries(rx: &mut mpsc::Receiver<crate::transport::Delivery>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(delivery) = rx.try_recv() {
        out.extend(delivery.into_records());
    }
    out
}

#[test]
fn catalog_covers_all_61_heroes_with_verified_cff0_learn_slots() {
    assert_eq!(HERO_SLOT_PROFILES.len(), 61);
    let mut seen_tids = BTreeSet::new();
    let mut seen_ids = BTreeSet::new();
    for profile in all_heroes() {
        assert!(
            seen_tids.insert(profile.type_id),
            "duplicate tid {} for {}",
            profile.type_id,
            profile.hero_id
        );
        assert!(
            seen_ids.insert(profile.hero_id),
            "duplicate hero_id {}",
            profile.hero_id
        );
        for (index, slot) in [
            (0, AbilitySlot::A),
            (1, AbilitySlot::B),
            (2, AbilitySlot::C),
        ] {
            let (mapped_slot, operand) = learn_request(profile.type_id, index).unwrap();
            assert_eq!(mapped_slot, slot);
            assert_eq!(operand, profile.learn_slots[usize::from(index)]);
            assert_eq!(learn_operand(profile.type_id, slot), Some(operand));
            let spec = selector_spec(profile.type_id, operand)
                .unwrap_or_else(|| panic!("missing primary selector for {}", profile.hero_id));
            assert_eq!(spec.role, CatalogSlotRole::Primary(slot));
        }
    }
    assert!(learn_request(242, 3).is_none());
    assert_eq!(learn_request(242, 0), Some((AbilitySlot::A, 1)));
    assert_eq!(learn_request(242, 1), Some((AbilitySlot::B, 2)));
    assert_eq!(learn_request(242, 2), Some((AbilitySlot::C, 3)));
    assert_eq!(learn_request(395, 0), Some((AbilitySlot::A, 1)));
    assert_eq!(learn_request(269, 1), Some((AbilitySlot::B, 2)));
    assert_eq!(learn_request(250, 0), Some((AbilitySlot::A, 1)));
    assert_eq!(learn_request(439, 2), Some((AbilitySlot::C, 3)));
    assert_eq!(learn_request(273, 1), Some((AbilitySlot::B, 3)));
    assert_eq!(learn_request(273, 2), Some((AbilitySlot::C, 4)));
    assert_eq!(learn_request(274, 2), Some((AbilitySlot::C, 8)));
    assert_eq!(learn_request(413, 2), Some((AbilitySlot::C, 8)));
    assert_eq!(learn_request(432, 0), Some((AbilitySlot::A, 2)));
    assert_eq!(learn_request(924, 2), Some((AbilitySlot::C, 3)));
    assert_eq!(learn_request(435, 2), Some((AbilitySlot::C, 3)));
    assert_eq!(malene_form_operands(AbilitySlot::A), [0, 1]);
    assert_eq!(malene_form_operands(AbilitySlot::B), [2, 3]);
    assert_eq!(malene_form_operands(AbilitySlot::C), [4, 5]);
}

#[test]
fn all_61_heroes_wire_selectors_convert_0411_0412_to_0415_0416_043c() {
    let mut world = halcyon_sim::World::new(6, 3);
    world.assign_teams(&[0, 0, 1]).unwrap();
    for (idx, x) in [10., 12., 14.].into_iter().enumerate() {
        world.entities.set_position(idx, Position { x, y: 0. });
    }
    let targets = CastTargets::new(&world, world.entities.view(0));
    let enemy_wire = u32::from(wire_id(3));
    let ally_wire = u32::from(wire_id(2));

    for profile in all_heroes() {
        for entry in profile.selectors {
            if matches!(entry.role, CatalogSlotRole::Cancel(_)) {
                let mut body = [0u8; 6];
                body[..4].copy_from_slice(&u32::MAX.to_be_bytes());
                body[4] = entry.selector;
                let req = Message::known(Opcode::RequestTargetAbility, body);
                let intent = decode_cast_intent(profile.type_id, &targets, &req).unwrap();
                assert_eq!(
                    intent,
                    CatalogCastIntent::Cancel {
                        slot: entry.role.slot(),
                        reply: match (profile.type_id, entry.selector) {
                            (436, 1) | (260, 5) =>
                                Message::ability_target_used(1500, u32::MAX, entry.selector),
                            _ => cancel_message(1500, entry.selector, true),
                        },
                    },
                    "hero {} cancel selector {}",
                    profile.hero_id,
                    entry.selector
                );
                continue;
            }
            if entry.input.accepts_point() {
                let mut body = [0u8; 14];
                body[0..4].copy_from_slice(&(-0.909_949f32).to_be_bytes());
                body[4..8].copy_from_slice(&0.005_715f32.to_be_bytes());
                body[8..12].copy_from_slice(&4.366_973f32.to_be_bytes());
                body[12] = entry.selector;
                let req = Message::known(Opcode::RequestPointAbility, body);
                let intent = decode_cast_intent(profile.type_id, &targets, &req).unwrap();
                assert_eq!(
                    intent,
                    CatalogCastIntent::Cast {
                        spec: entry,
                        target: CastTarget::Point(Position {
                            x: -0.909_949,
                            y: 4.366_973,
                        }),
                        reply: Message::ability_point_used(
                            1500,
                            [-0.909_949, 0.005_715, 4.366_973],
                            entry.selector,
                        ),
                    },
                    "hero {} point selector {}",
                    profile.hero_id,
                    entry.selector
                );
            } else {
                let (target_wire, expected_cast_target, expected_reply_target) = match entry.input {
                    CatalogInputKind::TargetActor => {
                        (enemy_wire, CastTarget::Entity(3), enemy_wire)
                    }
                    CatalogInputKind::AllyOrSelf => (ally_wire, CastTarget::Entity(2), ally_wire),
                    CatalogInputKind::SelfOnly
                    | CatalogInputKind::PointOrSelf
                    | CatalogInputKind::PointOrTarget => (u32::MAX, CastTarget::SelfCast, u32::MAX),
                    CatalogInputKind::Point => unreachable!(),
                };
                let mut body = [0u8; 6];
                body[..4].copy_from_slice(&target_wire.to_be_bytes());
                body[4] = entry.selector;
                let req = Message::known(Opcode::RequestTargetAbility, body);
                let intent = decode_cast_intent(profile.type_id, &targets, &req).unwrap();
                assert_eq!(
                    intent,
                    CatalogCastIntent::Cast {
                        spec: entry,
                        target: expected_cast_target,
                        reply: Message::ability_target_used(
                            1500,
                            expected_reply_target,
                            entry.selector,
                        ),
                    },
                    "hero {} target selector {}",
                    profile.hero_id,
                    entry.selector
                );
            }
        }
    }
}

#[test]
fn segment_zone_barrier_matches_0422_and_0423_wire_and_intersection() {
    let barrier = SegmentBarrier {
        zone_id: 9001,
        owner_wire: 1500,
        p0: Position { x: -4.0, y: 2.0 },
        p1: Position { x: 4.0, y: 2.0 },
    };
    let create = barrier.to_create_message().unwrap();
    assert_eq!(create.known_opcode(), Some(Opcode::CreateRectZoneOfControl));
    assert_eq!(create.body.len(), 24);
    assert_eq!(
        create.zone_action(),
        Some(ZoneAction::Rectangle {
            id: 9001,
            owner: 1500,
            p0_xz_bits: [(-4.0f32).to_bits(), 2.0f32.to_bits()],
            p1_xz_bits: [4.0f32.to_bits(), 2.0f32.to_bits()],
            suffix: &[],
        })
    );
    let destroy = SegmentBarrier::to_destroy_message(9001).unwrap();
    assert_eq!(destroy.known_opcode(), Some(Opcode::DestroyZoneOfControl));
    assert_eq!(
        destroy.zone_action(),
        Some(ZoneAction::Destroy {
            id: 9001,
            suffix: &[]
        })
    );

    assert!(segments_intersect(
        barrier.p0,
        barrier.p1,
        Position { x: 0.0, y: -1.0 },
        Position { x: 0.0, y: 5.0 }
    ));
    assert!(!segments_intersect(
        barrier.p0,
        barrier.p1,
        Position { x: 0.0, y: 3.0 },
        Position { x: 0.0, y: 7.0 }
    ));
    assert!(segments_intersect(
        barrier.p0,
        barrier.p1,
        Position { x: 2.0, y: 2.0 },
        Position { x: 6.0, y: 2.0 }
    ));
}

#[tokio::test]
async fn live_5v5_channel_1_silvernail_tripwires_emit_0422_and_0423() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: vec![Uuid::new_v4(), Uuid::new_v4()],
            teams: vec![0, 1],
            talent_levels: Vec::new(),
            difficulty: None,
            mode: KnownQueue::CasualFive.as_str().into(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx0, mut rx0) = mpsc::channel(32);
    let (tx1, mut rx1) = mpsc::channel(32);
    {
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        for (seat_idx, tx) in [tx0, tx1].into_iter().enumerate() {
            room.seats[seat_idx].peers[1] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
        }
        room.world.entities[0].type_id = SILVERNAIL_TYPE_ID;
        room.world.entities.set_level(0, 2);
        room.world.entities.set_skill_points(0, 1);
        room.world
            .entities
            .set_position(0, Position { x: 0.0, y: 0.0 });
        room.world
            .entities
            .set_position(1, Position { x: 3.0, y: 0.0 });
        let caster_decl = messages::spawn(room.world.entities.view(0), &room.picks, None);
        let enemy_decl = messages::spawn(room.world.entities.view(1), &room.picks, None);
        for seat in &mut room.scene_views {
            seat.declarations(&[caster_decl.clone(), enemy_decl.clone()]);
        }
        let hero_id = room.world.entities[0].id;
        let enemy_id = room.world.entities[1].id;
        room.visible[0].insert(enemy_id);
        room.visible[1].insert(hero_id);

        // Verify Silvernail learn mapping (index 0 -> AbilitySlot::A -> CFF0 selector 2)
        // and 0x043A grant + 0x0422/0x0423 tripwire lifecycle on Event::Cast.
        assert_eq!(
            learn_request(SILVERNAIL_TYPE_ID, 0),
            Some((AbilitySlot::A, 2))
        );
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[0] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        publish_event(
            &mut room,
            &Event::Progression(ProgressionEvent::Learned {
                source: hero_id,
                slot: AbilitySlot::A,
            }),
        );
        assert_eq!(
            drain_deliveries(&mut rx1),
            vec![Message::ability_learned(1500, 2)]
        );

        // Stake 1: no wire until paired with stake 2.
        publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: hero_id,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 1.0, y: 2.0 }),
            }),
        );
        assert!(
            drain_deliveries(&mut rx0)
                .iter()
                .all(|m| m.known_opcode() != Some(Opcode::CreateRectZoneOfControl))
        );
        let _ = drain_deliveries(&mut rx1);

        // Stake 2 within 16u: emits 0x0422 CreateRectZoneOfControl to caster & witness.
        publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: hero_id,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 5.0, y: 2.0 }),
            }),
        );
        let caster_msgs = drain_deliveries(&mut rx0);
        let witness_msgs = drain_deliveries(&mut rx1);
        let zone1 = caster_msgs
            .iter()
            .find(|m| m.known_opcode() == Some(Opcode::CreateRectZoneOfControl))
            .expect("expected 0x0422 zone creation for caster");
        assert!(
            witness_msgs.contains(zone1),
            "expected identical 0x0422 for visible enemy peer"
        );
        let zone1_id = match zone1.zone_action() {
            Some(ZoneAction::Rectangle {
                id,
                owner,
                p0_xz_bits,
                p1_xz_bits,
                ..
            }) => {
                assert_eq!(owner, 1500);
                assert_eq!(p0_xz_bits, [1.0f32.to_bits(), 2.0f32.to_bits()]);
                assert_eq!(p1_xz_bits, [5.0f32.to_bits(), 2.0f32.to_bits()]);
                id
            }
            other => panic!("unexpected zone1 packet: {other:?}"),
        };

        // Stake 3 & 4 prune oldest wire -> 0x0423 DestroyZoneOfControl + new 0x0422.
        publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: hero_id,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 6.0, y: -1.0 }),
            }),
        );
        let _ = drain_deliveries(&mut rx0);
        let _ = drain_deliveries(&mut rx1);
        publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: hero_id,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 8.0, y: -1.0 }),
            }),
        );
        let prune_msgs = drain_deliveries(&mut rx0);
        assert!(prune_msgs.iter().any(|m| {
            m.known_opcode() == Some(Opcode::DestroyZoneOfControl)
                && matches!(m.zone_action(), Some(ZoneAction::Destroy { id, .. }) if id == zone1_id)
        }));
        let _ = drain_deliveries(&mut rx1);

        // Expiry tick cleanup emits 0x0423 for remaining active wires.
        room.world.tick += 200;
        tick_tripwires(&mut room);
        let expired_msgs = drain_deliveries(&mut rx0);
        assert!(
            expired_msgs
                .iter()
                .any(|m| m.known_opcode() == Some(Opcode::DestroyZoneOfControl))
        );
        assert!(
            drain_deliveries(&mut rx1)
                .iter()
                .any(|m| m.known_opcode() == Some(Opcode::DestroyZoneOfControl))
        );
    }
}

#[tokio::test]
async fn all_61_heroes_channel_1_learn_round_trip_covers_every_cff0_slot() {
    for profile in HERO_SLOT_PROFILES {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: vec![Uuid::new_v4(), Uuid::new_v4()],
                teams: vec![0, 1],
                talent_levels: Vec::new(),
                difficulty: None,
                mode: KnownQueue::CasualFive.as_str().into(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let (tx0, _rx0) = mpsc::channel(32);
        let (tx1, mut rx1) = mpsc::channel(32);
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        for (seat_idx, tx) in [tx0, tx1].into_iter().enumerate() {
            room.seats[seat_idx].peers[1] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
        }
        room.world.entities[0].type_id = profile.type_id;
        room.world.entities.set_level(0, 6);
        room.world.entities.set_skill_points(0, 3);
        let mut caster_decl = messages::spawn(room.world.entities.view(0), &room.picks, None);
        caster_decl.body[745] = 1;
        for seat in &mut room.scene_views {
            seat.declarations(std::slice::from_ref(&caster_decl));
        }
        let hero_id = room.world.entities[0].id;
        let enemy_id = room.world.entities[1].id;
        room.visible[0].insert(hero_id);
        room.visible[0].insert(enemy_id);
        room.visible[1].insert(hero_id);
        room.visible[1].insert(enemy_id);

        for (slot_idx, &learn_index) in profile.learn_slots.iter().enumerate() {
            let slot = match slot_idx {
                0 => AbilitySlot::A,
                1 => AbilitySlot::B,
                _ => AbilitySlot::C,
            };
            let primary = profile
                .selectors
                .iter()
                .find(|s| s.role == CatalogSlotRole::Primary(slot))
                .unwrap_or_else(|| panic!("{} missing primary selector", profile.hero_id));
            assert_eq!(
                learn_request(profile.type_id, slot_idx as u8),
                Some((slot, primary.selector)),
                "hero {} learn slot_idx {} -> CFF0 {}",
                profile.hero_id,
                slot_idx,
                learn_index
            );
            publish_event(
                &mut room,
                &Event::Progression(ProgressionEvent::Learned {
                    source: hero_id,
                    slot,
                }),
            );
            assert_eq!(
                drain_deliveries(&mut rx1),
                vec![Message::ability_learned(1500, u32::from(primary.selector))],
                "witness learn failed for {}",
                profile.hero_id
            );

            let target = if primary.input.accepts_point() {
                CastTarget::Point(Position { x: 2.5, y: -1.0 })
            } else if matches!(
                primary.input,
                CatalogInputKind::AllyOrSelf | CatalogInputKind::SelfOnly
            ) {
                CastTarget::SelfCast
            } else {
                CastTarget::Entity(enemy_id)
            };
            publish_event(
                &mut room,
                &Event::Combat(CombatEvent::Cast {
                    projectiles: Vec::new(),
                    source: hero_id,
                    slot,
                    target,
                }),
            );
            let msgs = drain_deliveries(&mut rx1);
            let expected =
                default_cast_message(&room.world, hero_id, profile.type_id, slot, target)
                    .expect("default cast packet");
            assert!(
                msgs.contains(&expected),
                "witness cast failed for {} {:?}",
                profile.hero_id,
                slot
            );
        }
    }
}

#[tokio::test]
async fn live_5v5_channel_1_learns_and_casts_non_standard_cff0_heroes() {
    for (type_id, index, selector, target_kind) in [
        (269u16, 0u8, 0u8, CatalogInputKind::Point),
        (273u16, 1u8, 3u8, CatalogInputKind::Point),
        (409u16, 0u8, 0u8, CatalogInputKind::Point),
        (409u16, 1u8, 1u8, CatalogInputKind::Point),
        (409u16, 2u8, 2u8, CatalogInputKind::AllyOrSelf),
        (243u16, 1u8, 1u8, CatalogInputKind::SelfOnly),
        (244u16, 0u8, 0u8, CatalogInputKind::AllyOrSelf),
    ] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: vec![Uuid::new_v4(), Uuid::new_v4()],
                teams: vec![0, 1],
                talent_levels: Vec::new(),
                difficulty: None,
                mode: KnownQueue::CasualFive.as_str().into(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let (tx0, mut rx0) = mpsc::channel(32);
        let (tx1, mut rx1) = mpsc::channel(32);
        {
            let mut room = shared.lock().unwrap();
            room.phase(crate::RoomPhase::Running);
            for (seat_idx, tx) in [tx0, tx1].into_iter().enumerate() {
                room.seats[seat_idx].peers[1] = Some(Peer {
                    wire_buffs: room.wire_buff_instances.clone(),
                    generation: 1,
                    tx,
                    stalled: watch::channel(false).0,
                });
            }
            room.world.entities[0].type_id = type_id;
            room.world.entities.set_level(0, 6);
            room.world.entities.set_skill_points(0, 1);
            room.world.entities.set_energy(0, 1000.0);
            room.world.entities.set_max_energy(0, 1000.0);
            room.world
                .entities
                .set_position(0, Position { x: 0.0, y: 0.0 });
            room.world
                .entities
                .set_position(1, Position { x: 3.0, y: 0.0 });
            let caster_decl = messages::spawn(room.world.entities.view(0), &room.picks, None);
            let enemy_decl = messages::spawn(room.world.entities.view(1), &room.picks, None);
            for seat in &mut room.scene_views {
                seat.declarations(&[caster_decl.clone(), enemy_decl.clone()]);
            }
            let hero_id = room.world.entities[0].id;
            let enemy_id = room.world.entities[1].id;
            room.visible[0].insert(enemy_id);
            room.visible[1].insert(hero_id);

            let learn = Message::known(Opcode::RequestUpgradeAbility, [index, 0, 0, 0, 0, 0]);
            let out = room.receive(0, 1, learn.clone()).unwrap();
            assert_eq!(
                out,
                vec![learn, Message::ability_learned(1500, u32::from(selector))]
            );
            assert_eq!(
                drain_deliveries(&mut rx1),
                vec![Message::ability_learned(1500, u32::from(selector))]
            );

            let (req, expected) = match target_kind {
                CatalogInputKind::Point => {
                    let mut body = [0u8; 14];
                    body[0..4].copy_from_slice(&3.5f32.to_be_bytes());
                    body[4..8].copy_from_slice(&0.005_715f32.to_be_bytes());
                    body[8..12].copy_from_slice(&(-1.25f32).to_be_bytes());
                    body[12] = selector;
                    (
                        Message::known(Opcode::RequestPointAbility, body),
                        Message::ability_point_used(1500, [3.5, 0.005_715, -1.25], selector),
                    )
                }
                CatalogInputKind::TargetActor => {
                    let enemy_wire = u32::from(wire_id(enemy_id));
                    let mut body = [0u8; 6];
                    body[..4].copy_from_slice(&enemy_wire.to_be_bytes());
                    body[4] = selector;
                    (
                        Message::known(Opcode::RequestTargetAbility, body),
                        Message::ability_target_used(1500, enemy_wire, selector),
                    )
                }
                _ => {
                    let mut body = [0u8; 6];
                    body[..4].copy_from_slice(&u32::MAX.to_be_bytes());
                    body[4] = selector;
                    (
                        Message::known(Opcode::RequestTargetAbility, body),
                        Message::ability_target_used(1500, u32::MAX, selector),
                    )
                }
            };
            assert!(room.receive(0, 1, req).unwrap().is_empty());
            assert!(
                room.seats[0].native_abilities.catalog_cast.is_some(),
                "cast failed for hero {type_id} selector {selector}"
            );

            let mut emitted = Vec::new();
            for _ in 0..40 {
                room.tick();
                emitted.extend(drain_deliveries(&mut rx0));
                if emitted.contains(&expected) {
                    break;
                }
            }
            assert!(
                emitted.contains(&expected),
                "hero {type_id} selector {selector} missing {expected:?} in {emitted:?}"
            );
        }
    }
}

#[tokio::test]
async fn baron_out_of_range_0412_clamps_and_0411_0413_quick_cast_emit_valid_replies() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: vec![Uuid::new_v4(), Uuid::new_v4()],
            teams: vec![0, 1],
            talent_levels: Vec::new(),
            difficulty: None,
            mode: KnownQueue::CasualFive.as_str().into(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx0, mut rx0) = mpsc::channel(64);
    let (tx1, _rx1) = mpsc::channel(64);
    {
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        for (seat_idx, tx) in [tx0, tx1].into_iter().enumerate() {
            room.seats[seat_idx].peers[1] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
        }
        room.world.enable_builtin_hero_kits();
        room.world.entities[0].type_id = 261; // Baron (selectors 1, 2, 3)
        room.world.entities.set_level(0, 9);
        room.world.entities.set_skill_points(0, 9);
        room.world.entities.set_energy(0, 1000.0);
        room.world.entities.set_max_energy(0, 1000.0);
        room.world
            .entities
            .set_position(0, Position { x: 20.0, y: 0.0 });
        room.world
            .entities
            .set_position(1, Position { x: 25.0, y: 0.0 });
        let hero_id = room.world.entities[0].id;
        let enemy_id = room.world.entities[1].id;
        room.visible[0].insert(enemy_id);
        room.visible[1].insert(hero_id);

        // Learn Baron A (learn index 0 -> selector 1).
        room.receive(
            0,
            1,
            Message::known(Opcode::RequestUpgradeAbility, [0, 0, 0, 0, 0, 0]),
        )
        .unwrap();
        let _ = drain_deliveries(&mut rx0);

        // 1. Out-of-range 0x0412 (25m away) clamps inside Baron A's 8m range and survives 0x03F4 moves!
        let mut pt_body = [0u8; 14];
        pt_body[0..4].copy_from_slice(&(45.0f32).to_be_bytes());
        pt_body[4..8].copy_from_slice(&0.0f32.to_be_bytes());
        pt_body[8..12].copy_from_slice(&(0.0f32).to_be_bytes());
        pt_body[12] = 1;
        room.receive(0, 1, Message::known(Opcode::RequestPointAbility, pt_body))
            .unwrap();

        let mut emitted = Vec::new();
        for _ in 0..8 {
            let _ = room.receive(0, 1, Message::movement(15.0, 0.0));
            room.tick();
            emitted.extend(drain_deliveries(&mut rx0));
        }
        let clamped_reply = emitted
            .iter()
            .find(|m| m.is(Opcode::PlayPointAbility) && m.body.get(16) == Some(&1))
            .expect("Baron A out-of-range + joystick move must emit 0x0416");
        let x = f32::from_be_bytes(clamped_reply.body[4..8].try_into().unwrap());
        assert!(
            (27.0..=28.0).contains(&x),
            "expected clamped Baron A X in [27.0, 28.0], got {x}"
        );

        // 2. Joystick quick-cast 0x0411 targeting enemy actor 1501 converts cleanly to Baron A point cast.
        let mut tgt_body = [0u8; 6];
        tgt_body[0..4].copy_from_slice(&1501u32.to_be_bytes());
        tgt_body[4] = 1;
        room.receive(0, 1, Message::known(Opcode::RequestTargetAbility, tgt_body))
            .unwrap();
        let mut quick_emitted = Vec::new();
        for _ in 0..8 {
            room.tick();
            quick_emitted.extend(drain_deliveries(&mut rx0));
        }
        assert!(
            quick_emitted
                .iter()
                .any(|m| m.is(Opcode::PlayPointAbility) && m.body.get(16) == Some(&1)),
            "0x0411 quick-cast on Point ability must emit 0x0416"
        );

        // Allow a charge to regenerate before testing 0x0413 on Baron A.
        for _ in 0..105 {
            room.tick();
        }
        let _ = drain_deliveries(&mut rx0);

        // 3. 0x0413 vector/unseen ability packet decodes & emits PlayPointAbility for Baron A.
        let mut vec_body = Vec::with_capacity(17);
        vec_body.extend_from_slice(&u32::MAX.to_be_bytes());
        vec_body.extend_from_slice(&(23.0f32).to_be_bytes());
        vec_body.extend_from_slice(&0.0f32.to_be_bytes());
        vec_body.extend_from_slice(&(1.0f32).to_be_bytes());
        vec_body.push(1);
        room.receive(
            0,
            1,
            Message::known(Opcode::RequestActivateAbilityUnseen, vec_body),
        )
        .unwrap();
        let mut unseen_emitted = Vec::new();
        for _ in 0..8 {
            room.tick();
            unseen_emitted.extend(drain_deliveries(&mut rx0));
        }
        assert!(
            unseen_emitted
                .iter()
                .any(|m| m.is(Opcode::PlayPointAbility) && m.body.get(16) == Some(&1)),
            "0x0413 packet must emit 0x0416"
        );
    }
}

#[test]
fn withdraw_selector_follows_the_hero_entries_and_decodes_c2s_recall() {
    for hero in all_heroes() {
        let slots = halcyon_data::lookup_hero_ability_slots_by_raw(hero.type_id).unwrap();
        let expected = slots.entries.last().unwrap().index + 1;
        assert_eq!(
            withdraw_selector(hero.type_id),
            Some(expected),
            "withdraw_selector mismatch for {}",
            hero.hero_id
        );
        assert!(known_release_selector(Opcode::PlayTargetAbility, expected));
    }
    // Spot-check against official OFF_PREV_1125 captures (`#71`/`#75`).
    assert_eq!(withdraw_selector(267), Some(3)); // Kestrel
    assert_eq!(withdraw_selector(257), Some(3)); // Ardan
    assert_eq!(withdraw_selector(242), Some(5)); // Catherine
    assert_eq!(withdraw_selector(413), Some(9)); // Varya

    let recall_msg = halcyon_protocol::RequestTargetAbilityBody {
        target: u32::MAX,
        selector: 3,
    }
    .encode_padded();
    assert!(is_withdraw_request(267, 1500, &recall_msg));
    assert!(!is_withdraw_request(242, 1500, &recall_msg));

    let self_recall = halcyon_protocol::RequestTargetAbilityBody {
        target: 1500,
        selector: 5,
    }
    .encode_padded();
    assert!(is_withdraw_request(242, 1500, &self_recall));
    let enemy_target = halcyon_protocol::RequestTargetAbilityBody {
        target: 1501,
        selector: 5,
    }
    .encode_padded();
    assert!(!is_withdraw_request(242, 1500, &enemy_target));
}

#[test]
fn taunt_selector_avoids_hero_and_attack_slots_and_decodes_the_client_request() {
    use halcyon_data::EntityTemplate as Hero;

    // v7 ActorDef +0xb8 and +0xc8, including non-default attack sets.
    // Inara also references her existing JungleAttack entry from BasicAttackSet.
    for hero in all_heroes() {
        let selector = emote_taunt_selector(hero.type_id).expect("every hero can taunt");
        let slots = halcyon_data::lookup_hero_ability_slots_by_raw(hero.type_id).unwrap();
        let attacks = halcyon_data::hero_basic_attack_profile(slots.template).unwrap();
        let first_attack = match slots.template {
            Hero::Baptiste => halcyon_data::BaptisteBasicAttack::Empowered as u8,
            Hero::Idris => halcyon_data::IdrisBasicAttack::EmpoweredRanged as u8,
            Hero::Magnus => halcyon_data::MagnusAttack::Marked as u8,
            Hero::Ylva => halcyon_data::YlvaAttack::Charged as u8,
            Hero::Anka | Hero::Yates => 8,
            Hero::Malene => 10,
            Hero::Sanfeng => 7,
            Hero::Skaarf | Hero::Skye => 9,
            _ => attacks.default_selector,
        };
        assert!(slots.entry(selector).is_none(), "{}", hero.hero_id);
        assert!(selector < first_attack, "{}", hero.hero_id);
        assert!(
            !is_valid_catalog_selector(hero.type_id, selector),
            "{}",
            hero.hero_id
        );
        assert!(known_release_selector(Opcode::PlayTargetAbility, selector));
        for attack in first_attack..=attacks.crit_selector {
            let request = halcyon_protocol::RequestTargetAbilityBody {
                target: u32::MAX,
                selector: attack,
            }
            .encode_padded();
            assert!(
                !is_emote_taunt_request(hero.type_id, 1501, &request),
                "{}",
                hero.hero_id
            );
        }
    }
    for (hero, expected) in [
        (Hero::Lance, 7),
        (Hero::Idris, 9),
        (Hero::Baptiste, 6),
        (Hero::Ozo, 13),
    ] {
        assert_eq!(emote_taunt_selector(hero.as_raw()), Some(expected));
        let request = halcyon_protocol::RequestTargetAbilityBody {
            target: u32::MAX,
            selector: expected,
        }
        .encode_padded();
        assert!(is_emote_taunt_request(hero.as_raw(), 1501, &request));
    }
    let lance = Hero::Lance.as_raw();
    for (target, selector, accepted) in [
        (u32::MAX, 7, true),
        (1501, 7, true),
        (1502, 7, false),
        (u32::MAX, 6, false),
        (u32::MAX, 8, false),
    ] {
        let request =
            halcyon_protocol::RequestTargetAbilityBody { target, selector }.encode_padded();
        assert_eq!(is_emote_taunt_request(lance, 1501, &request), accepted);
    }
}

#[tokio::test]
async fn taunt_reaches_every_viewer_and_moving_cancels_only_its_animation() {
    const HERO: u32 = 1500;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            talent_levels: Vec::new(),
            difficulty: None,
            mode: KnownQueue::CasualAral.as_str().into(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let mut seats = Vec::new();
    for seat in [0, 3] {
        let (tx, rx) = mpsc::channel(4096);
        room.seats[seat].peers[1] = Some(Peer {
            wire_buffs: room.wire_buff_instances.clone(),
            generation: seat as u64 + 1,
            tx,
            stalled: watch::channel(false).0,
        });
        seats.push(rx);
    }
    // Both heroes stand together so that the opponent also sees the taunt.
    let start = Position { x: 0., y: 4. };
    room.world.entities.set_position(0, start);
    room.world
        .entities
        .set_position(3, Position { x: 3., y: 4. });
    let mut observer = room.test_spectator(&[0, 3]);
    let selector = emote_taunt_selector(room.world.entities[0].type_id).unwrap();

    // The taunt records of the hero in each stream after one tick.
    let mut tick = |room: &mut Room| -> Vec<Vec<Message>> {
        let events = room.world.step();
        room.tick_observers(&events);
        room.replicate(&events);
        let mut streams: Vec<_> = seats.iter_mut().map(drain_deliveries).collect();
        streams.push(
            std::iter::from_fn(|| observer.try_recv().ok())
                .flatten()
                .collect(),
        );
        for stream in &mut streams {
            stream.retain(|m| {
                let taunt = match m.fields() {
                    Ok(Fields::BuffApplication(buff)) => [41, 42].contains(&buff.prefix.definition),
                    _ => [
                        Opcode::StopActor,
                        Opcode::PlayTargetAbility,
                        Opcode::ModifyCooldown,
                        Opcode::CancelBuff,
                    ]
                    .iter()
                    .any(|&opcode| m.is(opcode)),
                };
                taunt && m.body.starts_with(&HERO.to_be_bytes())
            });
        }
        streams
    };
    let taunt = |room: &mut Room| {
        let request = halcyon_protocol::RequestTargetAbilityBody {
            target: u32::MAX,
            selector,
        }
        .encode_padded();
        assert!(receive(room, 0, request).is_empty());
    };
    let walk = |room: &mut Room, x: f32| {
        let goal = Command::MoveTo(Position { x, y: 4. });
        room.world.command(1, goal).unwrap();
    };
    // Returns the animation instance after checking the cast and its buffs.
    let started = |stream: &[Message], stops: bool, voice: bool| -> u32 {
        let stop = usize::from(stops);
        assert_eq!(stream.len(), stop + 2 + usize::from(voice), "{stream:?}");
        assert!(!stops || stream[0].is(Opcode::StopActor), "{stream:?}");
        assert_eq!(
            stream[stop],
            Message::ability_target_used(HERO, u32::MAX, selector)
        );
        let buffs: Vec<_> = stream[stop + 1..]
            .iter()
            .map(|m| match m.fields() {
                Ok(Fields::BuffApplication(buff)) => buff.prefix,
                other => panic!("expected a buff, got {other:?}"),
            })
            .collect();
        assert!(buffs.iter().all(|b| b.target == HERO && b.source == HERO));
        let rows: Vec<_> = buffs
            .iter()
            .map(|b| (b.definition, b.duration_bits))
            .collect();
        let expected = [(41, 0x4000), (42, 0x4b80)];
        assert_eq!(rows, expected[..1 + usize::from(voice)]);
        buffs[0].instance
    };

    for _ in 0..3 {
        tick(&mut room);
    }
    let first_tick = room.world.tick;
    taunt(&mut room);
    let first: Vec<u32> = tick(&mut room)
        .iter()
        .map(|stream| started(stream, false, true))
        .collect();
    taunt(&mut room);
    assert!(tick(&mut room).iter().all(Vec::is_empty));

    // A roster declaration alone does not grant the animation to a new viewer.
    let mut late = room.test_spectator(&[0]);
    walk(&mut room, -4.);
    for (stream, instance) in tick(&mut room).iter().zip(&first) {
        let [cancel] = stream.as_slice() else {
            panic!("expected one cancellation, got {stream:?}")
        };
        assert!(cancel.is(Opcode::CancelBuff));
        assert_eq!(cancel.body[4..8], instance.to_be_bytes());
    }
    while let Ok(frame) = late.try_recv() {
        assert!(!frame.iter().any(|m| m.is(Opcode::CancelBuff)
            && m.buff_mutation().is_some_and(|b| b.instance == first[0])));
    }

    // Still walking, with the first voice cooldown running.
    taunt(&mut room);
    for (stream, instance) in tick(&mut room).iter().zip(&first) {
        assert_ne!(started(stream, true, false), *instance);
    }
    while room.world.tick < first_tick + halcyon_sim::emotes::EMOTE_TAUNT_VOICE_COOLDOWN_TICKS {
        assert!(tick(&mut room).iter().all(Vec::is_empty));
    }
    // Only the owner and the spectator receive this immediate ARAL route.
    let movement = halcyon_protocol::MovePointRequestBody { x: -4., y: 4. }.encode_padded();
    let ack = room.receive(0, 1, movement).unwrap();
    assert_eq!(ack.len(), 1);
    assert!(ack[0].is(Opcode::MoveTo));
    crate::replication::slots::point_move::publish_aral(&mut room, 0, &ack[0]);
    taunt(&mut room);
    for (stream, stopped) in tick(&mut room).iter().zip([true, false, true]) {
        started(stream, stopped, true);
    }
}

#[test]
fn bot_cast_message_enforces_catalog_input_kind_opcodes() {
    let mut world = halcyon_sim::World::new(6, 2);
    let caster_id = world.entities[0].id;
    let enemy_id = world.entities[3].id;
    world.entities.set_position(0, Position { x: 10.0, y: 2.0 });
    world
        .entities
        .set_position(3, Position { x: 15.0, y: -3.0 });

    // Impale uses the target's direction and a fixed 4.5-unit dash.
    let lance_a = cast_message_with_selector(
        &world,
        caster_id,
        275, // Lance
        AbilitySlot::A,
        None,
        CastTarget::Entity(enemy_id),
    )
    .unwrap();
    assert!(lance_a.is(Opcode::PlayPointAbility));
    let (pt, _) = halcyon_protocol::PlayPointAbilityBody::read_with_padding(&lance_a.body)
        .expect("valid PlayPointAbility");
    assert_eq!(pt.selector, 0);
    let component = 4.5 * std::f32::consts::FRAC_1_SQRT_2;
    assert!((pt.coordinates[0] - (10.0 + component)).abs() < 1e-5);
    assert_eq!(pt.coordinates[1], 0.);
    assert!((pt.coordinates[2] - (2.0 - component)).abs() < 1e-5);

    // SelfOnly ability with CastTarget::Point must emit 0x0415 PlayTargetAbility(u32::MAX).
    let reim_b = cast_message_with_selector(
        &world,
        caster_id,
        266, // Reim
        AbilitySlot::B,
        None,
        CastTarget::Point(Position { x: 15.0, y: -3.0 }),
    )
    .unwrap();
    assert!(reim_b.is(Opcode::PlayTargetAbility));
    let (tgt, _) = halcyon_protocol::PlayTargetAbilityBody::read_with_padding(&reim_b.body)
        .expect("valid PlayTargetAbility");
    assert_eq!(tgt.selector, 1);
    assert_eq!(tgt.target, u32::MAX);

    // Blackfeather B (Point) with Entity target must emit 0x0416 PlayPointAbility.
    let bf_b = cast_message_with_selector(
        &world,
        caster_id,
        280, // Blackfeather
        AbilitySlot::B,
        None,
        CastTarget::Entity(enemy_id),
    )
    .unwrap();
    assert!(bf_b.is(Opcode::PlayPointAbility));
}

/// b98d3255 #4184..4185 and #10430..10431, ff8a37e1 #21828..21829. The same
/// rows follow a human request and a virtual player's Learned event.
#[tokio::test]
async fn modern_passive_ranks_send_their_stat_right_after_the_grant() {
    use halcyon_data::EntityTemplate;
    const CRIT_FIRST: [u8; 7] = [0x3d, 0xcc, 0xcc, 0xcd, 0x1e, 1, 0];
    const CRIT_NEXT: [u8; 7] = [0x3d, 0x4c, 0xcc, 0xcd, 0x1e, 1, 0];
    const LYRA_RANGE: [u8; 7] = [0x3f, 0, 0, 0, 0x10, 1, 0];
    const BARON_RANGE: [u8; 7] = [0x3f, 0x19, 0x99, 0x9a, 0x10, 1, 0];
    for (hero, slot, values) in [
        (
            EntityTemplate::Glaive,
            AbilitySlot::B,
            &[CRIT_FIRST, CRIT_NEXT, CRIT_NEXT, CRIT_NEXT, CRIT_NEXT][..],
        ),
        (EntityTemplate::Lyra, AbilitySlot::C, &[LYRA_RANGE; 3][..]),
        (EntityTemplate::Baron, AbilitySlot::C, &[BARON_RANGE; 3][..]),
    ] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: vec![Uuid::new_v4(), Uuid::new_v4()],
                teams: vec![0, 1],
                talent_levels: Vec::new(),
                difficulty: None,
                mode: KnownQueue::CasualFive.as_str().into(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let (tx0, _rx0) = mpsc::channel(32);
        let (tx1, mut rx1) = mpsc::channel(32);
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        for (seat, tx) in [tx0, tx1].into_iter().enumerate() {
            room.seats[seat].peers[1] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
        }
        room.world.enable_builtin_hero_kits();
        room.world.entities[0].type_id = hero.as_raw();
        room.world.entities.set_level(0, 12);
        room.world.entities.set_skill_points(0, 5);
        let mut spawn =
            messages::hero_spawn_body(None, room.world.entities.view(0), &room.picks, None);
        spawn.slot = 1;
        let spawn = spawn.encode();
        for view in &mut room.scene_views {
            view.declarations(std::slice::from_ref(&spawn));
        }
        room.visible[1].insert(1);
        let selector = learn_operand(hero.as_raw(), slot).unwrap();
        let learn = Message::known(Opcode::RequestUpgradeAbility, [slot as u8, 0, 0, 0, 0, 0]);
        for (rank, value) in (1u8..).zip(values) {
            room.world.tick += 1;
            let reply = room.receive(0, 1, learn.clone()).unwrap();
            assert_eq!(
                room.world.entities.ability_ranks(0)[slot as usize],
                rank,
                "{hero:?}"
            );
            assert_eq!(reply.len(), 3, "{hero:?} rank {rank}");
            assert_eq!(reply[1], Message::ability_learned(1500, selector.into()));
            assert!(reply[2].is(Opcode::ModifyActorAttribute));
            assert_eq!(reply[2].body[..8], [0, 0, 5, 0xdc, 255, 255, 255, 255]);
            assert_eq!(&reply[2].body[8..15], value, "{hero:?} rank {rank}");
            assert_eq!(drain_deliveries(&mut rx1), &reply[1..]);

            room.world.tick += 1;
            let mut frames: Vec<crate::replication::SeatTickFrame> =
                room.seats.iter().map(|_| Default::default()).collect();
            let event = ProgressionEvent::Learned { source: 1, slot }.into();
            room.collect_modern_abilities_into_frames(&[event], &mut frames);
            assert_eq!(frames[0].phase1_declare_aoi, &reply[1..]);
            assert_eq!(frames[1].phase1_declare_aoi, &reply[1..]);

            if hero == EntityTemplate::Glaive && rank == 1 {
                let actor = room.world.entities.view(0);
                let mut fresh =
                    messages::hero_spawn_body(Some(&room.world), actor, &room.picks, None);
                fresh.slot = 1;
                assert_eq!(fresh.crit_chance_bonus, 0.1);
                let declaration = fresh.encode();
                frames[0] = Default::default();
                frames[1] = Default::default();
                room.scene_views[1] = Default::default();
                room.scene_views[1].declarations(std::slice::from_ref(&declaration));
                frames[1].phase1_declare_aoi.push(declaration.clone());
                room.collect_modern_abilities_into_frames(
                    &[ProgressionEvent::Learned { source: 1, slot }.into()],
                    &mut frames,
                );
                assert_eq!(frames[0].phase1_declare_aoi, &reply[1..]);
                assert_eq!(
                    frames[1].phase1_declare_aoi,
                    [declaration, reply[1].clone()]
                );
            }
        }
    }
}

#[test]
fn aral_ground_projected_casts_use_flat_ground_plane_while_surface_casts_keep_height() {
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::PlayPointAbilityBody;

    let mut world = halcyon_sim::World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world
        .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
        .unwrap();

    let aim = Position { x: 4.5, y: 2.0 };
    let expected_surface = surface_point(&world, aim);
    assert_ne!(
        expected_surface[1], 0.0,
        "ARAL lane aim point should have non-zero surface elevation"
    );

    // Flat ground-plane casts verified in official ARAL captures (`ff8a37e1`, `8033dd36`).
    for (hero, slot) in [
        (EntityTemplate::Varya, AbilitySlot::A),
        (EntityTemplate::Caine, AbilitySlot::A),
        (EntityTemplate::Celeste, AbilitySlot::A),
        (EntityTemplate::Celeste, AbilitySlot::B),
        (EntityTemplate::Celeste, AbilitySlot::C),
    ] {
        world.entities[0].type_id = hero.as_raw();
        let msg = cast_message_with_selector(
            &world,
            1,
            hero.as_raw(),
            slot,
            None,
            CastTarget::Point(aim),
        )
        .unwrap();
        let body = PlayPointAbilityBody::read_body(&msg.body).unwrap();
        assert_eq!(
            body.coordinates,
            [aim.x, 0.0, aim.y],
            "{hero:?} {slot:?} should emit flat y=0.0 in ARAL"
        );
    }

    // Explicit client `0x0412` height still overrides the flat default.
    world.entities[0].type_id = EntityTemplate::Varya.as_raw();
    let explicit = resolved_cast_message(
        &world,
        1,
        EntityTemplate::Varya.as_raw(),
        AbilitySlot::A,
        None,
        CastTarget::Point(aim),
        Some(0.25),
    )
    .unwrap();
    let explicit_body = PlayPointAbilityBody::read_body(&explicit.body).unwrap();
    assert_eq!(explicit_body.coordinates, [aim.x, 0.25, aim.y]);

    // Non-flat casts keep `surface_point` height at their resolved coordinates.
    for (hero, slot) in [
        (EntityTemplate::Baptiste, AbilitySlot::A),
        (EntityTemplate::Lance, AbilitySlot::A),
        (EntityTemplate::Caine, AbilitySlot::B),
    ] {
        world.entities[0].type_id = hero.as_raw();
        let msg = cast_message_with_selector(
            &world,
            1,
            hero.as_raw(),
            slot,
            None,
            CastTarget::Point(aim),
        )
        .unwrap();
        let body = PlayPointAbilityBody::read_body(&msg.body).unwrap();
        let resolved_surface = surface_point(
            &world,
            Position {
                x: body.coordinates[0],
                y: body.coordinates[2],
            },
        );
        assert_ne!(
            body.coordinates[1], 0.0,
            "{hero:?} {slot:?} should not be flat"
        );
        assert_eq!(
            body.coordinates[1], resolved_surface[1],
            "{hero:?} {slot:?} should retain surface elevation"
        );
    }
}
