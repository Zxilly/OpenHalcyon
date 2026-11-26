use super::*;
use crate::abilities::catalog::all_heroes;
use crate::abilities::cooldowns::fnv1a_32;
use crate::replication::messages;
use crate::{Opcode, Peer, RoomPhase, Rooms};
use halcyon_protocol::ce::KnownQueue;
use halcyon_protocol::{
    ActorBounceBody, AttributeChange, ClearAbilityOverrideBody, CooldownMode, Fields, FlyoutText,
    ForcedMoveMode, MAX_KINDRED_BUFF_DEF_ID, MAX_PROJECTILE_DEF_IDX, ModifyAbilityChargesBody,
    ModifyCooldownBody, OverrideAbilityBody, PlayPointAbilityBody, PlayTargetAbilityBody,
    ProjectileAction, RequestPointAbilityBody, RequestTargetAbilityBody, RequestUpgradeAbilityBody,
    TeleportToBody, ZoneAction,
};
use halcyon_sim::CombatEvent;
use halcyon_sim::{AbilitySlot, CastTarget, Event, ImpactEffect, Position};
use halcyon_types::MatchHost;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn drain_deliveries(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(delivery) = rx.try_recv() {
        out.extend(delivery.into_records());
    }
    out
}

fn setup_5v5_room_with_two_peers(
    caster_type_id: u16,
    ally_type_id: u16,
    enemy_type_id: u16,
) -> (
    std::sync::Arc<std::sync::Mutex<Room>>,
    mpsc::Receiver<Delivery>,
    mpsc::Receiver<Delivery>,
    mpsc::Receiver<Delivery>,
) {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    let teams = vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1];
    rooms
        .reserve(halcyon_types::Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players,
            teams,
            difficulty: None,
            mode: KnownQueue::CasualFive.as_str().into(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx0, rx0) = mpsc::channel(512);
    let (tx1, rx1) = mpsc::channel(512);
    let (tx5, rx5) = mpsc::channel(512);
    {
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        for (seat_idx, tx) in [(0usize, tx0), (1usize, tx1), (5usize, tx5)] {
            room.seats[seat_idx].peers[1] = Some(Peer {
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
        }
        room.world.enable_builtin_hero_kits();
        room.world.entities[0].type_id = caster_type_id;
        room.world.entities[1].type_id = ally_type_id;
        room.world.entities[5].type_id = enemy_type_id;

        for idx in 0..room.world.entities.len() {
            if room.world.entities[idx].kind == Kind::Hero {
                room.world.entities.set_level(idx, 12);
                room.world.entities.set_skill_points(idx, 12);
                room.world.entities.set_hp(idx, 3000.0);
                room.world.entities.set_max_hp(idx, 3000.0);
                room.world.entities.set_energy(idx, 2000.0);
                room.world.entities.set_max_energy(idx, 2000.0);
            }
        }
        room.world
            .entities
            .set_position(0, Position { x: 10.0, y: 0.0 });
        room.world
            .entities
            .set_position(1, Position { x: 12.0, y: 0.0 });
        room.world
            .entities
            .set_position(5, Position { x: 13.0, y: 0.0 });

        let caster_id = room.world.entities[0].id;
        let ally_id = room.world.entities[1].id;
        let enemy_id = room.world.entities[5].id;
        for visible in &mut room.visible {
            visible.insert(caster_id);
            visible.insert(ally_id);
            visible.insert(enemy_id);
        }
        let mut decls = Vec::with_capacity(3);
        for idx in [0usize, 1, 5] {
            let raw = messages::spawn(room.world.entities.view(idx), &room.picks, None);
            let mut body = halcyon_protocol::HeroSpawnBody::read_body(&raw.body).unwrap();
            body.slot = 16 + idx as u8;
            decls.push(body.encode());
        }
        for view in &mut room.scene_views {
            view.declarations(&decls);
        }
    }
    (shared, rx0, rx1, rx5)
}

fn cast_request_for_slot(
    type_id: u16,
    slot: AbilitySlot,
    enemy_wire: u32,
    ally_wire: u32,
    caster_pos: Position,
    enemy_pos: Position,
) -> (Message, u8) {
    let profile = catalog::hero_profile(type_id).expect("catalog profile");
    let primary_sel = catalog::primary_selector(type_id, slot).expect("primary selector");
    let sel_spec = profile
        .selectors
        .iter()
        .find(|s| s.selector == primary_sel)
        .expect("selector spec");
    let msg = match sel_spec.input {
        catalog::CatalogInputKind::Point => RequestPointAbilityBody {
            coordinates: [enemy_pos.x, 0.0, enemy_pos.y],
            selector: primary_sel,
        }
        .encode_padded(),
        catalog::CatalogInputKind::PointOrSelf
        | catalog::CatalogInputKind::PointOrTarget
        | catalog::CatalogInputKind::TargetActor => RequestTargetAbilityBody {
            target: enemy_wire,
            selector: primary_sel,
        }
        .encode_padded(),
        catalog::CatalogInputKind::AllyOrSelf => RequestTargetAbilityBody {
            target: ally_wire,
            selector: primary_sel,
        }
        .encode_padded(),
        catalog::CatalogInputKind::SelfOnly => {
            let _ = caster_pos;
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: primary_sel,
            }
            .encode_padded()
        }
    };
    (msg, primary_sel)
}

#[test]
fn all_57_playable_heroes_and_61_templates_have_complete_wire_profiles() {
    assert_eq!(profiles::all_wire_profiles().len(), 61);
    assert_eq!(profiles::playable_wire_profiles().count(), 57);
    assert_eq!(all_heroes().len(), 61);

    for catalog_spec in all_heroes() {
        let wire_profile = hero_wire_profile(catalog_spec.type_id)
            .unwrap_or_else(|| panic!("missing wire profile for {}", catalog_spec.hero_id));
        let slots = lookup_hero_ability_slots_by_raw(catalog_spec.type_id)
            .unwrap_or_else(|| panic!("missing CFF0 slots for {}", catalog_spec.hero_id));
        for slot in ALL_SLOTS {
            let spec = wire_profile.slot(data_slot(slot), 0);
            assert_eq!(
                spec.ability_id,
                slots.ability_id(data_slot(slot)),
                "mismatched ability_id for {} {:?}",
                catalog_spec.hero_id,
                slot
            );
            assert!(
                spec.cooldowns.iter().all(|&cd| cd.is_finite() && cd > 0.0),
                "non-positive cooldown curve for {} {:?}",
                catalog_spec.hero_id,
                slot
            );
        }
    }
}

#[tokio::test]
async fn all_57_playable_heroes_emit_authentic_typed_wire_packets_for_abc() {
    let playable_ids: Vec<u16> = profiles::playable_wire_profiles()
        .map(|p| p.type_id())
        .collect();
    assert_eq!(playable_ids.len(), 57);

    for type_id in playable_ids {
        let wire_profile = hero_wire_profile(type_id).unwrap();
        let hero_name = catalog::hero_profile(type_id).unwrap().hero_id;
        let (shared, mut rx0, mut rx1, _rx5) = setup_5v5_room_with_two_peers(type_id, 244, 243);
        let (hero_id, ally_id, ally_wire, enemy_id, enemy_wire, caster_pos, enemy_pos) = {
            let room = shared.lock().unwrap();
            (
                room.world.entities[0].id,
                room.world.entities[1].id,
                u32::from(wire_id(room.world.entities[1].id)),
                room.world.entities[5].id,
                u32::from(wire_id(room.world.entities[5].id)),
                room.world.entities.position(0),
                room.world.entities.position(5),
            )
        };

        // Upgrade A, B, C cleanly.
        for learn_idx in 0u8..3 {
            let mut room = shared.lock().unwrap();
            room.receive(
                0,
                1,
                RequestUpgradeAbilityBody {
                    ability_slot: learn_idx,
                }
                .encode_padded(),
            )
            .unwrap();
            room.world.tick += 1;
        }
        // Let hero kit passive/resource state initialize on tick 1.
        {
            let mut room = shared.lock().unwrap();
            let _ = ally_id;
            room.tick();
        }
        let _ = drain_deliveries(&mut rx0);
        let _ = drain_deliveries(&mut rx1);

        // Order slots cleanly when an ability unlocks a CastGate for another slot:
        // e.g. Ardan C fills Vengeance for B.
        let slot_order = match type_id {
            257 => [AbilitySlot::A, AbilitySlot::C, AbilitySlot::B],
            _ => ALL_SLOTS,
        };

        for slot in slot_order {
            // Prepare mechanic-authentic simulation preconditions where required by HeroKit gates:
            // - Skye (265) B/C: Target Lock via basic attack
            // - Viola (924) C: 3 musical chord notes via A/B casts
            // - Rona (260) C: Bloodrage via basic attacks
            if matches!(
                (type_id, slot),
                (265, AbilitySlot::B | AbilitySlot::C) | (260, AbilitySlot::C)
            ) {
                {
                    let mut room = shared.lock().unwrap();
                    let _ = room
                        .world
                        .command(hero_id, halcyon_sim::Command::Attack(enemy_id));
                }
                let charge_bloodrage = type_id == EntityTemplate::Rona.as_raw();
                let window = if charge_bloodrage { 240 } else { 25 };
                for _ in 0..window {
                    let mut room = shared.lock().unwrap();
                    room.world.entities.set_hp(5, 3000.0);
                    room.world.entities.set_position(
                        5,
                        Position {
                            x: if charge_bloodrage { 11.0 } else { 13.0 },
                            y: 0.0,
                        },
                    );
                    room.tick();
                    if charge_bloodrage && room.world.kit_resource(hero_id) >= 60.0 {
                        break;
                    }
                }
                let _ = drain_deliveries(&mut rx0);
                let _ = drain_deliveries(&mut rx1);
            }
            if type_id == 924 && slot == AbilitySlot::C {
                // Cast 1 additional B note so Viola has >= 3 musical chord notes (after A and B).
                {
                    let mut room = shared.lock().unwrap();
                    let (req_b, _) = cast_request_for_slot(
                        type_id,
                        AbilitySlot::B,
                        enemy_wire,
                        ally_wire,
                        caster_pos,
                        enemy_pos,
                    );
                    room.receive(0, 1, req_b).unwrap();
                }
                for _ in 0..10 {
                    shared.lock().unwrap().tick();
                }
                let _ = drain_deliveries(&mut rx0);
                let _ = drain_deliveries(&mut rx1);
            }
            {
                let mut room = shared.lock().unwrap();
                room.world.entities.set_hp(0, 3000.0);
                room.world.entities.set_energy(0, 2000.0);
                room.world
                    .entities
                    .set_position(0, Position { x: 10.0, y: 0.0 });
                room.world.entities.set_hp(5, 3000.0);
                room.world
                    .entities
                    .set_position(5, Position { x: 13.0, y: 0.0 });
                let (req, _) = cast_request_for_slot(
                    type_id, slot, enemy_wire, ally_wire, caster_pos, enemy_pos,
                );
                room.receive(0, 1, req).unwrap();
            }

            let mut caster_msgs = Vec::new();
            let mut witness_msgs = Vec::new();
            for _ in 0..55 {
                let mut room = shared.lock().unwrap();
                room.tick();
                caster_msgs.extend(drain_deliveries(&mut rx0));
                witness_msgs.extend(drain_deliveries(&mut rx1));
            }

            // Every emitted frame on both caster & witness streams must decode validly.
            for msg in caster_msgs.iter().chain(witness_msgs.iter()) {
                assert!(
                    msg.fields().is_ok(),
                    "{hero_name} {slot:?} emitted undecodable packet opcode=0x{:04x}",
                    msg.opcode
                );
            }

            // 1. Cast confirmation packet was emitted.
            let expected_sel = catalog::primary_selector(type_id, slot).unwrap();
            let has_cast = caster_msgs.iter().any(|m| {
                (m.is(Opcode::PlayPointAbility)
                    && PlayPointAbilityBody::read_with_padding(&m.body)
                        .is_ok_and(|(b, _)| b.selector == expected_sel))
                    || (m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_with_padding(&m.body)
                            .is_ok_and(|(b, _)| b.selector == expected_sel))
            });
            assert!(
                has_cast,
                "{hero_name} {slot:?} missing cast release packet (sel={expected_sel})"
            );

            // 2. Non-bare cast: must emit rich combat wire packets (PFX/Proj/Zone/Dash/Buff/Cooldown).
            let slot_spec = wire_profile.slot(data_slot(slot), 0);
            let cd_key = fnv1a_32(slot_spec.ability_id);
            let cd_expected = slot_spec.recast.is_none_or(|r| !r.cd_on_recast);
            if cd_expected {
                assert!(
                    caster_msgs.iter().any(|m| {
                        m.is(Opcode::ModifyCooldown)
                            && ModifyCooldownBody::read_with_padding(&m.body).is_ok_and(|(b, _)| {
                                b.owner == 1500
                                    && b.key == cd_key
                                    && b.value > 0.0
                                    && b.cooldown_mode() == Some(CooldownMode::Set)
                            })
                    }),
                    "{hero_name} {slot:?} missing ModifyCooldown for key=0x{cd_key:08x}"
                );
            }

            let native_cast_buff = match (EntityTemplate::from_raw(type_id), slot) {
                (Some(EntityTemplate::Sayoc), AbilitySlot::B) => {
                    Some(BuffDefinition::TakaSmokeBombInvisibility)
                }
                (Some(EntityTemplate::Flicker), AbilitySlot::C) => {
                    Some(BuffDefinition::FlickerCStealth)
                }
                (Some(EntityTemplate::Rona), AbilitySlot::C) => Some(BuffDefinition::RonaWhirlwind),
                _ => None,
            };
            if let Some(definition) = native_cast_buff {
                assert!(caster_msgs.iter().any(|m| matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(buff)) if buff.prefix.definition == definition.as_raw()
                )), "{hero_name} {slot:?} missing native cast buff");
            } else {
                assert!(
                    caster_msgs.iter().any(|m| m.is(Opcode::PlayPfxAtLocation)),
                    "{hero_name} {slot:?} missing PlayPfxAtLocation"
                );
            }

            // Verify witness stream also sees cast & combat presentation!
            assert!(
                witness_msgs.iter().any(|m| {
                    m.is(Opcode::PlayPfxAtLocation)
                        || m.is(Opcode::CreateZoneOfControl)
                        || m.is(Opcode::CreateRectZoneOfControl)
                        || m.is(Opcode::FireDirectedProjectile)
                        || m.is(Opcode::FirePointProjectile)
                        || m.is(Opcode::FireProjectile)
                        || m.is(Opcode::AutoMoveTo)
                        || m.is(Opcode::TeleportTo)
                        || m.is(Opcode::ApplyBuffCompact)
                }),
                "{hero_name} {slot:?} witness missing combat presentation packets"
            );

            // 3. Verify mechanic-specific opcodes from profile.
            if let Some(proj) = slot_spec.projectile {
                let expected_op = match proj.kind {
                    ProjectileKind::Directed { .. } => Opcode::FireDirectedProjectile,
                    ProjectileKind::Point => Opcode::FirePointProjectile,
                    ProjectileKind::Tracked => Opcode::FireProjectile,
                };
                assert!(
                    caster_msgs.iter().any(|m| m.is(expected_op))
                        && witness_msgs.iter().any(|m| m.is(expected_op)),
                    "{hero_name} {slot:?} missing projectile packet {expected_op:?}"
                );
            }
            if let Some(zone) = slot_spec.zone {
                assert!(
                    caster_msgs
                        .iter()
                        .any(|m| m.is(Opcode::CreateZoneOfControl))
                        && witness_msgs
                            .iter()
                            .any(|m| m.is(Opcode::CreateZoneOfControl)),
                    "{hero_name} {slot:?} missing CreateZoneOfControl"
                );
                if zone.ring_segments > 0 {
                    let rect_count = caster_msgs
                        .iter()
                        .filter(|m| m.is(Opcode::CreateRectZoneOfControl))
                        .count();
                    assert_eq!(
                        rect_count,
                        usize::from(zone.ring_segments),
                        "{hero_name} {slot:?} ring barrier segment mismatch"
                    );
                }
            }
            if let Some(motion) = slot_spec.motion {
                let expected_op = match motion.kind {
                    MotionKind::Blink => Opcode::TeleportTo,
                    MotionKind::Dash | MotionKind::BackwardHop => Opcode::AutoMoveTo,
                };
                assert!(
                    caster_msgs.iter().any(|m| m.is(expected_op)),
                    "{hero_name} {slot:?} missing motion packet {expected_op:?}"
                );
            }
            if slot_spec
                .buffs
                .iter()
                .any(|buff| buff_kind_definition(buff.kind).is_some())
            {
                assert!(
                    caster_msgs.iter().any(|m| m.is(Opcode::ApplyBuffCompact)),
                    "{hero_name} {slot:?} missing ApplyBuffCompact"
                );
            }
            assert!(!caster_msgs.iter().any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(buff))
                    if [BuffDefinition::WeaponInfusion.as_raw(), BuffDefinition::CrystalInfusion.as_raw()]
                        .contains(&buff.prefix.definition)
            )), "{hero_name} {slot:?} used an item infusion as an ability buff");
            if slot_spec.has_charges {
                assert!(
                    caster_msgs.iter().any(|m| {
                        m.is(Opcode::ModifyAbilityCharges)
                            && ModifyAbilityChargesBody::read_with_padding(&m.body)
                                .is_ok_and(|(b, _)| b.owner == 1500)
                    }),
                    "{hero_name} {slot:?} missing ModifyAbilityCharges"
                );
            }
            if let Some(recast) = slot_spec.recast {
                assert!(
                    caster_msgs.iter().any(|m| {
                        m.is(Opcode::OverrideAbility)
                            && OverrideAbilityBody::read_with_padding(&m.body).is_ok_and(
                                |(b, _)| b.replacement == u32::from(recast.override_selector),
                            )
                    }),
                    "{hero_name} {slot:?} missing OverrideAbility recast open"
                );
            }
            for m in &caster_msgs {
                match m.known_opcode() {
                    Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                        let Fields::BuffApplication(buff) =
                            m.fields().expect("valid BuffApplication")
                        else {
                            panic!("{hero_name} {slot:?} failed to decode BuffApplication");
                        };
                        assert!(
                            buff.prefix.definition <= MAX_KINDRED_BUFF_DEF_ID,
                            "{hero_name} {slot:?} emitted out-of-bounds buff def {}",
                            buff.prefix.definition
                        );
                    }
                    Some(
                        op @ (Opcode::FireProjectile
                        | Opcode::FirePointProjectile
                        | Opcode::FireDirectedProjectile),
                    ) => {
                        let op_idx = match ProjectileAction::read_body(op, &m.body)
                            .expect("valid ProjectileFire")
                        {
                            ProjectileAction::FireTracked(f) => f.operand,
                            ProjectileAction::FirePoint(f) => f.operand,
                            ProjectileAction::FireDirected(f) => f.operand,
                            ProjectileAction::Detonate { .. } => continue,
                        };
                        assert!(
                            op_idx <= MAX_PROJECTILE_DEF_IDX,
                            "{hero_name} {slot:?} emitted out-of-bounds projectile def {op_idx}"
                        );
                    }
                    Some(Opcode::PlayPfxAtLocation) => {
                        let pfx = m
                            .play_pfx_at_location()
                            .expect("valid 0x0419 PlayPfxAtLocation");
                        assert_ne!(
                            pfx.effect_key, 0,
                            "{hero_name} {slot:?} 0x0419 zero PFX key"
                        );
                        assert!(
                            halcyon_data::lookup_pfx_by_hash(pfx.effect_key).is_some(),
                            "{hero_name} {slot:?} 0x0419 unknown PFX key 0x{:08x}",
                            pfx.effect_key
                        );
                        assert!(
                            pfx.yaw_rad().is_finite(),
                            "{hero_name} {slot:?} 0x0419 non-finite yaw_rad"
                        );
                    }
                    Some(Opcode::OverrideAbility) => {
                        let (body, _) =
                            OverrideAbilityBody::read_with_padding(&m.body).expect("valid 0x041A");
                        assert_eq!(body.flag, 0, "{hero_name} {slot:?} 0x041A flag must be 0");
                    }
                    Some(Opcode::CreateZoneOfControl) => {
                        let Some(ZoneAction::Create {
                            source,
                            anchor,
                            parameters,
                            flag,
                            ..
                        }) = m.zone_action()
                        else {
                            continue;
                        };
                        assert_eq!(flag, 1, "{hero_name} {slot:?} 0x0421 flag must be 1");
                        assert_eq!(
                            anchor, source,
                            "{hero_name} {slot:?} 0x0421 anchor mismatch"
                        );
                        assert_eq!(
                            parameters[1],
                            (-1.0_f32).to_bits(),
                            "{hero_name} {slot:?} 0x0421 cone angle must be -1.0"
                        );
                    }
                    _ => {}
                }
            }
        }
    }
}

#[tokio::test]
async fn projectiles_delayed_blasts_and_ardan_gauntlet_ring_complete_full_lifecycles() {
    // 1. Ardan C (257): Gauntlet spawns 8 octagon walls + center zone and destroys all 9 on expiry.
    let (shared, mut rx0, mut rx1, _rx5) = setup_5v5_room_with_two_peers(257, 244, 243);
    {
        let mut room = shared.lock().unwrap();
        let ardan_id = room.world.entities[0].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[2] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: ardan_id,
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position { x: 14.0, y: 0.0 }),
            }),
        );
    }
    let init0 = drain_deliveries(&mut rx0);
    let init1 = drain_deliveries(&mut rx1);
    assert_eq!(
        init0
            .iter()
            .filter(|m| m.is(Opcode::CreateRectZoneOfControl))
            .count(),
        8
    );
    assert_eq!(
        init1
            .iter()
            .filter(|m| m.is(Opcode::CreateZoneOfControl))
            .count(),
        1
    );
    assert!(init0.iter().any(|m| {
        m.forced_move()
            .is_some_and(|fm| fm.mode == ForcedMoveMode::Dash && fm.actor == 1500)
    }));

    // A previously eligible witness can leave fog range before the timed
    // expiry. It needs the teardowns without the now-hidden caster's other
    // messages. The writer independently filters these against registration.
    {
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let team = room.world.entities[1].team;
        room.visible[usize::from(team)].remove(&source);
    }
    let mut expire1 = Vec::new();
    // Tick past 3.5s (70 ticks) to observe all 9 ZoneAction::Destroy packets.
    let mut expire0 = Vec::new();
    for _ in 0..80 {
        let mut room = shared.lock().unwrap();
        room.world.tick += 1;
        end_of_tick(&mut room);
        expire0.extend(drain_deliveries(&mut rx0));
        expire1.extend(drain_deliveries(&mut rx1));
    }
    assert_eq!(
        expire0
            .iter()
            .filter(|m| m.is(Opcode::DestroyZoneOfControl))
            .count(),
        9
    );

    assert_eq!(expire1.len(), 9);
    assert!(expire1.iter().all(|m| m.is(Opcode::DestroyZoneOfControl)));

    // 2. Baron A (261): Point projectile + delayed blast + hit detonation + charge regen.
    let (baron_shared, mut brx0, _brx1, _brx5) = setup_5v5_room_with_two_peers(261, 244, 243);
    {
        let mut room = baron_shared.lock().unwrap();
        let baron_id = room.world.entities[0].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[0] = 5;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: baron_id,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 13.0, y: 0.0 }),
            }),
        );
    }
    let b_cast = drain_deliveries(&mut brx0);
    assert!(b_cast.iter().any(|m| m.is(Opcode::FirePointProjectile)));
    assert!(b_cast.iter().any(|m| m.is(Opcode::CreateZoneOfControl)));
    assert!(b_cast.iter().any(|m| m.is(Opcode::ModifyAbilityCharges)));

    let mut b_detonate = Vec::new();
    for _ in 0..35 {
        let mut room = baron_shared.lock().unwrap();
        room.world.tick += 1;
        end_of_tick(&mut room);
        b_detonate.extend(drain_deliveries(&mut brx0));
    }
    assert!(b_detonate.iter().any(|m| m.is(Opcode::DetonateProjectile)));
    assert!(
        b_detonate
            .iter()
            .any(|m| m.is(Opcode::DestroyZoneOfControl))
    );
    assert!(b_detonate.iter().any(|m| m.is(Opcode::PlayPfxAtLocation)));

    // 3. Glaive A (249) dash + knockback + stun on Damage event.
    let (glaive_shared, mut grx0, mut grx1, _grx5) = setup_5v5_room_with_two_peers(249, 244, 243);
    {
        let mut room = glaive_shared.lock().unwrap();
        let gid = room.world.entities[0].id;
        let eid = room.world.entities[5].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[0] = 5;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        let events = [
            Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: gid,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 12.5, y: 0.0 }),
            }),
            Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: None,
                source: gid,
                target: eid,
                amount: 140.0,
                hp: 2860.0,
            }),
        ];
        crate::abilities::publish(&mut room, &events);
    }
    let g_msgs = drain_deliveries(&mut grx0);
    let g_wit = drain_deliveries(&mut grx1);
    assert!(g_msgs.iter().any(|m| {
        m.forced_move()
            .is_some_and(|f| f.actor == 1500 && f.mode == ForcedMoveMode::Dash)
    }));
    assert!(g_msgs.iter().any(|m| {
        m.forced_move()
            .is_some_and(|f| f.actor == 1505 && f.mode == ForcedMoveMode::Knockback)
    }));
    assert!(g_wit.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.target == 1505 && b.prefix.source == 1500
        )
    }));
}

#[tokio::test]
async fn malene_dual_form_grace_resets_recasts_and_buff_timeouts_emit_typed_frames() {
    // 1. Malene (281): C1 -> Shadow form overrides [0->1, 2->3, 4->5], B2 untargetable pool, C2 -> Clear.
    let (malene_room, mut mrx0, _mrx1, _mrx5) = setup_5v5_room_with_two_peers(281, 244, 243);
    {
        let mut room = malene_room.lock().unwrap();
        for slot_idx in 0u8..3 {
            room.receive(
                0,
                1,
                RequestUpgradeAbilityBody {
                    ability_slot: slot_idx,
                }
                .encode_padded(),
            )
            .unwrap();
            room.world.tick += 1;
        }
        let _ = drain_deliveries(&mut mrx0);

        // Toggle into Shadow Form (selector 4 = C1).
        room.receive(
            0,
            1,
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 4,
            }
            .encode_padded(),
        )
        .unwrap();
    }
    let mut shadow_msgs = Vec::new();
    for _ in 0..8 {
        let mut room = malene_room.lock().unwrap();
        room.tick();
        shadow_msgs.extend(drain_deliveries(&mut mrx0));
    }
    let overrides: Vec<(u32, u32)> = shadow_msgs
        .iter()
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| {
            OverrideAbilityBody::read_with_padding(&m.body)
                .ok()
                .map(|(b, _)| (b.key, b.replacement))
        })
        .collect();
    assert_eq!(overrides, vec![(0, 1), (2, 3), (4, 5)]);

    // Cast Shadow B2 (selector 3 = Wicked Escapade): untargetable flyout + Shadow Pool zone.
    {
        let mut room = malene_room.lock().unwrap();
        room.receive(
            0,
            1,
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 3,
            }
            .encode_padded(),
        )
        .unwrap();
    }
    let mut b2_msgs = Vec::new();
    for _ in 0..6 {
        let mut room = malene_room.lock().unwrap();
        room.tick();
        b2_msgs.extend(drain_deliveries(&mut mrx0));
    }
    assert!(b2_msgs.iter().any(|m| m.is(Opcode::CreateZoneOfControl)));
    assert!(b2_msgs.iter().any(|m| {
        m.flyout()
            .is_some_and(|f| f.text() == Some(FlyoutText::Invulnerable))
    }));

    // Toggle back to Light Form (selector 5 = C2) -> ClearAbilityOverride 0, 2, 4.
    for _ in 0..120 {
        malene_room.lock().unwrap().tick();
    }
    let _ = drain_deliveries(&mut mrx0);
    {
        let mut room = malene_room.lock().unwrap();
        room.receive(
            0,
            1,
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 5,
            }
            .encode_padded(),
        )
        .unwrap();
    }
    let mut light_msgs = Vec::new();
    for _ in 0..6 {
        let mut room = malene_room.lock().unwrap();
        room.tick();
        light_msgs.extend(drain_deliveries(&mut mrx0));
    }
    let cleared: Vec<u32> = light_msgs
        .iter()
        .filter(|m| m.is(Opcode::ClearAbilityOverride))
        .filter_map(|m| {
            ClearAbilityOverrideBody::read_with_padding(&m.body)
                .ok()
                .map(|(b, _)| b.key)
        })
        .collect();
    assert_eq!(cleared, vec![0, 2, 4]);

    // 2. Grace C (406): Resets A & B cooldowns to 0.0 and emits Heal PFX.
    let (grace_room, mut g_rx0, _g_rx1, _g_rx5) = setup_5v5_room_with_two_peers(406, 244, 243);
    {
        let mut room = grace_room.lock().unwrap();
        let gid = room.world.entities[0].id;
        let aid = room.world.entities[1].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[2] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: gid,
                slot: AbilitySlot::C,
                target: CastTarget::Entity(aid),
            }),
        );
    }
    let grace_msgs = drain_deliveries(&mut g_rx0);
    let key_a = fnv1a_32("Ability__Grace__A");
    let key_b = fnv1a_32("Ability__Grace__B");
    assert!(grace_msgs.iter().any(|m| {
        ModifyCooldownBody::read_with_padding(&m.body).is_ok_and(|(b, _)| {
            b.key == key_a && b.value == 0.0 && b.cooldown_mode() == Some(CooldownMode::Set)
        })
    }));
    assert!(grace_msgs.iter().any(|m| {
        ModifyCooldownBody::read_with_padding(&m.body).is_ok_and(|(b, _)| {
            b.key == key_b && b.value == 0.0 && b.cooldown_mode() == Some(CooldownMode::Set)
        })
    }));

    // 3. Anka A (429): Cast A -> OverrideAbility(0 -> 1) -> Recast A2 -> Blink TeleportTo + ClearAbilityOverride + Cooldown!
    let (anka_room, mut arx0, _arx1, _arx5) = setup_5v5_room_with_two_peers(429, 244, 243);
    {
        let mut room = anka_room.lock().unwrap();
        let aid = room.world.entities[0].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[0] = 5;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: aid,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 13.0, y: 0.0 }),
            }),
        );
        let stage1 = drain_deliveries(&mut arx0);
        assert!(stage1.iter().any(|m| m.is(Opcode::FireDirectedProjectile)));
        assert!(stage1.iter().any(|m| {
            OverrideAbilityBody::read_with_padding(&m.body)
                .is_ok_and(|(b, _)| b.key == 0 && b.replacement == 1)
        }));

        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: aid,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 13.0, y: 0.0 }),
            }),
        );
        let stage2 = drain_deliveries(&mut arx0);
        assert!(stage2.iter().any(|m| {
            TeleportToBody::read_with_padding(&m.body).is_ok_and(|(b, _)| b.actor == 1500)
        }));
        assert!(stage2.iter().any(|m| {
            ClearAbilityOverrideBody::read_with_padding(&m.body).is_ok_and(|(b, _)| b.key == 0)
        }));
        assert!(stage2.iter().any(|m| {
            ModifyCooldownBody::read_with_padding(&m.body).is_ok_and(|(b, _)| b.value == 8.0)
        }));
    }

    // 4. Ringo B (243): grants Buff + AttackSpeed/MoveSpeed AttributeChange, then TimeoutBuff + stat revert!
    let (ringo_room, mut rrx0, _rrx1, _rrx5) = setup_5v5_room_with_two_peers(243, 244, 243);
    {
        let mut room = ringo_room.lock().unwrap();
        let rid = room.world.entities[0].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[1] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: rid,
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            }),
        );
    }
    let ringo_init = drain_deliveries(&mut rrx0);
    assert!(
        ringo_init.iter().any(|m| {
            AttributeChange::read(m).is_some_and(|a| a.value > 0.0 && a.actor == 1500)
        })
    );
    let mut ringo_expire = Vec::new();
    for _ in 0..85 {
        let mut room = ringo_room.lock().unwrap();
        room.world.tick += 1;
        end_of_tick(&mut room);
        ringo_expire.extend(drain_deliveries(&mut rrx0));
    }
    assert!(ringo_expire.iter().any(|m| m.is(Opcode::TimeoutBuff)));
    assert!(
        ringo_expire.iter().any(|m| {
            AttributeChange::read(m).is_some_and(|a| a.value < 0.0 && a.actor == 1500)
        })
    );

    // 5. Amael C (925): Vertical ActorBounceBody on enemy hit!
    let (amael_room, mut amrx0, _amrx1, _amrx5) = setup_5v5_room_with_two_peers(925, 244, 243);
    {
        let mut room = amael_room.lock().unwrap();
        let aid = room.world.entities[0].id;
        let eid = room.world.entities[5].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[2] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        crate::abilities::publish(
            &mut room,
            &[
                Event::Combat(CombatEvent::Cast {
                    projectiles: Vec::new(),
                    source: aid,
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 13.0, y: 0.0 }),
                }),
                Event::Combat(CombatEvent::Damage {
                    projectile: None,
                    effect: ImpactEffect::Standard,
                    presentation: None,
                    source: aid,
                    target: eid,
                    amount: 200.0,
                    hp: 2800.0,
                }),
            ],
        );
    }
    let amael_msgs = drain_deliveries(&mut amrx0);
    assert!(amael_msgs.iter().any(|m| {
        ActorBounceBody::read_with_padding(&m.body)
            .is_ok_and(|(b, _)| b.actor == 1505 && b.height > 0.0)
    }));
}

#[tokio::test]
async fn unknown_witness_viewer_does_not_receive_projectiles_or_zones() {
    // Ringo (243) firing A (projectile) and Celeste (285) firing A (zone) when seat 1 has NOT declared caster 1500.
    for (type_id, slot, target) in [
        (
            243u16,
            AbilitySlot::A,
            CastTarget::Point(Position { x: 14.0, y: 0.0 }),
        ),
        (
            285u16,
            AbilitySlot::A,
            CastTarget::Point(Position { x: 14.0, y: 0.0 }),
        ),
    ] {
        let (shared, mut rx0, mut rx1, _rx5) = setup_5v5_room_with_two_peers(type_id, 244, 243);
        {
            let mut room = shared.lock().unwrap();
            let cid = room.world.entities[0].id;
            {
                let mut ranks = room.world.entities.ability_ranks(0);
                ranks[0] = 1;
                room.world.entities.set_ability_ranks(0, ranks);
            }
            // Wipe witness seat 1's scene view so it does not know caster 1500.
            room.scene_views[1] = crate::replication::slots::tower_aggro::View::default();
            catalog::publish_event(
                &mut room,
                &Event::Combat(CombatEvent::Cast {
                    projectiles: Vec::new(),
                    source: cid,
                    slot,
                    target,
                }),
            );
        }
        let caster_msgs = drain_deliveries(&mut rx0);
        let witness_msgs = drain_deliveries(&mut rx1);
        assert!(
            !caster_msgs.is_empty(),
            "known caster view should receive its wire batch for {type_id}"
        );
        assert!(
            !witness_msgs.iter().any(|m| matches!(
                m.known_opcode(),
                Some(
                    Opcode::FireProjectile
                        | Opcode::FirePointProjectile
                        | Opcode::FireDirectedProjectile
                        | Opcode::CreateZoneOfControl
                        | Opcode::CreateRectZoneOfControl
                )
            )),
            "unknown witness view for {type_id} received unsafe projectile/zone packet"
        );
    }
}

#[tokio::test]
async fn pfx_hashes_are_genuine_cff0_and_yaw_rad_matches_aim_heading() {
    // 1. Directional cast (Ringo 243 slot A) carries authentic CFF0 hash and aim heading in yaw_rad.
    let (shared, mut rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(243, 244, 257);
    let expected_yaw = {
        let mut room = shared.lock().unwrap();
        let origin = room.world.entities.position(0);
        let aim = Position {
            x: origin.x + 3.0,
            y: origin.y + 4.0,
        };
        let cid = room.world.entities[0].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[0] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: cid,
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            }),
        );
        (aim.y - origin.y).atan2(aim.x - origin.x)
    };
    let msgs = drain_deliveries(&mut rx0);
    let pfx_frames: Vec<_> = msgs
        .iter()
        .filter_map(|m| m.play_pfx_at_location())
        .collect();
    assert!(!pfx_frames.is_empty(), "Ringo A must emit 0x0419");
    for pfx in pfx_frames {
        assert_ne!(pfx.effect_key, 0);
        assert_ne!(pfx.effect_key, fnv1a_32("Ability__Ringo__A"));
        assert_ne!(pfx.effect_key, fnv1a_32("Ability__Ringo__A__Hit"));
        assert!(halcyon_data::lookup_pfx_by_hash(pfx.effect_key).is_some());
        assert!(
            (pfx.yaw_rad() - expected_yaw).abs() < 1e-4,
            "expected yaw_rad ~{expected_yaw}, got {}",
            pfx.yaw_rad()
        );
    }

    // 2. Event::Heal uses verified HealPulse CFF0 hash and finite heading yaw_rad (not HP amount).
    {
        let mut room = shared.lock().unwrap();
        let healer = room.world.entities[0].id;
        let ally = room.world.entities[1].id;
        crate::abilities::publish(
            &mut room,
            &[Event::Combat(CombatEvent::Heal {
                source: healer,
                target: ally,
                amount: 420.0,
                hp: 1500.0,
            })],
        );
    }
    let heal_msgs = drain_deliveries(&mut rx0);
    let heal_pfx = heal_msgs
        .iter()
        .filter_map(|m| m.play_pfx_at_location())
        .collect::<Vec<_>>();
    assert!(!heal_pfx.is_empty(), "Heal event must emit 0x0419");
    for pfx in heal_pfx {
        assert_ne!(pfx.effect_key, fnv1a_32("PFX__HeroKit__HealPulse"));
        assert_eq!(pfx.effect_key, archetype_pfx(PfxArchetype::HealPulse).hash);
        assert!(halcyon_data::lookup_pfx_by_hash(pfx.effect_key).is_some());
        assert!(pfx.yaw_rad().is_finite());
        assert!(pfx.yaw_rad().abs() <= std::f32::consts::PI + 1e-4);
    }

    // 3. Silvernail (trap cast) emits authentic CFF0 hash rather than synthetic __Stake.
    let (s_room, mut srx0, _srx1, _srx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Silvernail.as_raw(), 244, 243);
    {
        let mut room = s_room.lock().unwrap();
        let sid = room.world.entities[0].id;
        {
            let mut ranks = room.world.entities.ability_ranks(0);
            ranks[0] = 1;
            room.world.entities.set_ability_ranks(0, ranks);
        }
        catalog::publish_event(
            &mut room,
            &Event::Combat(CombatEvent::Cast {
                projectiles: Vec::new(),
                source: sid,
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 14.0, y: 2.0 }),
            }),
        );
    }
    let silvernail_msgs = drain_deliveries(&mut srx0);
    let s_pfx: Vec<_> = silvernail_msgs
        .iter()
        .filter_map(|m| m.play_pfx_at_location())
        .collect();
    assert!(!s_pfx.is_empty(), "Silvernail A must emit 0x0419");
    for pfx in s_pfx {
        assert_ne!(pfx.effect_key, fnv1a_32("Ability__Silvernail__A__Stake"));
        assert!(halcyon_data::lookup_pfx_by_hash(pfx.effect_key).is_some());
        assert!(pfx.yaw_rad().is_finite());
    }
}

#[tokio::test]
async fn smoke_bomb_uses_native_buff_and_both_allied_cloak_rows() {
    let (shared, mut own, mut ally, mut enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Sayoc.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let id = room.world.entities[0].id;
    let victim = room.world.entities[5].id;
    let enemy_team = room.world.entities[5].team;
    assert_ne!(enemy_team, room.world.entities[0].team);
    for index in 0..10 {
        room.world.entities[index].bot = false;
    }
    for index in 10..room.world.entities.len() {
        let actor = &room.world.entities[index];
        if actor.kind == Kind::Tower && actor.team == enemy_team {
            room.world.entities.set_hp(index, 0.0);
        }
    }
    let actor = u32::from(wire_id(id));
    room.world
        .command(id, halcyon_sim::Command::Learn(AbilitySlot::B))
        .unwrap();
    room.world
        .command(
            id,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    for _ in 0..40 {
        let events = room.world.step();
        room.replicate(&events);
        end_of_tick(&mut room);
        if room.world.active_stealth(0).is_some() {
            break;
        }
    }
    assert!(!room.world.visible_index(enemy_team, 0));
    let find_instance = |records: &[Message]| {
        records.iter().find_map(|msg| {
            let Ok(Fields::BuffApplication(buff)) = msg.fields() else {
                return None;
            };
            (buff.prefix.target == actor
                && buff.prefix.definition == BuffDefinition::TakaSmokeBombInvisibility.as_raw())
            .then_some(buff.prefix.instance)
        })
    };
    let own_records = drain_deliveries(&mut own);
    let instance = find_instance(&own_records).expect("Taka compact stealth buff");
    assert_eq!(find_instance(&drain_deliveries(&mut ally)), Some(instance));
    assert_eq!(find_instance(&drain_deliveries(&mut enemy)), None);
    for (index, mask) in [
        (1, halcyon_protocol::MASK_FULL),
        (2, halcyon_protocol::MASK_HIDDEN),
    ] {
        assert!(own_records.iter().any(|msg| matches!(
            msg.fields(),
            Ok(Fields::ActorVisibility { actor: id, index: row, state, masks, .. })
                if id == actor && row == index && state & halcyon_protocol::VISIBILITY_BIT_STEALTH != 0
                    && masks == [mask, 0]
        )));
    }
    assert!(own_records.iter().any(|msg| {
        AttributeChange::read(msg).is_some_and(|change| {
            change.actor == actor
                && change.index == NativeItemStat::MoveSpeedAmplifier as u8
                && change.value > 0.0
        })
    }));
    for _ in 0..15 {
        room.world.step();
    }
    let victim_pos = room.world.entities.position(0);
    room.world.entities.set_position(
        5,
        Position {
            x: victim_pos.x + 1.0,
            ..victim_pos
        },
    );
    room.world
        .command(id, halcyon_sim::Command::Attack(victim))
        .unwrap();
    for _ in 0..30 {
        let events = room.world.step();
        room.replicate(&events);
        end_of_tick(&mut room);
        if room.world.active_stealth(0).is_none() {
            break;
        }
    }
    assert!(drain_deliveries(&mut own).iter().any(|msg| {
        msg.is(Opcode::CancelBuff)
            && matches!(msg.fields(), Ok(Fields::BuffAction { key: id, .. }) if id == instance)
    }));
}
#[tokio::test]
async fn alpha_core_charge_dash_uses_world_standoff_endpoint() {
    let (shared, mut caster, mut ally, _) =
        setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world
        .command(1, halcyon_sim::Command::Learn(AbilitySlot::B))
        .unwrap();
    let origin = room.world.entities.position(0);
    let target = room.world.entities.position(5);
    let target_wire = u32::from(wire_id(room.world.entities[5].id));
    room.receive(
        0,
        1,
        RequestTargetAbilityBody {
            target: target_wire,
            selector: 1,
        }
        .encode_padded(),
    )
    .unwrap();
    for _ in 0..12 {
        room.tick();
    }
    let arrived = room.world.entities.position(0);
    let distance = (target.x - arrived.x).hypot(target.y - arrived.y);
    assert!((distance - 1.9).abs() < 0.001, "{origin:?} -> {arrived:?}");
    for deliveries in [&mut caster, &mut ally] {
        let dash = drain_deliveries(deliveries)
            .iter()
            .filter_map(Message::forced_move)
            .find(|dash| dash.actor == 1500 && dash.mode == ForcedMoveMode::Dash)
            .expect("Alpha B dash");
        assert_eq!(dash.speed, 16.);
        assert_eq!(
            [dash.destination[0], dash.destination[2]],
            [arrived.x, arrived.y]
        );
    }
}

#[tokio::test]
async fn caine_and_kinetic_b_publish_actual_resets_without_infusion_or_attack_speed() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Command;

    for (template, reset_slots) in [
        (EntityTemplate::Caine, &[AbilitySlot::A, AbilitySlot::C][..]),
        (EntityTemplate::Kinetic, &[AbilitySlot::A][..]),
    ] {
        let (shared, mut caster, _, _) = setup_5v5_room_with_two_peers(template.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let aim = CastTarget::Point(Position { x: 13., y: 0. });
        for slot in ALL_SLOTS {
            room.world.command(1, Command::Learn(slot)).unwrap();
        }
        for &slot in reset_slots {
            room.world
                .command(1, Command::Cast { slot, target: aim })
                .unwrap();
            for _ in 0..20 {
                let events = room.world.step();
                crate::abilities::publish(&mut room, &events);
            }
            assert!(
                room.world
                    .command(1, Command::Cast { slot, target: aim })
                    .is_err()
            );
        }
        let ammo = room.world.kit_ammo(1, AbilitySlot::A);
        if template == EntityTemplate::Caine {
            assert_eq!(ammo, 3);
        }
        drain_deliveries(&mut caster);

        room.world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: aim,
                },
            )
            .unwrap();
        for _ in 0..12 {
            let events = room.world.step();
            crate::abilities::publish(&mut room, &events);
        }
        let records = drain_deliveries(&mut caster);
        assert!(records.iter().any(|m| {
            m.forced_move()
                .is_some_and(|m| m.actor == 1500 && m.mode == ForcedMoveMode::Dash)
        }));
        assert!(!records.iter().any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(buff)) if buff.prefix.definition == 283)));
        assert!(!records.iter().any(|m| {
            m.is(Opcode::ModifyActorAttribute)
                && AttributeChange::read_exact_or_padded(&m.body)
                    .is_ok_and(|a| a.actor == 1500 && a.index == NativeItemStat::AttackSpeed as u8)
        }));
        for &slot in reset_slots {
            let key = fnv1a_32(ability_id_for_hero_slot(
                template.as_raw(),
                data_slot(slot),
                0,
            ));
            assert!(records.iter().any(|m| m.is(Opcode::ModifyCooldown)
                && ModifyCooldownBody::read_exact_or_padded(&m.body).is_ok_and(|cd| cd.owner
                    == 1500
                    && cd.key == key
                    && cd.value == 0.
                    && cd.cooldown_mode() == Some(CooldownMode::Set))));
        }
        if template == EntityTemplate::Caine {
            assert_eq!(room.world.kit_ammo(1, AbilitySlot::A), 5);
            assert!(records.iter().any(|m| {
                m.is(Opcode::ModifyAbilityCharges)
                    && ModifyAbilityChargesBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|c| c.owner == 1500 && c.ability_slot == 0 && c.operand == 5)
            }));
        }
    }
}

#[tokio::test]
async fn adagio_cast_weapon_attribute_expires_without_item_infusion_or_buff_timeout() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Command;

    let (shared, mut caster, _, _) =
        setup_5v5_room_with_two_peers(EntityTemplate::Adagio.as_raw(), 242, 243);
    let mut room = shared.lock().unwrap();
    room.world
        .command(1, Command::Learn(AbilitySlot::B))
        .unwrap();
    room.world
        .command(
            1,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    for _ in 0..10 {
        let events = room.world.step();
        crate::abilities::publish(&mut room, &events);
    }
    let weapon_deltas = |records: &[Message]| {
        records
            .iter()
            .filter(|m| m.is(Opcode::ModifyActorAttribute))
            .filter_map(|m| AttributeChange::read_exact_or_padded(&m.body).ok())
            .filter(|a| a.actor == 1500 && a.index == NativeItemStat::WeaponPower as u8)
            .map(|a| a.value)
            .collect::<Vec<_>>()
    };
    let cast = drain_deliveries(&mut caster);
    assert_eq!(weapon_deltas(&cast), [35.]);
    assert!(cast.iter().all(|m| !matches!(m.fields(), Ok(Fields::BuffApplication(buff)) if matches!(buff.prefix.definition, 283 | 284))));
    room.world.tick += 6 * halcyon_sim::TICK_HZ;
    end_of_tick(&mut room);
    let expired = drain_deliveries(&mut caster);
    assert_eq!(weapon_deltas(&expired), [-35.]);
    assert!(!expired.iter().any(|m| m.is(Opcode::TimeoutBuff)));
}

#[tokio::test]
async fn skye_native_cancel_only_stops_the_barrage_on_its_own_selector() {
    use halcyon_protocol::RequestCancelAbilityBody;
    let skye = halcyon_data::EntityTemplate::Skye.as_raw();
    for explicit_cancel in [false, true] {
        let (shared, _owner, _ally, _enemy) = setup_5v5_room_with_two_peers(skye, 244, 243);
        let mut room = shared.lock().unwrap();
        let learn = RequestUpgradeAbilityBody { ability_slot: 0 }.encode_padded();
        room.receive(0, 1, learn).unwrap();
        let cast = RequestPointAbilityBody {
            coordinates: [13.0, 0.0, 0.0],
            selector: catalog::primary_selector(skye, AbilitySlot::A).unwrap(),
        }
        .encode_padded();
        if explicit_cancel {
            room.receive(0, 1, cast.clone()).unwrap();
            room.receive(
                0,
                1,
                RequestCancelAbilityBody {
                    ability_slot: 0,
                    cancel_flag: 0,
                }
                .encode_padded(),
            )
            .unwrap();
            for _ in 0..12 {
                room.tick();
            }
            assert_eq!(
                room.world.entities.hp(5),
                3000.0,
                "cancelled windup deals no damage"
            );
        }
        room.receive(0, 1, cast).unwrap();
        for _ in 0..12 {
            room.tick();
        }
        let before = room.world.entities.hp(5);
        assert!(before < 3000.0);
        let unrelated = RequestCancelAbilityBody {
            ability_slot: catalog::primary_selector(skye, AbilitySlot::B).unwrap(),
            cancel_flag: 0,
        }
        .encode_padded();
        let messages = room.receive(0, 1, unrelated).unwrap();
        let cancel = messages
            .iter()
            .find(|m| m.is(Opcode::CancelAbility))
            .unwrap();
        let cancel = halcyon_protocol::CancelAbilityBody::read_body(&cancel.body).unwrap();
        let b_operand = catalog::learn_operand(skye, AbilitySlot::B).unwrap();
        assert_eq!(cancel.reference, u32::from(b_operand));
        for _ in 0..12 {
            room.tick();
        }
        assert!(room.world.entities.hp(5) < before);
        let stop = if explicit_cancel {
            RequestCancelAbilityBody {
                ability_slot: 0,
                cancel_flag: 0,
            }
            .encode_padded()
        } else {
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 1,
            }
            .encode_padded()
        };
        assert!(
            room.receive(0, 1, stop)
                .unwrap()
                .iter()
                .any(|m| m.is(Opcode::CancelAbility))
        );
        for _ in 0..12 {
            room.tick();
        }
        let stopped = room.world.entities.hp(5);
        for _ in 0..12 {
            room.tick();
        }
        assert!(room.world.entities.hp(5) >= stopped);
    }
}

#[tokio::test]
async fn overlapping_targeted_shots_detonate_only_their_own_wire_object() {
    use halcyon_sim::{CastProjectile, ProjectileEnd, ProjectileId};
    let (shared, mut rx, _, _) = setup_5v5_room_with_two_peers(243, 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let position = room.world.entities.position(5);
    let aim = CastTarget::Entity(target);
    let mut ranks = room.world.entities.ability_ranks(0);
    ranks[0] = 1;
    room.world.entities.set_ability_ranks(0, ranks);
    let mut wire = Vec::new();
    for n in [1, 2] {
        let shot = CastProjectile {
            id: ProjectileId::Hero(n),
            target: aim,
        };
        catalog::publish_event(
            &mut room,
            &CombatEvent::Cast {
                source,
                target: aim,
                slot: AbilitySlot::A,
                projectiles: vec![shot],
            }
            .into(),
        );
        let msgs = drain_deliveries(&mut rx);
        let ids: Vec<_> = msgs
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::Projectile(ProjectileAction::FireTracked(f)) => Some(f.projectile),
                Fields::Projectile(ProjectileAction::FireDirected(f)) => Some(f.projectile),
                Fields::Projectile(ProjectileAction::FirePoint(f)) => Some(f.projectile),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 1);
        wire.push(ids[0]);
    }
    assert_ne!(wire[0], wire[1]);
    for (n, expected) in [(3, None), (2, Some(wire[1])), (2, None), (1, Some(wire[0]))] {
        on_combat_event(
            &mut room,
            &CombatEvent::ProjectileEnded {
                projectile: ProjectileId::Hero(n),
                source,
                target: Some(target),
                position: Some(position),
                reason: ProjectileEnd::Arrived,
            }
            .into(),
        );
        let ids: Vec<_> = drain_deliveries(&mut rx)
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::Projectile(ProjectileAction::Detonate { projectile, .. }) => {
                    Some(projectile)
                }
                _ => None,
            })
            .collect();
        assert_eq!(ids, expected.into_iter().collect::<Vec<_>>());
    }
}
