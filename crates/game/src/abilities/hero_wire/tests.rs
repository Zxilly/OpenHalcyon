use super::*;
use crate::abilities::catalog::all_heroes;
use crate::abilities::cooldowns::fnv1a_32;
use crate::replication::messages;
use crate::{Opcode, Peer, RoomPhase, Rooms};
use halcyon_protocol::ce::KnownQueue;
use halcyon_protocol::{
    AttributeChange, ClearAbilityOverrideBody, CooldownMode, EntitySpawnBody, Fields, Flyout,
    FlyoutText, MAX_KINDRED_BUFF_DEF_ID, MAX_PROJECTILE_DEF_IDX, ModifyAbilityChargesBody,
    ModifyCooldownBody, OverrideAbilityBody, PlayPointAbilityBody, PlayTargetAbilityBody,
    ProjectileAction, RequestPointAbilityBody, RequestTargetAbilityBody, RequestUpgradeAbilityBody,
    ZoneAction,
};
use halcyon_sim::{
    AbilitySlot, ActiveSimBuff, CastTarget, CombatEvent, Event, ImpactEffect, Position,
    ProjectileEnd, ProjectileId, ProjectileLaunchKind, SimBuffKind,
};
use halcyon_types::MatchHost;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

#[test]
fn rise_equipment_flask_and_proc_match_recorded_compact_applications() {
    // c65272bb, opening purchases at 15 s and Banner's first proc at 48.63 s.
    for (target, source, instance, definition, seconds, expected) in [
        (
            1517,
            1517,
            7921,
            sim_buff_to_wire(SimBuffKind::StormguardBannerEquipped).unwrap(),
            -1.,
            [
                0, 0, 5, 0xed, 0, 0, 5, 0xed, 0xbc, 0, 0, 0, 0x1e, 0xf1, 1, 0x4d,
            ],
        ),
        (
            1516,
            1516,
            7963,
            sim_buff_to_wire(SimBuffKind::SprintBootsEquipped).unwrap(),
            -1.,
            [
                0, 0, 5, 0xec, 0, 0, 5, 0xec, 0xbc, 0, 0, 0, 0x1f, 0x1b, 1, 0x12,
            ],
        ),
        (
            1516,
            1516,
            7984,
            sim_buff_to_wire(SimBuffKind::HealingFlask).unwrap(),
            5.,
            [
                0, 0, 5, 0xec, 0, 0, 5, 0xec, 0x45, 0, 0, 0, 0x1f, 0x30, 1, 3,
            ],
        ),
        (
            9203,
            1517,
            9491,
            BuffDefinition::ItemStormguardBannerHitPfx,
            0.1,
            [
                0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0x2e, 0x66, 0, 0, 0x25, 0x13, 1, 0x4e,
            ],
        ),
    ] {
        let row = packets::apply_buff(target, source, instance, definition, seconds).unwrap();
        assert!(row.is(Opcode::ApplyBuffCompact));
        assert_eq!(&row.body[..], &expected);
    }
}

#[test]
fn rise_crystal_orb_matches_killing_hero_and_native_duration() {
    // c65272bb, 81.138 s. Killing actor 1517 receives its own buff.
    let def = sim_buff_to_wire(SimBuffKind::CrystalTreantOrb).unwrap();
    let message = packets::apply_buff(1517, 1517, 12193, def, 90.).unwrap();
    assert!(message.is(Opcode::ApplyBuffCompact));
    assert_eq!(
        &message.body[..],
        &[
            0, 0, 5, 0xed, 0, 0, 5, 0xed, 0x55, 0xa0, 0, 0, 0x2f, 0xa1, 4, 0x2a
        ]
    );
    assert_eq!(
        sim_buff_to_wire(SimBuffKind::WeaponTreantOrb)
            .unwrap()
            .as_raw(),
        1069
    );
}

#[test]
fn boot_sprints_have_distinct_native_definitions() {
    for (kind, definition) in [
        (SimBuffKind::SprintBootsSprint, 278),
        (SimBuffKind::BootsSprint, 279),
        (SimBuffKind::JourneyBootsSprint, 280),
        (SimBuffKind::HalcyonChargersSprint, 281),
        (SimBuffKind::WarTreadsSpeed, 282),
    ] {
        assert_eq!(sim_buff_to_wire(kind).unwrap().as_raw(), definition);
    }
}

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
    setup_room_with_two_peers(
        KnownQueue::CasualFive,
        caster_type_id,
        ally_type_id,
        enemy_type_id,
    )
}

fn setup_room_with_two_peers(
    mode: KnownQueue,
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
    let opponent = if mode == KnownQueue::BlitzBotsSolo {
        3
    } else {
        5
    };
    let players: Vec<Uuid> = (0..2 * opponent).map(|_| Uuid::new_v4()).collect();
    let teams = (0..2 * opponent).map(|i| u8::from(i >= opponent)).collect();
    rooms
        .reserve(halcyon_types::Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players,
            teams,
            difficulty: None,
            mode: mode.as_str().into(),
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let (tx0, rx0) = mpsc::channel(512);
    let (tx1, rx1) = mpsc::channel(512);
    let (tx_enemy, rx_enemy) = mpsc::channel(512);
    {
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        for (seat_idx, tx) in [(0usize, tx0), (1usize, tx1), (opponent, tx_enemy)] {
            room.seats[seat_idx].peers[1] = Some(Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: 1,
                tx,
                stalled: watch::channel(false).0,
            });
        }
        if mode == KnownQueue::BlitzBotsSolo {
            room.world
                .use_blitz_variant(halcyon_sim::map_blitz::BlitzVariant::Standard)
                .unwrap();
            room.world.tick = 20 * TICK_HZ;
        }
        room.world.enable_builtin_hero_kits();
        room.world.entities[0].type_id = caster_type_id;
        room.world.entities[1].type_id = ally_type_id;
        room.world.entities[opponent].type_id = enemy_type_id;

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
            .set_position(opponent, Position { x: 13.0, y: 0.0 });

        let caster_id = room.world.entities[0].id;
        let ally_id = room.world.entities[1].id;
        let enemy_id = room.world.entities[opponent].id;
        for visible in &mut room.visible {
            visible.insert(caster_id);
            visible.insert(ally_id);
            visible.insert(enemy_id);
        }
        let mut decls = Vec::with_capacity(6);
        for idx in [0usize, 1, opponent] {
            let e = room.world.entities.view(idx);
            let mut body = messages::hero_spawn_body(Some(&room.world), e, &room.picks, None);
            // Use the actual team slots. A fabricated offset aliases the
            // missing teammates declared on the first replicated tick.
            body.slot = room.hero_slot(&e).unwrap();
            decls.push(body.encode());
            messages::append_hero_snapshot(&mut decls, &room.world, e);
        }
        for view in &mut room.scene_views {
            view.declarations(&decls);
        }
    }
    (shared, rx0, rx1, rx_enemy)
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

// Actor template, logical slot, first play and follow-up from CE ARAL 01/02/03/06/09.
// These transitions have no 041A/041B on the primary key.
const DIRECT_RECAST_FIXTURES: [(u16, AbilitySlot, u8, u8); 6] = [
    (260, AbilitySlot::B, 1, 4),
    (440, AbilitySlot::C, 2, 3),
    (269, AbilitySlot::A, 0, 1),
    (273, AbilitySlot::C, 4, 5),
    (413, AbilitySlot::B, 4, 5),
    (925, AbilitySlot::A, 0, 3),
];

#[tokio::test]
async fn cast_start_reveals_once_per_verified_play_and_skips_roll_and_clothesline() {
    use AbilitySlot::{A, B, C};
    use EntityTemplate::{Amael, Baron, Idris, Inara, Lance, Tony, Varya};
    use Opcode::{PlayPointAbility as Point, PlayTargetAbility as Target};

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(Idris.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let aim = CastTarget::Point(room.world.entities.position(5));
    let victim = CastTarget::Entity(room.world.entities[5].id);
    let own = CastTarget::SelfCast;
    // Selector 0 also plays selector 1 on Shroudstep and the default spear.
    for (hero, slot, target, opcode, selectors, reveals) in [
        (Idris, A, aim, Point, &[0, 1][..], true),
        (Idris, B, aim, Point, &[3], true),
        (Lance, A, aim, Point, &[0], true),
        (Lance, B, aim, Point, &[1], true),
        (Lance, C, aim, Point, &[2], false),
        (Lance, A, victim, Target, &[3], true),
        (Varya, A, aim, Point, &[0, 1], true),
        (Varya, A, aim, Point, &[2], true),
        (Tony, A, own, Target, &[0], true),
        (Tony, A, victim, Target, &[1], true),
        (Tony, A, victim, Target, &[2], true),
        (Tony, A, victim, Target, &[3], true),
        (Inara, A, own, Target, &[0], true),
        (Inara, B, aim, Point, &[1], true),
        (Inara, C, own, Target, &[2], true),
        (Inara, C, aim, Point, &[3], true),
        (Amael, A, own, Target, &[0], true),
        (Amael, B, aim, Point, &[1], true),
        (Amael, C, victim, Target, &[2], true),
        (Amael, A, aim, Point, &[3], false),
        // Rise Baron: 61 directly follows each selector 1 play.
        (Baron, A, aim, Point, &[1], true),
        (Idris, A, aim, Point, &[2], false),
        (Tony, A, aim, Point, &[0], false),
        (Inara, B, victim, Target, &[1], false),
    ] {
        room.world.entities[0].type_id = hero.as_raw();
        let start = Event::Combat(CombatEvent::CastStarted {
            source,
            slot,
            target,
            selector_override: Some(selectors[0]),
            aim_height: None,
            windup_ticks: 1,
            energy_spent: None,
        });
        let mut state = AbilityWireState::default();
        if hero == Idris {
            state.next_buff_instance = 0x13cc;
        }
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[start],
        );
        let messages: Vec<_> = frames
            .cast_and_launch
            .iter()
            .chain(&frames.impact_and_cleanup)
            .flat_map(|(_, batch)| batch)
            .collect();
        let mut instances = Vec::new();
        let mut plays = Vec::new();
        for (index, msg) in messages.iter().enumerate() {
            if let Some(selector) = catalog::reply_selector(msg) {
                assert!(msg.is(opcode), "{hero:?} {selector}");
                plays.push(selector);
                if reveals {
                    let reveal = messages[index + 1];
                    assert!(reveal.is(Opcode::ApplyBuffCompact), "{hero:?} {selector}");
                    if hero == Idris && selector == 0 {
                        // ff8a37e1 #9266, including transport padding.
                        let mut wire = reveal.clone();
                        wire.pad_transport_body();
                        assert_eq!(
                            &wire.body[..],
                            &[
                                0, 0, 5, 0xdc, 0, 0, 5, 0xdc, 0x40, 0x66, 0, 0, 0x13, 0xcc, 0,
                                0x3d, 0, 0, 0, 0, 0, 0,
                            ]
                        );
                    }
                    assert!(self_reveal(reveal, 1500), "{hero:?} {selector}");
                }
            }
            if let Ok(Fields::BuffApplication(app)) = msg.fields()
                && app.prefix.definition == BuffDefinition::Revealed.as_raw()
            {
                assert_eq!(app.prefix.duration_bits, 0x4066);
                assert_eq!((app.prefix.target, app.prefix.source), (1500, 1500));
                assert_eq!(msg.body.len(), 16);
                instances.push(app.prefix.instance);
            }
        }
        assert_eq!(plays, selectors, "{hero:?}");
        assert_eq!(
            instances.len(),
            if reveals { selectors.len() } else { 0 },
            "{hero:?} {selectors:?}"
        );
        assert!(instances.windows(2).all(|pair| pair[0] < pair[1]));
    }
}

#[tokio::test]
async fn aral_target_and_point_plays_for_amael_and_ardan() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(925, 257, 243);
    let room = shared.lock().unwrap();
    let world = &room.world;
    let amael = world.entities[0].id;
    let ardan = world.entities[1].id;
    let enemy = world.entities[5].id;
    let victim = CastTarget::Entity(enemy);
    let self_cast = CastTarget::SelfCast;
    let play = |source, hero, slot, selector, target| {
        catalog::cast_message_with_selector(world, source, hero, slot, selector, target).unwrap()
    };
    for (msg, actor, target, selector) in [
        (
            play(amael, 925, AbilitySlot::A, None, self_cast),
            1500,
            u32::MAX,
            0,
        ),
        (
            play(amael, 925, AbilitySlot::C, None, victim),
            1500,
            1505,
            2,
        ),
        (
            play(ardan, 257, AbilitySlot::A, None, self_cast),
            1501,
            1501,
            0,
        ),
        (
            play(ardan, 257, AbilitySlot::A, None, CastTarget::Entity(amael)),
            1501,
            1500,
            0,
        ),
    ] {
        assert!(msg.is(Opcode::PlayTargetAbility));
        let m = PlayTargetAbilityBody::read_body(&msg.body).unwrap();
        assert_eq!((m.actor, m.target, m.selector), (actor, target, selector));
    }
    for (msg, actor, selector) in [
        (play(amael, 925, AbilitySlot::A, Some(3), victim), 1500, 3),
        (play(ardan, 257, AbilitySlot::C, None, victim), 1501, 2),
    ] {
        assert!(msg.is(Opcode::PlayPointAbility));
        let m = PlayPointAbilityBody::read_body(&msg.body).unwrap();
        assert_eq!((m.actor, m.selector), (actor, selector));
        assert_eq!(m.coordinates, [13.0, 0.0, 0.0]);
    }
}

#[tokio::test]
async fn direct_recasts_preserve_selection_without_primary_overrides_on_reconnect_or_close() {
    for (hero, slot, primary, followup) in DIRECT_RECAST_FIXTURES {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(hero, 244, 243);
        let room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let mut state = AbilityWireState::default();
        let change = |state: &mut AbilityWireState, stage| {
            let event = Event::Combat(CombatEvent::AbilityOverrideChanged {
                source,
                slot,
                stage,
                remaining_seconds: 2.0,
            });
            collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, &[event])
        };
        let is_primary_override = |m: &Message| {
            let key = u32::from(primary);
            (m.is(Opcode::OverrideAbility)
                && OverrideAbilityBody::read_body(&m.body)
                    .is_ok_and(|body| body.actor == 1500 && body.key == key))
                || (m.is(Opcode::ClearAbilityOverride)
                    && ClearAbilityOverrideBody::read_body(&m.body)
                        .is_ok_and(|body| body.actor == 1500 && body.key == key))
        };
        let selected = |state: &AbilityWireState| {
            let target = CastTarget::Point(room.world.entities.position(5));
            let msg = state
                .automated_cast_message(&room.world, source, hero, slot, target)
                .unwrap();
            catalog::reply_selector(&msg).unwrap()
        };
        let open = change(&mut state, 1);
        assert_eq!(selected(&state), followup, "{hero} {slot:?}");
        let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
        let close = change(&mut state, 0);
        assert_eq!(selected(&state), primary, "{hero} {slot:?}");
        assert!(
            !snapshot.iter().any(is_primary_override),
            "{hero} reconnect"
        );
        for frames in [open, close] {
            assert!(
                !frames
                    .cast_and_launch
                    .iter()
                    .chain(&frames.impact_and_cleanup)
                    .flat_map(|(_, batch)| batch)
                    .any(is_primary_override),
                "{hero} {slot:?}"
            );
        }
    }
}

#[tokio::test]
async fn all_57_bot_cast_selectors_follow_live_overrides_excluding_cancel_buttons() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(243, 244, 245);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = CastTarget::Point(room.world.entities.position(5));
    let mut windows = 0;
    let mut plays = 0;
    for profile in profiles::playable_wire_profiles() {
        let hero = profile.type_id();
        room.world.entities[0].type_id = hero;
        for slot in ALL_SLOTS {
            let primary = catalog::primary_selector(hero, slot).unwrap();
            let mut state = AbilityWireState::default();
            let start = Event::Combat(CombatEvent::CastStarted {
                source,
                slot,
                target,
                selector_override: None,
                aim_height: None,
                windup_ticks: 1,
                energy_spent: None,
            });
            let emit = |state: &mut AbilityWireState, events: &[Event]| {
                collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events)
            };
            let play = |state: &mut AbilityWireState| {
                let mut frames = if hero == EntityTemplate::Varya.as_raw() && slot == AbilitySlot::C
                {
                    // An accepted storm prepays and emits its own play at
                    // channel start, even before its CastReleased event.
                    emit(
                        state,
                        &[
                            start.clone(),
                            HeroAbilityEvent::VaryaStormStarted { source, cost: 0. }.into(),
                        ],
                    )
                } else {
                    emit(state, std::slice::from_ref(&start))
                };
                if matches!(
                    (EntityTemplate::from_raw(hero), slot),
                    (Some(EntityTemplate::Lyra), AbilitySlot::A | AbilitySlot::C)
                        | (Some(EntityTemplate::Idris), AbilitySlot::C)
                        | (Some(EntityTemplate::Lorelai | EntityTemplate::Celeste), _)
                ) {
                    // These casts play on release along with their fields
                    // or projectile. An interrupted windup emits no play.
                    let interrupted = emit(
                        &mut AbilityWireState::default(),
                        &[
                            start.clone(),
                            Event::Combat(CombatEvent::CastCancelled { source, slot }),
                        ],
                    );
                    for before_release in [&frames, &interrupted] {
                        assert!(
                            before_release
                                .cast_and_launch
                                .iter()
                                .chain(&before_release.impact_and_cleanup)
                                .flat_map(|(_, batch)| batch)
                                .all(|m| catalog::reply_selector(m).is_none()),
                            "{hero} {slot:?} played before release"
                        );
                    }
                    frames = emit(
                        state,
                        &[Event::Combat(CombatEvent::CastReleased {
                            source,
                            slot,
                            target,
                            energy_spent: None,
                        })],
                    );
                }
                frames
                    .cast_and_launch
                    .iter()
                    .flat_map(|(_, batch)| batch)
                    .filter_map(catalog::reply_selector)
                    .collect::<Vec<_>>()
            };
            let expected = match (EntityTemplate::from_raw(hero), slot) {
                (Some(EntityTemplate::Idris | EntityTemplate::Varya), AbilitySlot::A) => vec![0, 1],
                _ => vec![primary],
            };
            assert_eq!(play(&mut state), expected, "{hero} {slot:?}");
            plays += 1;
            if hero == EntityTemplate::Tony.as_raw() && slot == AbilitySlot::A {
                // In c65272bb only the basic attack path selects punches 1–3.
                assert!(profile.slot(data_slot(slot), 0).recast.is_none());
                for punch in 1..=3 {
                    assert!(catalog::selector_spec(hero, punch).is_none());
                    assert!(is_empowered_aa_override_selector(hero, punch));
                }
            }
            let Some(recast) = profile.slot(data_slot(slot), 0).recast else {
                continue;
            };
            windows += 1;
            let change = |stage| {
                Event::Combat(CombatEvent::AbilityOverrideChanged {
                    source,
                    slot,
                    stage,
                    remaining_seconds: 2.0,
                })
            };
            emit(&mut state, &[change(1)]);
            let selector = recast.override_selector;
            let expected = match catalog::selector_spec(hero, selector).map(|s| s.role) {
                Some(CatalogSlotRole::Recast(s)) if s == slot => selector,
                Some(CatalogSlotRole::Cancel(s)) if s == slot => primary,
                role => panic!("unmapped override {hero} {slot:?} -> {selector} ({role:?})"),
            };
            assert_eq!(play(&mut state), [expected], "{hero} {slot:?}");
            if hero == EntityTemplate::Ozo.as_raw() && slot == AbilitySlot::A {
                emit(&mut state, &[change(2)]);
                assert_eq!(play(&mut state), [2]);
            }
            emit(&mut state, &[change(0)]);
            assert_eq!(play(&mut state), [primary], "{hero} {slot:?}");
        }
    }
    assert_eq!((plays, windows), (171, 17));
}

#[tokio::test]
async fn ozo_bangarang_finisher_never_opens_a_second_cast_button() {
    let hero = EntityTemplate::Ozo.as_raw();
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(hero, 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let target = CastTarget::Entity(room.world.entities[5].id);
    let mut state = AbilityWireState::default();
    assert_eq!(catalog::primary_selector(hero, AbilitySlot::C), Some(8));
    assert!(catalog::selector_spec(hero, 9).is_none());
    mage_cast(&mut room, AbilitySlot::C, target);
    let mut casts = Vec::new();
    let mut cooldown = false;
    // Cover both ChargeDuration and the former 1.5s override timeout.
    for _ in 0..3 * halcyon_sim::TICK_HZ {
        let (_, frames) = mage_tick(&mut room, &mut state);
        for message in frames
            .cast_and_launch
            .iter()
            .chain(&frames.impact_and_cleanup)
            .flat_map(|(_, batch)| batch)
        {
            if message.is(Opcode::PlayTargetAbility) {
                let play = PlayTargetAbilityBody::read_body(&message.body).unwrap();
                if play.actor == 1500 {
                    casts.push((play.target, play.selector));
                }
            }
            if message.is(Opcode::OverrideAbility) {
                let body = OverrideAbilityBody::read_body(&message.body).unwrap();
                assert_ne!((body.actor, body.key), (1500, 8));
            }
            if message.is(Opcode::ClearAbilityOverride) {
                let body = ClearAbilityOverrideBody::read_body(&message.body).unwrap();
                assert_ne!((body.actor, body.key), (1500, 8));
            }
            cooldown |= message.is(Opcode::ModifyCooldown)
                && ModifyCooldownBody::read_exact_or_padded(&message.body).is_ok_and(|cd| {
                    cd.owner == 1500 && cd.key == fnv1a_32("Ability__Ozo__C") && cd.value > 0.
                });
        }
    }
    assert_eq!(casts, [(1505, 8)]);
    assert!(cooldown);
}

#[tokio::test]
async fn aral_01_point_sub_abilities_copy_all_three_coordinates_and_respect_quick_spear() {
    // ARAL 01, 0x0416: Varya (1504) and Idris (1500) each play two selectors
    // with the same point. Idris's nonzero Y distinguishes this from a rebuilt aim.
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let varya = EntityTemplate::Varya.as_raw();
    for (hero, actor, coordinates, prefix) in [
        (
            varya,
            1504,
            [0xc0e83716, 0, 0x40206810],
            [0, 0, 5, 224, 192, 232, 55, 22, 0, 0, 0, 0, 64, 32, 104, 16],
        ),
        (
            EntityTemplate::Idris.as_raw(),
            1500,
            [0xc1b710f5, 0x3cac83c9, 0xbea6be1c],
            [
                0, 0, 5, 220, 193, 183, 16, 245, 60, 172, 131, 201, 190, 166, 190, 28,
            ],
        ),
    ] {
        let start = Message::ability_point_used(actor, coordinates.map(f32::from_bits), 0);
        let follow = point_sub_ability(&room.world, source, hero, AbilitySlot::A, &start).unwrap();
        assert!(follow.is(Opcode::PlayPointAbility));
        assert_eq!(&follow.body[..16], &prefix);
        assert_eq!(follow.body[16], 1);
        assert!(point_sub_ability(&room.world, source, hero, AbilitySlot::A, &follow).is_none());
    }
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
    let mut state = AbilityWireState::default();
    for _ in 0..8 {
        mage_tick(&mut room, &mut state);
        if room.world.varya_quick_spear_ready(source) {
            break;
        }
    }
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::CastStarted {
            source,
            slot: AbilitySlot::A,
            target: CastTarget::Point(room.world.entities.position(5)),
            selector_override: None,
            aim_height: None,
            windup_ticks: 1,
            energy_spent: None,
        })],
    );
    let plays: Vec<_> = frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, batch)| batch)
        .filter_map(catalog::reply_selector)
        .collect();
    assert_eq!(plays, [0, 2]);
}

#[tokio::test]
async fn varya_arc_recursion_matches_the_two_aral_sequences_for_move_and_cast() {
    for (charged, move_order) in [(false, true), (true, true), (false, false), (true, false)] {
        let (shared, _, _, _) =
            setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let actor = u32::from(wire_id(source));
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let mut state = AbilityWireState::default();
        let mut plays = Vec::new();
        let mut advance = |room: &mut Room, ticks: usize| {
            for _ in 0..ticks {
                let (_, frames) = mage_tick(room, &mut state);
                for (_, messages) in frames.cast_and_launch {
                    for msg in messages {
                        if msg.is(Opcode::PlayTargetAbility) {
                            let m = PlayTargetAbilityBody::read_body(&msg.body).unwrap();
                            if m.actor == actor {
                                assert_eq!(m.target, u32::MAX);
                                plays.push((m.selector, None));
                            }
                        } else if msg.is(Opcode::PlayPointAbility) {
                            let m = PlayPointAbilityBody::read_body(&msg.body).unwrap();
                            if m.actor == actor {
                                plays.push((m.selector, Some(m.coordinates)));
                            }
                        }
                    }
                }
            }
        };
        mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
        advance(&mut room, if charged { 24 } else { 4 });
        let dash = |room: &mut Room, x| {
            let point = Position { x, y: 0.0 };
            if move_order {
                room.world
                    .command(source, halcyon_sim::Command::MoveTo(point))
                    .unwrap();
            } else {
                mage_cast(room, AbilitySlot::B, CastTarget::Point(point));
            }
        };
        dash(&mut room, 12.0);
        advance(&mut room, 8);
        let first = Some([12.0, 0.0, 0.0]);
        let mut expected = vec![(4, None), (5, first), (if charged { 7 } else { 6 }, first)];
        if charged {
            dash(&mut room, 14.0);
            advance(&mut room, 8);
            expected.push((6, Some([14.0, 0.0, 0.0])));
        }
        assert_eq!(plays, expected, "charged={charged} move_order={move_order}");
    }
}

#[tokio::test]
async fn warhawk_bot_aims_twice_without_clearing_or_reopening_the_same_window() {
    let (shared, _, _, _) =
        setup_5v5_room_with_two_peers(EntityTemplate::Warhawk.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut state = AbilityWireState::default();
    for (index, selector) in [2, 5, 5].into_iter().enumerate() {
        mage_cast(
            &mut room,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 13.0, y: 0.0 }),
        );
        let mut messages = Vec::new();
        for _ in 0..12 {
            let (events, frames) = mage_tick(&mut room, &mut state);
            messages.extend(
                frames
                    .cast_and_launch
                    .into_iter()
                    .chain(frames.impact_and_cleanup)
                    .flat_map(|(_, batch)| batch),
            );
            if events.iter().any(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::CastReleased {
                        slot: AbilitySlot::C,
                        ..
                    })
                )
            }) {
                break;
            }
        }
        let plays: Vec<_> = messages
            .iter()
            .filter(|m| m.is(Opcode::PlayPointAbility))
            .collect();
        assert_eq!(plays.len(), 1);
        // 1500, (13, 0, 0), C or C_Aim. Check the bytes independently of the encoder.
        assert_eq!(
            &plays[0].body[..17],
            &[0, 0, 5, 220, 65, 80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, selector]
        );
        let count = |op| {
            messages
                .iter()
                .filter(|m| m.is(op) && m.body[4..8] == 2u32.to_be_bytes())
                .count()
        };
        assert_eq!(count(Opcode::OverrideAbility), usize::from(index == 0));
        assert_eq!(count(Opcode::ClearAbilityOverride), usize::from(index == 2));
        assert_eq!(state.recasts.len(), usize::from(index < 2));
    }
}

#[tokio::test]
async fn malene_shadow_bot_plays_and_cancels_the_selected_ability_and_clears_on_death() {
    let hero = EntityTemplate::Malene.as_raw();
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(hero, 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let mut state = AbilityWireState::default();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    for _ in 0..8 {
        mage_tick(&mut room, &mut state);
    }
    assert_eq!(room.world.kit_form(source), 1);
    for (slot, selector) in ALL_SLOTS.into_iter().zip([1, 3, 5]) {
        let target = CastTarget::SelfCast;
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[
                Event::Combat(CombatEvent::CastStarted {
                    source,
                    slot,
                    target,
                    selector_override: None,
                    aim_height: None,
                    windup_ticks: 1,
                    energy_spent: None,
                }),
                Event::Combat(CombatEvent::CastCancelled { source, slot }),
            ],
        );
        let plays: Vec<_> = frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, batch)| batch)
            .filter_map(catalog::reply_selector)
            .collect();
        assert_eq!(plays, [selector]);
        let cancel = frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
            .find(|m| m.is(Opcode::CancelAbility))
            .unwrap();
        assert_eq!(&cancel.body[..8], &[0, 0, 5, 220, 0, 0, 0, selector]);
    }
    room.world.entities.set_hp(0, 0.0);
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Lifecycle(LifecycleEvent::Death {
            id: source,
            killer: 6,
        })],
    );
    let keys: Vec<_> = frames
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, batch)| batch)
        .filter(|m| m.is(Opcode::ClearAbilityOverride))
        .map(|m| ClearAbilityOverrideBody::read_body(&m.body).unwrap().key)
        .filter(|&key| key <= 4)
        .collect();
    assert_eq!(keys, [0, 2, 4]);
    assert!(state.malene_dark_form_buff.is_empty());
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

        // Order slots cleanly when an ability interacts with a CastGate:
        // e.g. Ardan C fills Vengeance for B; Kestrel B requires not recently damaged.
        let slot_order = match type_id {
            257 => [AbilitySlot::A, AbilitySlot::C, AbilitySlot::B],
            267 | 258 => [AbilitySlot::B, AbilitySlot::A, AbilitySlot::C],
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
            // Skye A publishes its timer at the end of the three-second
            // channel. Include the initial release step and the closing tick.
            // Idris A waits for its 4 s attack window, Varya C for its 10 s storm.
            let ticks = match (EntityTemplate::from_raw(type_id), slot) {
                (Some(EntityTemplate::Skye), AbilitySlot::A) => 3 * TICK_HZ + 1,
                (Some(EntityTemplate::Idris), AbilitySlot::A) => 5 * TICK_HZ,
                (Some(EntityTemplate::Varya), AbilitySlot::C) => 12 * TICK_HZ,
                _ => 55,
            };
            for _ in 0..ticks {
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
            let expected_sel =
                if type_id == EntityTemplate::Viola.as_raw() && slot == AbilitySlot::C {
                    // The ordinary C request above consumes the prepared A-B-B notes.
                    5
                } else {
                    catalog::primary_selector(type_id, slot).unwrap()
                };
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
                assert!(
                    caster_msgs.iter().any(|m| matches!(
                        m.fields(),
                        Ok(Fields::BuffApplication(buff)) if buff.prefix.definition == definition.as_raw()
                    )),
                    "{hero_name} {slot:?} missing native cast buff"
                );
            }

            // Verify witness stream sees cast confirmation or combat presentation frames.
            assert!(
                witness_msgs.iter().any(|m| {
                    m.is(Opcode::PlayPointAbility)
                        || m.is(Opcode::PlayTargetAbility)
                        || m.is(Opcode::PlayPfxAtLocation)
                        || m.is(Opcode::CreateZoneOfControl)
                        || m.is(Opcode::CreateRectZoneOfControl)
                        || m.is(Opcode::FireDirectedProjectile)
                        || m.is(Opcode::FirePointProjectile)
                        || m.is(Opcode::FireProjectile)
                        || m.is(Opcode::EntitySpawn)
                        || m.is(Opcode::ApplyBuffCompact)
                }),
                "{hero_name} {slot:?} witness missing cast/combat presentation packets"
            );

            // 3. Verify mechanic-specific opcodes from profile.
            if type_id == EntityTemplate::Lorelai.as_raw() && slot == AbilitySlot::A {
                assert!(
                    caster_msgs
                        .iter()
                        .chain(&witness_msgs)
                        .all(|m| !m.is(Opcode::FirePointProjectile))
                );
            }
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
            if let Some(child) = slot_spec.child_entity {
                assert!(
                    caster_msgs.iter().any(|m| {
                        m.is(Opcode::EntitySpawn)
                            && EntitySpawnBody::read_body(&m.body).is_ok_and(|b| {
                                b.template == u32::from(child.template.as_raw())
                                    && b.skin == child.template.default_skin_hash()
                                    && b.skin != EntitySpawnBody::EMPTY_SKIN
                            })
                    }),
                    "{hero_name} {slot:?} missing valid 0x03F2 child entity {:?} with default skin",
                    child.template
                );
            }
            if let Some(zone) = slot_spec.zone
                && zone.kind == halcyon_data::ability_profiles::ZoneKind::RingArena
            {
                assert!(
                    caster_msgs
                        .iter()
                        .any(|m| m.is(Opcode::CreateZoneOfControl))
                        && witness_msgs
                            .iter()
                            .any(|m| m.is(Opcode::CreateZoneOfControl)),
                    "{hero_name} {slot:?} missing CreateZoneOfControl"
                );
                for messages in [&caster_msgs, &witness_msgs] {
                    assert!(
                        !messages
                            .iter()
                            .any(|m| m.is(Opcode::CreateRectZoneOfControl))
                    );
                    assert_eq!(
                        messages
                            .iter()
                            .filter(|m| m.is(Opcode::CreateZoneOfControl))
                            .count(),
                        1
                    );
                }
            }
            // All 57 modern HeroKit heroes emit `0x043E` authoritatively via `CombatEvent::BuffApplied`
            // (never speculative duplicate buffs from legacy `on_cast`); verify any emitted buff
            // (such as child-entity or Adagio burn buffs) uses valid non-infusion definitions.
            assert!(!caster_msgs.iter().any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(buff))
                    if [BuffDefinition::WeaponInfusion.as_raw(), BuffDefinition::CrystalInfusion.as_raw()]
                        .contains(&buff.prefix.definition)
            )), "{hero_name} {slot:?} used an item infusion as an ability buff");
            assert!(
                !caster_msgs.iter().any(|m| matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(buff))
                        if (1500..=1509).contains(&buff.prefix.target)
                            && buff.prefix.definition == BuffDefinition::LyraSpiritFlame.as_raw()
                )),
                "{hero_name} {slot:?} applied child-only LyraSpiritFlame (712) to a hero actor"
            );
            // Synthetic `CombatEvent::Cast` does not mutate `sim`'s `kit_ammo`, so once
            // `end_of_tick` seeds `last_ammo` on an earlier slot, deduplication intentionally
            // suppresses unchanged `0x0429` frames; verify any emitted charge frame is valid.
            for m in caster_msgs
                .iter()
                .filter(|m| m.is(Opcode::ModifyAbilityCharges))
            {
                assert!(
                    ModifyAbilityChargesBody::read_with_padding(&m.body)
                        .is_ok_and(|(b, _)| b.owner == 1500),
                    "{hero_name} {slot:?} emitted malformed ModifyAbilityCharges"
                );
            }
            if let Some(recast) = slot_spec.recast {
                // This first A-B-C sequence builds Heat; the next cast can spend it.
                let unempowered = type_id == EntityTemplate::Shin.as_raw();
                let direct = type_id == EntityTemplate::Ylva.as_raw() && slot == AbilitySlot::A
                    || DIRECT_RECAST_FIXTURES.contains(&(
                        type_id,
                        slot,
                        expected_sel,
                        recast.override_selector,
                    ));
                assert_eq!(
                    caster_msgs.iter().any(|m| {
                        m.is(Opcode::OverrideAbility)
                            && OverrideAbilityBody::read_with_padding(&m.body).is_ok_and(
                                |(b, _)| {
                                    b.actor == 1500
                                        && b.key == u32::from(expected_sel)
                                        && b.replacement == u32::from(recast.override_selector)
                                },
                            )
                    }),
                    !direct && !unempowered,
                    "{hero_name} {slot:?} unexpected primary override behavior"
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
                        assert_ne!(anchor, source);
                        assert!(
                            caster_msgs.iter().any(|msg| msg.is(Opcode::EntitySpawn)
                                && EntitySpawnBody::read_body(&msg.body)
                                    .is_ok_and(|spawn| spawn.actor == anchor
                                        && spawn.owner_actor() == Some(source))),
                            "{hero_name} {slot:?} 0x0421 has no declared anchor"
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
async fn c65272bb_baron_warning_is_untimed_only_at_birth() {
    let (_rooms, _, shared, _rx, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    room.world.entities[0].type_id = EntityTemplate::Baron.as_raw();
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let source = room.world.entities[0].id;
    let event = Event::Combat(CombatEvent::Cast {
        source,
        slot: AbilitySlot::A,
        target: CastTarget::Point(Position { x: 13., y: 0. }),
        projectiles: vec![],
    });
    let mut state = std::mem::take(&mut room.ability_wire);
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[event],
    );
    let child = &state.active_children[0];
    let (definition, instance) = child.primary_buff.unwrap();
    assert_eq!(definition, 587);
    assert_eq!(child.expires_tick, room.world.tick + 24);
    // c65272bb 39.123 s, before transport padding. Only IDs are local.
    let mut expected = [
        0, 0, 0x22, 0xcf, 0, 0, 5, 0xf3, 0xbc, 0, 0, 0, 0x22, 0xd0, 2, 0x4b,
    ];
    expected[..4].copy_from_slice(&child.actor_id.to_be_bytes());
    expected[4..8].copy_from_slice(&u32::from(wire_id(source)).to_be_bytes());
    expected[10..14].copy_from_slice(&instance.to_be_bytes());
    for observer in [false, true] {
        let markers = frames
            .cast_and_launch
            .iter()
            .filter(|(dest, _)| match dest {
                TargetedDelivery::PrivateSeat(0) => !observer,
                TargetedDelivery::Observers { .. } => observer,
                _ => false,
            })
            .flat_map(|(_, batch)| batch)
            .filter(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 587))
            .collect::<Vec<_>>();
        assert_eq!(markers.len(), 1);
        assert!(markers[0].is(Opcode::ApplyBuffCompact));
        assert_eq!(markers[0].body, expected);
    }
    room.world.tick += 18;
    let restored = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert!(restored.iter().any(|m| matches!(
        m.fields(),
        Ok(Fields::BuffApplication(b)) if b.prefix.instance == instance
            && b.prefix.target == child.actor_id && (b.prefix.duration() - 0.3).abs() < 0.001
    )));
    room.world.tick += 6;
    // c65272bb #9431 closes actor 8911 directly. None of the twelve
    // 262 children cancel their untimed 587 separately.
    let actor = child.actor_id;
    let slot = child.slot;
    let mut end = AbilityTickFrames::default();
    collect_housekeeping(&room.world, &mut state, &room.seats, &mut end);
    assert!(state.active_children.is_empty());
    let delivery = TargetedDelivery::DeclaredChild { slot, actor };
    let teardown: Vec<_> = end
        .impact_and_cleanup
        .iter()
        .filter(|(to, _)| *to == delivery)
        .flat_map(|(_, batch)| batch.iter().cloned())
        .collect();
    let mut reference = [0, 0, 0x22, 0xcf, 0, 0];
    reference[..4].copy_from_slice(&actor.to_be_bytes());
    assert_eq!(teardown, [Message::known(Opcode::DestroyEntity, reference)]);
}

#[tokio::test]
async fn projectiles_delayed_blasts_and_ardan_gauntlet_ring_complete_full_lifecycles() {
    // 1. ARAL 04 #43528, #43715..43719, #44645..44661. A single
    // anchored ring also has to survive a visibility change on Rise.
    let (shared, mut rx0, mut rx1, _rx5) = setup_5v5_room_with_two_peers(257, 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut aim = room.world.entities.position(0);
    aim.x += 3.;
    mage_cast(&mut room, AbilitySlot::C, CastTarget::Point(aim));
    let mut peers = [&mut rx0, &mut rx1];
    let mut rings = [None; 2];
    let mut removed = [(0, 0); 2];
    for tick in 0..165 {
        room.tick();
        for (seat, rx) in peers.iter_mut().enumerate() {
            for m in drain_deliveries(rx) {
                assert!(!m.is(Opcode::CreateRectZoneOfControl));
                if let Some(ZoneAction::Create {
                    id,
                    source,
                    anchor,
                    parameters,
                    ..
                }) = m.zone_action()
                {
                    assert!(tick >= TICK_HZ);
                    assert_eq!(parameters[0], 7f32.to_bits());
                    assert_ne!(source, anchor);
                    assert!(rings[seat].replace((id, anchor)).is_none());
                }
                if let Some((zone, actor)) = rings[seat] {
                    if matches!(m.zone_action(),Some(ZoneAction::Destroy{id,..}) if id==zone) {
                        removed[seat].0 += 1;
                    }
                    if m.is(Opcode::DestroyEntity) && m.body.starts_with(&actor.to_be_bytes()) {
                        removed[seat].1 += 1;
                    }
                }
            }
        }
        if tick == 35 {
            let source = room.world.entities[0].id;
            let team = room.world.entities[1].team;
            room.visible[usize::from(team)].remove(&source);
        }
    }
    assert!(rings[0].is_some());
    assert_eq!(rings[0], rings[1]);
    assert_eq!(removed, [(1, 1); 2]);
    drop(room);

    // 2. Baron A (261): Point projectile (`v[3]=0.0`, `opd=13`) + `0x03F2(262)` child warning + zero `0x0421`.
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
    assert!(b_cast.iter().any(|m| {
        matches!(
            ProjectileAction::read_body(Opcode::FirePointProjectile, &m.body),
            Some(ProjectileAction::FirePoint(f))
                if f.operand == 13 && f.profile_word == 0xace1_5df5 && f.values == [13.0, 0.0, 0.0, 0.0]
        )
    }));
    assert!(b_cast.iter().any(|m| {
        m.is(Opcode::EntitySpawn)
            && EntitySpawnBody::read_body(&m.body).is_ok_and(|b| b.template == 262)
    }));
    assert!(b_cast.iter().any(|m| matches!(
        m.fields(),
        Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::BaronAWarning.as_raw()
            && (b.prefix.duration() - 1.2).abs() < 0.001
    )));
    assert!(!b_cast.iter().any(|m| m.is(Opcode::CreateZoneOfControl)));
    assert!(
        !b_cast.iter().any(|m| m.is(Opcode::ModifyAbilityCharges)),
        "Baron A must not emit 0x0429 (official captures emit 0)"
    );

    let mut b_detonate = Vec::new();
    for _ in 0..35 {
        let mut room = baron_shared.lock().unwrap();
        room.world.tick += 1;
        end_of_tick(&mut room);
        b_detonate.extend(drain_deliveries(&mut brx0));
    }
    assert!(
        !b_detonate.iter().any(|m| m.is(Opcode::DetonateProjectile)),
        "c65272bb has twelve 040E/13 launches and no corresponding 0410"
    );
    assert!(
        !b_detonate.iter().any(|m| m.is(Opcode::TimeoutBuff)),
        "Natural timed buff expiry must never emit 0x0446 TimeoutBuff"
    );

    // 3. Glaive A (249): Damage must NOT fabricate knockback/stun/PFX; authoritative events drive wire frames.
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
            Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: None,
                source: gid,
                target: eid,
                amount: 140.0,
                hp: 2860.0,
            }),
            Event::Combat(CombatEvent::Heal {
                source: gid,
                target: gid,
                amount: 200.0,
                hp: 3000.0,
                kind: halcyon_sim::HealKind::Ability,
            }),
        ];
        crate::abilities::publish(&mut room, &events);
    }
    let g_msgs = drain_deliveries(&mut grx0);
    let g_wit = drain_deliveries(&mut grx1);
    assert!(
        !g_msgs
            .iter()
            .chain(g_wit.iter())
            .any(|m| m.is(Opcode::PlayPfxAtLocation)
                || m.is(Opcode::AutoMoveTo)
                || m.is(Opcode::ApplyBuffCompact)),
        "Damage/Heal events must never fabricate speculative PFX/knockback/buffs"
    );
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
    assert_eq!(
        overrides,
        vec![(0, 1), (2, 3), (4, 5), (15, 7), (16, 7), (17, 7)]
    );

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
    let invulnerable: Vec<_> = b2_msgs
        .iter()
        .filter_map(Message::flyout)
        .filter(|f| f.text() == Some(FlyoutText::Invulnerable))
        .collect();
    assert!(!invulnerable.is_empty());
    assert!(
        invulnerable
            .iter()
            .all(|f| f.parameter == Flyout::NO_PARAMETER)
    );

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
        assert!(stage1.iter().any(|m| m.is(Opcode::FirePointProjectile)));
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
        // Authoritative sim buffs for Ringo B (`AttackSpeedBoost` -> TwirlingSilver 381;
        // `MoveSpeedBoost` suppressed so no duplicate FlatSpeedBoost 21 is emitted).
        let buff_events = [
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance: 8801,
                    kind: SimBuffKind::AttackSpeedBoost,
                    target: rid,
                    source: rid,
                    remaining_seconds: 4.0,
                    stacks: 1,
                },
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance: 8802,
                    kind: SimBuffKind::MoveSpeedBoost,
                    target: rid,
                    source: rid,
                    remaining_seconds: 4.0,
                    stacks: 1,
                },
            }),
        ];
        let frames = {
            let mut state = std::mem::take(&mut room.ability_wire);
            let f = collect_tick_frames(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &buff_events,
            );
            room.ability_wire = state;
            f
        };
        deliver_frames_to_room(&mut room, frames);
    }
    let ringo_init = drain_deliveries(&mut rrx0);
    assert!(ringo_init.iter().any(|m| {
        AttributeChange::read(m).is_some_and(|a| {
            a.value > 0.0 && a.actor == 1500 && a.index == NativeItemStat::AttackSpeed.wire_index()
        })
    }));
    // `StatBlock[18]` is owned exclusively by Track 2 `ClientActorMirror::reconcile_move_speed`.
    assert!(
        !ringo_init.iter().any(|m| {
            AttributeChange::read(m)
                .is_some_and(|a| a.index == NativeItemStat::MoveSpeedFlat.wire_index())
        }),
        "hero_wire must never emit 0x041C[18] move-speed deltas"
    );
    // Ringo B must emit only TwirlingSilver (381), never a duplicate FlatSpeedBoost (21).
    assert!(ringo_init.iter().any(|m| matches!(
        m.fields(),
        Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::RingoTwirlingSilver.as_raw()
    )));
    assert!(!ringo_init.iter().any(|m| matches!(
        m.fields(),
        Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::FlatSpeedBoost.as_raw()
    )));
    let mut ringo_expire = Vec::new();
    for _ in 0..85 {
        let mut room = ringo_room.lock().unwrap();
        room.world.tick += 1;
        end_of_tick(&mut room);
        ringo_expire.extend(drain_deliveries(&mut rrx0));
    }
    assert!(
        !ringo_expire.iter().any(|m| m.is(Opcode::TimeoutBuff)),
        "Natural Ringo B expiry must not emit 0x0446 TimeoutBuff"
    );
    assert!(ringo_expire.iter().any(|m| {
        AttributeChange::read(m).is_some_and(|a| {
            a.value < 0.0 && a.actor == 1500 && a.index == NativeItemStat::AttackSpeed.wire_index()
        })
    }));
    assert!(
        !ringo_expire.iter().any(|m| {
            AttributeChange::read(m)
                .is_some_and(|a| a.index == NativeItemStat::MoveSpeedFlat.wire_index())
        }),
        "hero_wire must never emit 0x041C[18] move-speed undo deltas on expiry"
    );
}

#[tokio::test]
async fn bare_aral_observer_receives_declared_alpha_termination_and_core_charge_cost() {
    use crate::abilities::{publish_before_impacts, publish_visible};
    use halcyon_protocol::{ActorResource, ResourceChange};

    crate::abilities::aral_input_tests::aral(EntityTemplate::Alpha, |room, _| {
        let source = room.world.entities[0].id;
        let actor = u32::from(wire_id(source));
        let (mut bare, _) = room.test_spectator_with(&[0], false);
        let mut scene = room.test_spectator(&[0]);
        let (mut missing, _) = room.test_spectator_with(&[], false);
        let mut next = || {
            let batch = bare.try_recv().unwrap();
            assert_eq!(batch, scene.try_recv().unwrap());
            assert!(missing.try_recv().is_err());
            batch
        };

        alpha::reserve(&mut room.ability_wire, source, room.world.tick + TICK_HZ);
        let mut activation = Vec::new();
        alpha::activate(&room.world, &mut room.ability_wire, source, &mut activation);
        publish_visible(room, &[source], &activation);
        let instance = received_grant(&next(), actor, BuffDefinition::AlphaSelfDestruct.as_raw())
            .expect("Self Destruct activation");

        publish_before_impacts(
            room,
            &[HeroAbilityEvent::AlphaCoreChargeStarted {
                source,
                health_cost: 12.,
            }
            .into()],
        );
        let cost = ResourceChange::read(&next()[0]).unwrap();
        assert_eq!(
            (cost.actor, cost.resource(), cost.set_mode, cost.value),
            (actor, ActorResource::Hp, 0, -12.)
        );

        let events = [HeroAbilityEvent::AlphaSelfDestruct { source }.into()];
        let mut missing_scene = room.test_spectator(&[]);
        publish_before_impacts(room, &events);
        assert!(
            bare.is_empty() && scene.is_empty() && missing.is_empty() && missing_scene.is_empty()
        );
        room.tick_observers(&events);
        for (rx, expected) in [
            (&mut bare, 1),
            (&mut scene, 1),
            (&mut missing, 0),
            (&mut missing_scene, 0),
        ] {
            let ends = std::iter::from_fn(|| rx.try_recv().ok())
                .flatten()
                .filter(|m| {
                    m.buff_mutation().is_some_and(|end| {
                        end.target == actor
                            && end.instance == instance
                            && end.change == BuffChange::Duration(0.)
                    })
                })
                .count();
            assert_eq!(ends, expected);
        }
    });
}

#[tokio::test]
async fn bare_observer_gates_only_zone_creations_on_the_declared_source() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Ardan, |room, _| {
        let source = room.world.entities[0].id;
        let actor = u32::from(wire_id(source));
        let (mut bare, _) = room.test_spectator_with(&[0], false);
        let mut scene = room.test_spectator(&[0]);
        let (mut missing, _) = room.test_spectator_with(&[], false);
        let batch = vec![
            packets::zone_create(1, actor, actor, 3., 0.).unwrap(),
            ZoneAction::Rectangle {
                id: 2,
                owner: actor,
                p0_xz_bits: [0, 0],
                p1_xz_bits: [1f32.to_bits(), 0],
                suffix: &[],
            }
            .to_message()
            .unwrap(),
            packets::apply_buff(actor, actor, 3, BuffDefinition::ArdanBarrier, 1.).unwrap(),
        ];
        let delivery = TargetedDelivery::VisibleTo {
            source,
            target: None,
        };
        deliver_targeted(room, delivery, &batch);
        let mut frames = AbilityTickFrames::default();
        frames.cast_and_launch.push((delivery, batch.clone()));
        room.route_ability_tick_frames(frames, &mut []);
        for _ in 0..2 {
            assert_eq!(bare.try_recv().unwrap(), batch);
            assert_eq!(scene.try_recv().unwrap(), batch);
            assert_eq!(missing.try_recv().unwrap(), batch[2..]);
        }
    });
}

#[tokio::test]
async fn unknown_witness_viewer_does_not_receive_projectiles_or_zones() {
    // Ringo (243) firing A (projectile) and Ardan (257) firing C (ring arena zone) when seat 1 has NOT declared caster 1500.
    for (type_id, slot, target) in [
        (
            243u16,
            AbilitySlot::A,
            CastTarget::Point(Position { x: 14.0, y: 0.0 }),
        ),
        (
            257u16,
            AbilitySlot::C,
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
async fn pfx_hashes_are_whitelisted_and_heal_never_spams_burst_heal() {
    // 1. Heal event emits ZERO 0x0419 (Effect_IGC_BurstHeal 0x4FD88F29 spam eliminated).
    let (shared, mut rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(243, 244, 257);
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
                kind: halcyon_sim::HealKind::Ability,
            })],
        );
    }
    let heal_msgs = drain_deliveries(&mut rx0);
    assert!(
        !heal_msgs.iter().any(|m| m.is(Opcode::PlayPfxAtLocation)),
        "Heal event must not emit 0x0419 Effect_IGC_BurstHeal spam"
    );

    // 2. Silvernail A (explicit whitelist) emits authentic CFF0 stake PFX with finite yaw_rad.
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
    assert!(
        !s_pfx.is_empty(),
        "Silvernail A must emit whitelisted 0x0419"
    );
    for pfx in s_pfx {
        assert_ne!(pfx.effect_key, fnv1a_32("Ability__Silvernail__A__Stake"));
        assert!(halcyon_data::lookup_pfx_by_hash(pfx.effect_key).is_some());
        assert!(pfx.yaw_rad().is_finite());
    }

    // 3. Reim B (explicit whitelist, despite having GroundAoE zone_spec) emits Effect_Reim_B_AOE_Range.
    let (r_room, mut rrx0, _rrx1, _rrx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Reim.as_raw(), 244, 243);
    {
        let mut room = r_room.lock().unwrap();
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
    let reim_msgs = drain_deliveries(&mut rrx0);
    let r_pfx: Vec<_> = reim_msgs
        .iter()
        .filter_map(|m| m.play_pfx_at_location())
        .collect();
    assert!(
        r_pfx.iter().any(|p| p.effect_key == 0xe91e_17d5),
        "Reim B must emit whitelisted 0x0419 Effect_Reim_B_AOE_Range (0xe91e17d5)"
    );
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
                && change.index == NativeItemStat::MoveSpeedFlat.wire_index()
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
async fn alpha_scan_plays_target_dash_only_on_an_actual_hit() {
    for hit in [false, true] {
        let (shared, _, _, _) =
            setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let origin = room.world.entities.position(0);
        let target = room.world.entities.position(5);
        let aim = if hit {
            Position {
                x: target.x + 3.0,
                y: target.y,
            }
        } else {
            Position {
                x: origin.x,
                y: origin.y + 4.0,
            }
        };
        mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(aim));
        let mut state = AbilityWireState::default();
        let mut plays = Vec::new();
        for _ in 0..15 {
            let (_, frames) = mage_tick(&mut room, &mut state);
            for msg in frames.cast_and_launch.iter().flat_map(|(_, batch)| batch) {
                if msg.is(Opcode::PlayPointAbility) {
                    let m = PlayPointAbilityBody::read_body(&msg.body).unwrap();
                    if m.actor == 1500 {
                        plays.push((m.selector, None));
                    }
                } else if msg.is(Opcode::PlayTargetAbility) {
                    let m = PlayTargetAbilityBody::read_body(&msg.body).unwrap();
                    if m.actor == 1500 {
                        plays.push((m.selector, Some(m.target)));
                    }
                }
            }
        }
        if hit {
            assert_eq!(plays, [(0, None), (3, Some(1505))]);
        } else {
            assert_eq!(plays, [(0, None)]);
            assert_eq!(room.world.entities.position(0), origin);
        }
    }
}

#[tokio::test]
async fn alpha_self_destruct_plays_at_detonation_only() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [0, 0, 1]);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    let mut state = AbilityWireState::default();
    let mut plays = Vec::new();
    for _ in 0..4 * TICK_HZ {
        let (events, frames) = mage_tick(&mut room, &mut state);
        let reboot = events.iter().any(|e| {
            matches!(
                e,
                Event::HeroAbility(HeroAbilityEvent::RebootStarted { actor: 1, .. })
            )
        });
        for msg in frames.cast_and_launch.iter().flat_map(|(_, batch)| batch) {
            if msg.is(Opcode::PlayTargetAbility) {
                let m = PlayTargetAbilityBody::read_body(&msg.body).unwrap();
                if m.actor == 1500 {
                    plays.push((m.selector, m.target, reboot));
                }
            }
        }
    }
    assert_eq!(plays, [(2, u32::MAX, false), (4, u32::MAX, true)]);
    let passive = Event::HeroAbility(HeroAbilityEvent::RebootStarted {
        actor: 1,
        source: 6,
        instance: 8,
        cooldown_seconds: 85.,
    });
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[passive],
    );
    assert!(frames.cast_and_launch.is_empty());
}

#[tokio::test]
async fn alpha_core_charge_pays_hp_and_plays_thruster_even_in_melee() {
    use halcyon_protocol::ResourceChange;

    for distance in [1., 3.] {
        let (shared, ..) = setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1; 3]);
        room.world.entities.set_hp(0, 761.);
        room.world.entities.set_position(
            5,
            Position {
                x: 10. + distance,
                y: 0.,
            },
        );
        let mut state = AbilityWireState::default();
        mage_cast(&mut room, AbilitySlot::B, CastTarget::Entity(6));
        let mut start = Vec::new();
        let mut overloads = Vec::new();
        for _ in 0..12 {
            let (_, frames) = mage_tick(&mut room, &mut state);
            start.extend(
                frames
                    .cast_and_launch
                    .into_iter()
                    .flat_map(|(_, batch)| batch),
            );
            for msg in frames
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch)
            {
                if let Ok(Fields::BuffApplication(b)) = msg.fields()
                    && matches!(b.prefix.definition, 689 | 690)
                {
                    assert!(msg.is(Opcode::ApplyBuffCompact));
                    overloads.push((b.prefix.definition, b.prefix.duration_bits));
                }
            }
        }
        // c65272bb 44.115, 47.498, 51.857, 92.615 and 96.153 seconds.
        let burst = start
            .windows(4)
            .find(|w| {
                w[0].is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_body(&w[0].body)
                        .is_ok_and(|b| b.actor == 1500 && b.selector == 1)
            })
            .unwrap();
        for (msg, def, bits) in [(&burst[1], 61, 0x4066), (&burst[3], 693, 0x2e66)] {
            assert!(msg.is(Opcode::ApplyBuffCompact));
            let Fields::BuffApplication(b) = msg.fields().unwrap() else {
                panic!()
            };
            assert_eq!((b.prefix.source, b.prefix.target), (1500, 1500));
            assert_eq!((b.prefix.definition, b.prefix.duration_bits), (def, bits));
        }
        assert!(burst[2].is(Opcode::ModifyActorResource));
        let hp = ResourceChange::read_exact_or_padded(&burst[2].body).unwrap();
        assert_eq!(
            (hp.actor, hp.index, hp.set_mode, hp.flags),
            (1500, 0, 0, [1, 0])
        );
        assert!((hp.value + 15.22).abs() < 0.001);
        assert_eq!(overloads, [(689, 0x4800), (690, 0x4800)]);
    }
}

#[tokio::test]
async fn alpha_repeat_charge_refreshes_original_pair_then_stacks_before_splash_and_reconnects() {
    let (shared, ..) = setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let project = |room: &Room, state: &mut AbilityWireState, events: &[Event]| {
        collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events)
            .impact_and_cleanup
            .into_iter()
            .flat_map(|(_, batch)| batch)
            .collect::<Vec<_>>()
    };
    let pair = [
        (9188, SimBuffKind::AlphaCoreOverload),
        (9189, SimBuffKind::AlphaCoreOverloadCost),
    ];
    project(
        &room,
        &mut state,
        &pair.map(|(instance, kind)| {
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance,
                    source: 1,
                    target: 1,
                    kind,
                    remaining_seconds: 8.,
                    stacks: 1,
                },
            })
        }),
    );
    room.world.tick += 70;
    let update = |instance, remaining_seconds, stacks| {
        Event::Combat(CombatEvent::BuffUpdated {
            target: 1,
            instance,
            remaining_seconds,
            stacks,
        })
    };
    let batch = project(
        &room,
        &mut state,
        &[
            update(9188, Some(8.), None),
            update(9189, Some(8.), None),
            update(9188, None, Some(2)),
            update(9189, None, Some(2)),
        ],
    );
    assert_eq!(batch.len(), 4);
    let mut impacts = vec![
        Message::health_impact(1505, 1500, -101., 15, 0, 0),
        Message::health_impact(1500, 1500, 1.75, 5, 0, 0),
        Message::health_impact(1505, 1500, -22., 3, 1, 0),
        Message::health_impact(1506, 1500, -22., 74, 1, 0),
    ];
    for msg in &batch {
        assert!(alpha::place_overload(&state, &mut impacts, msg));
    }
    for (i, (instance, def)) in [(9188, 689), (9189, 690)].into_iter().enumerate() {
        assert!(impacts[2 + i].is(Opcode::ModifyBuffDuration));
        assert_eq!(impacts[2 + i].buff_mutation().unwrap().instance, instance);
        let msg = &impacts[5 + i];
        assert!(msg.is(Opcode::ApplyBuffCompact));
        let Fields::BuffApplication(b) = msg.fields().unwrap() else {
            panic!()
        };
        assert_ne!(b.prefix.instance, instance);
        assert_eq!(b.prefix.definition, def);
    }
    room.world.tick += 11;
    let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    let mut stacks = Vec::new();
    for msg in &snapshot {
        if let Ok(Fields::BuffApplication(b)) = msg.fields()
            && matches!(b.prefix.definition, 689 | 690)
        {
            assert!(msg.is(Opcode::ApplyBuffExtended));
            assert!(b.prefix.duration_bits < 0x4800);
            stacks.push((
                b.prefix.definition,
                b.prefix.instance,
                b.extras.unwrap().stacks,
            ));
        }
    }
    stacks.sort_unstable();
    assert_eq!(stacks, [(689, 9188, 2), (690, 9189, 2)]);
    let remove = |instance| {
        Event::Combat(CombatEvent::BuffRemoved {
            target: 1,
            instance,
            timed_out: false,
        })
    };
    let reboot = project(
        &room,
        &mut state,
        &[
            Event::HeroAbility(HeroAbilityEvent::RebootStarted {
                actor: 1,
                source: 6,
                instance: 9000,
                cooldown_seconds: 85.,
            }),
            remove(9188),
            remove(9189),
        ],
    );
    assert_eq!(reboot.len(), 4);
    assert!(reboot[0].is(Opcode::ActorUndead));
    assert!(
        matches!(reboot[1].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == 683)
    );
    for (msg, instance) in reboot[2..].iter().zip([9188, 9189]) {
        assert!(msg.is(Opcode::CancelBuff));
        assert_eq!(msg.buff_mutation().unwrap().instance, instance);
    }
}

#[tokio::test]
async fn rise_alpha_core_charge_starts_immediately_and_hits_only_on_landing() {
    use halcyon_protocol::{ForcedMoveMode, ImpactBody};

    // c65272bb: 0403 accompanies the play, then 041E follows 45.7–94.7 ms later.
    // At 16 m/s the two moving charges cover 0.8 and 1.6 m in one and two ticks.
    for (distance, flight_ticks) in [(1., 1), (2.7, 1), (3.5, 2)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Alpha.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1; 3]);
        let origin = room.world.entities.position(0);
        let target = Position {
            x: origin.x + distance,
            ..origin
        };
        room.world.entities.set_position(5, target);
        let actor = u32::from(wire_id(room.world.entities[0].id));
        let victim = u32::from(wire_id(room.world.entities[5].id));
        let cast = room.world.tick + 1;
        room.receive(
            0,
            1,
            RequestTargetAbilityBody {
                target: victim,
                selector: 1,
            }
            .encode_padded(),
        )
        .unwrap();
        let mut plays = Vec::new();
        let mut dashes = Vec::new();
        let mut hits = Vec::new();
        for _ in 0..flight_ticks + 2 {
            let [sent, _] = conditional_casts::tick_peers(&mut room, &mut owner, &mut ally, 1);
            let tick = room.world.tick;
            for msg in sent {
                if msg.is(Opcode::PlayTargetAbility) {
                    let play = PlayTargetAbilityBody::read_exact_or_padded(&msg.body).unwrap();
                    if (play.actor, play.target, play.selector) == (actor, victim, 1) {
                        plays.push(tick);
                    }
                }
                if let Some(dash) = msg.forced_move().filter(|d| d.actor == actor) {
                    dashes.push((tick, dash.mode, dash.speed));
                }
                if msg.is(Opcode::HealthImpact) {
                    let hit = ImpactBody::read_body(&msg.body).unwrap();
                    if (hit.source, hit.target) == (actor, victim) {
                        assert!(hit.operand < 0.);
                        hits.push((tick, hit.word, hit.byte));
                    }
                }
            }
            let position = room.world.entities.position(0);
            if tick == cast {
                assert_eq!(position, origin);
            }
            if distance > 1.9 {
                let arrived = (target.x - position.x - 1.9).abs() < 0.001;
                assert_eq!(arrived, tick >= cast + flight_ticks);
            }
        }
        assert_eq!(plays, [cast]);
        if distance > 1.9 {
            assert_eq!(dashes, [(cast, ForcedMoveMode::Dash, 16.)]);
        } else {
            assert!(dashes.is_empty());
        }
        let landing = cast + flight_ticks;
        assert_eq!(hits, [(landing, 15, 0), (landing, 3, 1)]);
    }
}

#[tokio::test]
async fn alpha_core_charge_places_world_at_standoff_without_speculative_double_dash() {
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
    let _ = drain_deliveries(&mut caster);
    let _ = drain_deliveries(&mut ally);
}

#[tokio::test]
async fn caine_triple_tap_projects_three_shots_and_rejoins_with_the_live_clip() {
    use halcyon_sim::{Command, ProjectileDefinition};
    let (shared, mut caster, mut ally, mut enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Caine.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world
        .command(1, Command::Learn(AbilitySlot::A))
        .unwrap();
    room.world
        .command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 16., y: 0. }),
            },
        )
        .unwrap();
    for _ in 0..18 {
        room.tick();
    }
    let clip = room.world.caine_magazine(1).unwrap();
    assert_eq!(clip.remaining, 3);
    let instance = u32::from(wire_id(0)) + clip.instance;
    for rx in [&mut caster, &mut ally, &mut enemy] {
        let records = drain_deliveries(rx);
        let shots = records
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::Projectile(ProjectileAction::FirePoint(shot)) => Some(shot.operand),
                Fields::Projectile(ProjectileAction::FireDirected(shot)) => Some(shot.operand),
                _ => None,
            })
            .filter(|operand| *operand == ProjectileDefinition::CaineTripleTap as u16)
            .count();
        assert_eq!(shots, 3);
        let counts = records
            .iter()
            .filter_map(|m| m.buff_stack())
            .filter(|s| s.target == 1500 && s.instance == instance)
            .map(|s| s.count)
            .collect::<Vec<_>>();
        assert_eq!(counts, [5, 4, 3]);
        assert!(!records.iter().any(|m| m.is(Opcode::ModifyAbilityCharges)));
        let timers = records.iter().filter(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::CaineAmmoControl.as_raw() && b.prefix.duration()==2.)).count();
        assert_eq!(timers, 3);
    }
    let mut snapshot = Vec::new();
    messages::append_hero_snapshot(&mut snapshot, &room.world, room.world.entities.view(0));
    let grants = snapshot
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::BuffApplication(b)
                if b.prefix.definition == BuffDefinition::CaineAmmoPerk.as_raw() =>
            {
                Some((b.prefix.instance, b.extras?.stacks))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(grants, [(instance, 3)]);
    let until = clip.control.unwrap().until;
    let left = (until - room.world.tick) as f32 / halcyon_sim::TICK_HZ as f32;
    assert!(snapshot.iter().any(|m| matches!(m.fields(),Ok(Fields::BuffApplication(b))
        if b.prefix.definition == BuffDefinition::CaineAmmoControl.as_raw() && (b.prefix.duration()-left).abs()<0.001)));
    assert!(
        !snapshot
            .iter()
            .any(|m| m.is(Opcode::ModifyBuffStack) || m.is(Opcode::ModifyAbilityCharges))
    );
}

#[tokio::test]
async fn anka_lethal_dagger_resets_the_running_timer_without_a_dead_blink() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::Command;
    let (shared, mut caster, mut ally, _) =
        setup_5v5_room_with_two_peers(EntityTemplate::Anka.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_hp(5, 0.01);
    room.world
        .command(1, Command::Learn(AbilitySlot::A))
        .unwrap();
    room.world
        .command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 13., y: 0. }),
            },
        )
        .unwrap();
    for _ in 0..16 {
        room.tick();
        if room.world.entities.hp(5) <= 0. {
            break;
        }
    }
    assert!(room.world.entities.hp(5) <= 0.);
    assert!(
        room.world
            .actor_ability_recast_stage(1, AbilitySlot::A)
            .is_none()
    );
    assert_eq!(room.world.actor_cooldowns(1).unwrap()[0], room.world.tick);
    for receiver in [&mut caster, &mut ally] {
        let records = drain_deliveries(receiver);
        // CE 0428 SET, actor 1500, Ability__Anka__A (0x232a20b9).
        let resets = records
            .iter()
            .filter(|m| {
                m.is(Opcode::ModifyCooldown)
                    && m.body.as_slice() == [0, 0, 5, 220, 0x23, 0x2a, 0x20, 0xb9, 0, 0, 0, 0, 1, 0]
            })
            .count();
        assert_eq!(resets, 1);
        assert!(
            !records.iter().any(
                |m| m.is(Opcode::OverrideAbility) && m.body.starts_with(&1500u32.to_be_bytes())
            )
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
                room.tick();
            }
            assert!(
                room.world
                    .command(1, Command::Cast { slot, target: aim })
                    .is_err()
            );
        }
        let ammo = room.world.kit_ammo(1, AbilitySlot::A);
        if template == EntityTemplate::Caine {
            assert_eq!(ammo, 2);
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
            room.tick();
        }
        let records = drain_deliveries(&mut caster);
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
            assert_eq!(room.world.kit_ammo(1, AbilitySlot::A), 4);
            assert!(!records.iter().any(|m| m.is(Opcode::ModifyAbilityCharges)));
            assert!(records.iter().any(|m| matches!(m.fields(),
                Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::CaineAmmoPerk.as_raw()
                    && b.prefix.target == 1500 && b.prefix.duration() == f32::INFINITY
                    && b.extras.is_some_and(|e| e.stacks == 2)
            )));
            assert!(records.iter().any(|m| matches!(m.fields(),
                Ok(Fields::BuffApplication(b)) if b.prefix.definition == BuffDefinition::CaineBFastCast.as_raw()
                    && b.prefix.target == 1500 && b.prefix.duration() == 1.
            )));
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
    let wrath_instance = cast.iter().find_map(|m| match m.fields() {
        Ok(Fields::BuffApplication(buff))
            if buff.prefix.definition == BuffDefinition::AdagioAgentOfWrath.as_raw() =>
        {
            Some(buff.prefix.instance)
        }
        _ => None,
    });
    assert!(
        wrath_instance.is_some(),
        "Adagio B should emit authentic Buff_Adagio_AgentOfWrath (390)"
    );
    room.world.tick += 6 * halcyon_sim::TICK_HZ;
    end_of_tick(&mut room);
    let expired = drain_deliveries(&mut caster);
    assert_eq!(weapon_deltas(&expired), [-35.]);
    assert!(
        !expired.iter().any(|m| m.is(Opcode::TimeoutBuff)),
        "Natural Adagio B expiry must revert weapon stat without emitting 0x0446 TimeoutBuff"
    );
}

mod ardan_vanguard;
mod buff_clock;
mod skye_perk;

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
async fn ringo_release_before_cast_tracks_the_shot_until_its_real_hit() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Ringo.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let aim = CastTarget::Entity(target);
    let slot = AbilitySlot::A;
    let projectile = ProjectileId::Hero(17);
    let mut state = AbilityWireState::default();
    let late_view = std::mem::take(&mut room.scene_views[1]);
    let release = CombatEvent::CastReleased {
        source,
        slot,
        target: aim,
        energy_spent: None,
    }
    .into();
    let cast = CombatEvent::Cast {
        source,
        slot,
        target: aim,
        projectiles: vec![halcyon_sim::CastProjectile {
            id: projectile,
            target: aim,
        }],
    }
    .into();
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[release, cast],
    );
    let launched = state.active_projectiles[&projectile].wire_id;
    assert!(state.untracked_projectiles.is_empty());
    assert!(frames.cast_and_launch.iter().flat_map(|(_, batch)|batch).any(|m|
        matches!(m.fields(), Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) if f.projectile == launched)));
    room.world.tick += 3;
    // Seat 1 now has declarations but missed the launch. Seat 5 saw
    // the launch through its previous connection. Only seat 0 still
    // has the original projectile in the scene.
    room.scene_views[1] = late_view;
    room.seats[5].peers[1].as_mut().unwrap().generation += 1;
    let hit = CombatEvent::ProjectileEnded {
        projectile,
        source,
        target: Some(target),
        position: Some(room.world.entities.position(5)),
        reason: ProjectileEnd::Arrived,
    }
    .into();
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[hit],
    );
    assert_eq!(
        frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
            .filter_map(|m| match m.fields().ok()? {
                Fields::Projectile(ProjectileAction::Detonate { projectile, .. }) =>
                    Some(projectile),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [launched]
    );
    let mut deliveries = vec![crate::replication::SeatTickFrame::default(); room.seats.len()];
    room.route_ability_tick_frames(frames, &mut deliveries);
    for (index, delivery) in deliveries.iter().enumerate() {
        assert_eq!(
            delivery
                .phase4_impacts_health
                .iter()
                .filter(|m| m.is(Opcode::DetonateProjectile))
                .count(),
            usize::from(index == 0)
        );
    }
    assert!(state.active_projectiles.is_empty());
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

#[tokio::test]
async fn collect_tick_frames_projects_authoritative_lifecycle_without_speculation() {
    let (shared, _rx0, _rx1, _rx5) =
        setup_5v5_room_with_two_peers(EntityTemplate::Kestrel.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let kestrel = room.world.entities[0].id;
    let enemy = room.world.entities[5].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut state = AbilityWireState::default();

    // Stage 3: CastStarted emits immediate 0x0416, ProjectileSpawned emits per-seat 0x040F
    // with CenterBody muzzle (0x3e32_70a0), opd=52, unit direction, and speed_override=0.0.
    let proj_id = ProjectileId::Hero(77);
    let tick1_events = vec![
        Event::Combat(CombatEvent::CastStarted {
            source: kestrel,
            slot: AbilitySlot::A,
            selector_override: None,
            target: CastTarget::Point(Position { x: 20.0, y: 0.0 }),
            aim_height: None,
            windup_ticks: 6,
            energy_spent: None,
        }),
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: proj_id,
            source: kestrel,
            slot: Some(AbilitySlot::A),
            origin_actor: None,
            def_override: None,
            kind: ProjectileLaunchKind::Directed {
                origin: Position { x: 10.0, y: 0.0 },
                direction: [1.0, 0.0],
                speed: 30.0,
                range: 10.0,
            },
        }),
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 901,
                target: kestrel,
                source: kestrel,
                kind: SimBuffKind::KestrelAdrenaline,
                remaining_seconds: 5.0,
                stacks: 2,
            },
        }),
    ];
    let frames1 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &tick1_events,
    );
    let stage3: Vec<&Message> = frames1
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert!(stage3.iter().any(|m| m.is(Opcode::PlayPointAbility)));
    assert!(stage3.iter().any(|m| {
        matches!(
            ProjectileAction::read_body(Opcode::FireDirectedProjectile, &m.body),
            Some(ProjectileAction::FireDirected(f))
                if f.operand == 52
                    && f.profile_word == 0x3e32_70a0
                    && f.values == [10.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]
        )
    }));
    assert!(stage3.iter().any(|m| matches!(
        m.fields(),
        Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::KestrelAdrenaline.as_raw()
                && b.prefix.instance == 901
    )));
    assert!(stage3.iter().any(|m| m.is(Opcode::ModifyBuffStack)));
    // Observer launch projection also produces valid 0x040F.
    let obs_launches = frames1.project_observer_launches(&room.scene_views[0]);
    assert_eq!(obs_launches.len(), 1);
    assert!(obs_launches[0].is(Opcode::FireDirectedProjectile));

    // Stage 4/5: CastReleased does not duplicate 0x0416; BuffUpdated -> 0x0441/0x0443;
    // ProjectileEnded -> single 0x0410 (and duplicate ProjectileEnded emits nothing);
    // BuffRemoved -> 0x0446; CastCancelled -> 0x043C.
    room.world.tick += 5;
    let tick2_events = vec![
        Event::Combat(CombatEvent::CastReleased {
            source: kestrel,
            slot: AbilitySlot::A,
            target: CastTarget::Point(Position { x: 20.0, y: 0.0 }),
            energy_spent: None,
        }),
        Event::Combat(CombatEvent::ProjectileEnded {
            projectile: proj_id,
            source: kestrel,
            target: Some(enemy),
            position: Some(Position { x: 18.0, y: 0.0 }),
            reason: ProjectileEnd::Arrived,
        }),
        Event::Combat(CombatEvent::ProjectileEnded {
            projectile: proj_id,
            source: kestrel,
            target: Some(enemy),
            position: Some(Position { x: 18.0, y: 0.0 }),
            reason: ProjectileEnd::Arrived,
        }),
        Event::Combat(CombatEvent::BuffUpdated {
            target: kestrel,
            instance: 901,
            remaining_seconds: Some(2.0),
            stacks: Some(3),
        }),
        Event::Combat(CombatEvent::BuffRemoved {
            target: kestrel,
            instance: 901,
            timed_out: true,
        }),
        Event::Combat(CombatEvent::CastCancelled {
            source: kestrel,
            slot: AbilitySlot::C,
        }),
    ];
    let frames2 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &tick2_events,
    );
    let stage3_t2: Vec<&Message> = frames2
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert!(
        !stage3_t2.iter().any(|m| m.is(Opcode::PlayPointAbility)),
        "CastReleased after CastStarted must not emit a duplicate 0x0416"
    );
    let stage45: Vec<&Message> = frames2
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert_eq!(
        stage45
            .iter()
            .filter(|m| m.is(Opcode::DetonateProjectile))
            .count(),
        1,
        "ProjectileEnded must emit exactly one 0x0410 Detonate"
    );
    assert!(stage45.iter().any(|m| m.is(Opcode::ModifyBuffDuration)));
    assert!(stage45.iter().any(|m| m.is(Opcode::ModifyBuffStack)));
    assert!(
        !stage45.iter().any(|m| m.is(Opcode::TimeoutBuff)),
        "timed_out BuffRemoved must never emit 0x0446 TimeoutBuff"
    );
    assert!(stage45.iter().any(|m| m.is(Opcode::CancelAbility)));
}

#[tokio::test]
async fn sprint2_buff_anti_flood_zero_timeout_overrides_and_tracked_speed_zero() {
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::ClearAbilityOverrideBody;
    use halcyon_sim::{
        ActiveSimBuff, HeroAbilityEvent, ProjectileId, ProjectileLaunchKind, SimBuffKind,
    };

    let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(
        EntityTemplate::Baron.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Glaive.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let baron = room.world.entities[0].id;
    let ringo = room.world.entities[1].id;
    let glaive = room.world.entities[5].id;
    let mut state = AbilityWireState::default();

    // 1. Apply Revealed (def=61) + BaronJumpJetsHaste (empowered AA [8,9,10]->0)
    //    + Ringo DoubleDown ([8,9,10]->3) + Ringo C tracked projectile (speed must be 0.0).
    let t1_events = vec![
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 1001,
                source: glaive,
                target: baron,
                kind: SimBuffKind::Revealed,
                remaining_seconds: 2.0,
                stacks: 1,
            },
        }),
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 1002,
                source: baron,
                target: baron,
                kind: SimBuffKind::BaronJumpJetsHaste,
                remaining_seconds: 2.8,
                stacks: 1,
            },
        }),
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: ringo,
            instance: 55,
            attack_target: None,
        }),
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(777),
            source: ringo,
            slot: Some(AbilitySlot::C),
            origin_actor: None,
            def_override: None,
            kind: ProjectileLaunchKind::Tracked { target: glaive },
        }),
    ];
    let f1 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &t1_events,
    );
    let s3_1: Vec<&Message> = f1
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();

    // Baron B emits 0x041A for [8, 9, 10] -> 0.
    let baron_overrides: Vec<(u32, u32)> = s3_1
        .iter()
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| {
            OverrideAbilityBody::read_with_padding(&m.body)
                .ok()
                .map(|(b, _)| b)
        })
        .filter(|b| b.actor == u32::from(wire_id(baron)))
        .map(|b| (b.key, b.replacement))
        .collect();
    assert_eq!(baron_overrides, vec![(8, 0), (9, 0), (10, 0)]);

    // Ringo DoubleDown emits 0x041A for [8, 9, 10] -> 3.
    let ringo_overrides: Vec<(u32, u32)> = s3_1
        .iter()
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| {
            OverrideAbilityBody::read_with_padding(&m.body)
                .ok()
                .map(|(b, _)| b)
        })
        .filter(|b| b.actor == u32::from(wire_id(ringo)))
        .map(|b| (b.key, b.replacement))
        .collect();
    assert_eq!(ringo_overrides, vec![(8, 3), (9, 3), (10, 3)]);

    // Ringo C 0x040D tracked projectile encodes factory speed 0.0.
    assert!(s3_1.iter().any(|m| {
        matches!(
            ProjectileAction::read_body(Opcode::FireProjectile, &m.body),
            Some(ProjectileAction::FireTracked(f)) if f.operand == 94 && f.values == [0.0]
        )
    }));

    // 2. Per-tick Revealed (def=61) refresh + frequent combat refresh (+0.6s while > 0.6s left)
    //    + unchanged stacks must emit ZERO 0x0441/0x0443; near-expiry refresh (<= 0.6s left,
    //    >= 2s elapsed) still emits 0x0441 so the client timer never drops prematurely.
    room.world.tick += 12; // 0.6s elapsed -> expected_remaining = 2.2s on Baron B (2.8s)
    let t2_events = vec![
        Event::Combat(CombatEvent::BuffUpdated {
            target: baron,
            instance: 1001,
            remaining_seconds: Some(2.0),
            stacks: Some(1),
        }),
        Event::Combat(CombatEvent::BuffUpdated {
            target: baron,
            instance: 1002,
            remaining_seconds: Some(2.8),
            stacks: Some(1),
        }),
    ];
    let f2 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &t2_events,
    );
    let s45_2: Vec<&Message> = f2
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert!(!s45_2.iter().any(|m| m.is(Opcode::ModifyBuffDuration)));
    assert!(!s45_2.iter().any(|m| m.is(Opcode::ModifyBuffStack)));

    // After 2.3s total elapsed (expected_remaining = 0.5s <= 0.6s), refreshing to 2.8s emits 0x0441.
    room.world.tick += 34; // total 46 ticks = 2.3s
    let f2b = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::BuffUpdated {
            target: baron,
            instance: 1002,
            remaining_seconds: Some(2.8),
            stacks: None,
        })],
    );
    assert!(
        f2b.impact_and_cleanup
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| m.is(Opcode::ModifyBuffDuration))
    );

    // 3. Natural timeout on Baron B suppresses 0x0446 but still emits 0x041B [0, 8, 9, 10];
    //    early cancel on Revealed emits 0x0445; Ringo DoubleDown consume emits 0x0445 + 0x041B [3, 8, 9, 10].
    room.world.tick += 10;
    let t3_events = vec![
        Event::Combat(CombatEvent::BuffRemoved {
            target: baron,
            instance: 1002,
            timed_out: true,
        }),
        Event::Combat(CombatEvent::BuffRemoved {
            target: baron,
            instance: 1001,
            timed_out: false,
        }),
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: ringo,
            instance: 55,
            attack_target: Some(glaive),
        }),
    ];
    let f3 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &t3_events,
    );
    let s45_3: Vec<&Message> = f3
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert!(!s45_3.iter().any(|m| m.is(Opcode::TimeoutBuff)));
    assert_eq!(s45_3.iter().filter(|m| m.is(Opcode::CancelBuff)).count(), 2);
    let baron_clears: Vec<u32> = s45_3
        .iter()
        .filter(|m| m.is(Opcode::ClearAbilityOverride))
        .filter_map(|m| {
            ClearAbilityOverrideBody::read_with_padding(&m.body)
                .ok()
                .map(|(b, _)| b)
        })
        .filter(|b| b.actor == u32::from(wire_id(baron)))
        .map(|b| b.key)
        .collect();
    assert_eq!(baron_clears, vec![0, 8, 9, 10]);

    let ringo_clears: Vec<u32> = s45_3
        .iter()
        .filter(|m| m.is(Opcode::ClearAbilityOverride))
        .filter_map(|m| {
            ClearAbilityOverrideBody::read_with_padding(&m.body)
                .ok()
                .map(|(b, _)| b)
        })
        .filter(|b| b.actor == u32::from(wire_id(ringo)))
        .map(|b| b.key)
        .collect();
    assert_eq!(ringo_clears, vec![3, 8, 9, 10]);
}

#[tokio::test]
async fn full_map_warhawk_barrage_launches_before_all_three_hidden_detonations() {
    let (shared, mut enemy, mut undeclared, _owner) = setup_5v5_room_with_two_peers(
        EntityTemplate::Saw.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Warhawk.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[5].id;
    let destination = Position { x: 37., y: 30. };
    room.world
        .entities
        .set_position(5, Position { x: 40., y: 33. });
    room.visible[0].remove(&source);
    assert!(!room.world.visible_index(0, 5));
    assert!(!point_visible_to_team(&room.world, 0, destination));
    assert!(room.scene_views[1].release_effect(source));

    let missiles = [
        ProjectileId::Hero(1),
        ProjectileId::Hero(2),
        ProjectileId::Hero(3),
    ];
    let launches = missiles.map(|projectile| {
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile,
            source,
            slot: Some(AbilitySlot::C),
            origin_actor: None,
            def_override: Some(halcyon_sim::ProjectileDefinition::WarhawkBarrage),
            kind: ProjectileLaunchKind::Point {
                destination,
                radius: 2.8,
            },
        })
    });
    // The legacy sight-limited bridge must still omit the same hidden launches.
    on_combat_event(&mut room, &launches[0]);
    assert!(
        !drain_deliveries(&mut enemy)
            .iter()
            .any(|msg| msg.is(Opcode::FirePointProjectile))
    );

    let mut state = AbilityWireState::default();
    let mut publish = |room: &mut Room, events: &[Event]| {
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            events,
        );
        let mut seats = vec![crate::replication::SeatTickFrame::default(); room.seats.len()];
        room.route_ability_tick_frames(frames, &mut seats);
        room.flush_seat_frames(seats);
    };
    publish(&mut room, &launches);
    let ids: Vec<_> = drain_deliveries(&mut enemy)
        .iter()
        .filter_map(|msg| {
            let Ok(Fields::Projectile(ProjectileAction::FirePoint(shot))) = msg.fields() else {
                return None;
            };
            assert_eq!(shot.operand, 201);
            assert_eq!(shot.slots, [19, 19]);
            assert_eq!(shot.values, [37., 0., 30., 2.8]);
            Some(shot.projectile)
        })
        .collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), 3);
    for (i, projectile) in missiles.into_iter().enumerate() {
        room.world.tick += if i == 0 { 16 } else { 2 };
        publish(
            &mut room,
            &[Event::Combat(CombatEvent::ProjectileEnded {
                projectile,
                source,
                target: None,
                position: Some(destination),
                reason: ProjectileEnd::Arrived,
            })],
        );
        let detonations: Vec<_> = drain_deliveries(&mut enemy)
            .iter()
            .filter_map(|msg| match msg.fields() {
                Ok(Fields::Projectile(ProjectileAction::Detonate { projectile, .. })) => {
                    Some(projectile)
                }
                _ => None,
            })
            .collect();
        assert_eq!(detonations, [ids[i]]);
    }
    assert!(
        !drain_deliveries(&mut undeclared)
            .iter()
            .any(|msg| msg.is(Opcode::FirePointProjectile) || msg.is(Opcode::DetonateProjectile))
    );
}

#[tokio::test]
async fn full_map_still_gates_an_unseen_projectile_from_a_cloaked_source() {
    let (shared, _own, _ally, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Kestrel.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Warhawk.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    for i in 0..10 {
        room.world.entities[i].bot = false;
    }
    room.world
        .entities
        .set_position(0, Position { x: -40., y: 30. });
    room.world
        .command(source, halcyon_sim::Command::Learn(AbilitySlot::B))
        .unwrap();
    room.world
        .command(
            source,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    for _ in 0..50 {
        room.world.step();
        if room.world.is_stealthed(0) {
            break;
        }
    }
    assert!(room.world.is_stealthed(0));
    assert!(!room.world.visible_index(1, 0));
    let frames = collect_tick_frames(
        &room.world,
        &mut AbilityWireState::default(),
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(1),
            source,
            slot: Some(AbilitySlot::A),
            origin_actor: None,
            def_override: None,
            kind: ProjectileLaunchKind::Directed {
                origin: room.world.entities.position(0),
                direction: [-1., 0.],
                speed: 30.,
                range: 10.,
            },
        })],
    );
    let sent = |seat| {
        frames.cast_and_launch.iter().any(|(delivery, batch)| {
            *delivery == TargetedDelivery::PrivateSeat(seat)
                && batch
                    .iter()
                    .any(|msg| msg.is(Opcode::FireDirectedProjectile))
        })
    };
    assert!(sent(0) && sent(1));
    assert!(!sent(5));
}

#[tokio::test]
async fn baron_mortar_uses_extended_fraction_and_retains_the_latest_hit_on_reconnect() {
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Baron.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let mut first = None;
    for amount in [0.1_f32, 0.22] {
        let slow = Event::HeroAbility(HeroAbilityEvent::BaronMortarSlow {
            source: 1,
            target: 6,
            instance: 70,
            seconds: 2.2,
            amount,
        });
        let generic = if first.is_none() {
            CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: 6,
                    source: 6,
                    instance: 70,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 2.2,
                    stacks: 1,
                },
            }
        } else {
            CombatEvent::BuffUpdated {
                target: 6,
                instance: 70,
                remaining_seconds: Some(2.2),
                stacks: None,
            }
        };
        let projected = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[slow, Event::Combat(generic)],
        );
        let live = projected
            .cast_and_launch
            .iter()
            .chain(&projected.impact_and_cleanup)
            .flat_map(|(_, batch)| batch)
            .collect::<Vec<_>>();
        assert_eq!(live.len(), 1);
        assert!(live[0].is(Opcode::ApplyBuffExtended));
        assert_eq!(live[0].body.len(), 38);
        let Fields::BuffApplication(b) = live[0].fields().unwrap() else {
            panic!()
        };
        assert_eq!((b.prefix.target, b.prefix.source), (1505, 1500));
        assert_eq!((b.prefix.definition, b.prefix.duration_bits), (589, 0x4066));
        assert_ne!(first, Some(b.prefix.instance));
        first = Some(b.prefix.instance);
        let extras = b.extras.unwrap();
        assert_eq!(extras.stacks, 1);
        assert_eq!(extras.words, [amount.to_bits(), 0, 0, 0]);
        room.world.tick += 7;
        let snapshot = state.reconnect_frames(&room.world, &room.scene_views[5], 1);
        assert!(snapshot.iter().any(|msg| matches!(msg.fields(),
            Ok(Fields::BuffApplication(active)) if msg.body.len() == 34
                && active.prefix.instance == b.prefix.instance && active.prefix.definition == 589
                && active.prefix.duration_bits < b.prefix.duration_bits && active.extras == Some(extras)
        )));
    }
}

#[tokio::test]
async fn baron_tube_alternates_on_launch_across_death_in_each_declared_view() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Baron.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let destination = room.world.entities.position(5);
    let target = CastTarget::Point(destination);
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    assert!(room.scene_views[1].release_effect(source));
    let mut state = AbilityWireState::default();
    let cast = |projectiles| {
        Event::Combat(CombatEvent::Cast {
            projectiles,
            source,
            slot: AbilitySlot::A,
            target,
        })
    };
    let spawned = Event::Combat(CombatEvent::ProjectileSpawned {
        projectile: ProjectileId::Hero(901),
        source,
        slot: Some(AbilitySlot::A),
        origin_actor: None,
        def_override: None,
        kind: ProjectileLaunchKind::Point {
            destination,
            radius: 3.0,
        },
    });
    let shot = halcyon_sim::CastProjectile {
        id: ProjectileId::Hero(902),
        target,
    };
    let mut instances = BTreeSet::new();
    for (events, marker, muzzle) in [
        (vec![cast(vec![])], Opcode::ApplyBuffCompact, 0xace1_5df5),
        (
            vec![spawned, cast(vec![])],
            Opcode::ApplyBuffExtended,
            0xa9e1_593c,
        ),
        (
            vec![cast(vec![shot])],
            Opcode::ApplyBuffCompact,
            0xace1_5df5,
        ),
    ] {
        room.world.tick += 1;
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &events,
        );
        let observer = frames.project_observer_launches(&room.scene_views[0]);
        let [tube, fire] = &observer[..] else {
            panic!("expected a single tube marker and shot")
        };
        assert!(tube.is(marker));
        let Fields::BuffApplication(buff) = tube.fields().unwrap() else {
            panic!("tube marker")
        };
        assert_eq!(
            (
                buff.prefix.target,
                buff.prefix.source,
                buff.prefix.definition
            ),
            (1500, 1500, 586)
        );
        assert!(instances.insert(buff.prefix.instance));
        assert!(matches!(
            fire.fields(), Ok(Fields::Projectile(ProjectileAction::FirePoint(p)))
                if p.operand == 13 && p.profile_word == muzzle
        ));
        for seat in [0, 5] {
            assert!(
                frames
                    .cast_and_launch
                    .iter()
                    .any(|(d, batch)| *d == TargetedDelivery::PrivateSeat(seat)
                        && batch == &observer)
            );
        }
        assert!(
            frames
                .project_observer_launches(&room.scene_views[1])
                .is_empty()
        );
        assert!(!frames.cast_and_launch.iter().any(|(d, batch)| {
            *d == TargetedDelivery::PrivateSeat(1)
                && batch
                    .iter()
                    .any(|m| m == tube || m.is(Opcode::FirePointProjectile))
        }));
        if instances.len() == 1 {
            room.world.entities.set_hp(0, 0.0);
            collect_tick_frames(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &[Event::Lifecycle(LifecycleEvent::Death {
                    id: source,
                    killer: room.world.entities[5].id,
                })],
            );
            room.world.entities.set_hp(0, 3000.0);
        }
    }
}

#[tokio::test]
async fn sprint4_fog_projectiles_child_warnings_channel_pulse_and_adagio_burn() {
    use halcyon_data::EntityTemplate;
    use halcyon_sim::{ProjectileId, ProjectileLaunchKind};

    let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(
        EntityTemplate::Saw.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let saw = room.world.entities[0].id;
    let adagio = room.world.entities[1].id;
    let baron = room.world.entities[5].id;

    // Place enemy Baron far out of team 0's sight (fog/bush), aiming Baron A onto SAW's feet.
    let saw_pos = room.world.entities.position(0);
    room.world.entities.set_position(
        5,
        Position {
            x: saw_pos.x + 25.0,
            y: saw_pos.y,
        },
    );
    assert!(
        !room.world.visible_index(0, 5),
        "enemy Baron must be hidden from team 0 for fog-of-war test"
    );

    let mut state = AbilityWireState::default();
    let fog_events = vec![
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(901),
            source: baron,
            slot: Some(AbilitySlot::A),
            origin_actor: None,
            def_override: None,
            kind: ProjectileLaunchKind::Point {
                destination: saw_pos,
                radius: 3.0,
            },
        }),
        Event::Combat(CombatEvent::CastReleased {
            source: baron,
            slot: AbilitySlot::A,
            target: CastTarget::Point(saw_pos),
            energy_spent: None,
        }),
    ];
    let f_fog = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &fog_events,
    );
    let seat0_msgs: Vec<&Message> = f_fog
        .cast_and_launch
        .iter()
        .filter(|(d, _)| matches!(d, TargetedDelivery::PrivateSeat(0)))
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert!(
        seat0_msgs.iter().any(|m| m.is(Opcode::FirePointProjectile)),
        "fogged Baron A projectile aimed at visible player must be delivered to seat 0"
    );
    assert!(
        seat0_msgs.iter().any(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&m.body).is_ok_and(|b| {
                    b.template
                        == u32::from(halcyon_data::CombatChildTemplate::BaronAWarning.as_raw())
                        && b.skin == 0x5b65_dad4
                })
        }),
        "fogged Baron A warning child entity (262) at visible landing spot must reach seat 0"
    );

    // SAW B ChannelPulse on a subsequent tick emits a fresh visible 0x040F (opd=101) bullet.
    room.world.tick += 7;
    let pulse_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::ChannelPulse {
            source: saw,
            slot: AbilitySlot::B,
            origin: saw_pos,
            direction: [1.0, 0.0],
        })],
    );
    assert!(
        pulse_frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| matches!(
                ProjectileAction::read_body(Opcode::FireDirectedProjectile, &m.body),
                Some(ProjectileAction::FireDirected(f)) if f.operand == 101
            )),
        "SAW B ChannelPulse must emit a periodic visible 0x040F (opd=101) barrage bullet"
    );

    // Adagio A near enemy Baron applies authentic Buff_Adagio_ArcaneFire (387) burn visual.
    room.world.entities.set_position(
        5,
        Position {
            x: saw_pos.x + 2.0,
            y: saw_pos.y,
        },
    );
    room.world.tick += 1;
    let adagio_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::CastReleased {
            source: adagio,
            slot: AbilitySlot::A,
            target: CastTarget::Entity(saw),
            energy_spent: None,
        })],
    );
    assert!(
        adagio_frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == u32::from(wire_id(baron))
                        && b.prefix.definition == BuffDefinition::AdagioArcaneFire.as_raw()
            )),
        "Adagio A must apply BuffDefinition::AdagioArcaneFire (387) to enemies in burn radius"
    );

    // Skaarf's burn is emitted by a confirmed channel hit, with subsequent pulses
    // going through the shared duration throttle.
    let (sk_shared, _srx0, _srx1, _srx5) = setup_5v5_room_with_two_peers(
        EntityTemplate::Skaarf.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let mut sk_room = sk_shared.lock().unwrap();
    let skaarf = sk_room.world.entities[0].id;
    let victim = sk_room.world.entities[5].id;
    let aim = sk_room.world.entities.position(5);
    sk_room
        .world
        .command(skaarf, halcyon_sim::Command::Learn(AbilitySlot::C))
        .unwrap();
    sk_room
        .world
        .command(
            skaarf,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    let mut state = AbilityWireState::default();
    let mut applications = 0;
    for _ in 0..55 {
        let events = sk_room.world.step();
        let frames = collect_tick_frames(
            &sk_room.world,
            &mut state,
            &sk_room.seats,
            &sk_room.scene_views,
            &events,
        );
        applications += frames
            .impact_and_cleanup
            .iter()
            .filter(|(delivery, _)| {
                *delivery
                    == TargetedDelivery::VisibleTo {
                        source: victim,
                        target: Some(skaarf),
                    }
            })
            .flat_map(|(_, msgs)| msgs)
            .filter(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(b))
                        if b.prefix.target == u32::from(wire_id(victim))
                            && b.prefix.definition == BuffDefinition::SkaarfBurn.as_raw()
                            && b.extras.is_none()
                )
            })
            .count();
    }
    assert_eq!(applications, 1);
}

#[tokio::test]
async fn sprint5_mana_cast_writes_energy_res2_and_0428_uses_cdr_cooldown() {
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::{ActorResource, ResourceChange};
    use halcyon_sim::Command;

    let (shared, mut caster_rx, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Lance.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let (base_cd, actual_sim_cd) = {
        let mut room = shared.lock().unwrap();
        let ringo = room.world.entities[0].id;
        // Move Ringo to team 0 base shop and buy Chronograph (grants CDR) so simulated cooldown
        // is strictly shorter than static base rank cooldown.
        let home = room.world.entities.position(2);
        room.world.entities.set_position(0, home);
        room.world.entities.set_gold(0, 10_000);
        room.world
            .command(ringo, Command::Buy(halcyon_sim::BasicItem::Chronograph))
            .unwrap();
        room.world
            .command(ringo, Command::Learn(AbilitySlot::B))
            .unwrap();
        let base_cd = rank_cooldown(
            &room
                .world
                .kit_wire_cooldowns(EntityTemplate::Ringo.as_raw(), AbilitySlot::B, 0),
            1,
        );
        room.world
            .command(
                ringo,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let mut actual_sim_cd = None;
        for _ in 0..8 {
            let events = room.world.step();
            if events.iter().any(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::Cast { source, slot: AbilitySlot::B, .. }
                        | CombatEvent::CastReleased { source, slot: AbilitySlot::B, .. })
                        if *source == ringo
                )
            }) {
                let tick = room.world.tick;
                if let Some(cds) = room.world.actor_cooldowns(ringo) {
                    actual_sim_cd = Some((cds[1].saturating_sub(tick)) as f32 / TICK_HZ as f32);
                }
            }
            crate::abilities::publish(&mut room, &events);
        }
        (base_cd, actual_sim_cd.expect("Ringo B cast released"))
    };

    let msgs = drain_deliveries(&mut caster_rx);
    // 1. Mana hero cast MUST write ActorResource::Energy (index=2), never SecondaryResource (3).
    let res_changes: Vec<ResourceChange> = msgs
        .iter()
        .filter(|m| m.is(Opcode::ModifyActorResource))
        .filter_map(|m| ResourceChange::read_exact_or_padded(&m.body).ok())
        .filter(|r| r.actor == 1500)
        .collect();
    assert!(
        res_changes
            .iter()
            .any(|r| r.index == ActorResource::Energy.raw()),
        "mana hero cast must sync ActorResource::Energy (res[2])"
    );
    assert!(
        !res_changes
            .iter()
            .any(|r| r.index == ActorResource::SecondaryResource.raw()),
        "mana hero cast must never write ActorResource::SecondaryResource (res[3])"
    );

    // 2. 0x0428 ModifyCooldown MUST reflect real CDR-reduced cooldown from world.actor_cooldowns.
    let ringo_b_key = fnv1a_32("Ability__Ringo__B");
    let emitted_cd = msgs
        .iter()
        .filter(|m| m.is(Opcode::ModifyCooldown))
        .filter_map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).ok())
        .find(|cd| cd.owner == 1500 && cd.key == ringo_b_key)
        .expect("Ringo B emits 0x0428 ModifyCooldown")
        .value;
    assert!(
        actual_sim_cd < base_cd - 0.5,
        "Clockwork should reduce sim cooldown below static base_cd ({actual_sim_cd} vs {base_cd})"
    );
    assert!(
        (emitted_cd - actual_sim_cd).abs() < 0.06,
        "0x0428 ModifyCooldown ({emitted_cd}s) must match authoritative CDR cooldown ({actual_sim_cd}s), not static base ({base_cd}s)"
    );

    // 3. Petal Munion crystal bites apply official Buff_Petal_Yummy (422) once per 2.5s.
    let (pet_shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Petal.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let mut pet_room = pet_shared.lock().unwrap();
    let petal = pet_room.world.entities[0].id;
    let victim = pet_room.world.entities[5].id;
    let mut pet_state = AbilityWireState::default();
    let bite = [Event::Combat(CombatEvent::Damage {
        projectile: None,
        effect: ImpactEffect::Standard,
        presentation: Some(halcyon_sim::DamagePresentation {
            origin: halcyon_sim::DamageOrigin::Ability,
            school: halcyon_sim::DamageSchool::Crystal,
            critical: false,
            source_kind: Some(Kind::Hero),
            basic_projectile_release_tick: None,
            unclamped_hp_damage: 60.3,
            absorbed: 0.0,
            shield_before: Default::default(),
            shield_after: Default::default(),
        }),
        source: petal,
        target: victim,
        amount: 60.3,
        hp: 2939.7,
    })];
    let fp1 = collect_tick_frames(
        &pet_room.world,
        &mut pet_state,
        &pet_room.seats,
        &pet_room.scene_views,
        &bite,
    );
    assert!(
        fp1.cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == u32::from(wire_id(victim))
                        && b.prefix.source == u32::from(wire_id(petal))
                        && b.prefix.definition == BuffDefinition::PetalYummy.as_raw()
            )),
        "Petal Munion crystal bite must apply BuffDefinition::PetalYummy (422)"
    );
    // Repeat bite 0.5s later is deduplicated (no 0x043E spam).
    pet_room.world.tick += 10;
    let fp2 = collect_tick_frames(
        &pet_room.world,
        &mut pet_state,
        &pet_room.seats,
        &pet_room.scene_views,
        &bite,
    );
    assert!(fp2.cast_and_launch.is_empty());
}

#[tokio::test]
async fn sprint6_reconnect_frames_rebuilds_children_zones_buffs_and_overrides() {
    const EMPTY_SKIN_HASH: u32 = 0x3df6_41a9;
    let (shared, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(
        EntityTemplate::Ardan.as_raw(),
        EntityTemplate::Kestrel.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let ardan = room.world.entities[0].id;
    let kestrel = room.world.entities[1].id;
    let baron = room.world.entities[5].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.world.entities.set_ability_ranks(1, [1, 1, 1]);
    room.world.entities.set_ability_ranks(5, [1, 1, 1]);
    let ardan_pos = room.world.entities.position(0);
    let baron_pos = room.world.entities.position(5);

    let mut state = AbilityWireState::default();

    mage_cast(
        &mut room,
        AbilitySlot::C,
        CastTarget::Point(Position {
            x: ardan_pos.x + 2.,
            y: ardan_pos.y,
        }),
    );
    for _ in 0..30 {
        mage_tick(&mut room, &mut state);
    }
    // 1. Keep an active Gauntlet alongside Kestrel B (stealthed KestrelTrap 386),
    //    and an authoritative stacked buff on Ardan + empowered AA override on Baron.
    let tick0_events = vec![
        Event::Combat(CombatEvent::CastReleased {
            source: kestrel,
            slot: AbilitySlot::B,
            target: CastTarget::Point(ardan_pos),
            energy_spent: None,
        }),
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: ardan,
                source: ardan,
                instance: 901,
                kind: SimBuffKind::ArdanVanguard,
                remaining_seconds: 6.0,
                stacks: 3,
            },
        }),
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: baron,
                source: baron,
                instance: 902,
                kind: SimBuffKind::BaronJumpJetsHaste,
                remaining_seconds: 5.0,
                stacks: 1,
            },
        }),
    ];
    let _ = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &tick0_events,
    );

    // Advance 2.0s (40 ticks) so remaining buff/child durations decay visibly.
    room.world.tick += 40;
    let ally_snap = state.reconnect_frames(&room.world, &room.scene_views[1], 0);

    // Ally sees both ArdanArena (377) and allied KestrelTrap (386) with verified skins (never EMPTY_SKIN).
    let spawned_templates: Vec<(u32, u32)> = ally_snap
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
        .map(|b| (b.template, b.skin))
        .collect();
    assert!(
        spawned_templates
            .iter()
            .all(|&(_, skin)| skin != 0 && skin != EMPTY_SKIN_HASH),
        "reconnect child entities must never carry EMPTY_SKIN: {spawned_templates:?}"
    );
    assert!(
        spawned_templates
            .iter()
            .any(|&(t, _)| t == u32::from(CombatChildTemplate::ArdanArena.as_raw())),
        "reconnect snapshot must include active ArdanArena (377)"
    );
    assert!(
        spawned_templates
            .iter()
            .any(|&(t, _)| t == u32::from(CombatChildTemplate::KestrelTrap.as_raw())),
        "allied reconnect snapshot must include active KestrelTrap (386)"
    );
    assert!(
        ally_snap.iter().any(|m| m.is(Opcode::CreateZoneOfControl)),
        "reconnect snapshot must replay active Ardan C 0x0421 ring zone"
    );
    assert!(
        !ally_snap
            .iter()
            .any(|m| m.is(Opcode::CreateRectZoneOfControl)),
        "Gauntlet never creates rectangular segments"
    );
    assert!(
        ally_snap.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == u32::from(wire_id(ardan))
                    && b.prefix.definition == BuffDefinition::ArdanBarrier.as_raw()
                    && (b.prefix.duration() - 4.0).abs() < 0.25
        )),
        "reconnect snapshot must replay active Ardan barrier buff with decayed remaining time (~4s)"
    );
    assert!(
        ally_snap.iter().any(|m| m.is(Opcode::ModifyBuffStack)),
        "reconnect snapshot must replay active buff stacks via 0x0443"
    );
    assert!(
        ally_snap.iter().any(|m| m.is(Opcode::OverrideAbility)),
        "reconnect snapshot must replay active 0x041A ability overrides"
    );

    // Move Kestrel far into fog so enemy team 1 cannot see Kestrel or her stealthed trap.
    room.world
        .entities
        .set_position(1, Position { x: -80.0, y: -80.0 });
    room.world
        .entities
        .set_position(0, Position { x: -80.0, y: -80.0 });
    room.world.entities.set_position(
        5,
        Position {
            x: baron_pos.x + 60.0,
            y: 0.0,
        },
    );
    let enemy_snap = state.reconnect_frames(&room.world, &room.scene_views[5], 1);
    assert!(
        !enemy_snap.iter().any(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&m.body).is_ok_and(|b| {
                    b.template == u32::from(CombatChildTemplate::KestrelTrap.as_raw())
                })
        }),
        "enemy reconnect snapshot must not leak hidden stealthed KestrelTrap"
    );

    // Advance past child expiry (400 ticks = 20s): housekeeping clears snapshots silently with ZERO 0x0446.
    room.world.tick += 400;
    let cleanup = collect_tick_frames(&room.world, &mut state, &room.seats, &room.scene_views, &[]);
    assert!(
        !cleanup
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| m.is(Opcode::TimeoutBuff)),
        "child-entity expiry must never emit 0x0446 TimeoutBuff"
    );
    let post_expiry_snap = state.reconnect_frames(&room.world, &room.scene_views[1], 0);
    assert!(
        !post_expiry_snap.iter().any(|m| m.is(Opcode::EntitySpawn)),
        "expired child entities must not be replayed on reconnect"
    );
}

#[tokio::test]
async fn sprint6_official_0419_whitelist_emits_grace_silvernail_b_and_shin_c2() {
    // 1. Grace A cast + Grace empowered AA slam (deduplicated across multiple slowed enemies).
    let (grace_shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Grace.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Shin.as_raw(),
    );
    let mut room = grace_shared.lock().unwrap();
    let grace = room.world.entities[0].id;
    let silvernail = room.world.entities[1].id;
    let shin = room.world.entities[5].id;
    let enemy2 = room.world.entities[6].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.world.entities.set_ability_ranks(1, [1, 1, 1]);
    room.world.entities.set_ability_ranks(5, [1, 1, 1]);
    let aim = room.world.entities.position(5);
    let mut state = AbilityWireState::default();

    let grace_a = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::CastReleased {
            source: grace,
            slot: AbilitySlot::A,
            target: CastTarget::Entity(shin),
            energy_spent: None,
        })],
    );
    let grace_a_pfx: Vec<u32> = grace_a
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .filter_map(|m| m.play_pfx_at_location().map(|p| p.effect_key))
        .collect();
    assert_eq!(grace_a_pfx, vec![EFFECT_GRACE_AA_IMPACT]);
    assert!(halcyon_data::lookup_pfx_by_hash(EFFECT_GRACE_AA_IMPACT).is_some());

    // Grace empowered AA slam slows 2 enemies on the same tick -> exactly 1 deduplicated 0x0419.
    room.world.tick += 20;
    let grace_slam = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: shin,
                    source: grace,
                    instance: 801,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 1.2,
                    stacks: 1,
                },
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: enemy2,
                    source: grace,
                    instance: 802,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 1.2,
                    stacks: 1,
                },
            }),
        ],
    );
    let slam_pfx: Vec<u32> = grace_slam
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .filter_map(|m| m.play_pfx_at_location().map(|p| p.effect_key))
        .collect();
    assert_eq!(slam_pfx, vec![EFFECT_GRACE_AA_IMPACT]);

    // 2. Silvernail B emits Effect_Silvernail_B_Warning (0xcf2b933a).
    room.world.tick += 5;
    let sn_b = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::CastReleased {
            source: silvernail,
            slot: AbilitySlot::B,
            target: CastTarget::Point(aim),
            energy_spent: None,
        })],
    );
    let sn_b_pfx: Vec<u32> = sn_b
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .filter_map(|m| m.play_pfx_at_location().map(|p| p.effect_key))
        .collect();
    assert_eq!(sn_b_pfx, vec![EFFECT_SILVERNAIL_B_WARNING]);
    assert!(halcyon_data::lookup_pfx_by_hash(EFFECT_SILVERNAIL_B_WARNING).is_some());

    // 3. Empowered Shin C opens recast without 0x0419; C2 emits Effect_Shin_C2_Cast_WIP (0xb0a02a4c).
    room.world.tick += 5;
    let shin_c1 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::CastReleased {
                source: shin,
                slot: AbilitySlot::C,
                target: CastTarget::Point(aim),
                energy_spent: None,
            }),
            Event::Combat(CombatEvent::AbilityOverrideChanged {
                source: shin,
                slot: AbilitySlot::C,
                stage: 1,
                remaining_seconds: 3.5,
            }),
        ],
    );
    assert!(
        !shin_c1
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| m.is(Opcode::PlayPfxAtLocation)),
        "Shin C1 must not emit Shin C2 cast PFX"
    );

    room.world.tick += 10;
    let shin_c2 = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::CastReleased {
            source: shin,
            slot: AbilitySlot::C,
            target: CastTarget::Point(aim),
            energy_spent: None,
        })],
    );
    let shin_c2_pfx: Vec<u32> = shin_c2
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .filter_map(|m| m.play_pfx_at_location().map(|p| p.effect_key))
        .collect();
    assert_eq!(shin_c2_pfx, vec![EFFECT_SHIN_C2_CAST]);
    assert!(halcyon_data::lookup_pfx_by_hash(EFFECT_SHIN_C2_CAST).is_some());
}

#[tokio::test]
async fn sprint6_churnwalker_chains_apply_775_pull_777_cancel_on_c_and_reconnect_safely() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Churnwalker.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let cw = room.world.entities[0].id;
    let victim = room.world.entities[5].id;
    let cw_wire = u32::from(wire_id(cw));
    let victim_wire = u32::from(wire_id(victim));
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let victim_pos = room.world.entities.position(5);
    let mut state = AbilityWireState::default();

    let crystal_ability_hit = |amount: f32| {
        Event::Combat(CombatEvent::Damage {
            projectile: None,
            effect: ImpactEffect::Standard,
            presentation: Some(halcyon_sim::DamagePresentation {
                origin: halcyon_sim::DamageOrigin::Ability,
                school: halcyon_sim::DamageSchool::Crystal,
                critical: false,
                source_kind: Some(Kind::Hero),
                basic_projectile_release_tick: None,
                unclamped_hp_damage: amount,
                absorbed: 0.0,
                shield_before: Default::default(),
                shield_after: Default::default(),
            }),
            source: cw,
            target: victim,
            amount,
            hp: 2900.0,
        })
    };

    // 1. Churnwalker A hits victim -> emits hero-safe Buff_Churnwalker_ChainTether (775)
    //    with source == living Churnwalker hero wire ID (`0xc9eb64` safety).
    let a_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            crystal_ability_hit(80.0),
            Event::Combat(CombatEvent::CastReleased {
                source: cw,
                slot: AbilitySlot::A,
                target: CastTarget::Point(victim_pos),
                energy_spent: None,
            }),
        ],
    );
    let tether_inst = a_frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .find_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == victim_wire
                    && b.prefix.source == cw_wire
                    && b.prefix.definition == BuffDefinition::ChurnwalkerChainTether.as_raw() =>
            {
                Some(b.prefix.instance)
            }
            _ => None,
        })
        .expect("Churnwalker A hit must apply BuffDefinition::ChurnwalkerChainTether (775)");

    // 2. Subsequent tether DoT tick (without A/B/C cast) does NOT emit duplicate 775.
    room.world.tick += 10;
    let dot_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[crystal_ability_hit(15.0)],
    );
    assert!(dot_frames.cast_and_launch.is_empty());

    // 3. Reconnect while chained replays 775 with living Churnwalker source & decayed duration.
    room.world.tick += 30;
    let recon = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert!(recon.iter().any(|m| matches!(
        m.fields(),
        Ok(Fields::BuffApplication(b))
            if b.prefix.target == victim_wire
                && b.prefix.source == cw_wire
                && b.prefix.instance == tether_inst
                && b.prefix.definition == BuffDefinition::ChurnwalkerChainTether.as_raw()
                && (b.prefix.duration() - 6.0).abs() < 0.25
    )));

    // Even a declared owner cannot keep the native tether alive through death.
    let hp = room.world.entities.hp(0);
    room.world.entities.set_hp(0, 0.);
    assert!(
        !state
            .reconnect_frames(&room.world, &room.scene_views[5], 1)
            .iter()
            .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::ChurnwalkerChainTether.as_raw()))
    );
    room.world.entities.set_hp(0, hp);

    // 4. Churnwalker B on chained target emits Buff_Churnwalker_ChainTetherPull (777).
    room.world.tick += 5;
    let b_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::CastReleased {
                source: cw,
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
                energy_spent: None,
            }),
            crystal_ability_hit(120.0),
        ],
    );
    assert!(
        b_frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == victim_wire
                        && b.prefix.source == cw_wire
                        && b.prefix.definition == BuffDefinition::ChurnwalkerChainTetherPull.as_raw()
            )),
        "Churnwalker B on chained target must emit BuffDefinition::ChurnwalkerChainTetherPull (777)"
    );

    // 5. Churnwalker C cancels active chain cleanly via 0x0445 CancelBuff while Churnwalker is alive.
    room.world.tick += 5;
    let c_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::CastReleased {
                source: cw,
                slot: AbilitySlot::C,
                target: CastTarget::Point(victim_pos),
                energy_spent: None,
            }),
            crystal_ability_hit(300.0),
        ],
    );
    assert!(
        c_frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| m.is(Opcode::CancelBuff)
                && matches!(m.fields(), Ok(Fields::BuffAction { key, .. }) if key == tether_inst)),
        "Churnwalker C must cleanly cancel active 775 tether via 0x0445 CancelBuff"
    );
    assert!(
        !state
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .iter()
            .any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == BuffDefinition::ChurnwalkerChainTether.as_raw()
            )),
        "cancelled Churnwalker chain must no longer appear in reconnect snapshot"
    );
}

#[tokio::test]
async fn sprint6_1_reim_a_spire_debuff_attribution_and_0441_anti_flood() {
    // 1. Reim A emits *Reim_A* (382) child entity with Reim_DefaultSkin (0x689f_add8) + Buff_ReimSpawn_A (653),
    //    and the caster on a Slow determines Buff_Reim_FrostSlow (656).
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Reim.as_raw(),
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Sayoc.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let reim = room.world.entities[0].id;
    let glaive = room.world.entities[1].id;
    let taka = room.world.entities[5].id;
    let reim_wire = u32::from(wire_id(reim));
    let taka_wire = u32::from(wire_id(taka));
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let taka_pos = room.world.entities.position(5);
    let mut state = AbilityWireState::default();

    room.world.entities.set_position(
        0,
        Position {
            x: taka_pos.x - 3.,
            y: taka_pos.y,
        },
    );
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(taka_pos));
    let reim_a = (0..=TICK_HZ)
        .find_map(|_| {
            let (_, frames) = mage_tick(&mut room, &mut state);
            skin_checked_child(&frames, CombatChildTemplate::ReimA).map(|_| frames)
        })
        .expect("Winter Spire first impact");
    let reim_a_msgs: Vec<&Message> = reim_a
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    assert!(
        reim_a_msgs.iter().any(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&m.body).is_ok_and(|b| {
                    b.template == u32::from(CombatChildTemplate::ReimA.as_raw())
                        && b.skin == 0x689f_add8
                })
        }),
        "Reim A must spawn *Reim_A* (382) with Reim_DefaultSkin (0x689f_add8)"
    );
    assert!(
        reim_a_msgs.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.source == reim_wire
                    && b.prefix.definition == BuffDefinition::ReimSpawnA.as_raw()
        )),
        "Reim A child entity must receive Buff_ReimSpawn_A (653)"
    );

    // Glaive lands an unrelated hit in the same tick. Only Reim owns
    // the slow, irrespective of the last damage source.
    room.world.tick += 10;
    let slow_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: Some(halcyon_sim::DamagePresentation {
                    origin: halcyon_sim::DamageOrigin::Ability,
                    school: halcyon_sim::DamageSchool::Crystal,
                    critical: false,
                    source_kind: Some(Kind::Hero),
                    basic_projectile_release_tick: None,
                    unclamped_hp_damage: 150.0,
                    absorbed: 0.0,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
                source: glaive,
                target: taka,
                amount: 150.0,
                hp: 2850.0,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: taka,
                    source: reim,
                    instance: 7001,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 1.5,
                    stacks: 1,
                },
            }),
        ],
    );
    assert!(
        slow_frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                    if b.prefix.target == taka_wire
                        && b.prefix.source == reim_wire
                        && b.prefix.definition == BuffDefinition::ReimFrostSlow.as_raw()
            )),
        "the explicit slow owner must select Buff_Reim_FrostSlow (656)"
    );
    // Fall back to a self-sourced slow after the stronger effect ends.
    // A late phase-4 cancellation would retire the replacement as well.
    room.world.tick += 1;
    let handoff = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::BuffRemoved {
                target: taka,
                instance: 7001,
                timed_out: false,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: taka,
                    source: taka,
                    instance: 7001,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 1.,
                    stacks: 1,
                },
            }),
        ],
    );
    let lifecycle = handoff
        .cast_and_launch
        .iter()
        .chain(&handoff.impact_and_cleanup)
        .flat_map(|(_, messages)| messages)
        .filter_map(|msg| match msg.fields() {
            Ok(Fields::BuffApplication(b)) if b.prefix.instance == 7001 => {
                assert_eq!((b.prefix.target, b.prefix.source), (taka_wire, taka_wire));
                assert_eq!(b.prefix.definition, BuffDefinition::Slow.as_raw());
                msg.known_opcode()
            }
            _ if msg
                .buff_mutation()
                .is_some_and(|change| change.target == taka_wire && change.instance == 7001) =>
            {
                msg.known_opcode()
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(lifecycle, [Opcode::CancelBuff, Opcode::ApplyBuffCompact]);

    // 2. Redundant passive generic mirrors on Glaive (StatBoost=5) & Taka (StatBoost=5 / MoveSpeedBoost=21)
    //    are suppressed, while authentic Bloodsong (411) & Ki (502) emit cleanly.
    room.world.tick += 10;
    let mirror_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: glaive,
                    source: glaive,
                    instance: 7101,
                    kind: SimBuffKind::GlaiveBloodsongStack,
                    remaining_seconds: 12.0,
                    stacks: 1,
                },
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: glaive,
                    source: glaive,
                    instance: 7102,
                    kind: SimBuffKind::StatBoost,
                    remaining_seconds: 12.0,
                    stacks: 1,
                },
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: taka,
                    source: taka,
                    instance: 7103,
                    kind: SimBuffKind::SayocHouseKamuhaStack,
                    remaining_seconds: 6.0,
                    stacks: 1,
                },
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: taka,
                    source: taka,
                    instance: 7104,
                    kind: SimBuffKind::StatBoost,
                    remaining_seconds: 4.0,
                    stacks: 1,
                },
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: taka,
                    source: taka,
                    instance: 7105,
                    kind: SimBuffKind::MoveSpeedBoost,
                    remaining_seconds: 4.0,
                    stacks: 1,
                },
            }),
        ],
    );
    let applied_defs: Vec<u16> = mirror_frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b)) => Some(b.prefix.definition),
            _ => None,
        })
        .collect();
    assert_eq!(
        applied_defs,
        vec![
            BuffDefinition::GlaiveAbilityPerkBloodsong.as_raw(),
            BuffDefinition::TakaHeroicPerkKi.as_raw(),
        ],
        "Glaive/Taka generic StatBoost(5) & MoveSpeedBoost(21) passive mirrors must be suppressed"
    );

    // 3. Glaive Bloodsong (12s) refreshed back to 12s every 2.0s emits ZERO 0x0441 while >0.6s remains,
    //    and emits exactly 1 0x0441 only once expected_remaining drops to <=0.6s (at +11.5s).
    for _ in 0..5 {
        room.world.tick += 40; // +2.0s each (+2..+10s total; expected_remaining = 10s..2s)
        let f = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[Event::Combat(CombatEvent::BuffUpdated {
                target: glaive,
                instance: 7101,
                remaining_seconds: Some(12.0),
                stacks: Some(1),
            })],
        );
        assert!(
            !f.impact_and_cleanup
                .iter()
                .flat_map(|(_, msgs)| msgs.iter())
                .any(|m| m.is(Opcode::ModifyBuffDuration)),
            "12s Bloodsong top-up with >=2s left must NOT flood 0x0441"
        );
    }
    room.world.tick += 30; // +11.5s total -> expected_remaining = 0.5s <= 0.6s
    let near_exp = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::BuffUpdated {
            target: glaive,
            instance: 7101,
            remaining_seconds: Some(12.0),
            stacks: Some(1),
        })],
    );
    let mod_dur_count = near_exp
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .filter(|m| m.is(Opcode::ModifyBuffDuration))
        .count();
    assert_eq!(
        mod_dur_count, 1,
        "12s Bloodsong near expiry (0.5s left) must emit 1x 0x0441 to keep timer alive"
    );
}

#[tokio::test]
async fn sprint7_joule_c_channel_beam_emits_throttled_proton_cannon_pfx() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Joule.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Baron.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let joule = room.world.entities[0].id;
    let origin = room.world.entities.position(0);
    let mut state = AbilityWireState::default();

    let expected_hash = halcyon_data::pfx_hash("Effect_Joule_ProtonCannon_Beam");
    let mut emitted = Vec::new();
    // Simulate a 1.5s 6 Hz Joule C beam (pulses every 3 ticks = 0.15s across 30 ticks).
    for step in 0..10u64 {
        room.world.tick = 100 + step * 3;
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[Event::Combat(CombatEvent::ChannelPulse {
                source: joule,
                slot: AbilitySlot::C,
                origin,
                direction: [1.0, 0.0],
            })],
        );
        for m in frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
        {
            if let Some(pfx) = m.play_pfx_at_location() {
                emitted.push((room.world.tick, pfx.effect_key));
            }
        }
    }
    assert_eq!(
        emitted.len(),
        1,
        "1.5s Joule C beam must emit a single PFX at channel start (no stacked lingering beams), got {emitted:?}"
    );
    assert!(
        emitted.iter().all(|&(_, hash)| hash == expected_hash),
        "Joule C ChannelPulse must emit Effect_Joule_ProtonCannon_Beam (0x{expected_hash:08x}): {emitted:?}"
    );
    assert!(halcyon_data::lookup_pfx_by_hash(expected_hash).is_some());
}

#[tokio::test]
async fn sprint7_baron_b_two_shot_and_turbojets_three_shot_override_lifecycle() {
    use halcyon_sim::Command;

    for (equip_turbo_jets, expected_shots) in [(false, 2usize), (true, 3usize)] {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(halcyon_types::Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 0, 0, 1, 1, 1],
                difficulty: None,
                mode: KnownQueue::BlitzBotsSolo.as_str().into(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        room.world
            .use_blitz_variant(halcyon_sim::map_blitz::BlitzVariant::Standard)
            .unwrap();
        room.world.tick = 20 * TICK_HZ;
        room.world.enable_builtin_hero_kits();
        room.world.entities[0].type_id = EntityTemplate::Baron.as_raw();
        room.world.entities[3].type_id = EntityTemplate::Phinn.as_raw();
        for idx in 0..room.world.entities.len() {
            if room.world.entities[idx].kind == Kind::Hero {
                room.world.entities.set_level(idx, 12);
                room.world.entities.set_skill_points(idx, 12);
                room.world.entities.set_hp(idx, 5000.0);
                room.world.entities.set_max_hp(idx, 5000.0);
                room.world.entities.set_energy(idx, 2000.0);
                room.world.entities.set_max_energy(idx, 2000.0);
            }
        }
        room.world
            .entities
            .set_position(0, Position { x: 10.0, y: 0.0 });
        room.world
            .entities
            .set_position(3, Position { x: 14.0, y: 0.0 });
        let baron = room.world.entities[0].id;
        let enemy = room.world.entities[3].id;
        for visible in &mut room.visible {
            visible.insert(baron);
            visible.insert(enemy);
        }
        let mut decls = Vec::with_capacity(4);
        for idx in [0usize, 3] {
            let e = room.world.entities.view(idx);
            let mut body = messages::hero_spawn_body(Some(&room.world), e, &room.picks, None);
            body.slot = 16 + idx as u8;
            decls.push(body.encode());
            messages::append_hero_snapshot(&mut decls, &room.world, e);
        }
        for view in &mut room.scene_views {
            view.declarations(&decls);
        }
        let baron_wire = u32::from(wire_id(baron));
        let enemy_pos = room.world.entities.position(3);
        room.world
            .command(baron, Command::Learn(AbilitySlot::B))
            .unwrap();
        if equip_turbo_jets {
            room.world
                .set_named_talent(
                    baron,
                    Some((
                        "Talent_Baron_TurboJets",
                        std::num::NonZeroU8::new(1).unwrap(),
                    )),
                    halcyon_data::GameData::builtin(),
                )
                .unwrap();
        }
        let mut state = AbilityWireState::default();

        // 1. Cast Baron B and step until Buff_Baron_B_QuickAttackAvailable (591) applies.
        let land_pos = Position {
            x: enemy_pos.x - 2.5,
            y: enemy_pos.y,
        };
        room.world
            .command(
                baron,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(land_pos),
                },
            )
            .unwrap();

        let mut saw_buff_591 = false;
        let mut saw_override_8910 = Vec::new();
        let mut landing = None;
        for _ in 0..2 * halcyon_sim::TICK_HZ {
            let events = room.world.step();
            for event in &events {
                if let halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::ForcedMove {
                    actor,
                    kind: halcyon_sim::ForcedMoveKind::Bounce,
                    speed,
                    duration_seconds,
                    ..
                }) = event
                    && *actor == baron
                {
                    assert_eq!(*speed, 13.);
                    let span = (*duration_seconds * halcyon_sim::TICK_HZ as f32).ceil() as u64;
                    assert!(landing.replace(room.world.tick + span).is_none());
                }
            }
            let frames = collect_tick_frames(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &events,
            );
            for m in frames
                .cast_and_launch
                .iter()
                .flat_map(|(_, msgs)| msgs.iter())
            {
                if let Ok(Fields::BuffApplication(b)) = m.fields()
                    && b.prefix.target == baron_wire
                    && b.prefix.definition == BuffDefinition::BaronBQuickAttackAvailable.as_raw()
                {
                    saw_buff_591 = true;
                }
                if m.is(Opcode::OverrideAbility)
                    && let Ok((ov, _)) = OverrideAbilityBody::read_with_padding(&m.body)
                    && ov.actor == baron_wire
                {
                    saw_override_8910.push((ov.key, ov.replacement));
                }
            }
            if saw_buff_591 {
                assert_eq!(landing, Some(room.world.tick));
                break;
            }
            assert!(saw_override_8910.is_empty(), "quick attack armed in flight");
            assert_eq!(state.active_aa_override_selector(baron), None);
        }
        assert!(
            saw_buff_591,
            "Baron B (turbo_jets={equip_turbo_jets}) must emit Buff_Baron_B_QuickAttackAvailable (591)"
        );
        assert_eq!(
            saw_override_8910,
            vec![(8, 0), (9, 0), (10, 0)],
            "Baron B (turbo_jets={equip_turbo_jets}) must emit 0x041A OverrideAbility([8,9,10]->0)"
        );
        assert_eq!(state.active_aa_override_selector(baron), Some(0));
        assert_eq!(
            room.world.baron_quick_attack_charges(baron),
            expected_shots as u8
        );

        // 2. Attack enemy: verify exact 2-shot / 3-shot rapid volley and ensure 0x041B / 0x0445(591)
        //    are NEVER emitted prematurely before the final rocket of the volley fires.
        room.world.command(baron, Command::Attack(enemy)).unwrap();
        let mut shot_ticks = Vec::new();
        let mut cleared_on_shot_count = None;
        let mut cancelled_591_on_shot_count = None;

        for _ in 0..20 {
            let events = room.world.step();
            let fired_this_tick = events.iter().any(|ev| {
                matches!(
                    ev,
                    Event::Combat(CombatEvent::Attack { source, target, .. })
                        if *source == baron && *target == enemy
                )
            });
            if fired_this_tick {
                shot_ticks.push(room.world.tick);
                // Phase 3 (`build_replication_frames`) runs BEFORE `collect_tick_frames`:
                // selector override MUST still read `Some(0)` for EVERY shot including the last!
                if shot_ticks.len() <= expected_shots {
                    assert_eq!(
                        state.active_aa_override_selector(baron),
                        Some(0),
                        "shot #{} of {expected_shots} (turbo_jets={equip_turbo_jets}) must still see active selector=0 override during Phase 3",
                        shot_ticks.len()
                    );
                }
            }
            let frames = collect_tick_frames(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &events,
            );
            let s45: Vec<&Message> = frames
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, msgs)| msgs.iter())
                .collect();
            if s45.iter().any(|m| {
                m.is(Opcode::ClearAbilityOverride)
                    && ClearAbilityOverrideBody::read_with_padding(&m.body)
                        .is_ok_and(|(c, _)| c.actor == baron_wire && c.key == 8)
            }) {
                cleared_on_shot_count = Some(shot_ticks.len());
            }
            if s45.iter().any(|m| m.is(Opcode::CancelBuff)) {
                cancelled_591_on_shot_count = Some(shot_ticks.len());
            }
            if shot_ticks.len() >= expected_shots && cleared_on_shot_count.is_some() {
                break;
            }
        }

        assert_eq!(
            shot_ticks.len(),
            expected_shots,
            "Baron B (turbo_jets={equip_turbo_jets}) must fire exact {expected_shots}-shot volley, got ticks {shot_ticks:?}"
        );
        for pair in shot_ticks.windows(2) {
            assert_eq!(
                pair[1] - pair[0],
                World::BARON_QUICK_VOLLEY_SPACING_TICKS,
                "Baron B volley shots must be spaced by World::BARON_QUICK_VOLLEY_SPACING_TICKS (3 ticks = 0.15s)"
            );
        }
        assert_eq!(
            cleared_on_shot_count,
            Some(expected_shots),
            "0x041B ClearAbilityOverride must fire ONLY after final shot #{expected_shots}"
        );
        assert_eq!(
            cancelled_591_on_shot_count,
            Some(expected_shots),
            "0x0445 CancelBuff(591) must fire ONLY after final shot #{expected_shots}"
        );
        assert_eq!(state.active_aa_override_selector(baron), None);
    }
}

#[tokio::test]
async fn sprint8_empowered_aa_overrides_match_cff0_and_exclude_non_override_heroes() {
    use EntityTemplate as Hero;

    // 1. Every OBB CFF0-verified empowered AA buff maps to its exact (key, replacement) triples.
    type ExpectedOverride = (BuffDefinition, [(u32, u32); 3], Hero);
    let expected: &[ExpectedOverride] = &[
        (
            BuffDefinition::BaronBQuickAttackAvailable,
            [(8, 0), (9, 0), (10, 0)],
            Hero::Baron,
        ),
        (
            BuffDefinition::GwenPerkReady,
            [(8, 0), (9, 0), (10, 0)],
            Hero::Gwen,
        ),
        (
            BuffDefinition::RingoDoubleDownCritNext,
            [(8, 3), (9, 3), (10, 3)],
            Hero::Ringo,
        ),
        (
            BuffDefinition::SawRoadieRun,
            [(9, 0), (10, 0), (11, 0)],
            Hero::Saw,
        ),
        (
            BuffDefinition::GlaiveAfterburnKnockbackWindUp,
            [(9, 1), (10, 1), (11, 1)],
            Hero::Glaive,
        ),
        (
            BuffDefinition::TonyAChargedAttack1,
            [(10, 1), (11, 1), (12, 1)],
            Hero::Tony,
        ),
        (
            BuffDefinition::TonyAChargedAttack2,
            [(10, 2), (11, 2), (12, 2)],
            Hero::Tony,
        ),
        (
            BuffDefinition::TonyAChargedAttack3,
            [(10, 3), (11, 3), (12, 3)],
            Hero::Tony,
        ),
        (
            BuffDefinition::CatherineMercilessPursuitStun,
            [(9, 0), (10, 0), (11, 0)],
            Hero::Catherine,
        ),
        (
            BuffDefinition::GrumpjawBFrenzy,
            [(10, 0), (11, 0), (12, 0)],
            Hero::Grumpjaw,
        ),
        (
            BuffDefinition::SamuelEmpoweredAttackAvailable,
            [(9, 0), (10, 0), (11, 0)],
            Hero::Samuel,
        ),
        (
            BuffDefinition::KoshkaTwirlEmpoweredAttacks,
            [(9, 3), (10, 3), (11, 3)],
            Hero::Koshka,
        ),
        (
            BuffDefinition::LanceEmpoweredAutoattackAvailable,
            [(8, 3), (9, 3), (10, 3)],
            Hero::Lance,
        ),
        (
            BuffDefinition::RezaCNetherform,
            [(8, 3), (9, 3), (10, 3)],
            Hero::Reza,
        ),
        (
            BuffDefinition::AnkaPerkReady,
            [(9, 4), (10, 4), (11, 4)],
            Hero::Anka,
        ),
        (
            BuffDefinition::WarhawkEnhancedBasicAttack,
            [(11, 4), (12, 4), (13, 4)],
            Hero::Warhawk,
        ),
        (
            BuffDefinition::BaptistePerkEmpowered,
            [(10, 3), (11, 4), (12, 5)],
            Hero::Baptiste,
        ),
        (
            BuffDefinition::MaleneLightEmpAttack,
            [(15, 6), (16, 6), (17, 6)],
            Hero::Malene,
        ),
        (
            BuffDefinition::MaleneDarkEmpAttack,
            [(15, 7), (16, 7), (17, 7)],
            Hero::Malene,
        ),
    ];
    for &(def, pairs, hero) in expected {
        assert_eq!(empowered_aa_override(def), Some(pairs), "def {def:?}");
        for (_, repl) in pairs {
            let sel = u8::try_from(repl).expect("selector fits u8");
            assert!(
                crate::abilities::catalog::is_valid_catalog_selector(hero.as_raw(), sel),
                "{hero:?} override selector {sel} must pass catalog validation"
            );
            assert!(
                crate::abilities::catalog::known_release_selector(Opcode::PlayTargetAbility, sel),
                "override selector {sel} must be accepted by recording filter"
            );
        }
    }

    // 2. Non-override heroes and non-AA buffs must NEVER emit 0x041A.
    for forbidden in [
        BuffDefinition::IdrisAEmpoweredAttackAvailable,
        BuffDefinition::IdrisRangedEmpoweredAttackAvailable,
        BuffDefinition::MagnusPerkSpellMark,
        BuffDefinition::CatherineMercilessPursuitSpeed,
        BuffDefinition::RezaBEmpoweredAttack,
        BuffDefinition::IshtarPassiveBAttackSpeed,
        BuffDefinition::GraceAGuardOmni,
        BuffDefinition::KestrelAdrenaline,
        BuffDefinition::TakaHeroicPerkKi,
        BuffDefinition::YatesCUntouchable,
        BuffDefinition::ItemAftershockAttackBuff,
    ] {
        assert_eq!(
            empowered_aa_override(forbidden),
            None,
            "{forbidden:?} must not emit 0x041A empowered AA override"
        );
    }
    for non_override_hero in [
        Hero::Grace,
        Hero::Kestrel,
        Hero::Celeste,
        Hero::Ishtar,
        Hero::Leo,
        Hero::Sayoc,
        Hero::Yates,
        Hero::Ylva,
    ] {
        for sel in 0..=15 {
            assert!(
                !is_empowered_aa_override_selector(non_override_hero.as_raw(), sel),
                "{non_override_hero:?} confirmed to have no standalone AA override slot"
            );
        }
        let def = buff_kind_definition(non_override_hero.as_raw(), BuffKind::EmpowerAttacks);
        assert_eq!(
            empowered_aa_override(def),
            None,
            "{non_override_hero:?} EmpowerAttacks must not trigger 0x041A"
        );
    }

    // 3. Per-slot mapping (Baptiste `[(10,3),(11,4),(12,5)]`) emits all 3 pairs and clears
    //    unique replacements `[3, 4, 5]` followed by keys `[10, 11, 12]`.
    let baptiste_ov = EmpoweredAaOverride::mapped(1500, [(10, 3), (11, 4), (12, 5)]);
    assert_eq!(baptiste_ov.primary_replacement(), 3);
    let mut apply_batch = Vec::new();
    baptiste_ov.emit_apply(&mut apply_batch);
    let applied: Vec<(u32, u32)> = apply_batch
        .iter()
        .map(|m| {
            let (b, _) = OverrideAbilityBody::read_with_padding(&m.body).unwrap();
            (b.key, b.replacement)
        })
        .collect();
    assert_eq!(applied, vec![(10, 3), (11, 4), (12, 5)]);

    let mut clear_batch = Vec::new();
    baptiste_ov.emit_clear(&mut clear_batch);
    let cleared: Vec<u32> = clear_batch
        .iter()
        .map(|m| {
            let (b, _) = ClearAbilityOverrideBody::read_with_padding(&m.body).unwrap();
            b.key
        })
        .collect();
    assert_eq!(cleared, vec![3, 4, 5, 10, 11, 12]);

    // 4. End-to-end Ringo Double Down (`sel=3`) + Catherine A (`371 -> [9,10,11]->0`)
    //    + Baptiste (`936 -> [(10,3),(11,4),(12,5)]`) via `collect_tick_frames`.
    let (room_arc, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(
        Hero::Catherine.as_raw(),
        Hero::Ringo.as_raw(),
        Hero::Baptiste.as_raw(),
    );
    let room = room_arc.lock().unwrap();
    let cath = room.world.entities[0].id;
    let ringo = room.world.entities[1].id;
    let baptiste = room.world.entities[5].id;
    let mut state = AbilityWireState::default();

    // Arm Catherine A (`EmpowerAttacks` -> 371), Ringo Double Down (`sel=3`), Baptiste (`936`).
    let arm_events = vec![
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 701,
                kind: SimBuffKind::EmpowerAttacks,
                target: cath,
                source: cath,
                remaining_seconds: 4.0,
                stacks: 1,
            },
        }),
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 702,
                kind: SimBuffKind::MoveSpeedBoost,
                target: cath,
                source: cath,
                remaining_seconds: 4.0,
                stacks: 1,
            },
        }),
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: ringo,
            instance: 5,
            attack_target: None,
        }),
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 703,
                kind: SimBuffKind::EmpowerAttacks,
                target: baptiste,
                source: baptiste,
                remaining_seconds: 6.0,
                stacks: 1,
            },
        }),
    ];
    let arm_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &arm_events,
    );
    let s3: Vec<&Message> = arm_frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    let cath_overrides: Vec<(u32, u32)> = s3
        .iter()
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| OverrideAbilityBody::read_with_padding(&m.body).ok())
        .filter(|(b, _)| b.actor == u32::from(wire_id(cath)))
        .map(|(b, _)| (b.key, b.replacement))
        .collect();
    // Catherine A must emit [9,10,11]->0 ONCE (from 371, never duplicated by 372 MoveSpeedBoost).
    assert_eq!(cath_overrides, vec![(9, 0), (10, 0), (11, 0)]);
    assert_eq!(state.active_aa_override_selector(cath), Some(0));
    assert_eq!(state.active_aa_override_selector(ringo), Some(3));
    assert_eq!(state.active_aa_override_selector(baptiste), Some(3));
    let restored = |state: &AbilityWireState| {
        state
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(app)) if app.prefix.definition == 379 => {
                    Some(app.prefix.instance)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(restored(&state), [1504]);

    // Consume Ringo Double Down + expire Catherine & Baptiste -> 0x041B clears all overrides.
    let clear_events = vec![
        Event::Combat(CombatEvent::BuffRemoved {
            target: cath,
            instance: 701,
            timed_out: false,
        }),
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: ringo,
            instance: 5,
            attack_target: Some(baptiste),
        }),
        Event::Combat(CombatEvent::BuffRemoved {
            target: baptiste,
            instance: 703,
            timed_out: true,
        }),
    ];
    let _ = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &clear_events,
    );
    assert_eq!(state.active_aa_override_selector(cath), None);
    assert_eq!(state.active_aa_override_selector(ringo), None);
    assert_eq!(state.active_aa_override_selector(baptiste), None);
    assert!(restored(&state).is_empty());

    // Losing the armed passive on death must also remove the very same buff instance.
    let death = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[
            Event::HeroAbility(HeroAbilityEvent::DoubleDown {
                source: ringo,
                instance: 6,
                attack_target: None,
            }),
            Event::Lifecycle(LifecycleEvent::Death {
                id: ringo,
                killer: baptiste,
            }),
        ],
    );
    assert_eq!(
        death
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
            .filter(|m| m.is(Opcode::CancelBuff)
                && matches!(m.fields(), Ok(Fields::BuffAction { key: 1505, .. })))
            .count(),
        1
    );
    assert!(restored(&state).is_empty());
    assert_eq!(state.active_aa_override_selector(ringo), None);
}

#[test]
fn sprint8_5v5_seats_1506_to_1509_accepted_by_ability_recordables() {
    for actor in 1500u32..=1509 {
        let dash = halcyon_protocol::ForcedMove {
            actor,
            speed: 12.0,
            destination: [1.0, f32::from_bits(0x3d192e1f), 2.0],
            mode: halcyon_protocol::ForcedMoveMode::Dash,
        }
        .message();
        assert!(
            crate::abilities::recordable_dash(&dash),
            "actor wire {actor} must be recordable in 5v5"
        );
        let face = halcyon_protocol::Fields::MoveAndFace {
            actor,
            reference: if actor == 1500 { 1505 } else { 1500 },
            values: [1.0, f32::from_bits(0x3d192e1f), 2.0],
            remaining: &[],
        }
        .movement_message()
        .expect("valid MoveAndFace");
        assert!(
            crate::abilities::legacy::ringo::recordable_face(&face),
            "actor wire {actor} must be accepted by ringo::recordable_face in 5v5"
        );
    }
    let oob_dash = halcyon_protocol::ForcedMove {
        actor: 1510,
        speed: 12.0,
        destination: [1.0, f32::from_bits(0x3d192e1f), 2.0],
        mode: halcyon_protocol::ForcedMoveMode::Dash,
    }
    .message();
    assert!(!crate::abilities::recordable_dash(&oob_dash));
}

#[test]
fn combat_child_recording_accepts_only_known_births_in_the_child_pool() {
    use crate::transport::recording::is_recordable_message;

    let spawn = |template, actor, owner, slot, team| {
        packets::spawn_child_entity(
            template,
            actor,
            owner,
            slot,
            team,
            [
                22.03,
                f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS),
                0.36,
            ],
            (3.0, -4.0),
        )
    };
    for template in CombatChildTemplate::ALL {
        for (actor, owner, slot, team) in [(40_000, 1500, 150, 0), (65_534, 1509, 199, 1)] {
            let birth = spawn(template, actor, owner, slot, team);
            assert!(is_recordable_message(birth), "{template:?}, slot {slot}");
            assert!(is_recordable_message(packets::destroy_entity(actor)));
        }
    }

    let mut warning = spawn(CombatChildTemplate::WarhawkCWarning, 40_005, 1505, 155, 1);
    let body = EntitySpawnBody::read_body(&warning.body).unwrap();
    let rejected = |mutate: fn(&mut EntitySpawnBody)| {
        let mut bad = body.clone();
        mutate(&mut bad);
        assert!(!is_recordable_message(bad.encode()), "{bad:?}");
    };
    rejected(|b| b.template = u32::MAX);
    rejected(|b| b.template |= 1 << 16);
    rejected(|b| b.template = u32::from(EntityTemplate::Warhawk.as_raw()));
    rejected(|b| b.skin = EntitySpawnBody::EMPTY_SKIN);
    rejected(|b| b.skin = CombatChildTemplate::BaronAWarning.default_skin_hash());
    rejected(|b| b.actor = 39_999);
    rejected(|b| b.actor = 65_535);
    rejected(|b| b.slot = 149);
    rejected(|b| b.slot = 200);
    rejected(|b| b.team_index = 0);
    rejected(|b| b.set_owner_actor(None));
    rejected(|b| b.set_owner_actor(Some(1510)));
    rejected(|b| b.position[0] = f32::NAN);
    rejected(|b| b.position[1] = 0.);
    rejected(|b| b.forward[0] = 0.);
    rejected(|b| b.forward[2] = f32::INFINITY);
    rejected(|b| b.visibility_mask[0] = 0);
    rejected(|b| b.lane_index = 0);
    rejected(|b| b.reserved_44[0] = 1);
    rejected(|b| b.flag117 = 0);
    warning.body.resize(EntitySpawnBody::PADDED_LEN, 0);
    assert!(is_recordable_message(warning.clone()));
    *warning.body.last_mut().unwrap() = 1;
    assert!(!is_recordable_message(warning));
}

#[tokio::test]
async fn sprint10_residual_effects_cleaned_child_040b_rona_580_malene_874_and_persistent_buffs() {
    use crate::transport::recording::is_recordable_message;
    use EntityTemplate as Hero;
    use halcyon_protocol::DestroyEntityBody;

    // 1. Combat child entities (`0x03F2`) emit `0x0445` (child buff) + `0x040B DestroyEntity` on expiry.
    let (room_arc, _rx0, _rx1, _rx5) = setup_5v5_room_with_two_peers(
        Hero::Baron.as_raw(),
        Hero::Malene.as_raw(),
        Hero::Rona.as_raw(),
    );
    let mut room = room_arc.lock().unwrap();
    let baron = room.world.entities[0].id;
    let malene = room.world.entities[1].id;
    let rona = room.world.entities[5].id;
    let mut state = AbilityWireState::default();

    let spawn_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::Cast {
            source: baron,
            slot: AbilitySlot::A,
            target: CastTarget::Point(Position { x: 15.0, y: 0.0 }),
            projectiles: Vec::new(),
        })],
    );
    let child_actor = spawn_frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, msgs)| msgs.iter())
        .find_map(|m| {
            m.is(Opcode::EntitySpawn)
                .then(|| EntitySpawnBody::read_body(&m.body).ok().map(|b| b.actor))
                .flatten()
        })
        .expect("Baron A spawns a 0x03F2 warning child entity");
    assert!(child_actor >= 40_000);
    assert_eq!(state.active_children.len(), 1);
    let child_birth = |m: &&Message| {
        m.is(Opcode::EntitySpawn)
            && EntitySpawnBody::read_body(&m.body).is_ok_and(|b| b.actor == child_actor)
    };
    for delivery in [
        TargetedDelivery::PrivateSeat(0),
        TargetedDelivery::Observers {
            source: baron,
            target: None,
        },
    ] {
        let births = spawn_frames
            .cast_and_launch
            .iter()
            .filter(|(dest, _)| *dest == delivery)
            .flat_map(|(_, batch)| batch)
            .filter(child_birth)
            .collect::<Vec<_>>();
        assert_eq!(births.len(), 1);
        assert!(is_recordable_message(births[0].clone()));
    }
    let reconnect = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert_eq!(reconnect.iter().filter(child_birth).count(), 1);
    assert!(
        reconnect
            .iter()
            .filter(child_birth)
            .cloned()
            .all(is_recordable_message)
    );
    let child_buff = spawn_frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, batch)| batch)
        .find_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(b)) if b.prefix.target == child_actor => {
                Some(b.prefix.instance)
            }
            _ => None,
        })
        .expect("warning buff attached to the child actor");

    // Both teardown records must be sent in the same batch, with the buff cancelled first.
    room.world.tick += 5 * TICK_HZ;
    let expiry_frames =
        collect_tick_frames(&room.world, &mut state, &room.seats, &room.scene_views, &[]);
    let (cleanup_batch, destroy_index) = expiry_frames
        .impact_and_cleanup
        .iter()
        .find_map(|(_, batch)| {
            let destroy_index = batch.iter().position(|m| {
                m.is(Opcode::DestroyEntity)
                    && DestroyEntityBody::read_padded_zero(&m.body)
                        .is_ok_and(|b| b.actor == child_actor)
            })?;
            Some((batch, destroy_index))
        })
        .expect("expired combat child must emit DestroyEntity");
    assert!(is_recordable_message(cleanup_batch[destroy_index].clone()));
    assert!(cleanup_batch[..destroy_index].iter().any(|m| {
        m.buff_mutation().is_some_and(|b| {
            b.target == child_actor && b.instance == child_buff && b.change == BuffChange::Cancel
        })
    }));
    assert!(state.active_children.is_empty());

    // 2. Rona whirlwind (`sync_rona_whirlwind`) must cancel `def=580` (`RonaWhirlwindFortification`)
    //    even after channeling stops (`tail: Some(1.0)`) and the tail expires (`None`).
    let mut rona_batch = Vec::new();
    sync_rona_whirlwind(&mut state, &mut rona_batch, rona, Some((3, None)));
    let fort_inst = state.rona_whirlwinds.get(&rona).unwrap().fortification;
    rona_batch.clear();
    sync_rona_whirlwind(&mut state, &mut rona_batch, rona, Some((3, Some(1.0))));
    assert!(
        rona_batch.iter().any(|m| m.is(Opcode::CancelBuff)),
        "ending whirlwind channel cancels 579"
    );
    rona_batch.clear();
    sync_rona_whirlwind(&mut state, &mut rona_batch, rona, None);
    assert!(
        rona_batch.iter().any(|m| {
            m.is(Opcode::CancelBuff)
                && matches!(m.fields(), Ok(Fields::BuffAction { key, .. }) if key == fort_inst)
        }),
        "Rona whirlwind tail expiry MUST emit 0x0445 CancelBuff for def=580 fortification"
    );

    // 3. Malene `sync_dual_form_override` pairs `MaleneDarkForm (874, -1.0)` on Dark shift
    //    and `0x0445 CancelBuff` on Light shift.
    let mut malene_batch = Vec::new();
    assert!(sync_dual_form_override(
        &mut malene_batch,
        &mut state,
        malene,
        Hero::Malene.as_raw(),
        1,
    ));
    let dark_inst = *state
        .malene_dark_form_buff
        .get(&malene)
        .expect("Malene Dark form tracks 874 buff instance");
    assert!(malene_batch.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(app))
                if app.prefix.definition == BuffDefinition::MaleneDarkForm.as_raw()
                    && app.prefix.instance == dark_inst
        )
    }));
    malene_batch.clear();
    assert!(sync_dual_form_override(
        &mut malene_batch,
        &mut state,
        malene,
        Hero::Malene.as_raw(),
        0,
    ));
    assert!(state.malene_dark_form_buff.is_empty());
    assert!(malene_batch.iter().any(|m| {
        m.is(Opcode::CancelBuff)
            && matches!(m.fields(), Ok(Fields::BuffAction { key, .. }) if key == dark_inst)
    }));

    // 4. Only grants without client expiry need a cancel on timeout.
    for persistent in [
        BuffDefinition::Untargetable,
        BuffDefinition::RonaWhirlwindFortification,
        BuffDefinition::MaleneDarkForm,
    ] {
        let msg = packets::end_buff_for_def(1500, 42, persistent, 2.0, true)
            .expect("persistent visual buff must cancel on timeout");
        assert!(msg.is(Opcode::CancelBuff));
    }
    assert!(
        packets::end_buff_for_def(1500, 42, BuffDefinition::FlatSpeedBoost, -1.0, true)
            .is_some_and(|m| m.is(Opcode::CancelBuff)),
        "infinite-duration buff must cancel on timeout"
    );
    assert!(
        packets::end_buff_for_def(
            1500,
            42,
            BuffDefinition::BaronBQuickAttackAvailable,
            4.0,
            true
        )
        .is_none(),
        "short timed non-persistent buff must still suppress timeout packet"
    );
    for def in [
        BuffDefinition::Stasis,
        BuffDefinition::RonaRupturedGroundFortifiedHealth,
        BuffDefinition::MaleneB1MirrorsBlessing,
        BuffDefinition::MaleneB2ShadowWalk,
        BuffDefinition::KenseiPassiveBehaviorsBarrier,
        BuffDefinition::IdrisABarrier,
    ] {
        assert_client_expiry(def);
    }
}

fn assert_client_expiry(def: BuffDefinition) {
    let end = |timed_out| packets::end_buff_for_def(1500, 42, def, 2., timed_out);
    assert!(end(true).is_none(), "{def:?}");
    assert!(
        end(false).is_some_and(|m| m.is(Opcode::CancelBuff)),
        "{def:?}"
    );
}

#[test]
fn taka_ki_cancels_on_both_timeout_and_early_removal() {
    let def = sim_buff_to_wire(SimBuffKind::SayocHouseKamuhaStack).unwrap();
    assert_eq!(def, BuffDefinition::TakaHeroicPerkKi);
    for timed_out in [true, false] {
        let cancel = packets::end_buff_for_def(1500, 42, def, 5., timed_out).unwrap();
        assert!(cancel.is(Opcode::CancelBuff));
        let mutation = cancel.buff_mutation().unwrap();
        assert_eq!((mutation.target, mutation.instance), (1500, 42));
    }
}

#[tokio::test]
async fn aral_drifting_field_relocates_at_the_ground_height() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Samuel, |room, rx| {
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world.entities.set_energy(0, 500.);
        let aim = CastTarget::Point(Position { x: 2., y: 4. });
        mage_cast(room, AbilitySlot::B, aim);
        let mut field = None;
        let mut moved = Vec::new();
        for _ in 0..60 {
            room.tick();
            field = field.or_else(|| {
                let active = room.ability_wire.active_children.first()?;
                Some(active.actor_id)
            });
            moved.extend(
                drain_deliveries(rx)
                    .into_iter()
                    .filter(|m| m.is(Opcode::TeleportTo))
                    .map(|m| {
                        halcyon_protocol::TeleportToBody::read_exact_or_padded(&m.body).unwrap()
                    })
                    .filter(|body| Some(body.actor) == field),
            );
        }
        assert!(moved.len() > 1);
        for body in moved {
            let [x, height, y] = body.position;
            let ground = messages::movement_point(&room.world, Position { x, y });
            assert_ne!(height, 0.);
            assert_eq!(body.position, ground);
        }
    });
}

#[tokio::test]
async fn aral_drifting_field_reconnect_keeps_the_last_live_transform_on_a_slope() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Samuel, |room, rx| {
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world.entities.set_energy(0, 500.);
        let origin = Position { x: 56., y: -1. };
        room.world.entities.set_position(0, origin);
        let aim = CastTarget::Point(Position { x: 56., y: -3. });
        mage_cast(room, AbilitySlot::B, aim);

        let mut last = None;
        for _ in 0..60 {
            room.tick();
            let messages = drain_deliveries(rx);
            let Some(field) = room
                .ability_wire
                .active_children
                .iter()
                .find(|c| c.template == CombatChildTemplate::SamuelDarkField)
            else {
                continue;
            };
            if let Some(live) = messages
                .iter()
                .filter(|m| m.is(Opcode::TeleportTo))
                .map(|m| halcyon_protocol::TeleportToBody::read_exact_or_padded(&m.body).unwrap())
                .find(|body| body.actor == field.actor_id)
            {
                last = Some(live.position);
                continue;
            }
            // Rejoin between relocations, while the simulation continues to drift.
            let Some(position) = last else { continue };
            let [x, height, y] = position;
            assert_eq!(height, room.world.ground_height(Position { x, y }).unwrap());
            assert_ne!(height, room.world.ground_height(origin).unwrap());
            let mut snapshot = Vec::new();
            room.ability_wire.resume_children(
                &room.world,
                &room.scene_views[0],
                Some(field.team),
                &mut snapshot,
            );
            let resumed = snapshot
                .iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                .find(|body| body.actor == field.actor_id)
                .expect("drifting field in reconnect snapshot");
            assert_eq!(resumed.position, position);
            return;
        }
        panic!("expected a drifting field on an ARAL slope");
    });
}

#[test]
fn combat_status_flyouts_carry_the_recorded_parameter() {
    use crate::modes::aral::fixtures;
    let mut checked = 0;
    for row in fixtures::flyouts() {
        let Some(text) = row.text else { continue };
        let body = fixtures::bytes(text);
        let recorded = Message::known(Opcode::ShowFlyoutText, body.clone())
            .flyout()
            .unwrap();
        let mut sent = packets::flyout(row.actor, recorded.text().unwrap()).unwrap();
        sent.pad_transport_body();
        assert_eq!(sent.body, body, "{}", row.line);
        checked += 1;
    }
    assert!(checked > 0);
    for text in [FlyoutText::Invulnerable, FlyoutText::Cleansed] {
        let sent = packets::flyout(1500, text).unwrap().flyout().unwrap();
        assert_eq!((sent.actor, sent.text()), (1500, Some(text)));
        assert_eq!(sent.parameter, Flyout::NO_PARAMETER);
    }
}

mod alpha_detonation;
mod arc_recursion;
mod attack_recovery;
mod cancel_buttons;
mod cast_assist;
mod conditional_casts;
mod dash_recasts;
mod idris_attacks;
mod idris_cooldown;
mod idris_lockout;
mod leo;
mod lyra;
mod recast_admission;
mod shin_recasts;
mod tony_jawbreaker;
mod varya_cooldown;
mod ylva_attacks;

fn assert_effect_clock(
    room: &mut Room,
    slot: AbilitySlot,
    target: CastTarget,
    key: u32,
    live_seconds: f32,
) {
    let world = &mut room.world;
    let actor = world.entities[0].id;
    let start = world.tick;
    let ready = start + seconds_to_ticks(live_seconds);
    assert_eq!(world.actor_cooldowns(actor).unwrap()[slot as usize], ready);
    for _ in 0..TICK_HZ {
        world.step();
    }
    let mut resumed = Vec::new();
    resume_owner(world, 0, start, &mut resumed);
    let remaining: Vec<_> = resumed
        .iter()
        .filter(|m| m.is(Opcode::ModifyCooldown))
        .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|row| row.owner == u32::from(wire_id(actor)) && row.key == key)
        .map(|row| row.value)
        .collect();
    assert_eq!(remaining, [live_seconds - 1.]);
    let cast = halcyon_sim::Command::Cast { slot, target };
    // Let stamina recover naturally while the button is on cooldown.
    for _ in world.tick..ready - 1 {
        world.step();
    }
    assert_eq!(world.command(actor, cast), Err("cooldown"));
    world.step();
    world.command(actor, cast).unwrap();
}

#[tokio::test]
async fn sprint10_idris_path_of_the_seeker_unlocks_blink_ranged_and_reconnect_snapshot() {
    use EntityTemplate as Hero;

    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(halcyon_types::Reservation {
            talent_levels: Vec::new(),
            match_id: id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            difficulty: None,
            mode: KnownQueue::BlitzBotsSolo.as_str().into(),
        })
        .unwrap();
    let room_arc = rooms.room(id).unwrap();
    let mut room = room_arc.lock().unwrap();
    room.phase(RoomPhase::Running);
    room.world
        .use_blitz_variant(halcyon_sim::map_blitz::BlitzVariant::Standard)
        .unwrap();
    room.world.tick = 20 * TICK_HZ;
    room.world.enable_builtin_hero_kits();
    room.world.entities[0].type_id = Hero::Idris.as_raw();
    room.world.entities[1].type_id = Hero::Baron.as_raw();
    room.world.entities[3].type_id = Hero::Joule.as_raw();
    let idris = room.world.entities[0].id;
    let idris_wire = u32::from(wire_id(idris));
    let mut decls = Vec::with_capacity(2);
    let e0 = room.world.entities.view(0);
    let mut body = messages::hero_spawn_body(Some(&room.world), e0, &room.picks, None);
    body.slot = 16;
    decls.push(body.encode());
    messages::append_hero_snapshot(&mut decls, &room.world, e0);
    room.scene_views[0].declarations(&decls);
    room.visible[0].insert(idris);
    let mut state = AbilityWireState::default();

    // Before equipping PathOfTheSeeker (no WP/CP): neither path unlocked.
    assert_eq!(room.world.idris_unlocked_paths(idris), (false, false));

    // Equip `Talent_Idris_PathOfTheSeeker` (`def=839`) -> both WP Blink and CP Ranged unlock!
    room.world
        .set_named_talent(
            idris,
            Some((
                "Talent_Idris_PathOfTheSeeker",
                std::num::NonZeroU8::new(10).unwrap(),
            )),
            halcyon_data::GameData::builtin(),
        )
        .expect("equip PathOfTheSeeker");
    assert_eq!(room.world.idris_unlocked_paths(idris), (true, true));

    let frames = collect_tick_frames(&room.world, &mut state, &room.seats, &room.scene_views, &[]);
    let msgs: Vec<&Message> = frames
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, batch)| batch.iter())
        .collect();
    assert!(
        msgs.iter().any(|m| {
            matches!(
                m.fields(),
                Ok(Fields::BuffApplication(app))
                    if app.prefix.target == idris_wire
                        && app.prefix.definition == BuffDefinition::IdrisPerkHybridPath.as_raw()
            )
        }),
        "PathOfTheSeeker must apply IdrisPerkHybridPath (824)"
    );
    let overrides: Vec<(u32, u32)> = msgs
        .iter()
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| OverrideAbilityBody::read_with_padding(&m.body).ok())
        .filter(|(b, _)| b.actor == idris_wire)
        .map(|(b, _)| (b.key, b.replacement))
        .collect();
    assert_eq!(overrides, [(0, 2)]);
    assert_eq!(state.active_aa_override_selector(idris), None);

    // Default cast message for Idris A with WP path unlocked must use `sel=2` (`Ability__Idris__A_Blink`).
    let cast_a = crate::abilities::catalog::default_cast_message(
        &room.world,
        idris,
        Hero::Idris.as_raw(),
        AbilitySlot::A,
        CastTarget::Point(Position { x: 14.0, y: 0.0 }),
    )
    .expect("Idris A cast message");
    let point_body = PlayPointAbilityBody::read_body(&cast_a.body).expect("PlayPointAbility");
    assert_eq!(point_body.selector, 2);

    // The empowered ranged attack is a direct play, not a button override.
    let emp_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance: 901,
                kind: SimBuffKind::EmpowerAttacks,
                target: idris,
                source: idris,
                remaining_seconds: 4.0,
                stacks: 1,
            },
        })],
    );
    assert!(
        emp_frames
            .cast_and_launch
            .iter()
            .flat_map(|(_, b)| b.iter())
            .any(|m| {
                matches!(
                    m.fields(),
                    Ok(Fields::BuffApplication(app))
                        if app.prefix.definition
                            == BuffDefinition::IdrisRangedEmpoweredAttackAvailable.as_raw()
                )
            })
    );
    assert_eq!(state.active_aa_override_selector(idris), None);

    let consume_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::BuffRemoved {
            target: idris,
            instance: 901,
            timed_out: false,
        })],
    );
    let restored: Vec<(u32, u32)> = consume_frames
        .impact_and_cleanup
        .iter()
        .flat_map(|(_, b)| b.iter())
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| OverrideAbilityBody::read_with_padding(&m.body).ok())
        .filter(|(b, _)| b.actor == idris_wire)
        .map(|(b, _)| (b.key, b.replacement))
        .collect();
    assert!(restored.is_empty());
    assert_eq!(state.active_aa_override_selector(idris), None);

    // Reconnect restores 824 and the A blink button.
    let snap = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert!(snap.iter().any(|m| {
        matches!(
            m.fields(),
            Ok(Fields::BuffApplication(app))
                if app.prefix.definition == BuffDefinition::IdrisPerkHybridPath.as_raw()
        )
    }));
    let snap_ovs: Vec<(u32, u32)> = snap
        .iter()
        .filter(|m| m.is(Opcode::OverrideAbility))
        .filter_map(|m| OverrideAbilityBody::read_with_padding(&m.body).ok())
        .filter(|(b, _)| b.actor == idris_wire)
        .map(|(b, _)| (b.key, b.replacement))
        .collect();
    assert_eq!(snap_ovs, [(0, 2)]);
}

#[tokio::test]
async fn vox_dash_plays_precede_their_own_dash_without_moving_other_actors() {
    use halcyon_protocol::{ForcedMove, ForcedMoveMode};

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Vox.as_raw(), 244, 243);
    let room = shared.lock().unwrap();
    let motion = |actor, mode| {
        ForcedMove {
            actor,
            speed: 9.5,
            destination: [12.0, 0.0, 0.0],
            mode,
        }
        .encode()
    };
    let dash = motion(1500, ForcedMoveMode::Dash);
    let ally = motion(1501, ForcedMoveMode::Dash);
    let ally_play = Message::ability_point_used(1501, [1.0, 0.0, 2.0], 4);
    // ARAL 08, first 0416/0 and /4. Retain the original nonzero elevation.
    let point = [0x3ff509a2, 0x3b127edb, 0x40afd838].map(f32::from_bits);
    let primary = Message::ability_point_used(1500, point, 0);
    for selector in [3, 4] {
        let play = Message::ability_point_used(1500, point, selector);
        let mut batch = vec![
            dash.clone(),
            ally.clone(),
            primary.clone(),
            ally_play.clone(),
            play.clone(),
        ];
        order_dash_plays(&room.world, &mut batch);
        assert_eq!(
            batch,
            [
                primary.clone(),
                ally.clone(),
                play.clone(),
                ally_play.clone(),
                dash.clone()
            ]
        );
        let mut late = vec![dash.clone(), ally_play.clone(), play.clone()];
        order_dash_plays(&room.world, &mut late);
        assert_eq!(late, [play.clone(), ally_play.clone(), dash.clone()]);
        let unchanged = vec![
            motion(1500, ForcedMoveMode::Knockback),
            play,
            ally.clone(),
            ally_play.clone(),
        ];
        let mut batch = unchanged.clone();
        order_dash_plays(&room.world, &mut batch);
        assert_eq!(batch, unchanged);
    }
}

#[tokio::test]
async fn vox_sonic_zoom_plays_one_dash_and_only_targets_a_real_volley() {
    for resonant in [false, true] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(
            EntityTemplate::Vox.as_raw(),
            EntityTemplate::Catherine.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let mut state = AbilityWireState::default();
        if resonant {
            mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
            for _ in 0..6 {
                mage_tick(&mut room, &mut state);
            }
        }
        mage_cast(
            &mut room,
            AbilitySlot::A,
            CastTarget::Point(Position { x: 12.0, y: 0.0 }),
        );
        let mut points = Vec::new();
        let mut volleys = Vec::new();
        let mut shots = 0;
        for tick in 0..20 {
            let (_, frames) = mage_tick(&mut room, &mut state);
            for m in frames.cast_and_launch.iter().flat_map(|(_, batch)| batch) {
                if m.is(Opcode::PlayPointAbility) {
                    points.push((tick, PlayPointAbilityBody::read_body(&m.body).unwrap()));
                } else if m.is(Opcode::PlayTargetAbility) && catalog::reply_selector(m) == Some(5) {
                    volleys.push((tick, PlayTargetAbilityBody::read_body(&m.body).unwrap()));
                }
            }
            for m in frames.project_observer_launches(&room.scene_views[0]) {
                if matches!(m.fields(), Ok(Fields::Projectile(ProjectileAction::FireTracked(shot))) if shot.operand == 119)
                {
                    assert_eq!(volleys.len(), 1);
                    assert_eq!(volleys[0].0, tick);
                    shots += 1;
                }
            }
        }
        // ARAL 08: 0416/0 repeats all coordinates as /4 before a volley, /3 otherwise.
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].1.selector, 0);
        assert_eq!(points[0].1.coordinates, points[1].1.coordinates);
        assert_eq!(points[1].1.selector, if resonant { 4 } else { 3 });
        assert_eq!(shots, if resonant { 2 } else { 0 });
        assert_eq!(volleys.len(), usize::from(resonant));
        if let Some((tick, volley)) = volleys.first() {
            assert!(*tick > points[1].0);
            assert_eq!(volley.actor, 1500);
            assert_eq!(volley.target, 1505);
        }
    }
}

#[tokio::test]
async fn vox_authoritative_projectiles_project_all_three_slots_per_view() {
    use halcyon_sim::ProjectileDefinition as Def;

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Vox.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let vox = room.world.entities[0].id;
    let origin = room.world.entities[1].id;
    let target = room.world.entities[5].id;
    assert!(room.scene_views[1].release_effect(origin));
    let tracked = |id, slot, origin_actor, definition| {
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(id),
            source: vox,
            slot,
            origin_actor,
            def_override: Some(definition),
            kind: ProjectileLaunchKind::Tracked { target },
        })
    };
    let directed = |id, definition| {
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(id),
            source: vox,
            slot: Some(AbilitySlot::C),
            origin_actor: None,
            def_override: Some(definition),
            kind: ProjectileLaunchKind::Directed {
                origin: Position { x: 10.0, y: 0.0 },
                direction: [1.0, 0.0],
                speed: 30.0,
                range: 12.0,
            },
        })
    };
    let events = [
        tracked(1, Some(AbilitySlot::A), None, Def::VoxSonicZoom),
        tracked(2, Some(AbilitySlot::A), None, Def::VoxSonicZoom),
        tracked(3, None, Some(origin), Def::VoxResonance),
        tracked(4, None, Some(origin), Def::VoxResonanceSilent),
        directed(5, Def::VoxInitialWave),
        directed(6, Def::VoxShockwave),
    ];
    let frames = collect_tick_frames(
        &room.world,
        &mut AbilityWireState::default(),
        &room.seats,
        &room.scene_views,
        &events,
    );
    let full = frames.project_observer_launches(&room.scene_views[0]);
    let projected_tracked: Vec<_> = full
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FireTracked(shot))) => {
                Some((shot.operand, shot.profile_word, shot.slots, shot.values))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        projected_tracked,
        [
            (119, 0x17f2_cf05, [14, 14, 19], [0.0]),
            (119, 0x17f2_cf05, [14, 14, 19], [0.0]),
            (117, 0x3e32_70a0, [14, 15, 19], [0.0]),
            (118, 0x3e32_70a0, [14, 15, 19], [0.0]),
        ]
    );
    let waves: Vec<_> = full
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FireDirected(shot))) => Some(shot.operand),
            _ => None,
        })
        .collect();
    assert_eq!(waves, [120, 121]);

    let missing_origin = frames.project_observer_launches(&room.scene_views[1]);
    assert_eq!(
        missing_origin
            .iter()
            .filter(|m| m.is(Opcode::FireProjectile))
            .count(),
        2
    );
    assert!(room.scene_views[1].release_effect(target));
    let missing_target = frames.project_observer_launches(&room.scene_views[1]);
    assert!(!missing_target.iter().any(|m| m.is(Opcode::FireProjectile)));
    assert!(room.scene_views[1].release_effect(vox));
    assert!(
        frames
            .project_observer_launches(&room.scene_views[1])
            .is_empty()
    );

    let dash_release = [Event::Combat(CombatEvent::CastReleased {
        source: vox,
        slot: AbilitySlot::A,
        target: CastTarget::Point(Position { x: 11.0, y: 0.0 }),
        energy_spent: None,
    })];
    let dash = collect_tick_frames(
        &room.world,
        &mut AbilityWireState::default(),
        &room.seats,
        &room.scene_views,
        &dash_release,
    );
    assert!(
        dash.project_observer_launches(&room.scene_views[0])
            .is_empty()
    );
}

#[tokio::test]
async fn marksman_buff_packets_apply_stack_and_cancel_in_authoritative_order() {
    for (hero, kind, definition, stacks, on_self) in [
        (
            EntityTemplate::Vox,
            SimBuffKind::VoxResonance,
            545,
            1,
            false,
        ),
        (
            EntityTemplate::Reza,
            SimBuffKind::RezaVolatileSpark,
            889,
            1,
            false,
        ),
        (
            EntityTemplate::Blackfeather,
            SimBuffKind::BlackfeatherHeartthrob,
            641,
            5,
            false,
        ),
        (EntityTemplate::Saw, SimBuffKind::SawSpinUp, 445, 12, true),
        (
            EntityTemplate::Anka,
            SimBuffKind::AnkaDaggerMark,
            1096,
            1,
            false,
        ),
        (
            EntityTemplate::Miho,
            SimBuffKind::MihoExpose,
            1240,
            3,
            false,
        ),
        (
            EntityTemplate::Miho,
            SimBuffKind::MihoMaxStacks,
            1241,
            1,
            false,
        ),
    ] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(
            hero.as_raw(),
            EntityTemplate::Catherine.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = if on_self {
            source
        } else {
            room.world.entities[5].id
        };
        for timed_out in [true, false] {
            let instance = 20001;
            let mut events = vec![Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance,
                    target,
                    source,
                    kind,
                    remaining_seconds: 4.0,
                    stacks: 1,
                },
            })];
            if stacks > 1 {
                events.push(
                    CombatEvent::BuffUpdated {
                        target,
                        instance,
                        remaining_seconds: None,
                        stacks: Some(stacks),
                    }
                    .into(),
                );
            }
            events.push(
                CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out,
                }
                .into(),
            );
            let mut state = AbilityWireState::default();
            let frames = collect_tick_frames(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &events,
            );
            let ordered: Vec<_> = frames
                .cast_and_launch
                .iter()
                .chain(&frames.impact_and_cleanup)
                .flat_map(|(_, batch)| batch.iter())
                .filter(|m| {
                    m.is(Opcode::ApplyBuffCompact)
                        || m.is(Opcode::ModifyBuffStack)
                        || m.is(Opcode::CancelBuff)
                })
                .collect();
            let expected = 1 + usize::from(stacks > 1) + usize::from(!timed_out);
            assert_eq!(ordered.len(), expected, "{hero:?} timed_out={timed_out}");
            assert!(matches!(ordered[0].fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == definition && b.prefix.instance == instance
                   && b.prefix.source == u32::from(wire_id(source)) && b.prefix.target == u32::from(wire_id(target))));
            if stacks > 1 {
                assert!(
                    ordered[1]
                        .buff_stack()
                        .is_some_and(|b| b.instance == instance && b.count == stacks)
                );
            }
            assert_eq!(
                ordered
                    .last()
                    .unwrap()
                    .buff_mutation()
                    .is_some_and(|b| b.instance == instance
                        && b.change == halcyon_protocol::BuffChange::Cancel),
                !timed_out
            );
            assert!(!state.sim_buffs.contains_key(&(target, instance)));
        }
    }
}

#[tokio::test]
async fn stacking_kit_marks_emit_0443_without_per_hit_0441_flood() {
    for (hero, kind) in [
        (
            EntityTemplate::Blackfeather,
            SimBuffKind::BlackfeatherHeartthrob,
        ),
        (
            EntityTemplate::Hero009,
            SimBuffKind::KrulSpectralSmiteDebuff,
        ),
        (EntityTemplate::Fortress, SimBuffKind::FortressBleeding),
    ] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(
            hero.as_raw(),
            EntityTemplate::Catherine.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        let mut state = AbilityWireState::default();
        let instance = 20_501;

        let _ = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance,
                    target,
                    source,
                    kind,
                    remaining_seconds: 5.0,
                    stacks: 1,
                },
            })],
        );

        // Rapid per-AA stack refreshes every 0.5s (10 ticks) must emit `0x0443` stack updates
        // and ZERO `0x0441 ModifyBuffDuration` while plenty of client duration remains.
        for next_stack in 2u32..=5 {
            room.world.tick += 10;
            let frames = collect_tick_frames(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &[Event::Combat(CombatEvent::BuffUpdated {
                    target,
                    instance,
                    remaining_seconds: Some(5.0),
                    stacks: Some(next_stack),
                })],
            );
            let msgs: Vec<&Message> = frames
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch.iter())
                .collect();
            assert!(
                msgs.iter().any(|m| m.is(Opcode::ModifyBuffStack)),
                "{hero:?} stack {next_stack} must emit 0x0443 ModifyBuffStack"
            );
            assert!(
                !msgs.iter().any(|m| m.is(Opcode::ModifyBuffDuration)),
                "{hero:?} early top-up must NOT flood 0x0441 ModifyBuffDuration"
            );
        }

        // Once expected client remaining drops to <= 0.6s (after >= 2s elapsed), 1x `0x0441` fires.
        room.world.tick += 50; // total 90 ticks = 4.5s elapsed -> 0.5s remaining <= 0.6s
        let target_wire = u32::from(wire_id(target));
        let snapshot = state.reconnect_frames(&room.world, &room.scene_views[5], 1);
        assert!(snapshot.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b))
                if b.prefix.target == target_wire
                    && b.prefix.instance == instance
                    && b.prefix.duration() == 2.5
        )));
        assert!(snapshot.iter().any(|m| m.buff_stack().is_some_and(|b| {
            b.target == target_wire && b.instance == instance && b.count == 5
        })));
        let near_exp = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[Event::Combat(CombatEvent::BuffUpdated {
                target,
                instance,
                remaining_seconds: Some(5.0),
                stacks: Some(5),
            })],
        );
        assert!(
            near_exp
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch.iter())
                .any(|m| m.is(Opcode::ModifyBuffDuration)),
            "{hero:?} near-expiry refresh must emit 1x 0x0441 to keep timer alive"
        );
    }
}

#[tokio::test]
async fn finite_grants_expire_locally_but_cancel_on_early_removal_in_every_mode() {
    // Rise c65272bb and ARAL 01/04/06. Seed tracked grants directly because
    // ARAL presents some of them at contact instead of BuffApplied.
    let check = |room: &mut Room, mode, scope| {
        let target = room.world.entities[0].id;
        let actor = u32::from(wire_id(target));
        for timed_out in [true, false] {
            let mut state = AbilityWireState::for_queue(Some(mode));
            let mut events = Vec::new();
            let mut expected = Vec::new();
            for (kind, id) in [
                (SimBuffKind::ArdanVanguard, 518),
                (SimBuffKind::SkyeTargetLock, 602),
                (SimBuffKind::AlphaCoreOverload, 689),
                (SimBuffKind::AlphaCoreOverloadCost, 690),
                (SimBuffKind::YlvaChargeControl, 1047),
                (SimBuffKind::YlvaCharging, 1048),
                (SimBuffKind::InaraBanishMark, 1162),
                (SimBuffKind::CaineOutOfAmmo, 1208),
                (SimBuffKind::RonaAttackFasterAfterSecondB, 572),
                (SimBuffKind::SkaarfBurn, 493),
                (SimBuffKind::BaptisteOrdainedTether, 939),
            ] {
                let def = sim_buff_to_wire(kind).unwrap();
                assert_eq!(def.as_raw(), id);
                let instance = u32::from(id);
                let end =
                    |seconds| packets::end_buff_for_def(actor, instance, def, seconds, timed_out);
                assert_eq!(end(2.).is_none(), timed_out, "{def:?}");
                assert!(end(-1.).is_some_and(|m| m.is(Opcode::CancelBuff)));
                state.apply_self_buff(
                    &room.world,
                    ActiveSimBuff {
                        instance,
                        source: target,
                        target,
                        kind,
                        remaining_seconds: 2.,
                        stacks: 1,
                    },
                    instance,
                    None,
                    &mut Vec::new(),
                );
                events.push(Event::Combat(CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out,
                }));
                if !timed_out {
                    expected.push(instance);
                }
            }
            assert_eq!(state.sim_buffs.len(), events.len());
            room.world.tick += if timed_out { 2 * TICK_HZ } else { 1 };
            let frames = collect_tick_frames_with_scope(
                &room.world,
                &mut state,
                &room.seats,
                &room.scene_views,
                &events,
                scope,
                &[],
            );
            let cancels: Vec<_> = frames
                .cast_and_launch
                .iter()
                .chain(&frames.impact_and_cleanup)
                .flat_map(|(_, batch)| batch)
                .filter(|m| m.is(Opcode::CancelBuff))
                .map(|m| m.buff_mutation().unwrap().instance)
                .collect();
            assert_eq!(cancels, expected, "{mode:?} timed_out={timed_out}");
            assert!(state.sim_buffs.is_empty());
        }
    };
    crate::abilities::aral_input_tests::aral(EntityTemplate::Ardan, |room, _| {
        check(room, KnownQueue::CasualAral, ProjectileScope::Aral);
    });
    for mode in [KnownQueue::CasualFive, KnownQueue::BlitzBotsSolo] {
        let (shared, _, _, _) = setup_room_with_two_peers(
            mode,
            EntityTemplate::Ardan.as_raw(),
            EntityTemplate::Rona.as_raw(),
            EntityTemplate::Alpha.as_raw(),
        );
        check(&mut shared.lock().unwrap(), mode, ProjectileScope::FullMap);
    }
}

#[tokio::test]
async fn tony_barrier_control_retrigger_replaces_the_live_handle_and_resumes_it() {
    // Very Easy compact grants, including the 581.75 s and 1056.05 s windows.
    for (level, ticks, duration_bits) in [(4, 178, 0x4874), (7, 156, 0x47d1), (11, 127, 0x465d)] {
        check_tony_retrigger(level, ticks, duration_bits);
    }
}

fn check_tony_retrigger(level: u8, ticks: u64, duration_bits: u16) {
    const CONTROL_SLOT: u32 = 0x40_0101;
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Tony.as_raw(),
        EntityTemplate::Gwen.as_raw(),
        EntityTemplate::Idris.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    room.world.entities.set_level(0, level);
    let target = room.world.entities[0].id;
    let actor = u32::from(wire_id(target));
    let definition = BuffDefinition::TonyPerkBarrierControl;
    let buff = ActiveSimBuff {
        instance: CONTROL_SLOT,
        kind: SimBuffKind::TonyPerkBarrierControl,
        source: target,
        target,
        remaining_seconds: ticks as f32 / TICK_HZ as f32,
        stacks: 1,
    };
    let apply = || {
        CombatEvent::BuffApplied {
            projectile: None,
            buff,
        }
        .into()
    };
    let timeout = CombatEvent::BuffRemoved {
        target,
        instance: buff.instance,
        timed_out: true,
    };
    let mut state = AbilityWireState::default();
    let mut grant = |room: &Room, events: &[Event]| {
        let world = &room.world;
        let table = &room.wire_buff_instances;
        let frames = collect_tick_frames(world, &mut state, &room.seats, &room.scene_views, events);
        let mut messages: Vec<_> = frames
            .cast_and_launch
            .into_iter()
            .chain(frames.impact_and_cleanup)
            .flat_map(|(_, batch)| batch)
            .collect();
        assert!(!messages.iter().any(|m| m.is(Opcode::CancelBuff)));
        let internal = messages
            .iter()
            .find_map(|m| {
                let Fields::BuffApplication(app) = m.fields().ok()? else {
                    return None;
                };
                let prefix = app.prefix;
                if prefix.target != actor || prefix.definition != definition.as_raw() {
                    return None;
                }
                assert!(m.is(Opcode::ApplyBuffCompact));
                assert_eq!(prefix.duration_bits, duration_bits);
                assert!(prefix.duration() > buff.remaining_seconds);
                Some(prefix.instance)
            })
            .unwrap();
        let reconnect = state.reconnect_frames(world, &room.scene_views[0], world.entities[0].team);
        assert_eq!(
            received_grant(&reconnect, actor, definition.as_raw()),
            Some(internal)
        );
        let mut resumed = buff;
        state.resume_instance(world.tick, &mut resumed, definition);
        assert_eq!(resumed.instance, internal);
        table.set_tick(world.tick);
        table.reserve(&messages).rewrite(&mut messages).unwrap();
        let wire = received_grant(&messages, actor, definition.as_raw()).unwrap();
        let mut snapshot = Vec::new();
        crate::replication::mirror::encode_active_sim_buff(&resumed, &mut snapshot);
        table
            .reserve_checkpoint(&snapshot, table.boundary())
            .rewrite(&mut snapshot)
            .unwrap();
        assert_eq!(
            received_grant(&snapshot, actor, definition.as_raw()),
            Some(wire)
        );
        (internal, wire)
    };
    let first = grant(&room, &[apply()]);
    room.world.tick += ticks;
    let next = grant(&room, &[timeout.into(), apply()]);
    assert_ne!(first.0, next.0);
    assert_ne!(first.1, next.1);
}

#[tokio::test]
async fn batches3_4_buffs_projectiles_and_profile_fixes_match_cff0_spec() {
    use halcyon_data::CombatChildTemplate;
    use halcyon_sim::ProjectileDefinition as Def;

    // 1. Verify the 3 fixed ability_profiles.rs projectile slot mappings + verified child skins.
    let baptiste_p = hero_wire_profile(EntityTemplate::Baptiste.as_raw()).unwrap();
    assert_eq!(baptiste_p.projectile_def_indices, [Some(6), None, Some(8)]);
    let cath_p = hero_wire_profile(EntityTemplate::Catherine.as_raw()).unwrap();
    assert_eq!(cath_p.projectile_def_indices, [None, None, None]);
    let shin_p = hero_wire_profile(EntityTemplate::Shin.as_raw()).unwrap();
    assert_eq!(shin_p.projectile_def_indices, [None, Some(230), None]);
    for child in [
        CombatChildTemplate::BaptisteSoulWellCorruptedGround,
        CombatChildTemplate::GraceAGuard,
    ] {
        assert_ne!(child.default_skin_hash(), EntitySpawnBody::EMPTY_SKIN);
    }

    // 2. Verify Batch 3 & 4 definition IDs and client-side expiry.
    for (kind, expected_id) in [
        (SimBuffKind::KrulShadowsEmpowerMe, 470u16),
        (SimBuffKind::OzoAcrobounceSpeed, 732),
        (SimBuffKind::OzoBangarangRoll, 734),
        (SimBuffKind::KenseiEmpowered, 1003),
        (SimBuffKind::GrumpjawEating, 847),
        (SimBuffKind::GrumpjawEaten, 848),
        (SimBuffKind::LeoPerkSpeed, 1191),
        (SimBuffKind::LeoEmpowered, 1198),
        (SimBuffKind::CatherineStormguard, 373),
        (SimBuffKind::AdagioArcaneFire, 387),
        (SimBuffKind::AdagioAgentOfWrath, 390),
        (SimBuffKind::GraceHolyShield, 923),
        (SimBuffKind::GraceChannelingUlt, 931),
        (SimBuffKind::ChurnwalkerChain, 775),
        (SimBuffKind::YatesLandingBarrier, 1151),
        (SimBuffKind::SanfengCounterSuccess, 1183),
    ] {
        let def = sim_buff_to_wire(kind).expect("mapped Batch 3/4 buff");
        assert_eq!(def.as_raw(), expected_id, "SimBuffKind::{kind:?}");
        assert_client_expiry(def);
    }

    // The sixteen pairs in c65272bb expire on the client. Only an early
    // reset (Trash Talk) needs an explicit cancellation.
    for (kind, expected_id, duration) in [
        (SimBuffKind::TonyPerkBarrier, 858, 2.),
        (SimBuffKind::TonyPerkBarrierControl, 857, 10.),
    ] {
        let def = sim_buff_to_wire(kind).unwrap();
        assert_eq!(def.as_raw(), expected_id);
        assert!(packets::end_buff_for_def(1517, 9528, def, duration, true).is_none());
        assert!(
            packets::end_buff_for_def(1517, 9528, def, duration, false)
                .is_some_and(|m| m.is(Opcode::CancelBuff))
        );
    }

    // 3. Verify Krul C boomerang (`53`, `ThrowSword`, `speed=0.0`, `detonate flag=0`),
    //    Baptiste Soul Fragment (`5`, 3-slot `[caster, victim, caster]`),
    //    Yates A Return (`186`, 3-slot `[caster, victim, caster]`),
    //    Catherine B Reflect (`15`, `[cath, cath, enemy]`),
    //    and Baptiste C Fearsome Shade (two directed effects, both operand 8).
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Hero009.as_raw(),
        EntityTemplate::Baptiste.as_raw(),
        EntityTemplate::Catherine.as_raw(),
    );
    let room = shared.lock().unwrap();
    let krul = room.world.entities[0].id;
    let baptiste = room.world.entities[1].id;
    let enemy = room.world.entities[5].id;
    let krul_pos = room.world.entities.position(0);
    let mut state = AbilityWireState::default();

    let spawn_events = vec![
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(7001),
            source: krul,
            slot: Some(AbilitySlot::C),
            kind: ProjectileLaunchKind::Directed {
                origin: krul_pos,
                direction: [1.0, 0.0],
                speed: 22.0,
                range: 14.0,
            },
            origin_actor: None,
            def_override: Some(Def::KrulHellrazor),
        }),
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(7002),
            source: baptiste,
            slot: None,
            kind: ProjectileLaunchKind::Tracked { target: baptiste },
            origin_actor: Some(enemy),
            def_override: Some(Def::BaptisteSoulFragment),
        }),
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(7003),
            source: enemy,
            slot: Some(AbilitySlot::B),
            kind: ProjectileLaunchKind::Tracked { target: krul },
            origin_actor: None,
            def_override: Some(Def::CatherineReflectShot),
        }),
        Event::Combat(CombatEvent::ProjectileSpawned {
            projectile: ProjectileId::Hero(7004),
            source: baptiste,
            slot: Some(AbilitySlot::C),
            kind: ProjectileLaunchKind::Directed {
                origin: krul_pos,
                direction: [0.0, 1.0],
                speed: 9.0,
                range: 22.0,
            },
            origin_actor: None,
            def_override: Some(Def::BaptisteFearsomeShade),
        }),
    ];
    let frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &spawn_events,
    );
    let view0_msgs: Vec<&Message> = frames
        .cast_and_launch
        .iter()
        .filter(|(d, _)| matches!(d, TargetedDelivery::PrivateSeat(0)))
        .flat_map(|(_, msgs)| msgs.iter())
        .collect();
    let krul_fire = view0_msgs
        .iter()
        .find_map(|m| match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FireDirected(f))) if f.operand == 53 => Some(f),
            _ => None,
        })
        .expect("Krul C 0x040F opd=53");
    assert_eq!(krul_fire.profile_word, fnv1a_32_const("ThrowSword"));
    assert_eq!(
        krul_fire.values[7], 0.0,
        "Krul C boomerang uses factory default speed 0.0"
    );

    let soul_fire = view0_msgs
        .iter()
        .find_map(|m| match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) if f.operand == 5 => Some(f),
            _ => None,
        })
        .expect("Baptiste passive Soul Fragment 0x040D opd=5");
    assert_eq!(
        soul_fire.slots,
        [
            room.scene_views[0].slot(baptiste).unwrap(),
            room.scene_views[0].slot(enemy).unwrap(),
            room.scene_views[0].slot(baptiste).unwrap(),
        ]
    );
    assert!(
        view0_msgs.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) if f.operand == 15
        )),
        "Catherine B reflect shot must emit 0x040D opd=15"
    );
    let shade_fire: Vec<_> = view0_msgs
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::Projectile(ProjectileAction::FireDirected(f)))
                if f.operand == Def::BaptisteFearsomeShade as u16 =>
            {
                Some(f.profile_word)
            }
            _ => None,
        })
        .collect();
    assert_eq!(shade_fire, [0xc8ec_5c3d, 0xc826_bcb6]);

    // Krul C boomerang return detonate carries `flag = 0` (`returning = true`).
    let end_frames = collect_tick_frames(
        &room.world,
        &mut state,
        &room.seats,
        &room.scene_views,
        &[Event::Combat(CombatEvent::ProjectileEnded {
            projectile: ProjectileId::Hero(7001),
            source: krul,
            target: None,
            position: Some(krul_pos),
            reason: ProjectileEnd::Arrived,
        })],
    );
    assert!(
        end_frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, msgs)| msgs.iter())
            .any(|m| matches!(
                m.fields(),
                Ok(Fields::Projectile(ProjectileAction::Detonate {
                    flag: 0,
                    ..
                }))
            )),
        "Krul C boomerang detonate must carry flag=0"
    );
}

fn mage_cast(room: &mut Room, slot: AbilitySlot, target: CastTarget) {
    let caster = room.world.entities[0].id;
    room.world
        .command(caster, halcyon_sim::Command::Cast { slot, target })
        .unwrap();
}

fn mage_tick(room: &mut Room, state: &mut AbilityWireState) -> (Vec<Event>, AbilityTickFrames) {
    let events = room.world.step();
    let frames = collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, &events);
    (events, frames)
}

fn skin_checked_child(frames: &AbilityTickFrames, template: CombatChildTemplate) -> Option<u32> {
    declared_child(
        frames.cast_and_launch.iter().flat_map(|(_, batch)| batch),
        template,
    )
}

fn declared_child<'a>(
    messages: impl IntoIterator<Item = &'a Message>,
    template: CombatChildTemplate,
) -> Option<u32> {
    messages.into_iter().find_map(|msg| {
        if !msg.is(Opcode::EntitySpawn) {
            return None;
        }
        let spawn = EntitySpawnBody::read_body(&msg.body).ok()?;
        if spawn.template != u32::from(template.as_raw()) {
            return None;
        }
        assert_ne!(spawn.skin, EntitySpawnBody::EMPTY_SKIN);
        assert_eq!(spawn.skin, template.default_skin_hash());
        Some(spawn.actor)
    })
}

#[tokio::test]
async fn ylva_charge_and_cancel_use_distinct_control_windup_and_ready_states() {
    for full in [false, true] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(436, 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let mut state = AbilityWireState::default();
        mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
        let mut observed = Vec::new();
        for _ in 0..if full { 42 } else { 10 } {
            let (_, frames) = mage_tick(&mut room, &mut state);
            for (_, batch) in frames
                .cast_and_launch
                .iter()
                .chain(&frames.impact_and_cleanup)
            {
                for message in batch {
                    if let Ok(Fields::BuffApplication(buff)) = message.fields()
                        && buff.prefix.target == 1500
                        && (1047..=1049).contains(&buff.prefix.definition)
                    {
                        observed.push((buff.prefix.definition, buff.prefix.duration_bits));
                    }
                }
            }
        }
        let mut expected = vec![(1047, 0x4600), (1048, 0x3e66)];
        if full {
            expected.push((1049, 0xbc00));
        }
        assert_eq!(observed, expected);
        let cancel = RequestTargetAbilityBody {
            target: u32::MAX,
            selector: 1,
        }
        .encode_padded();
        let replies = catalog::receive(&mut room, 0, cancel.clone());
        assert_eq!(
            replies.last(),
            Some(&Message::ability_target_used(1500, u32::MAX, 1))
        );
        assert!(catalog::receive(&mut room, 0, cancel).is_empty());
        assert!(
            !room
                .world
                .active_actor_buffs(room.world.entities[0].id)
                .iter()
                .any(|b| matches!(
                    b.kind,
                    SimBuffKind::YlvaCharging
                        | SimBuffKind::YlvaChargeControl
                        | SimBuffKind::YlvaCharged
                ))
        );
    }
}

#[tokio::test]
async fn ylva_trap_transitions_once_and_reconnects_in_its_current_phase() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(436, 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut state = AbilityWireState::default();
    mage_cast(
        &mut room,
        AbilitySlot::C,
        CastTarget::Point(Position { x: 7., y: 0. }),
    );
    let mut actor = None;
    let mut observed = Vec::new();
    let status = |m: &Message| match m.fields() {
        Ok(Fields::BuffApplication(b)) if (1051..=1053).contains(&b.prefix.definition) => {
            Some((b.prefix.target, b.prefix.definition, b.prefix.duration_bits))
        }
        _ => None,
    };
    for _ in 0..60 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        actor = actor.or_else(|| skin_checked_child(&frames, CombatChildTemplate::YlvaTrap));
        for (delivery, batch) in frames
            .cast_and_launch
            .iter()
            .chain(&frames.impact_and_cleanup)
        {
            let view = &mut room.scene_views[0];
            let delivered = match *delivery {
                TargetedDelivery::PrivateSeat(0) | TargetedDelivery::AllDeclared { .. } => true,
                TargetedDelivery::DeclaredChild { slot, actor } => {
                    view.mirror.knows_child(slot, actor)
                }
                _ => false,
            };
            if delivered {
                view.mirror.observe_child_lifecycle(batch);
                observed.extend(batch.iter().filter_map(status));
            }
        }
    }
    let child = actor.unwrap();
    assert_eq!(
        observed,
        [
            (child, 1051, 0xbc00),
            (child, 1052, 0x4000),
            (child, 1053, 0xbc00)
        ]
    );
    let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert_eq!(
        snapshot.iter().filter_map(status).collect::<Vec<_>>(),
        [(child, 1051, 0xbc00), (child, 1053, 0xbc00)]
    );
}

#[tokio::test]
async fn ylva_reports_arming_before_instant_trigger_but_not_on_early_removal() {
    use halcyon_protocol::DestroyEntityBody;

    for early_removal in [false, true] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(436, 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let mut state = AbilityWireState::default();
        let enemy = room.world.entities.position(5);
        mage_cast(&mut room, AbilitySlot::C, CastTarget::Point(enemy));
        let mut actor = None;
        let mut destroyed = false;
        for _ in 0..60 {
            let (_, frames) = mage_tick(&mut room, &mut state);
            let Some(child) = actor else {
                actor = skin_checked_child(&frames, CombatChildTemplate::YlvaTrap);
                if actor.is_some() && early_removal {
                    // Make the declared mine absent from the next live effect set.
                    state
                        .active_children
                        .iter_mut()
                        .find(|c| Some(c.actor_id) == actor)
                        .unwrap()
                        .simulation_id = Some(u64::MAX);
                }
                continue;
            };
            let mut armed = false;
            for m in frames
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch)
            {
                if let Ok(Fields::BuffApplication(b)) = m.fields()
                    && b.prefix.target == child
                    && b.prefix.definition == 1053
                {
                    assert!(!armed && !early_removal);
                    armed = true;
                }
                if m.is(Opcode::DestroyEntity)
                    && DestroyEntityBody::read_padded_zero(&m.body).is_ok_and(|b| b.actor == child)
                {
                    assert_eq!(armed, !early_removal);
                    destroyed = true;
                }
            }
            if destroyed {
                assert!(!state.active_children.iter().any(|c| c.actor_id == child));
                break;
            }
            assert!(!armed, "occupied mine should trigger as soon as it arms");
        }
        assert!(destroyed);
    }
}

#[tokio::test]
async fn mage_wire_magnus_mark_and_secondary_arrival_use_verified_opcodes() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Magnus.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let magnus = room.world.entities[0].id;
    let primary = room.world.entities[5].id;
    let secondary = room.world.entities[6].id;
    let primary_pos = Position { x: 14.0, y: 0.0 };
    room.world.entities.set_position(5, primary_pos);
    room.world
        .entities
        .set_position(6, Position { x: 14.0, y: 3.0 });
    let secondary_actor = room.world.entities.view(6);
    let mut declaration =
        messages::hero_spawn_body(Some(&room.world), secondary_actor, &room.picks, None);
    declaration.slot = 20;
    room.scene_views[0].declarations(&[declaration.encode()]);
    for slot in [AbilitySlot::A, AbilitySlot::B] {
        room.world
            .command(magnus, halcyon_sim::Command::Learn(slot))
            .unwrap();
    }
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::B, CastTarget::Point(primary_pos));
    let mut mark_instance = None;
    for _ in 0..40 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        for msg in frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
        {
            if let Ok(Fields::BuffApplication(buff)) = msg.fields()
                && buff.prefix.definition == 1013
                && buff.prefix.target == u32::from(wire_id(primary))
            {
                mark_instance = Some(buff.prefix.instance);
            }
        }
    }
    let mark = mark_instance.expect("B applied 1013 to the first target");
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(primary_pos));
    let mut launched = false;
    let mut hit = false;
    for _ in 0..35 {
        let (events, frames) = mage_tick(&mut room, &mut state);
        let damaged = events.iter().any(|event| {
            matches!(event, Event::Combat(CombatEvent::Damage {
            source, target, ..
        }) if (*source, *target) == (magnus, secondary))
        });
        for msg in frames.project_observer_launches(&room.scene_views[0]) {
            if let Ok(Fields::Projectile(ProjectileAction::FireTracked(shot))) = msg.fields()
                && shot.operand == 139
            {
                assert!(msg.is(Opcode::FireProjectile));
                assert_eq!(shot.profile_word, 0x3e32_70a0);
                assert_eq!(shot.slots, [14, 19, 20]);
                assert!(!damaged, "split damage landed on the launch tick");
                assert!(
                    frames
                        .impact_and_cleanup
                        .iter()
                        .flat_map(|(_, batch)| batch)
                        .any(|msg| {
                            msg.buff_mutation().is_some_and(|mutation| {
                                mutation.target == u32::from(wire_id(primary))
                                    && mutation.instance == mark
                                    && mutation.change == halcyon_protocol::BuffChange::Cancel
                            })
                        })
                );
                launched = true;
            }
        }
        if damaged {
            assert!(launched);
            hit = true;
        }
    }
    assert!(launched && hit);
}

#[tokio::test]
async fn mage_wire_celeste_supernova_removes_the_new_actor_before_the_original_star_dies() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Celeste.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let celeste = room.world.entities[0].id;
    room.world
        .command(celeste, halcyon_sim::Command::Learn(AbilitySlot::A))
        .unwrap();
    let pos = room.world.entities.position(5);
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(pos));
    let mut star = None;
    for _ in 0..65 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        if let Some(id) = skin_checked_child(&frames, CombatChildTemplate::CelesteStar) {
            assert!(star.replace(id).is_none());
            assert!(frames.cast_and_launch.iter().flat_map(|(_, batch)| batch).any(|msg| {
                matches!(msg.fields(), Ok(Fields::BuffApplication(buff)) if buff.prefix.target == id && buff.prefix.definition == 528)
            }));
        }
    }
    let star = star.expect("formed Celeste star");
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(pos));
    let mut transient = None;
    let mut deaths = vec![];
    let mut destroyed = vec![];
    for tick in 0..55 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        if let Some(id) = skin_checked_child(&frames, CombatChildTemplate::CelesteStar) {
            assert_ne!(id, star);
            assert!(transient.replace((id, tick)).is_none());
            let grants = frames
                .cast_and_launch
                .iter()
                .flat_map(|(_, batch)| batch)
                .filter_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b) if b.prefix.target == star => {
                        Some(b.prefix.definition)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                grants,
                [
                    BuffDefinition::CelesteSupernova.as_raw(),
                    BuffDefinition::DelayedKill.as_raw()
                ]
            );
        }
        for msg in frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
        {
            if msg.is(Opcode::ActorDeath) && msg.body.starts_with(&star.to_be_bytes()) {
                deaths.push(tick);
            }
            assert!(!msg.buff_mutation().is_some_and(|b| b.target == star));
            if msg.is(Opcode::DestroyEntity) {
                let actor = halcyon_protocol::DestroyEntityBody::read_body(&msg.body)
                    .unwrap()
                    .actor;
                destroyed.push((actor, tick));
            }
        }
    }
    let (id, start) = transient.unwrap();
    assert_eq!(deaths, [start + 10]);
    assert_eq!(destroyed, [(id, start), (star, start + 10 + 36)]);
}

#[tokio::test]
async fn mage_wire_skaarf_updates_goop_child_from_491_to_492() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Skaarf.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let skaarf = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    for slot in [AbilitySlot::A, AbilitySlot::B] {
        room.world
            .command(skaarf, halcyon_sim::Command::Learn(slot))
            .unwrap();
    }
    let pos = room.world.entities.position(5);
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::B, CastTarget::Point(pos));
    let mut child = None;
    for _ in 0..15 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        if let Some(id) = skin_checked_child(&frames, CombatChildTemplate::SkaarfGoop) {
            let oil = frames
                .cast_and_launch
                .iter()
                .flat_map(|(_, batch)| batch)
                .find_map(|msg| {
                    let Fields::BuffApplication(buff) = msg.fields().ok()? else {
                        return None;
                    };
                    (buff.prefix.target == id
                        && buff.prefix.definition == BuffDefinition::SkaarfGoopPool.as_raw())
                    .then_some(buff.prefix.instance)
                });
            assert!(child.replace((id, oil.expect("oil marker"))).is_none());
        }
    }
    let (child, oil) = child.expect("unignited Goop child");
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(pos));
    let mut ignited = false;
    let mut burn = false;
    for _ in 0..30 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        assert!(skin_checked_child(&frames, CombatChildTemplate::SkaarfGoop).is_none());
        for (_, batch) in frames.impact_and_cleanup {
            for msg in &batch {
                if let Ok(Fields::BuffApplication(buff)) = msg.fields() {
                    if buff.prefix.target == child
                        && buff.prefix.definition == BuffDefinition::SkaarfGoopPoolOnFire.as_raw()
                    {
                        // #5805..5807. Refreshes (#5832) have no second
                        // expiry or cancellation of the original marker.
                        if ignited {
                            assert_eq!(batch.len(), 1);
                        } else {
                            assert_eq!(batch.len(), 3);
                            assert_eq!(&batch[0], msg);
                            assert!(matches!(batch[1].fields(), Ok(Fields::BuffApplication(b))
                                if b.prefix.target == child && b.prefix.definition == BuffDefinition::DelayedDestroy.as_raw()));
                            let end = batch[2].buff_mutation().unwrap();
                            assert!(batch[2].is(Opcode::CancelBuff));
                            assert_eq!((end.target, end.instance), (child, oil));
                            ignited = true;
                        }
                    }
                    if buff.prefix.target == u32::from(wire_id(target))
                        && buff.prefix.definition == BuffDefinition::SkaarfBurn.as_raw()
                    {
                        burn = true;
                    }
                }
            }
        }
    }
    assert!(ignited && burn);
}

mod reim_frostguard;
mod rise_energy;
mod rise_reveals;

#[tokio::test]
async fn mage_wire_varya_projects_live_beam_hops_and_only_unexpired_visible_instances() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Varya.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let primary = room.world.entities[5].id;
    let secondary = room.world.entities[1].id;
    let mut state = AbilityWireState::default();
    assert!(room.scene_views[1].release_effect(primary));
    let basic = HeroAbilityEvent::VaryaBasicHit {
        source,
        target: primary,
    }
    .into();
    let collect = |room: &Room, state: &mut AbilityWireState, events: &[Event]| {
        collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events)
    };
    let defs = |messages: &[Message]| {
        messages
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b)) => Some(b.prefix.definition),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = collect(&room, &mut state, &[basic]);
    let first_fx = wire_applied(&first, 1505, 962).unwrap();
    assert_eq!(
        defs(&first.project_observer_launches(&room.scene_views[0])),
        [961, 962]
    );
    assert!(
        first
            .project_observer_launches(&room.scene_views[1])
            .is_empty()
    );
    assert!(
        first
            .cast_and_launch
            .iter()
            .all(|(_, batch)| defs(batch) == [961])
    );
    for (delivery, batch) in &first.impact_and_cleanup {
        let expected = if matches!(delivery, TargetedDelivery::Observers { .. }) {
            63
        } else {
            962
        };
        assert_eq!(defs(batch), [expected]);
    }
    let mark = |target, instance, kind| {
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target,
                source,
                instance,
                kind,
                remaining_seconds: 0.4,
                stacks: 1,
            },
        })
    };
    let chain = [
        HeroAbilityEvent::VaryaSpeed {
            source,
            chain_target: Some(primary),
            cooldown_seconds: 1.1,
        }
        .into(),
        mark(primary, 730, SimBuffKind::VaryaChainBeamPrimary),
        mark(secondary, 731, SimBuffKind::VaryaChainBeamSecondary),
    ];
    room.world.tick += 6;
    let refreshed = collect(
        &room,
        &mut state,
        &[HeroAbilityEvent::VaryaBeamRefresh {
            source,
            target: primary,
        }
        .into()],
    );
    let beams = refreshed.project_observer_launches(&room.scene_views[0]);
    assert_eq!(defs(&beams), [962]);
    assert_eq!(beams.len(), 1);
    assert_ne!(wire_applied(&refreshed, 1505, 962).unwrap(), first_fx);
    assert!(
        refreshed
            .project_observer_launches(&room.scene_views[1])
            .is_empty()
    );
    room.world.tick += 4;
    let charged = collect(&room, &mut state, &chain);
    let all = charged.project_observer_launches(&room.scene_views[0]);
    assert_eq!(defs(&all), [55, 963, 964]);
    let speed = wire_applied(&charged, 1500, 55).unwrap();
    let cd = ModifyCooldownBody::read_body(&all[1].body).unwrap();
    assert_eq!(
        (cd.owner, cd.key, cd.value, cd.cooldown_mode()),
        (1500, 0xd60c_580b, 1.1, Some(CooldownMode::Set))
    );
    let Ok(Fields::BuffApplication(hop)) = all[3].fields() else {
        panic!("secondary hop")
    };
    assert_eq!(hop.prefix.target, 1501);
    assert_eq!(hop.extras.unwrap().words, [0, 0, 1505, 0]);
    // The view missing the primary cannot draw its outgoing hop either.
    assert_eq!(
        defs(&charged.project_observer_launches(&room.scene_views[1])),
        [55]
    );
    assert!(
        charged
            .cast_and_launch
            .iter()
            .filter(|(d, _)| *d == TargetedDelivery::PrivateSeat(1))
            .all(|(_, batch)| defs(batch) == [55])
    );
    let reconnect = |room: &Room, state: &AbilityWireState, seat: usize| {
        state.reconnect_frames(&room.world, &room.scene_views[seat], 0)
    };
    let snapshot = reconnect(&room, &state, 0);
    // Both enemy hits have one-second reveals. The synthetic allied
    // secondary above exercises drawing only and never reveals a teammate.
    assert_eq!(defs(&snapshot), [962, 55, 963, 964, 63, 63]);
    assert_eq!(defs(&reconnect(&room, &state, 1)), [55]);
    assert!(
        matches!(snapshot[3].fields(), Ok(Fields::BuffApplication(b)) if b.extras==hop.extras && b.prefix.instance==hop.prefix.instance)
    );
    room.world.tick += 8;
    let expired = collect(
        &room,
        &mut state,
        &[
            Event::Combat(CombatEvent::BuffRemoved {
                target: primary,
                instance: 730,
                timed_out: true,
            }),
            Event::Combat(CombatEvent::BuffRemoved {
                target: secondary,
                instance: 731,
                timed_out: true,
            }),
        ],
    );
    assert!(expired.impact_and_cleanup.is_empty());
    assert_eq!(defs(&reconnect(&room, &state, 0)), [55, 63, 63]);
    let refresh = collect(
        &room,
        &mut state,
        &[HeroAbilityEvent::VaryaSpeed {
            source,
            chain_target: None,
            cooldown_seconds: 0.0,
        }
        .into()],
    );
    assert_ne!(wire_applied(&refresh, 1500, 55).unwrap(), speed);
    assert_eq!(
        refresh
            .project_observer_launches(&room.scene_views[0])
            .len(),
        1
    );
    room.world.tick += 24;
    let snapshot = reconnect(&room, &state, 0);
    assert_eq!(snapshot.len(), 1);
    assert!(
        matches!(snapshot[0].fields(), Ok(Fields::BuffApplication(b)) if b.prefix.instance==speed &&
        b.prefix.duration()==1.0 && b.extras.unwrap().words==[0x3f8c_cccd,0,0,0])
    );
    room.world.tick += 20;
    assert!(reconnect(&room, &state, 0).is_empty());
}

#[tokio::test]
async fn mage_wire_varya_default_spear_watches_before_actual_impact() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Varya.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let aim = CastTarget::Point(room.world.entities.position(5));
    mage_cast(&mut room, AbilitySlot::A, aim);
    let (_, start) = mage_tick(&mut room, &mut state);
    let batch = start
        .cast_and_launch
        .iter()
        .find(|(_, msgs)| msgs.get(1).and_then(catalog::reply_selector) == Some(0))
        .unwrap();
    assert!(batch.1[0].is(Opcode::ModifyActorResource));
    // c65272bb segment 3 #1146..1149, then the spear watch.
    assert!(self_reveal(&batch.1[2], 1500));
    assert_eq!(catalog::reply_selector(&batch.1[3]), Some(1));
    assert!(self_reveal(&batch.1[4], 1500));
    assert!(
        matches!(batch.1[5].fields(),Ok(Fields::BuffApplication(b)) if
        b.prefix.definition==965 && b.prefix.duration_bits==0x3c66 && b.prefix.target==1500)
    );
    assert!(wire_applied(&start, 1505, 966).is_none());
    let mut hits = Vec::new();
    for _ in 0..34 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        for m in frames.project_observer_launches(&room.scene_views[0]) {
            if let Ok(Fields::BuffApplication(b)) = m.fields() {
                hits.push((b.prefix.definition, b.prefix.target, b.prefix.duration_bits));
            }
        }
    }
    assert_eq!(hits, [(55, 1500, 0x4066), (966, 1505, 0x34cc)]);
}

fn wire_applied(frames: &AbilityTickFrames, target: u32, definition: u16) -> Option<u32> {
    received_grant(
        frames
            .cast_and_launch
            .iter()
            .chain(&frames.impact_and_cleanup)
            .flat_map(|(_, batch)| batch),
        target,
        definition,
    )
}

fn received_grant<'a>(
    messages: impl IntoIterator<Item = &'a Message>,
    target: u32,
    definition: u16,
) -> Option<u32> {
    messages.into_iter().find_map(|msg| match msg.fields() {
        Ok(Fields::BuffApplication(buff))
            if buff.prefix.target == target && buff.prefix.definition == definition =>
        {
            Some(buff.prefix.instance)
        }
        _ => None,
    })
}

#[test]
fn aral_06_hellfire_and_second_hit_match_native_compact_prefixes() {
    // Independent CE bodies for instances 5312, 4122 and 4160, before the
    // transport appends six zero bytes of block padding.
    for (kind, target, source, instance, duration, expected) in [
        (
            SimBuffKind::RingoHellfireBurn,
            1500,
            1503,
            5312,
            4.0,
            [
                0, 0, 5, 0xdc, 0, 0, 5, 0xdf, 0x44, 0, 0, 0, 0x14, 0xc0, 1, 0x7e,
            ],
        ),
        (
            SimBuffKind::RonaSecondHitAvailable,
            1501,
            1501,
            4122,
            3.0,
            [
                0, 0, 5, 0xdd, 0, 0, 5, 0xdd, 0x42, 0, 0, 0, 0x10, 0x1a, 2, 0x42,
            ],
        ),
        (
            SimBuffKind::RonaAttackFasterAfterSecondB,
            1501,
            1501,
            4160,
            4.0,
            [
                0, 0, 5, 0xdd, 0, 0, 5, 0xdd, 0x44, 0, 0, 0, 0x10, 0x40, 2, 0x3c,
            ],
        ),
    ] {
        let definition = sim_buff_to_wire(kind).unwrap();
        let message = packets::apply_buff(target, source, instance, definition, duration).unwrap();
        assert!(message.is(Opcode::ApplyBuffCompact));
        assert_eq!(&message.body[..], &expected);
    }
}

#[tokio::test]
async fn only_mutations_of_newly_declared_buffs_wait_for_their_application() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(243, 244, 245);
    let mut room = shared.lock().unwrap();
    let mut frames = AbilityTickFrames::default();
    let application = packets::apply_buff(
        1500,
        1500,
        100,
        BuffDefinition::GlaiveAbilityPerkBloodsong,
        4.,
    )
    .unwrap();
    let stack = packets::update_buff_stack(1500, 100, 2).unwrap();
    let other_actor = packets::update_buff_stack(1501, 100, 3).unwrap();
    let other_instance = packets::update_buff_duration(1500, 101, 2.).unwrap();
    frames.impact_and_cleanup.push((
        TargetedDelivery::PrivateSeat(0),
        vec![
            application.clone(),
            stack.clone(),
            other_actor.clone(),
            other_instance.clone(),
        ],
    ));
    let mut seats = [crate::replication::SeatTickFrame::default()];
    room.route_ability_tick_frames(frames, &mut seats);
    assert_eq!(
        seats[0].phase4_impacts_health,
        [other_actor, other_instance]
    );
    assert_eq!(seats[0].phase5_cleanup_clock, [application, stack]);
}

#[tokio::test]
async fn tony_jawbreaker_replaces_punches_and_restores_only_the_live_stage() {
    // CE Solo c65272bb actor 1517, 48.401–50.451s. The two unfinished
    // chains at 101.400s and 130.155s clear overrides without CancelBuff.
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Tony.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let actor = room.world.entities[0].id;
    let apply = |kind, instance, remaining_seconds| {
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: actor,
                source: actor,
                instance,
                kind,
                remaining_seconds,
                stacks: 1,
            },
        })
    };
    let end = |instance, timed_out| {
        Event::Combat(CombatEvent::BuffRemoved {
            target: actor,
            instance,
            timed_out,
        })
    };
    let project = |room: &mut Room, state: &mut AbilityWireState, events: &[Event]| {
        let frames =
            collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events);
        let mut seats = [crate::replication::SeatTickFrame::default()];
        room.route_ability_tick_frames(frames, &mut seats);
        let [frame] = seats;
        frame.into_combined()
    };
    let overrides = |messages: &[Message]| {
        messages
            .iter()
            .filter(|m| m.is(Opcode::OverrideAbility))
            .map(|m| OverrideAbilityBody::read_exact_or_padded(&m.body).unwrap())
            .map(|b| (b.key, b.replacement))
            .collect::<Vec<_>>()
    };
    let ranges = |messages: &[Message]| {
        messages
            .iter()
            .filter_map(AttributeChange::read)
            .map(|a| (a.source, a.index, a.layer, a.value.to_bits()))
            .collect::<Vec<_>>()
    };
    let extend = (u32::MAX, 16, 1, 0x3fe6_6666);
    let restore = (u32::MAX, 16, 1, 0xbfe6_6666);
    let cleared = |messages: &[Message]| {
        messages
            .iter()
            .filter(|m| m.is(Opcode::ClearAbilityOverride))
            .map(|m| {
                ClearAbilityOverrideBody::read_with_padding(&m.body)
                    .unwrap()
                    .0
                    .key
            })
            .collect::<Vec<_>>()
    };
    let buffs = |messages: &[Message]| {
        messages
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b)) => Some((b.prefix.definition, b.prefix.duration())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for timed_out in [false, true] {
        let mut state = AbilityWireState::default();
        let start = project(
            &mut room,
            &mut state,
            &[
                Event::Combat(CombatEvent::CastReleased {
                    source: actor,
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                    energy_spent: None,
                }),
                apply(SimBuffKind::TonyAChargedAttack1, 0x2500, 4.),
                apply(SimBuffKind::TonyASpeedBoostAndDamage, 0x2501, 4.),
            ],
        );
        assert_eq!(buffs(&start), [(860, 4.), (863, 4.)]);
        assert_eq!(ranges(&start), [extend]);
        assert_eq!(
            overrides(&start),
            [(2, 1), (3, 1), (10, 1), (11, 1), (12, 1)]
        );
        assert_eq!(state.active_aa_override_selector(actor), Some(1));
        for (kind, previous, next, stage, remaining, definition, keys) in [
            (
                SimBuffKind::TonyAChargedAttack2,
                0x2500,
                0x2514,
                2,
                3.,
                861,
                [1, 3, 10, 11, 12],
            ),
            (
                SimBuffKind::TonyAChargedAttack3,
                0x2514,
                0x2558,
                3,
                2.,
                862,
                [1, 2, 10, 11, 12],
            ),
        ] {
            room.world.tick += TICK_HZ;
            let messages = project(
                &mut room,
                &mut state,
                &[end(previous, false), apply(kind, next, remaining)],
            );
            assert_eq!(messages[0].buff_mutation().unwrap().instance, previous);
            assert_eq!(cleared(&messages), [1, 2, 3, 10, 11, 12]);
            assert_eq!(buffs(&messages), [(definition, 4.)]);
            assert_eq!(ranges(&messages), [restore, extend]);
            assert_eq!(overrides(&messages), keys.map(|k| (k, stage)));
            let update = messages.last().unwrap().buff_mutation().unwrap();
            assert_eq!(update.instance, next);
            assert_eq!(
                update.change,
                halcyon_protocol::BuffChange::Duration(remaining)
            );
            assert_eq!(state.active_aa_override_selector(actor), Some(stage as u8));
            let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
            assert_eq!(
                buffs(&snapshot),
                [(863, remaining), (definition, remaining)]
            );
            assert_eq!(overrides(&snapshot), keys.map(|k| (k, stage)));
            assert_eq!(ranges(&snapshot), [extend]);
        }
        if timed_out {
            room.world.tick += 2 * TICK_HZ;
        }
        let finish = project(
            &mut room,
            &mut state,
            &[end(0x2558, timed_out), end(0x2501, timed_out)],
        );
        assert_eq!(cleared(&finish), [1, 2, 3, 10, 11, 12]);
        assert_eq!(ranges(&finish), [restore]);
        assert_eq!(
            finish.iter().filter(|m| m.is(Opcode::CancelBuff)).count(),
            if timed_out { 0 } else { 2 }
        );
        assert!(!finish.iter().any(|m| m.is(Opcode::TimeoutBuff)));
        assert_eq!(state.active_aa_override_selector(actor), None);
        let snapshot = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
        assert!(buffs(&snapshot).is_empty() && overrides(&snapshot).is_empty());
    }
}

#[tokio::test]
async fn solo_rise_reconnect_restores_one_live_inara_boost_in_fog() {
    let (_, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
        KnownQueue::SoloBots.as_str(),
        Some(&["Tony", "Gwen", "Ringo", "Idris", "Vox", "Inara"]),
        None,
        None,
    );
    let mut room = shared.lock().unwrap();
    let team = room.world.entities[0].team;
    let enemy = 5;
    let actor = room.world.entities[enemy].id;
    room.world.entities[enemy].bot = false;
    room.world.tick = 30 * TICK_HZ;
    room.world.entities.set_ability_ranks(enemy, [1, 1, 1]);
    room.world
        .command(
            actor,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    room.tick();
    assert!(!room.world.visible_index(team, enemy));
    let sim = room
        .world
        .active_actor_buffs(actor)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::MoveSpeedBoost && b.source == actor)
        .unwrap();
    let target = u32::from(wire_id(actor));
    let definition = BuffDefinition::InaraCSpeedBoost.as_raw();
    let live = received_grant(&drain_deliveries(&mut rx), target, definition).unwrap();
    assert_ne!(live, sim.instance);
    let mut opening = crate::modes::scene::rise_opening(&mut room, 0).unwrap();
    room.ability_wire
        .append_reconnect_frames(&room.world, team, &mut opening);
    let grants: Vec<_> = opening
        .iter()
        .filter_map(|m| {
            let Fields::BuffApplication(app) = m.fields().ok()? else {
                return None;
            };
            (app.prefix.target == target && app.prefix.definition == definition)
                .then_some(app.prefix.instance)
        })
        .collect();
    assert_eq!(grants, [live]);
}

#[tokio::test]
async fn blitz_fog_reveal_only_restores_missing_grants_from_visible_sources() {
    const KNOWN: u32 = 4311;
    const THIRD_PARTY: u32 = 4312;
    const DETACH: u32 = 4313;
    let (shared, mut rx, ..) = setup_room_with_two_peers(
        KnownQueue::BlitzBotsSolo,
        EntityTemplate::Gwen.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Idris.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let enemy = 3;
    let target = room.world.entities[enemy].id;
    let actor = u32::from(wire_id(target));
    let lane = room.world.entities.position(0);
    let far = room.world.entities.position(4);
    room.world.entities.set_position(enemy, far);
    room.replicate(&[]);
    drain_deliveries(&mut rx);
    assert!(!room.visible[0].contains(&target));
    let hidden = room.world.entities[4].id;
    assert!(!room.world.visible_index(0, 4));
    assert!(room.scene_views[0].knows(hidden));

    // The seat missed detach at opening. A third-party grant still has a
    // masked caster, and the seat already knows the other self grant.
    let mut state = AbilityWireState::default();
    let apply = |source, instance| {
        CombatEvent::BuffApplied {
            buff: ActiveSimBuff {
                target,
                source,
                instance,
                kind: SimBuffKind::Root,
                remaining_seconds: 3.,
                stacks: 1,
            },
            projectile: None,
        }
        .into()
    };
    let known = tick_messages(&room, &mut state, &[apply(target, KNOWN)]);
    let tick = room.world.tick;
    room.scene_views[0].mirror.observe_batch(&known, tick);
    tick_messages(&room, &mut state, &[apply(hidden, THIRD_PARTY)]);
    state
        .shimmer_detach_stamina
        .insert(target, (DETACH, tick + 44));
    room.ability_wire = state;
    room.world.tick += 10;
    room.world.entities.set_position(enemy, lane);
    room.replicate(&[]);
    assert!(room.visible[0].contains(&target));
    let grants: Vec<_> = drain_deliveries(&mut rx)
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::BuffApplication(b)
                if b.prefix.target == actor
                    && matches!(b.prefix.instance, KNOWN | THIRD_PARTY | DETACH) =>
            {
                Some(b.prefix)
            }
            _ => None,
        })
        .collect();
    // 34 ticks = 1.7 s. Truncate the binary16 mantissa to 716 (not 717).
    const DETACH_DURATION_BITS: u16 = 0x3ecc;
    let expected = halcyon_protocol::BuffPrefix {
        target: actor,
        source: actor,
        instance: DETACH,
        definition: BuffDefinition::IdrisStaminaPaused.as_raw(),
        duration_bits: DETACH_DURATION_BITS,
    };
    assert_eq!(grants, [expected]);
    let resume = room
        .ability_wire
        .reconnect_frames(&room.world, &room.scene_views[0], 0);
    assert!(resume.iter().any(|m| matches!(
        m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix == expected
    )));
}

#[tokio::test]
async fn blitz_fog_reveal_restores_malene_form_and_attack_after_masked_rejoin() {
    let (shared, mut rx, ..) = setup_room_with_two_peers(
        KnownQueue::BlitzBotsSolo,
        EntityTemplate::Gwen.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Malene.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let enemy = 3;
    let id = room.world.entities[enemy].id;
    let actor = u32::from(wire_id(id));
    let lane = room.world.entities.position(enemy);
    let far = room.world.entities.position(4);
    room.world.entities.set_position(enemy, far);
    room.world.entities.set_ability_ranks(enemy, [1; 3]);
    room.world.set_external_bot_driver(true);
    room.world
        .command(
            id,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    for _ in 0..TICK_HZ {
        room.tick();
    }
    assert!(!room.visible[0].contains(&id));
    let mut opening = room.spawn_view(Some(0));
    room.ability_wire
        .append_reconnect_frames(&room.world, 0, &mut opening);
    let mut view = View::default();
    view.restore_scene(&room.world, &opening);
    let masked = view.mirror.get(id).unwrap();
    assert_eq!(
        (masked.malene_dark_form, masked.malene_attack),
        (None, None)
    );
    room.scene_views[0] = view;
    drain_deliveries(&mut rx);
    room.world.entities.set_position(enemy, lane);
    room.replicate(&[]);
    let reveal = drain_deliveries(&mut rx);
    let resume = room
        .ability_wire
        .reconnect_frames(&room.world, &room.scene_views[0], 0);
    for def in [
        BuffDefinition::MaleneDarkForm,
        BuffDefinition::MaleneDarkEmpAttack,
    ] {
        let instance = received_grant(&resume, actor, def.as_raw()).unwrap();
        assert_eq!(received_grant(&reveal, actor, def.as_raw()), Some(instance));
    }
    let overrides = reveal
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::AbilityOverride {
                actor: owner,
                key,
                replacement: Some(slot),
                ..
            } if owner == actor => Some((key, slot)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        overrides,
        [(15, 7), (16, 7), (17, 7), (0, 1), (2, 3), (4, 5)]
    );
}

#[tokio::test]
async fn solo_rise_reconnect_omits_root_from_undeclared_treant_in_fog() {
    use halcyon_sim::{Command, map_5v5::CAMP_SPAWN_TICK};
    let (_, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
        KnownQueue::SoloBots.as_str(),
        Some(&["Gwen", "Vox", "Ringo", "Idris", "Inara", "Tony"]),
        None,
        None,
    );
    let mut room = shared.lock().unwrap();
    let team = room.world.entities[0].team;
    let enemy = 5;
    let actor = room.world.entities[enemy].id;
    room.world.entities[enemy].bot = false;
    room.world.tick = CAMP_SPAWN_TICK - 1;
    room.tick();
    let camp = room
        .world
        .entities
        .iter()
        .enumerate()
        .position(|(i, e)| {
            e.type_id == EntityTemplate::HealingTreant.as_raw()
                && !room.world.visible_index(team, i)
        })
        .unwrap();
    let owner = room.world.entities[camp].id;
    let origin = room.world.entities.position(camp);
    room.world.entities.set_position(
        enemy,
        Position {
            x: origin.x + 1.35,
            ..origin
        },
    );
    room.world.command(actor, Command::Attack(owner)).unwrap();
    let rooted = |room: &Room| {
        room.world
            .active_actor_buffs(actor)
            .iter()
            .any(|b| b.source == owner && b.kind == SimBuffKind::Root)
    };
    for _ in 0..5 * TICK_HZ {
        room.tick();
        if rooted(&room) {
            break;
        }
    }
    assert!(rooted(&room));
    assert!(!room.world.visible_index(team, enemy));
    let mut opening = crate::modes::scene::rise_opening(&mut room, 0).unwrap();
    let mut view = View::default();
    view.declarations_at(&opening, room.world.tick);
    assert!(view.knows(actor) && !view.knows(owner));
    room.ability_wire
        .append_reconnect_frames(&room.world, team, &mut opening);
    assert!(!opening.iter().any(|m| matches!(
        m.fields(), Ok(Fields::BuffApplication(app))
            if app.prefix.target == u32::from(wire_id(actor))
                && app.prefix.source == u32::from(wire_id(owner))
    )));
}

#[tokio::test]
async fn only_solo_rise_restores_a_declared_living_enemy_in_fog() {
    let (_, _, shared, _, _) = crate::protocol_invariants_tests::confirm_seeded_solo_room(
        KnownQueue::SoloBots.as_str(),
        None,
        None,
        Some(3),
    );
    let mut room = shared.lock().unwrap();
    let team = room.world.entities[0].team;
    let enemy = room
        .world
        .entities
        .iter()
        .position(|e| e.kind == Kind::Hero && e.team != team && room.scene_views[0].knows(e.id))
        .unwrap();
    assert!(!room.world.visible_index(team, enemy));
    let actor = room.world.entities[enemy].id;
    let mut state = AbilityWireState::for_queue(Some(KnownQueue::SoloBots));
    state.apply_self_buff(
        &room.world,
        ActiveSimBuff {
            target: actor,
            source: actor,
            instance: 1,
            kind: SimBuffKind::SawRoadieRun,
            remaining_seconds: 2.2,
            stacks: 1,
        },
        1,
        None,
        &mut Vec::new(),
    );
    let snapshot = |state: &AbilityWireState, room: &Room, view: &View| {
        let frames = state.reconnect_frames(&room.world, view, team);
        let roadie = frames.iter().any(|message| {
            matches!(
                message.fields(), Ok(Fields::BuffApplication(buff))
                    if buff.prefix.definition == BuffDefinition::SawRoadieRun.as_raw()
            )
        });
        let overrides = frames
            .iter()
            .filter(|m| m.is(Opcode::OverrideAbility))
            .count();
        (roadie, overrides)
    };
    assert_eq!(snapshot(&state, &room, &room.scene_views[0]), (true, 3));
    assert_eq!(snapshot(&state, &room, &View::default()), (false, 0));
    state.queue = Some(KnownQueue::CasualFive);
    assert_eq!(snapshot(&state, &room, &room.scene_views[0]), (false, 0));
    state.queue = Some(KnownQueue::SoloBots);
    room.world.entities.set_hp(enemy, 0.);
    assert_eq!(snapshot(&state, &room, &room.scene_views[0]), (false, 0));
}

#[tokio::test]
async fn reconnect_drops_empowered_attacks_when_the_owning_buff_expires() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Rona.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let actor = room.world.entities[0].id;
    let mut state = AbilityWireState::default();
    // The simulation slot and the wire instance need not coincide.
    let wire_instance = 4122;
    state.apply_self_buff(
        &room.world,
        ActiveSimBuff {
            target: actor,
            source: actor,
            instance: 1,
            kind: SimBuffKind::RonaSecondHitAvailable,
            remaining_seconds: 3.,
            stacks: 1,
        },
        wire_instance,
        None,
        &mut Vec::new(),
    );
    let overrides = |room: &crate::Room| {
        state
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .iter()
            .filter(|message| message.is(Opcode::OverrideAbility))
            .count()
    };
    room.world.tick += 3 * TICK_HZ - 1;
    assert_eq!(overrides(&room), 3);
    // No BuffRemoved event has reached the wire state yet.
    room.world.tick += 1;
    assert!(state.aa_overrides.contains_key(&(actor, wire_instance)));
    assert_eq!(overrides(&room), 0);
}

#[tokio::test]
async fn rona_second_hit_replaces_attacks_until_consumption_or_timeout() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Rona.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let room = shared.lock().unwrap();
    let actor = room.world.entities[0].id;
    let wire = u32::from(wire_id(actor));
    let apply = |kind, instance, remaining_seconds| {
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: actor,
                source: actor,
                instance,
                kind,
                remaining_seconds,
                stacks: 1,
            },
        })
    };
    let project = |state: &mut AbilityWireState, events: &[Event]| {
        let frames =
            collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events);
        frames
            .cast_and_launch
            .into_iter()
            .chain(frames.impact_and_cleanup)
            .flat_map(|(_, batch)| batch)
            .collect::<Vec<_>>()
    };
    for timed_out in [true, false] {
        let mut state = AbilityWireState::default();
        let start = project(
            &mut state,
            &[apply(SimBuffKind::RonaSecondHitAvailable, 4122, 3.)],
        );
        let overrides = start
            .iter()
            .filter(|m| m.is(Opcode::OverrideAbility))
            .map(|m| OverrideAbilityBody::read_exact_or_padded(&m.body).unwrap())
            .map(|b| (b.actor, b.key, b.replacement))
            .collect::<Vec<_>>();
        assert_eq!(overrides, [(wire, 10, 3), (wire, 11, 3), (wire, 12, 3)]);
        assert_eq!(state.active_aa_override_selector(actor), Some(3));
        let mut events = vec![Event::Combat(CombatEvent::BuffRemoved {
            target: actor,
            instance: 4122,
            timed_out,
        })];
        if !timed_out {
            events.push(apply(SimBuffKind::RonaAttackFasterAfterSecondB, 4160, 4.));
        }
        let end = project(&mut state, &events);
        assert_eq!(state.active_aa_override_selector(actor), None);
        let observed = end
            .iter()
            .filter_map(Message::known_opcode)
            .filter(|op| {
                matches!(
                    op,
                    Opcode::ClearAbilityOverride
                        | Opcode::CancelBuff
                        | Opcode::TimeoutBuff
                        | Opcode::ApplyBuffCompact
                )
            })
            .collect::<Vec<_>>();
        if timed_out {
            assert!(observed.is_empty());
        } else {
            assert_eq!(observed, [Opcode::CancelBuff, Opcode::ApplyBuffCompact]);
        }
    }
}

#[tokio::test]
async fn mage_wire_samuel_empowered_bolts_and_oblivion_warning() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Samuel.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let samuel = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let aim = CastTarget::Point(room.world.entities.position(5));
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::B, aim);
    let mut cloud = None;
    let mut empowered = false;
    for _ in 0..22 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        cloud = cloud.or_else(|| skin_checked_child(&frames, CombatChildTemplate::SamuelDarkField));
        empowered |= wire_applied(&frames, u32::from(wire_id(samuel)), 768).is_some();
    }
    assert!(cloud.is_some() && empowered);
    mage_cast(&mut room, AbilitySlot::A, aim);
    let mut bolts = 0;
    let mut plays = Vec::new();
    for _ in 0..40 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        plays.extend(
            frames
                .cast_and_launch
                .iter()
                .flat_map(|(_, batch)| batch)
                .filter_map(catalog::reply_selector),
        );
        bolts += frames.project_observer_launches(&room.scene_views[0]).iter().filter(|msg| matches!(
            msg.fields(), Ok(Fields::Projectile(ProjectileAction::FireDirected(shot))) if shot.operand == 99
        )).count();
    }
    assert_eq!(bolts, 2);
    assert_eq!(plays, [2]);
    for _ in 0..85 {
        mage_tick(&mut room, &mut state);
    }
    mage_cast(&mut room, AbilitySlot::C, aim);
    let mut warning = None;
    let mut sleep = None;
    for _ in 0..33 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        warning = warning
            .or_else(|| skin_checked_child(&frames, CombatChildTemplate::SamuelNightmareWarning));
        sleep = sleep.or_else(|| wire_applied(&frames, u32::from(wire_id(target)), 771));
    }
    assert!(warning.is_some() && sleep.is_some());
}

#[tokio::test]
async fn mage_wire_lyra_portal_and_sigil_keep_their_own_speed_buffs_on_allies() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Silvernail.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let origin = room.world.entities.position(0);
    let exit = Position { x: 16.0, y: 0.0 };
    let outside = Position { x: 13.0, y: 0.0 };
    room.world.entities.set_position(1, outside);
    room.world.entities.set_ability_ranks(0, [1, 0, 1]);
    let mut state = AbilityWireState::default();
    let mut mirror = crate::replication::mirror::ClientActorMirror::default();
    for i in 0..=1 {
        let hero = room.world.entities.view(i);
        let mut body = messages::hero_spawn_body(Some(&room.world), hero, &room.picks, None);
        body.slot = room.hero_slot(&hero).unwrap();
        mirror.observe_declaration(&body.encode(), room.world.tick, true);
        mirror.reconcile_move_speed(&room.world, i, true, &mut Vec::new());
    }
    let mut speed_buffs = |room: &mut Room, state: &mut AbilityWireState, ticks| {
        let mut buffs = Vec::new();
        for _ in 0..ticks {
            let (_, frames) = mage_tick(room, state);
            // ff8a37e1: all 25 sigils and 4 portals leave 041C[18] to
            // out-of-combat travel. This stationary pair has no travel changes.
            for i in 0..=1 {
                let mut deltas = Vec::new();
                mirror.reconcile_move_speed(&room.world, i, false, &mut deltas);
                assert!(
                    deltas.is_empty(),
                    "actor {i} tick {}: {deltas:?}",
                    room.world.tick
                );
            }
            for msg in frames
                .cast_and_launch
                .iter()
                .chain(&frames.impact_and_cleanup)
                .flat_map(|(_, batch)| batch)
            {
                if let Ok(Fields::BuffApplication(buff)) = msg.fields() {
                    let p = buff.prefix;
                    if matches!(p.target, 1500 | 1501) && matches!(p.definition, 21 | 706 | 713) {
                        buffs.push((p.target, p.source, p.definition, p.duration()));
                    }
                }
            }
        }
        buffs.sort_by_key(|b| b.0);
        buffs
    };
    mage_cast(&mut room, AbilitySlot::C, CastTarget::Point(exit));
    assert_eq!(
        speed_buffs(&mut room, &mut state, 16),
        [(1500, 1500, 706, 1.0)]
    );
    room.world.entities.set_position(1, origin);
    assert_eq!(
        speed_buffs(&mut room, &mut state, 1),
        [(1501, 1500, 706, 1.0)]
    );
    // ff8a37e1 #38368 (portal) and #6309 (sigil). Neither effect
    // adds a flat stat[18] delta. Travel, if active, stays in the stat.
    let bonus = |room: &Room| {
        let speed = room.world.actor_move_speed_snapshot(1);
        assert!(speed.flat_decay.is_none(), "{speed:?}");
        speed.effective - (speed.base + speed.flat_bonus) * (1. + speed.pct_amp)
    };
    assert!((bonus(&room) - 2.4).abs() < 0.001);
    let landing = room.world.entities.position(0);
    assert!(((landing.x - exit.x).hypot(landing.y - exit.y) - 1.0).abs() < 0.001);
    assert_eq!(room.world.entities.position(1), exit);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(exit));
    // Four ticks of startup, two to launch and two for this 1 m flight.
    assert!(speed_buffs(&mut room, &mut state, 8).is_empty());
    mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
    assert_eq!(
        speed_buffs(&mut room, &mut state, 1),
        [(1500, 1500, 713, 2.0), (1501, 1500, 713, 2.0)]
    );

    // Both effects must survive a reconnect and expire independently.
    for (ticks, expected, extra) in [
        (0, vec![706, 713], 1.5),
        (4, vec![706, 713], 1.35),
        (16, vec![713], 0.75),
        (20, vec![], 0.),
    ] {
        assert!(speed_buffs(&mut room, &mut state, ticks).is_empty());
        assert!((bonus(&room) - extra).abs() < 0.001, "{}", bonus(&room));
        let mut definitions = state
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(buff))
                    if buff.prefix.source == 1500
                        && buff.prefix.target == 1501
                        && matches!(buff.prefix.definition, 706 | 713) =>
                {
                    Some(buff.prefix.definition)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        definitions.sort_unstable();
        assert_eq!(definitions, expected);
    }
}

#[tokio::test]
async fn mage_wire_lyra_bulwark_blocks_enemy_leap_and_only_sigil_child_uses_712() {
    let (shared, mut owner, _ally, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lyra.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let enemy = room.world.entities[5].id;
    let ally = room.world.entities[1].id;
    let ally_pos = room.world.entities.position(1);
    let outside = Position { x: 16.0, y: 0.0 };
    room.world.entities.set_position(5, outside);
    room.world.entities.set_ability_ranks(0, [1, 1, 0]);
    room.world.entities.set_ability_ranks(5, [0, 1, 0]);
    mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
    let mut wall = None;
    for _ in 0..12 {
        room.tick();
        let messages = drain_deliveries(&mut owner);
        if let Some(id) = declared_child(&messages, CombatChildTemplate::LyraBulwark) {
            assert!(received_grant(&messages, id, 709).is_some());
            wall = Some(id);
        }
    }
    assert!(wall.is_some());
    room.world
        .command(
            enemy,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 11.0, y: 0.0 }),
            },
        )
        .unwrap();
    for _ in 0..16 {
        let events = room.tick_capturing_events();
        drain_deliveries(&mut owner);
        assert!(!events.iter().any(|ev| matches!(ev,
            Event::Combat(CombatEvent::ForcedMove { actor, .. }) if *actor == enemy
        )));
    }
    assert_eq!(room.world.entities.position(5), outside);
    room.world.entities.set_hp(1, 1800.0);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(ally_pos));
    let mut sigil = None;
    let mut heal = false;
    for _ in 0..23 {
        room.tick();
        let messages = drain_deliveries(&mut owner);
        if let Some(id) = declared_child(&messages, CombatChildTemplate::LyraSigil) {
            assert!(received_grant(&messages, id, 712).is_some());
            sigil = Some(id);
        }
        assert!(received_grant(&messages, u32::from(wire_id(ally)), 712).is_none());
        heal |= received_grant(&messages, u32::from(wire_id(ally)), 715).is_some();
    }
    assert!(sigil.is_some() && heal);
}

#[tokio::test]
async fn mage_wire_petal_combustion_replaces_munion_with_new_seed() {
    let (shared, mut owner, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Petal.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let actor = room.world.entities[0].id;
    let origin = room.world.entities.position(0);
    room.world.entities.set_ability_ranks(0, [1, 0, 1]);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(origin));
    let mut initial_seed = None;
    let mut munion_spawn = None;
    for _ in 0..27 {
        room.tick();
        for msg in drain_deliveries(&mut owner) {
            if msg.is(Opcode::EntitySpawn)
                && let Ok(body) = EntitySpawnBody::read_body(&msg.body)
            {
                match CombatChildTemplate::from_raw(body.template as u16) {
                    Some(CombatChildTemplate::PetalSeed) => {
                        assert_eq!(
                            body.skin,
                            CombatChildTemplate::PetalSeed.default_skin_hash()
                        );
                        initial_seed = Some(body.actor);
                    }
                    Some(CombatChildTemplate::PetalMinion) => {
                        assert_eq!(
                            body.skin,
                            CombatChildTemplate::PetalMinion.default_skin_hash()
                        );
                        munion_spawn = Some(body.actor);
                    }
                    _ => {}
                }
            }
        }
    }
    let initial_seed = initial_seed.expect("initial seed packet");
    let munion = room
        .world
        .entities
        .iter_views()
        .find(|e| e.owner == Some(actor) && e.type_id == 247)
        .unwrap()
        .id;
    assert_eq!(munion_spawn, Some(u32::from(wire_id(munion))));
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    let mut fresh_seed = false;
    let mut removed_pet = false;
    for _ in 0..(5 * TICK_HZ) {
        room.tick();
        for msg in drain_deliveries(&mut owner) {
            if msg.is(Opcode::EntitySpawn)
                && let Ok(body) = EntitySpawnBody::read_body(&msg.body)
                && body.template == 248
            {
                assert_ne!(body.actor, initial_seed);
                assert_eq!(
                    body.skin,
                    CombatChildTemplate::PetalSeed.default_skin_hash()
                );
                fresh_seed = true;
            }
            if msg.is(Opcode::DestroyEntity)
                && let Ok(body) = halcyon_protocol::DestroyEntityBody::read_body(&msg.body)
            {
                removed_pet |= body.actor == u32::from(wire_id(munion));
            }
        }
    }
    assert!(fresh_seed, "combustion emitted a fresh seed");
    assert!(removed_pet, "combustion removed the declared Munion");
}

#[tokio::test]
async fn mage_wire_lorelai_owned_pool_enables_empowered_waterwall() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lorelai.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let lorelai = room.world.entities[0].id;
    let pos = room.world.entities.position(0);
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::B, CastTarget::Point(pos));
    let mut pool = None;
    let mut empowered = false;
    for _ in 0..27 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        pool = pool.or_else(|| skin_checked_child(&frames, CombatChildTemplate::LorelaiSplashdown));
        empowered |= wire_applied(&frames, u32::from(wire_id(lorelai)), 947).is_some();
    }
    assert!(pool.is_some() && empowered);
    mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
    let mut shield = false;
    for _ in 0..12 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        shield |= wire_applied(&frames, u32::from(wire_id(lorelai)), 954).is_some();
    }
    assert!(shield);
    assert!(room.world.entities.shield_state(0).barrier >= 750.0);
}

#[tokio::test]
async fn viola_notes_leave_adagios_weapon_boost_visible_live_and_on_reconnect() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Viola.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let viola = room.world.entities[0].id;
    let adagio = room.world.entities[1].id;
    let actor = u32::from(wire_id(viola));
    let boost = BuffDefinition::TalentBonusDamageAttackSpeed.as_raw();
    let snapshot = |room: &Room, state: &AbilityWireState| {
        let mut batch = Vec::new();
        crate::replication::mirror::append_active_sim_buffs_snapshot(
            &room.world,
            state,
            viola,
            &mut batch,
        );
        received_grant(&batch, actor, boost)
    };
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    room.world.entities.set_ability_ranks(1, [0, 1, 0]);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
    for _ in 0..10 {
        let (_, frames) = mage_tick(&mut room, &mut state);
        assert_eq!(wire_applied(&frames, actor, boost), None);
    }
    assert!(
        room.world
            .active_actor_buffs(viola)
            .iter()
            .any(|b| b.kind == SimBuffKind::ViolaHarmonyNotes)
    );
    assert_eq!(snapshot(&room, &state), None);

    room.world
        .command(
            adagio,
            halcyon_sim::Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Entity(viola),
            },
        )
        .unwrap();
    let live = (0..10)
        .find_map(|_| {
            let (_, frames) = mage_tick(&mut room, &mut state);
            wire_applied(&frames, actor, boost)
        })
        .expect("Adagio B should grant weapon power to Viola");
    assert_eq!(snapshot(&room, &state), Some(live));
}

#[tokio::test]
async fn mage_wire_viola_selected_chords_grant_then_clear_native_buff() {
    for (discord_notes, grant_id, selector, seconds) in [
        (0, 1308, 3, 22.0),
        (1, 1309, 4, 18.0),
        (2, 1310, 5, 22.0),
        (3, 1311, 6, 22.0),
    ] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(
            EntityTemplate::Viola.as_raw(),
            EntityTemplate::Catherine.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        let viola = u32::from(wire_id(room.world.entities[0].id));
        let point = CastTarget::Point(room.world.entities.position(5));
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world.entities.set_max_hp(0, 30_000.0);
        room.world.entities.set_hp(0, 30_000.0);
        let mut state = AbilityWireState::default();
        let mut grant = None;
        for index in 0..3 {
            if index < discord_notes {
                mage_cast(&mut room, AbilitySlot::B, point);
            } else {
                mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
            }
            for _ in 0..85 {
                let (_, frames) = mage_tick(&mut room, &mut state);
                grant = grant.or_else(|| wire_applied(&frames, viola, grant_id));
            }
        }
        let instance = grant.expect("selected chord grant buff");
        let source = room.world.entities[0].id;
        let play = state
            .automated_cast_message(
                &room.world,
                source,
                EntityTemplate::Viola.as_raw(),
                AbilitySlot::C,
                CastTarget::SelfCast,
            )
            .unwrap();
        assert_eq!(catalog::reply_selector(&play), Some(selector));
        let selected = |m: &Message| {
            matches!(
                m.fields(),
                Ok(Fields::BuffApplication(b))
                if b.prefix.target == viola && b.prefix.definition == grant_id && b.prefix.instance == instance
            )
        };
        let before = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
        assert!(before.iter().any(selected));
        mage_cast(&mut room, AbilitySlot::C, CastTarget::SelfCast);
        let mut cleared = false;
        let mut plays = Vec::new();
        let mut cooldowns = Vec::new();
        for _ in 0..12 {
            let (_, frames) = mage_tick(&mut room, &mut state);
            for m in frames
                .cast_and_launch
                .iter()
                .chain(&frames.impact_and_cleanup)
                .flat_map(|(_, batch)| batch)
            {
                assert!(!m.is(Opcode::OverrideAbility));
                if m.is(Opcode::PlayTargetAbility) {
                    let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                    if play.actor == viola {
                        plays.push(play.selector);
                    }
                }
                if m.is(Opcode::ModifyCooldown) {
                    let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                    if cd.owner == viola && cd.key == fnv1a_32("Ability__Viola__C") {
                        let ready = room.world.actor_cooldowns(source).unwrap()[2];
                        assert_eq!(cd.value, (ready - room.world.tick) as f32 / TICK_HZ as f32);
                        assert_eq!(cd.cooldown_mode(), Some(CooldownMode::Set));
                        cooldowns.push(cd.value);
                    }
                }
            }
            cleared |= frames
                .impact_and_cleanup
                .iter()
                .flat_map(|(_, batch)| batch)
                .any(|m| {
                    m.buff_mutation().is_some_and(|b| {
                        b.target == viola
                            && b.instance == instance
                            && b.change == halcyon_protocol::BuffChange::Cancel
                    })
                });
        }
        assert!(cleared, "chord {discord_notes}");
        assert_eq!(plays, [selector]);
        assert_eq!(cooldowns, [seconds]);
        if discord_notes == 1 {
            // Ballata grants attack speed and cooldown reduction together.
            let active = room.world.active_actor_buffs(source);
            assert!(
                active
                    .iter()
                    .any(|b| b.kind == SimBuffKind::AttackSpeedBoost)
            );
            assert!(!active.iter().any(|b| b.kind == SimBuffKind::StatBoost));
        }
        let after = state.reconnect_frames(&room.world, &room.scene_views[0], 0);
        assert!(!after.iter().any(selected));
        assert!(!after.iter().any(|m| m.is(Opcode::OverrideAbility)));
        assert!(
            room.world
                .actor_ability_recast_stage(source, AbilitySlot::C)
                .is_none()
        );
    }
}

#[tokio::test]
async fn skye_death_clears_only_the_living_targets_lock_and_indicator() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Skye.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let instance = 9001;
    for removed_first in [false, true] {
        room.world.entities.set_hp(0, 3000.);
        let mut state = AbilityWireState::default();
        let applied = Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                source,
                target,
                instance,
                kind: SimBuffKind::SkyeTargetLock,
                remaining_seconds: 3.,
                stacks: 1,
            },
        });
        let grants = tick_messages(&room, &mut state, &[applied]);
        let granted = |definition: BuffDefinition| {
            grants
                .iter()
                .find_map(|m| match m.fields().ok()? {
                    Fields::BuffApplication(b) if b.prefix.definition == definition.as_raw() => {
                        Some((b.prefix.target, b.prefix.instance))
                    }
                    _ => None,
                })
                .unwrap()
        };
        for def in [
            BuffDefinition::SkyeLockedOnSkye,
            BuffDefinition::SkyeCircleStrafing,
        ] {
            assert_eq!(granted(def).0, u32::from(wire_id(source)));
        }
        room.world.entities.set_hp(0, 0.);
        let mut events = Vec::new();
        if removed_first {
            events.push(Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out: false,
            }));
        }
        events.push(Event::Lifecycle(LifecycleEvent::Death {
            id: source,
            killer: target,
        }));
        let cancelled: BTreeSet<_> = tick_messages(&room, &mut state, &events)
            .iter()
            .filter(|m| m.is(Opcode::CancelBuff))
            .map(|m| {
                let b = m.buff_mutation().unwrap();
                (b.target, b.instance)
            })
            .collect();
        assert_eq!(
            cancelled,
            BTreeSet::from([
                granted(BuffDefinition::SkyeLockedOnTarget),
                granted(BuffDefinition::SkyeHardLockIndicator),
            ])
        );
    }
}

#[tokio::test]
async fn varya_death_clears_allied_reconnect_speed_and_quick_spear_but_keeps_beams() {
    use BuffDefinition as Def;

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Varya.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let mut state = AbilityWireState::default();
    let events = [
        HeroAbilityEvent::VaryaSpeed {
            source,
            chain_target: None,
            cooldown_seconds: 0.,
        }
        .into(),
        HeroAbilityEvent::VaryaBasicHit { source, target }.into(),
        HeroAbilityEvent::VaryaStrikeHit {
            source,
            target,
            template: CombatChildTemplate::VaryaStrikeA,
        }
        .into(),
    ];
    tick_messages(&room, &mut state, &events);
    varya::quick_spear(&mut state, source, room.world.tick);
    let ally_grants = |room: &Room, state: &AbilityWireState| {
        let join = state.reconnect_frames(&room.world, &room.scene_views[1], 0);
        [
            Def::SpeedDecayingUsingBuffVar,
            Def::VaryaQuickSpearAvailable,
        ]
        .map(|def| received_grant(&join, wire_id(source).into(), def.as_raw()))
    };
    assert!(ally_grants(&room, &state).iter().all(Option::is_some));
    room.world.entities.set_hp(0, 0.);
    let death = |id, killer| Event::Lifecycle(LifecycleEvent::Death { id, killer });
    tick_messages(&room, &mut state, &[death(source, target)]);
    assert_eq!(ally_grants(&room, &state), [None, None]);

    // Use a declared observer so enemy fog cannot hide either end of the beam.
    let on_target = |room: &Room, state: &AbilityWireState| {
        let mut opening = Vec::new();
        state.append_observer_frames(&room.world, &room.scene_views[1], &mut opening);
        [Def::VaryaBeamDamage, Def::VaryaBeamFx, Def::VaryaStrikeHitA]
            .map(|def| received_grant(&opening, wire_id(target).into(), def.as_raw()))
    };
    let hits = on_target(&room, &state);
    assert!(hits.iter().all(Option::is_some));
    room.world.entities.set_hp(5, 0.);
    tick_messages(&room, &mut state, &[death(target, source)]);
    assert_eq!(on_target(&room, &state), [hits[0], hits[1], None]);
}

#[tokio::test]
async fn varya_death_retires_arc_recursion_without_cancelling_its_controls() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::B, CastTarget::SelfCast);
    for _ in 0..6 {
        mage_tick(&mut room, &mut state);
    }
    let mut snapshot = Vec::new();
    state.arc_recursions[&source].snapshot(room.world.tick, &mut snapshot);
    for def in [
        BuffDefinition::VaryaBControl,
        BuffDefinition::VaryaBComboASwapInIcon,
        BuffDefinition::VaryaBComboAPressable,
        BuffDefinition::VaryaBChargingFx,
    ] {
        let active = snapshot.iter().any(|m| {
            matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == def.as_raw())
        });
        assert!(active, "{def:?}");
    }
    assert!(
        state
            .recasts
            .iter()
            .any(|r| r.caster_id == source && r.slot == AbilitySlot::B)
    );
    varya::quick_spear(&mut state, source, room.world.tick);
    // Housekeeping can also retire a window without a recast event.
    let mut expiring = AbilityWireState::default();
    super::arc_recursion::start(&room.world, &mut expiring, source).unwrap();
    room.world.entities.set_hp(0, 0.);
    let close = Event::Combat(CombatEvent::AbilityOverrideChanged {
        source,
        slot: AbilitySlot::B,
        stage: 0,
        remaining_seconds: 0.,
    });
    let death = Event::Lifecycle(LifecycleEvent::Death {
        id: source,
        killer: room.world.entities[5].id,
    });
    let sent = tick_messages(&room, &mut state, &[close, death]);
    assert!(state.arc_recursions.is_empty());
    assert!(state.recasts.is_empty());
    assert!(varya::take_quick_spear(&mut state, source).is_none());
    assert!(!sent.iter().any(|m| m.is(Opcode::CancelBuff)));

    room.world.tick += 4 * TICK_HZ;
    let mut cleanup = BTreeMap::new();
    super::arc_recursion::tick(&room.world, &mut expiring, &mut cleanup);
    assert!(expiring.arc_recursions.is_empty());
    assert!(cleanup.is_empty());
}

fn aral_ability_frames(room: &mut Room, events: &[Event]) -> AbilityTickFrames {
    let plan = contacts::Plan::prepare(room, events);
    prepare_aral(room, &plan, &[]).abilities
}

fn cancelled_buffs(frames: &AbilityTickFrames, actor: u32) -> impl Iterator<Item = u32> {
    frames
        .cast_and_launch
        .iter()
        .chain(&frames.impact_and_cleanup)
        .flat_map(|(_, batch)| batch)
        .filter_map(Message::buff_mutation)
        .filter(move |b| b.target == actor && b.change == halcyon_protocol::BuffChange::Cancel)
        .map(|b| b.instance)
}

fn open_aral_recast(room: &mut Room, slot: AbilitySlot) -> AbilityTickFrames {
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.world.entities.set_energy(0, 400.);
    mage_cast(room, slot, CastTarget::SelfCast);
    for _ in 0..TICK_HZ {
        let events = room.world.step();
        let frames = aral_ability_frames(room, &events);
        if room.ability_wire.recasts.iter().any(|r| r.slot == slot) {
            return frames;
        }
    }
    panic!("missing recast for {slot:?}");
}

#[tokio::test]
async fn inara_dash_marker_cancels_on_live_close_but_not_on_same_tick_death() {
    for (close, dies) in [(true, false), (true, true), (false, true)] {
        crate::abilities::aral_input_tests::aral(EntityTemplate::Inara, |room, _| {
            let source = room.world.entities[0].id;
            let actor = u32::from(wire_id(source));
            let opening = open_aral_recast(room, AbilitySlot::C);
            let marker = wire_applied(
                &opening,
                actor,
                BuffDefinition::InaraCHasDashAvailable.as_raw(),
            )
            .unwrap();
            let mut events = Vec::new();
            if close {
                events.push(Event::Combat(CombatEvent::AbilityOverrideChanged {
                    source,
                    slot: AbilitySlot::C,
                    stage: 0,
                    remaining_seconds: 0.,
                }));
            }
            if dies {
                events.push(Event::Lifecycle(LifecycleEvent::Death {
                    id: source,
                    killer: room.world.entities[1].id,
                }));
            }
            let frames = aral_ability_frames(room, &events);
            assert!(room.ability_wire.recasts.is_empty());
            let cancels = cancelled_buffs(&frames, actor)
                .filter(|&id| id == marker)
                .count();
            assert_eq!(cancels, usize::from(!dies));
        });
    }
}

#[tokio::test]
async fn amael_death_during_super_punch_windup_retires_both_grants_without_cancels() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Amael, |room, _| {
        let source = room.world.entities[0].id;
        let actor = u32::from(wire_id(source));
        let opening = open_aral_recast(room, AbilitySlot::A);
        let instances = [
            BuffDefinition::AmaelAChargeControl,
            BuffDefinition::AmaelACharging,
        ]
        .map(|def| wire_applied(&opening, actor, def.as_raw()).unwrap());
        let death = room.world.apply_true_damage(source, 100_000.);
        assert!(death.iter().any(
            |e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == source)
        ));
        let frames = aral_ability_frames(room, &death);
        // Randomly drafted allies can hold passive grants of their own.
        assert!(
            !room
                .ability_wire
                .recasts
                .iter()
                .any(|r| r.caster_id == source)
        );
        assert!(
            !room
                .ability_wire
                .sim_buffs
                .keys()
                .any(|&(target, _)| target == source)
        );
        assert!(!cancelled_buffs(&frames, actor).any(|id| instances.contains(&id)));
    });
}

#[tokio::test]
async fn amael_death_reverses_power_once_without_cancelling_charge_or_power_buffs() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Amael.as_raw(), 244, 243);
    let room = shared.lock().unwrap();
    let target = room.world.entities[0].id;
    let actor = u32::from(wire_id(target));
    for removed_first in [false, true] {
        let mut state = AbilityWireState::default();
        let mut removals = Vec::new();
        for (instance, kind) in (9001..).zip([
            SimBuffKind::AmaelChargeControl,
            SimBuffKind::AmaelCharged,
            SimBuffKind::AmaelPowerPoseDamage,
        ]) {
            let grant = Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance,
                    target,
                    source: target,
                    kind,
                    remaining_seconds: 4.,
                    stacks: 1,
                },
            });
            let sent = tick_messages(&room, &mut state, &[grant]);
            if kind == SimBuffKind::AmaelPowerPoseDamage {
                assert!(sent.contains(&amael::power_delta(actor, true)));
            }
            if removed_first {
                removals.push(Event::Combat(CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out: false,
                }));
            }
        }
        assert_eq!(state.sim_buffs.len(), 3);
        removals.push(Event::Lifecycle(LifecycleEvent::Death {
            id: target,
            killer: room.world.entities[5].id,
        }));
        let sent = tick_messages(&room, &mut state, &removals);
        assert!(state.sim_buffs.is_empty());
        assert!(!sent.iter().any(|m| m.is(Opcode::CancelBuff)));
        let reversal = amael::power_delta(actor, false);
        assert_eq!(sent.iter().filter(|m| **m == reversal).count(), 1);
    }
}

#[tokio::test]
async fn field_contact_death_keeps_reims_frost_damage_marker_without_the_slow() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Reim.as_raw(),
        EntityTemplate::Ardan.as_raw(),
        EntityTemplate::Petal.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let actor = u32::from(wire_id(target));
    let frost = Event::HeroAbility(HeroAbilityEvent::ReimFrost {
        source,
        target,
        instance: 9001,
        duration: 2.,
        slow: Some((9003, 1.)),
    });
    room.world.entities.set_hp(5, 0.);
    let death = Event::Lifecycle(LifecycleEvent::Death {
        id: target,
        killer: source,
    });
    for events in [&[frost, death][..], &[]] {
        collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            events,
        );
        let join = state.reconnect_frames(&room.world, &room.scene_views[5], 1);
        assert_eq!(
            received_grant(&join, actor, BuffDefinition::ReimFrostDoT.as_raw()),
            Some(9001)
        );
        assert!(received_grant(&join, actor, BuffDefinition::ReimFrostSlow.as_raw()).is_none());
        room.world.tick += 1;
    }
}

#[tokio::test]
async fn hero_death_drains_buffs_and_reverses_attack_speed_without_cancels() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Rona.as_raw(),
        EntityTemplate::Ardan.as_raw(),
        EntityTemplate::Alpha.as_raw(),
    );
    let room = shared.lock().unwrap();
    let target = room.world.entities[0].id;
    let target_wire = u32::from(wire_id(target));
    let killer = room.world.entities[5].id;
    // The sim can drop the entire status list without individual removals.
    // Both event sequences must reverse the same grant exactly once.
    for removed_first in [false, true] {
        let mut state = AbilityWireState::default();
        let mut events = Vec::new();
        for (instance, definition) in (9001..).zip([
            BuffDefinition::Slow,
            BuffDefinition::Stunned,
            BuffDefinition::AlphaASlow,
            BuffDefinition::BaronASlow,
            BuffDefinition::InaraASlow,
            BuffDefinition::Taunt,
            BuffDefinition::ItemStormcrown,
            BuffDefinition::ItemSprintBootsSprint,
            BuffDefinition::ItemHalcyonChargersSprint,
            BuffDefinition::ItemWarTreadsSpeed,
            BuffDefinition::ItemProtectorContractBarrier,
            BuffDefinition::KoshkaHeroicPerkBloodRush,
            BuffDefinition::ReimFrostSlow,
            BuffDefinition::LyraPortalRecentlyUsed,
            BuffDefinition::GwenSlow,
            BuffDefinition::VaryaQuickSpearAvailable,
            BuffDefinition::InaraCSpeedBoost,
            BuffDefinition::RonaAttackFasterAfterSecondB,
            BuffDefinition::AlphaCoreOverloadStacksBuff,
            BuffDefinition::AlphaCoreOverloadStacksDebuff,
            BuffDefinition::GlaiveAfterburnKnockbackWindUp,
            BuffDefinition::IdrisAEmpoweredAttackAvailable,
        ]) {
            let seconds = if definition == BuffDefinition::ItemStormcrown {
                -1.
            } else {
                4.
            };
            state.sim_buffs.insert(
                (target, instance),
                ActiveSimBuffWire {
                    target_wire,
                    source_wire: target_wire,
                    wire_instance: instance,
                    definition,
                    attribute: (definition == BuffDefinition::RonaAttackFasterAfterSecondB)
                        .then(|| buff_stats::Attribute::attack_speed(0.5)),
                    baron_slow_amount: None,
                    initial_seconds: seconds,
                    timer: super::buff_clock::Timer::new(room.world.tick, seconds, seconds),
                    last_sent_stacks: 1,
                },
            );
            if removed_first {
                events.push(Event::Combat(CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out: false,
                }));
            }
        }
        events.push(Event::Lifecycle(LifecycleEvent::Death {
            id: target,
            killer,
        }));
        let sent = tick_messages(&room, &mut state, &events);
        assert!(state.sim_buffs.is_empty());
        assert!(!sent.iter().any(|m| m.is(Opcode::CancelBuff)));
        let deltas: Vec<_> = sent
            .iter()
            .filter_map(AttributeChange::read)
            .map(|a| (a.actor, a.index, a.value))
            .collect();
        assert_eq!(
            deltas,
            [(target_wire, NativeItemStat::AttackSpeed.wire_index(), -0.5)]
        );
    }
}

#[tokio::test]
async fn same_tick_despawn_suppresses_only_the_buffs_cleared_by_death() {
    let (shared, _rx0, _rx1, _rx_enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Alpha.as_raw(),
        EntityTemplate::Idris.as_raw(),
        EntityTemplate::Varya.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let alpha = room.world.entities[0].id;
    let enemy = room.world.entities[5].id;
    const MAX_WAVE_STEPS: u64 = 60 * TICK_HZ;
    let (despawned, killed) = (0..MAX_WAVE_STEPS)
        .find_map(|_| {
            room.world.step();
            let mut live = room
                .world
                .entities
                .iter_views()
                .filter(|e| e.kind == halcyon_sim::Kind::Minion && e.hp() > 0.);
            Some((live.next()?.id, live.next()?.id))
        })
        .unwrap_or_else(|| {
            panic!(
                "expected a wave with two live minions within {MAX_WAVE_STEPS} steps (tick {}, winner {:?})",
                room.world.tick, room.world.winner
            )
        });
    let buffs = [
        (SimBuffKind::Stun, enemy, BuffDefinition::Stunned, true),
        (SimBuffKind::Slow, enemy, BuffDefinition::Slow, true),
        (SimBuffKind::Slow, alpha, BuffDefinition::AlphaASlow, true),
        // Native f2c=0, like the other crowd control above.
        (SimBuffKind::Silence, enemy, BuffDefinition::Silence, true),
    ];
    // The world drops a dead minion before its buff removals are encoded, so
    // only the death event can tell a kill from any other despawn.
    for (target, died) in [(despawned, false), (killed, true)] {
        let mut granted = Vec::new();
        for (instance, (kind, source, definition, cleared)) in (9001_u32..).zip(buffs) {
            room.world.tick += 1;
            let applied = Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    instance,
                    source,
                    target,
                    kind,
                    remaining_seconds: 5.,
                    stacks: 1,
                },
            });
            tick_messages(&room, &mut state, &[applied]);
            let active = state.sim_buffs.get(&(target, instance)).unwrap();
            assert_eq!(active.definition, definition);
            granted.push((instance, active.wire_instance, definition, cleared));
        }
        room.world.tick += 1;
        room.world.entities.retain(|e| e.id != target);
        assert!(room.world.entities.gameplay_index(target).is_none());
        let mut events: Vec<Event> = granted
            .iter()
            .map(|&(instance, ..)| {
                Event::Combat(CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out: false,
                })
            })
            .collect();
        if died {
            events.push(Event::Lifecycle(LifecycleEvent::Death {
                id: target,
                killer: enemy,
            }));
        }
        let sent = tick_messages(&room, &mut state, &events);
        for (_, wire_instance, definition, cleared) in granted {
            let cancelled = sent.iter().any(|m| {
                m.is(Opcode::CancelBuff)
                    && m.buff_mutation()
                        .is_some_and(|b| b.instance == wire_instance)
            });
            assert_eq!(cancelled, !(died && cleared), "{definition:?} died={died}");
        }
    }
}

#[tokio::test]
async fn death_suppresses_cancel_buff_for_timed_stun() {
    let (shared, _rx0, _rx1, _rx_enemy) = setup_5v5_room_with_two_peers(249, 273, 413);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let target = room.world.entities[0].id;
    let source = room.world.entities[5].id;
    for (instance, hp, cancels) in [(61_u32, 3000., 1), (62, 0., 0)] {
        room.world.entities.set_hp(0, 3000.);
        let applied = Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                instance,
                source,
                target,
                kind: SimBuffKind::Stun,
                remaining_seconds: 1.,
                stacks: 1,
            },
        });
        let removed = Event::Combat(CombatEvent::BuffRemoved {
            target,
            instance,
            timed_out: false,
        });
        room.world.tick += 1;
        collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[applied],
        );
        let granted = state.sim_buffs.get(&(target, instance)).unwrap();
        assert_eq!(granted.definition, BuffDefinition::Stunned);
        let wire_instance = granted.wire_instance;

        room.world.tick += 1;
        room.world.entities.set_hp(0, hp);
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[removed],
        );
        let sent: Vec<_> = frames
            .impact_and_cleanup
            .iter()
            .flat_map(|(_, batch)| batch)
            .filter_map(Message::buff_mutation)
            .filter(|b| b.change == halcyon_protocol::BuffChange::Cancel)
            .map(|b| (b.target, b.instance))
            .collect();
        assert_eq!(
            sent,
            vec![(u32::from(wire_id(target)), wire_instance); cancels],
            "hp {hp}"
        );
        assert!(!state.sim_buffs.contains_key(&(target, instance)));
    }
}

/// Applies and removes one simulated buff. Returns the granted definitions and
/// the number of cancels sent for `target`.
fn sim_buff_round_trip(
    room: &mut Room,
    target: u32,
    source: u32,
    kind: SimBuffKind,
) -> (Vec<u16>, usize) {
    const INSTANCE: u32 = 7100;
    let mut state = AbilityWireState::default();
    let applied = Event::Combat(CombatEvent::BuffApplied {
        projectile: None,
        buff: ActiveSimBuff {
            target,
            source,
            instance: INSTANCE,
            kind,
            remaining_seconds: 1.5,
            stacks: 1,
        },
    });
    let removed = Event::Combat(CombatEvent::BuffRemoved {
        target,
        instance: INSTANCE,
        timed_out: false,
    });
    let target_wire = u32::from(wire_id(target));
    let source_wire = u32::from(wire_id(source));
    let mut definitions = Vec::new();
    let mut cancels = 0;
    for event in [applied, removed] {
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[event],
        );
        for message in frames
            .cast_and_launch
            .iter()
            .chain(&frames.impact_and_cleanup)
            .flat_map(|(_, messages)| messages)
        {
            if let Ok(Fields::BuffApplication(b)) = message.fields()
                && (b.prefix.target, b.prefix.source) == (target_wire, source_wire)
            {
                definitions.push(b.prefix.definition);
            }
            cancels += usize::from(
                message.is(Opcode::CancelBuff)
                    && message
                        .buff_mutation()
                        .is_some_and(|change| change.target == target_wire),
            );
        }
        room.world.tick += 1;
    }
    (definitions, cancels)
}

#[tokio::test]
async fn generic_hit_slows_are_distinct_from_named_ability_slows() {
    let generic = (vec![BuffDefinition::Slow.as_raw()], 1);
    let suppressed = (Vec::new(), 0);
    for (hero, ability, expected) in [
        (
            EntityTemplate::Skye,
            SimBuffKind::SkyeBarrageSlow,
            suppressed.clone(),
        ),
        (
            EntityTemplate::Baron,
            SimBuffKind::BaronMortarSlow,
            suppressed.clone(),
        ),
        (
            EntityTemplate::Kinetic,
            SimBuffKind::KineticA2Slow,
            (vec![BuffDefinition::KineticA2Slow.as_raw()], 1),
        ),
    ] {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(
            hero.as_raw(),
            EntityTemplate::Glaive.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        assert_eq!(
            sim_buff_round_trip(&mut room, target, source, ability),
            expected,
            "{hero:?}"
        );
        assert_eq!(
            sim_buff_round_trip(&mut room, target, source, SimBuffKind::Slow),
            generic,
            "{hero:?}"
        );
    }

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let target = room.world.entities[0].id;
    for (kind, expected) in [(Kind::Crystal, suppressed), (Kind::Tower, generic)] {
        let source = room
            .world
            .entities
            .iter()
            .find(|e| e.kind == kind)
            .unwrap()
            .id;
        assert_eq!(
            sim_buff_round_trip(&mut room, target, source, SimBuffKind::Slow),
            expected,
            "{kind:?}"
        );
    }
}

#[tokio::test]
async fn baron_mortar_slow_emits_only_its_named_definition() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Baron.as_raw(),
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let instance = 7101;
    let frames = collect_tick_frames(
        &room.world,
        &mut AbilityWireState::default(),
        &room.seats,
        &room.scene_views,
        &[
            Event::HeroAbility(HeroAbilityEvent::BaronMortarSlow {
                source,
                target,
                instance,
                seconds: 1.5,
                amount: 0.4,
            }),
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target,
                    source,
                    instance,
                    kind: SimBuffKind::Slow,
                    remaining_seconds: 1.5,
                    stacks: 1,
                },
            }),
        ],
    );
    let definitions: Vec<_> = frames
        .cast_and_launch
        .iter()
        .chain(&frames.impact_and_cleanup)
        .flat_map(|(_, messages)| messages)
        .filter_map(|message| match message.fields() {
            Ok(Fields::BuffApplication(b)) if b.prefix.target == u32::from(wire_id(target)) => {
                Some(b.prefix.definition)
            }
            _ => None,
        })
        .collect();
    assert_eq!(definitions, [BuffDefinition::BaronASlow.as_raw()]);
}

#[tokio::test]
async fn aral_mortar_slow_requires_a_visible_or_declared_dead_caster() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Baron, |room, _| {
        let source = room.world.entities[0].id;
        let target = room.world.entities[1].id;
        let mut state = AbilityWireState::default();
        let event = HeroAbilityEvent::BaronMortarSlow {
            source,
            target,
            instance: 7101,
            seconds: 2.2,
            amount: 0.1,
        };
        tick_messages(room, &mut state, &[event.into()]);
        let restored = |room: &Room| {
            state
                .reconnect_frames(&room.world, &room.scene_views[0], 1)
                .iter()
                .any(|m| {
                    matches!(m.fields(), Ok(Fields::BuffApplication(b))
                    if b.prefix.definition == BuffDefinition::BaronASlow.as_raw()
                        && b.prefix.source == u32::from(wire_id(source))
                        && b.prefix.target == u32::from(wire_id(target)))
                })
        };
        assert!(restored(room));
        room.world
            .entities
            .set_position(0, Position { x: -90., y: 0. });
        assert!(!room.world.visible_index(1, 0));
        assert!(!restored(room));
        room.world.entities.set_hp(0, 0.);
        assert!(restored(room));
        room.scene_views[0].release_effect(source);
        assert!(!restored(room));
    });
}

#[tokio::test]
async fn true_sight_after_caster_death_requires_both_actors_at_impact() {
    for hero in [EntityTemplate::Gwen, EntityTemplate::Celeste] {
        crate::abilities::aral_input_tests::aral(hero, |room, _| {
            let source = room.world.entities[0].id;
            let target = room.world.entities[1].id;
            room.world
                .entities
                .set_position(0, Position { x: -90., y: 0. });
            room.world
                .entities
                .set_position(2, Position { x: 2., y: 4. });
            assert!(!room.world.visible_index(1, 0));
            assert!(room.world.visible_index(0, 1));
            let event = if hero == EntityTemplate::Gwen {
                HeroAbilityEvent::GwenBuckshotSight {
                    source,
                    target,
                    duration: 3.,
                }
            } else {
                HeroAbilityEvent::CelesteJuliasLightSight {
                    source,
                    target,
                    duration: 3.,
                }
            };
            contacts::Plan::prepare(room, &[Event::HeroAbility(event)]);
            room.world.entities.set_hp(0, 0.);
            room.world.tick += TICK_HZ;
            for team in [0, 1] {
                let mut restored = Vec::new();
                room.ability_wire.resume_sight(
                    &room.world,
                    &room.scene_views[0],
                    Some(team),
                    &mut restored,
                );
                if team == 1 {
                    assert!(restored.is_empty(), "{hero:?} unseen by victim's team");
                } else {
                    assert_eq!(restored.len(), 2);
                    assert!(restored.iter().any(|m| matches!(m.fields(),
                        Ok(Fields::BuffApplication(app))
                            if app.prefix.definition == BuffDefinition::GloballyVisibleTrueSight.as_raw()
                                && app.prefix.duration() == 2.
                    )));
                }
            }
        });
    }
}

#[tokio::test]
async fn buckshot_sight_survives_only_a_declared_casters_death() {
    crate::abilities::aral_input_tests::aral(EntityTemplate::Gwen, |room, _| {
        let source = room.world.entities[0].id;
        let target = room.world.entities[1].id;
        contacts::Plan::prepare(
            room,
            &[Event::HeroAbility(HeroAbilityEvent::GwenBuckshotSight {
                source,
                target,
                duration: 3.,
            })],
        );
        let sight = |room: &Room, view: &View, team| {
            let mut batch = Vec::new();
            room.ability_wire
                .resume_sight(&room.world, view, team, &mut batch);
            batch
                .iter()
                .map(|m| {
                    let Ok(Fields::BuffApplication(b)) = m.fields() else {
                        panic!("sight grant")
                    };
                    assert_eq!(b.prefix.source, u32::from(wire_id(source)));
                    assert_eq!(b.prefix.target, u32::from(wire_id(target)));
                    (b.prefix.definition, b.prefix.instance, b.prefix.duration())
                })
                .collect::<Vec<_>>()
        };
        room.world.tick += TICK_HZ;
        let expected = sight(room, &room.scene_views[0], Some(1));
        assert_eq!(
            expected
                .iter()
                .map(|&(def, _, rem)| (def, rem))
                .collect::<Vec<_>>(),
            [
                (BuffDefinition::GloballyVisibleTrueSight.as_raw(), 2.),
                (BuffDefinition::ShowGloballyVisible.as_raw(), 2.),
            ]
        );
        room.world
            .entities
            .set_position(0, Position { x: -90., y: 0. });
        assert!(sight(room, &room.scene_views[0], Some(1)).is_empty());
        room.world.entities.set_hp(0, 0.);
        room.world.tick += 1;
        reveal::collect(
            &room.world,
            &mut room.ability_wire,
            &room.scene_views,
            &[],
            &mut AbilityTickFrames::default(),
        );
        for team in [Some(1), None] {
            let restored = sight(room, &room.scene_views[0], team);
            assert_eq!(restored.len(), expected.len());
            for ((def, id, rem), &(original, instance, _)) in restored.into_iter().zip(&expected) {
                assert_eq!((def, id), (original, instance));
                assert!((rem - 1.95).abs() < 0.001);
            }
        }
        let mut partial = View::default();
        partial.declarations(&room.spawn_view(None));
        partial.release_effect(source);
        assert!(sight(room, &partial, None).is_empty());
        room.world.entities.set_hp(1, 0.);
        assert!(sight(room, &room.scene_views[0], None).is_empty());
    });
}

#[tokio::test]
async fn allocated_slows_replace_only_their_own_fallback_on_reconnect_and_attach() {
    use BuffDefinition::{BaronASlow, Slow};
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Baron.as_raw(),
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    room.world.tick = 40 * TICK_HZ;
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let aim = CastTarget::Point(room.world.entities.position(5));
    let slows = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(b)) if b.prefix.target == u32::from(wire_id(target)) => {
                    let def = BuffDefinition::from_raw(b.prefix.definition)?;
                    matches!(def, BaronASlow | Slow).then_some((def, b.prefix.instance))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut state = AbilityWireState::default();
    mage_cast(&mut room, AbilitySlot::A, aim);
    let mut live = Vec::new();
    for _ in 0..2 * TICK_HZ {
        let events = room.world.step();
        live.extend(slows(&tick_messages(&room, &mut state, &events)));
        if !live.is_empty() {
            break;
        }
    }
    assert!(matches!(live.as_slice(), [(BaronASlow, _)]), "{live:?}");
    let opening = room.spawn_view(None);
    let mut view = View::default();
    view.declarations_at(&opening, room.world.tick);
    let check = |state: &AbilityWireState, opening: &[Message], expected: &[_]| {
        let mut rejoin = opening.to_vec();
        state.append_reconnect_frames(&room.world, 1, &mut rejoin);
        assert_eq!(slows(&rejoin), expected);
        let mut observer = opening.to_vec();
        state.append_observer_frames(&room.world, &view, &mut observer);
        assert_eq!(slows(&observer), expected);
    };
    check(&state, &opening, &live);
    // The current sim tags mortar separately. Also exercise the generic
    // movement fallback at the same simulation handle.
    let mut mortar = room
        .world
        .active_actor_buffs(target)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::BaronMortarSlow)
        .unwrap();
    mortar.kind = SimBuffKind::Slow;
    let mut generic = opening.clone();
    crate::replication::mirror::encode_active_sim_buff(&mortar, &mut generic);
    assert_eq!(slows(&generic), [(Slow, mortar.instance)]);
    check(&state, &generic, &live);

    let zero = ActiveSimBuff {
        source,
        target,
        instance: 0,
        kind: SimBuffKind::Slow,
        remaining_seconds: 2.,
        stacks: 2,
    };
    let mut state = AbilityWireState::default();
    let live = tick_messages(
        &room,
        &mut state,
        &[Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: zero,
        })],
    );
    let allocated = slows(&live);
    assert!(matches!(allocated.as_slice(), [(Slow, id)] if *id != 0));
    let mut fallback = opening;
    crate::replication::mirror::encode_active_sim_buff(&zero, &mut fallback);
    assert_eq!(slows(&fallback), [(Slow, 0)]);
    check(&state, &fallback, &allocated);
    let mut filtered = fallback.clone();
    state.replace_and_extend(room.world.tick, &mut filtered, Vec::new());
    assert_eq!(filtered, fallback);
    state.replace_and_extend(room.world.tick, &mut fallback, live);
    assert!(
        !fallback
            .iter()
            .any(|m| m.buff_stack().is_some_and(|s| s.instance == 0))
    );
}

#[tokio::test]
async fn ordinary_speed_grants_survive_on_heroes_with_named_boosts() {
    use SimBuffKind::{BaronJumpJetsHaste, MoveSpeedBoost, TonyASpeedBoostAndDamage};
    let grant = |hero: EntityTemplate, kind, ally: bool| {
        let (shared, _, _, _) = setup_5v5_room_with_two_peers(
            hero.as_raw(),
            EntityTemplate::Glaive.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let target = room.world.entities[usize::from(ally)].id;
        sim_buff_round_trip(&mut room, target, source, kind)
    };
    let named = |definition: BuffDefinition| (vec![definition.as_raw()], 1);

    for hero in [
        EntityTemplate::Baron,
        EntityTemplate::Tony,
        EntityTemplate::Rona,
        EntityTemplate::Varya,
    ] {
        assert_eq!(
            grant(hero, MoveSpeedBoost, false),
            named(BuffDefinition::FlatSpeedBoost),
            "{hero:?}"
        );
        assert_eq!(
            grant(hero, MoveSpeedBoost, true),
            named(BuffDefinition::FlatSpeedBoost),
            "{hero:?} on an ally"
        );
    }
    assert_eq!(
        grant(EntityTemplate::Glaive, MoveSpeedBoost, false),
        named(BuffDefinition::FlatSpeedBoost)
    );
    assert_eq!(
        grant(EntityTemplate::Baron, BaronJumpJetsHaste, false),
        named(BuffDefinition::BaronBQuickAttackAvailable)
    );
    assert_eq!(
        grant(EntityTemplate::Tony, TonyASpeedBoostAndDamage, false),
        named(BuffDefinition::TonyASpeedBoostAndDamage)
    );
}

/// Runs one tick and returns every message it sends, in either stage.
fn tick_messages(room: &Room, state: &mut AbilityWireState, events: &[Event]) -> Vec<Message> {
    let frames = collect_tick_frames(&room.world, state, &room.seats, &room.scene_views, events);
    frames
        .cast_and_launch
        .into_iter()
        .chain(frames.impact_and_cleanup)
        .flat_map(|(_, messages)| messages)
        .collect()
}

/// `(position in its batch, message)` of every energy change in the cast stage.
fn cast_energy_changes(frames: &AbilityTickFrames, actor: u32) -> Vec<(usize, &Message)> {
    use halcyon_protocol::{ActorResource, ResourceChange};
    frames
        .cast_and_launch
        .iter()
        .flat_map(|(_, batch)| batch.iter().enumerate())
        .filter(|(_, m)| {
            ResourceChange::read(m)
                .is_some_and(|c| c.actor == actor && c.index == ActorResource::Energy.raw())
        })
        .collect()
}

#[tokio::test]
async fn rise_release_debit_leads_its_cast_frame() {
    use halcyon_protocol::{ActorResource, ResourceChange};
    const COST: f32 = 55.;
    for hero in [EntityTemplate::Skaarf, EntityTemplate::Skye] {
        let (shared, _owner, _ally, _enemy) =
            setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let room = shared.lock().unwrap();
        assert!(room.world.is_5v5_enabled());
        let source = room.world.entities[0].id;
        let actor = u32::from(wire_id(source));
        let released = Event::Combat(CombatEvent::CastReleased {
            source,
            slot: AbilitySlot::A,
            target: CastTarget::Point(room.world.entities.position(5)),
            energy_spent: Some(COST),
        });
        let mut state = AbilityWireState::default();
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[released],
        );
        let debit = ResourceChange {
            actor,
            value: -COST,
            index: ActorResource::Energy.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        assert_eq!(
            cast_energy_changes(&frames, actor),
            [(0, &debit)],
            "{hero:?}"
        );
        assert_eq!(state.deferred_energy(source), 0.);
    }
}

#[tokio::test]
async fn blitz_release_sets_energy_for_controller_owned_primaries() {
    use halcyon_protocol::{ActorResource, ResourceChange};
    const REMAINING: f32 = 1_500.;
    for hero in [
        EntityTemplate::Skye,
        EntityTemplate::Lyra,
        EntityTemplate::Amael,
    ] {
        let (shared, _owner, _ally, _enemy) =
            setup_room_with_two_peers(KnownQueue::BlitzBotsSolo, hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        assert!(!room.world.is_5v5_enabled());
        room.world.entities.set_energy(0, REMAINING);
        assert!(REMAINING < room.world.entities.max_energy(0));
        let source = room.world.entities[0].id;
        let actor = u32::from(wire_id(source));
        let released = Event::Combat(CombatEvent::CastReleased {
            source,
            slot: AbilitySlot::A,
            target: CastTarget::Point(room.world.entities.position(3)),
            energy_spent: Some(55.),
        });
        let mut state = AbilityWireState::default();
        let frames = collect_tick_frames(
            &room.world,
            &mut state,
            &room.seats,
            &room.scene_views,
            &[released],
        );
        let bar = ResourceChange {
            actor,
            value: REMAINING,
            index: ActorResource::Energy.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message();
        let sent: Vec<_> = cast_energy_changes(&frames, actor)
            .into_iter()
            .map(|(_, m)| m)
            .collect();
        assert_eq!(sent, [&bar], "{hero:?}");
        assert_eq!(state.deferred_energy(source), 0.);
    }
}

fn cleared_override_keys(messages: &[Message]) -> Vec<u32> {
    messages
        .iter()
        .filter(|m| m.is(Opcode::ClearAbilityOverride))
        .map(|m| {
            ClearAbilityOverrideBody::read_with_padding(&m.body)
                .unwrap()
                .0
                .key
        })
        .collect()
}

#[tokio::test]
async fn lance_empowered_attack_ends_without_clearing_its_overrides() {
    const INSTANCE: u32 = 7200;
    const SECONDS: f32 = 2.;
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Ending {
        Consumed,
        Expired,
        Died,
    }

    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Lance.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Glaive.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let lance = room.world.entities[0].id;
    let killer = room.world.entities[5].id;
    for ending in [Ending::Consumed, Ending::Expired, Ending::Died] {
        let mut state = AbilityWireState::default();
        let granted = tick_messages(
            &room,
            &mut state,
            &[Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    target: lance,
                    source: lance,
                    instance: INSTANCE,
                    kind: SimBuffKind::EmpowerAttacks,
                    remaining_seconds: SECONDS,
                    stacks: 1,
                },
            })],
        );
        assert!(granted.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.definition
                == BuffDefinition::LanceEmpoweredAutoattackAvailable.as_raw()
        )));
        let overrides: Vec<_> = granted
            .iter()
            .filter(|m| m.is(Opcode::OverrideAbility))
            .map(|m| {
                let (b, _) = OverrideAbilityBody::read_with_padding(&m.body).unwrap();
                (b.key, b.replacement)
            })
            .collect();
        assert_eq!(overrides, [(8, 3), (9, 3), (10, 3)]);
        assert_eq!(state.active_aa_override_selector(lance), Some(3));

        room.world.tick += if ending == Ending::Expired {
            seconds_to_ticks(SECONDS)
        } else {
            1
        };
        let removed = |timed_out| {
            Event::Combat(CombatEvent::BuffRemoved {
                target: lance,
                instance: INSTANCE,
                timed_out,
            })
        };
        let event = match ending {
            Ending::Consumed => removed(false),
            Ending::Expired => removed(true),
            Ending::Died => Event::Lifecycle(LifecycleEvent::Death { id: lance, killer }),
        };
        let ended = tick_messages(&room, &mut state, &[event]);
        assert_eq!(cleared_override_keys(&ended), [0_u32; 0], "{ending:?}");
        assert_eq!(state.active_aa_override_selector(lance), None, "{ending:?}");
        // An expiry stays local to the client. Only an early end is cancelled.
        if ending != Ending::Died {
            assert_eq!(
                ended.iter().filter(|m| m.is(Opcode::CancelBuff)).count(),
                usize::from(ending == Ending::Consumed),
                "{ending:?}"
            );
        }
        assert!(!ended.iter().any(|m| m.is(Opcode::TimeoutBuff)));
    }
}

#[tokio::test]
async fn ringo_and_glaive_still_clear_their_attack_overrides() {
    const INSTANCE: u32 = 7201;
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(
        EntityTemplate::Glaive.as_raw(),
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Lance.as_raw(),
    );
    let room = shared.lock().unwrap();
    let glaive = room.world.entities[0].id;
    let ringo = room.world.entities[1].id;
    let mut state = AbilityWireState::default();
    let double_down = |attack_target| {
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: ringo,
            instance: 55,
            attack_target,
        })
    };
    let grant = [
        Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                target: glaive,
                source: glaive,
                instance: INSTANCE,
                kind: SimBuffKind::GlaiveAfterburnEmpower,
                remaining_seconds: 3.,
                stacks: 1,
            },
        }),
        double_down(None),
    ];
    tick_messages(&room, &mut state, &grant);
    assert_eq!(state.active_aa_override_selector(glaive), Some(1));
    assert_eq!(state.active_aa_override_selector(ringo), Some(3));

    let view = &room.scene_views[0];
    let mut expected = state.reconnect_frames(&room.world, view, room.world.entities[0].team);
    assert!(expected.iter().any(|m| m.is(Opcode::OverrideAbility)));
    expected.retain(|m| !m.is(Opcode::OverrideAbility));
    assert!(expected.contains(&attack_range_change(
        u32::from(wire_id(glaive)),
        halcyon_data::ability_profiles::GLAIVE_AFTERBURN_RANGE_BONUS,
    )));
    assert!(
        expected
            .iter()
            .any(|m| matches!(m.fields(), Ok(Fields::BuffApplication(b))
        if b.prefix.definition == BuffDefinition::RingoDoubleDownCritNext.as_raw()))
    );
    let mut observer = Vec::new();
    state.append_observer_frames(&room.world, view, &mut observer);
    assert_eq!(observer, expected);

    let consumed = Event::Combat(CombatEvent::BuffRemoved {
        target: glaive,
        instance: INSTANCE,
        timed_out: false,
    });
    let ended = tick_messages(&room, &mut state, &[consumed]);
    assert_eq!(cleared_override_keys(&ended), [1, 9, 10, 11]);
    let ended = tick_messages(&room, &mut state, &[double_down(Some(glaive))]);
    assert_eq!(cleared_override_keys(&ended), [3, 8, 9, 10]);

    // Death takes the same path for both heroes.
    tick_messages(&room, &mut state, &grant);
    for (id, keys) in [(glaive, [1, 9, 10, 11]), (ringo, [3, 8, 9, 10])] {
        let death = Event::Lifecycle(LifecycleEvent::Death { id, killer: 6 });
        let ended = tick_messages(&room, &mut state, &[death]);
        assert_eq!(cleared_override_keys(&ended), keys);
        assert_eq!(state.active_aa_override_selector(id), None);
    }
}

#[tokio::test]
async fn aral_boomstick_reconnect_keeps_one_timer_until_the_original_deadline() {
    let (_rooms, shared, _, _streams) = crate::abilities::tests::aral_streams(EntityTemplate::Gwen);
    let mut room = shared.lock().unwrap();
    let world = &mut room.world;
    world
        .select_hero(0, "Gwen", halcyon_data::GameData::builtin())
        .unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world.set_external_bot_driver(true);
    world.tick = 30 * TICK_HZ;
    let target = world.practice_spawn_dummy(world.entities.position(0));
    assert_eq!(world.gwen_boomstick_remaining_ticks(1), Some(0));
    world
        .command(1, halcyon_sim::Command::Attack(target))
        .unwrap();
    for _ in 0..2 * TICK_HZ {
        world.step();
        if !world.gwen_boomstick_ready(1) {
            break;
        }
    }
    world.command(1, halcyon_sim::Command::Stop).unwrap();
    let ticks = world.gwen_boomstick_remaining_ticks(1).unwrap();
    assert!(ticks > 10);
    let deadline = world.tick + ticks;
    world.tick = deadline - 10;
    assert_eq!(world.gwen_boomstick_remaining_ticks(1), Some(10));
    let mut opening = vec![messages::spawn(world.entities.view(0), &[], None)];
    messages::append_hero_snapshot(&mut opening, world, world.entities.view(0));
    let timers = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|message| match message.fields().ok()? {
                Fields::BuffApplication(b)
                    if b.prefix.definition == BuffDefinition::GwenPerkTimer.as_raw() =>
                {
                    Some(b.prefix)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let [mut expected] = timers(&opening)[..] else {
        panic!("one periodic timer")
    };
    expected.duration_bits = 0x3800; // 10 ticks at 20 Hz, binary16 0.5
    AbilityWireState::default().append_reconnect_frames(
        world,
        world.entities[0].team,
        &mut opening,
    );
    assert_eq!(timers(&opening), [expected]);
    world.tick = deadline;
    assert!(world.gwen_boomstick_ready(1));
    let mut ready = Vec::new();
    messages::append_hero_snapshot(&mut ready, world, world.entities.view(0));
    assert!(timers(&ready).is_empty());
}

#[tokio::test]
async fn shimmer_detach_only_cancels_a_live_host_grant() {
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Idris.as_raw(),
        EntityTemplate::Lorelai.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    for (index, definition) in [
        (1, BuffDefinition::IdrisCAttachedAlly),
        (5, BuffDefinition::IdrisCAttachedEnemy),
    ] {
        let host = room.world.entities[index].id;
        let center = room.world.entities.position(index);
        for died in [false, true] {
            let mut state = AbilityWireState::default();
            let attach = HeroAbilityEvent::IdrisAttach {
                source,
                host,
                origin: center,
                center,
                hostile: index == 5,
                duration: 1.,
                heal_fraction: 0.,
            };
            let grants = tick_messages(&room, &mut state, &[attach.into()]);
            let instance = |def: BuffDefinition| {
                grants
                    .iter()
                    .find_map(|m| match m.fields().ok()? {
                        Fields::BuffApplication(b) if b.prefix.definition == def.as_raw() => {
                            Some(b.prefix.instance)
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let host_instance = instance(definition);
            if died {
                room.world.tick += 1;
                let death = LifecycleEvent::Death {
                    id: host,
                    killer: source,
                };
                tick_messages(&room, &mut state, &[death.into()]);
                let mut resumed = Vec::new();
                shimmer_strike::resume(&room.world, &state, &|_| true, &mut resumed);
                assert!(!resumed.iter().any(|m| matches!(m.fields(),
                    Ok(Fields::BuffApplication(b)) if b.prefix.instance == host_instance)));
            }
            room.world.tick += 1;
            let detach = HeroAbilityEvent::IdrisDetach {
                source,
                host,
                center,
                aim: None,
                cooldown: 60.,
            };
            let batch = tick_messages(&room, &mut state, &[detach.into()]);
            let cancels = |id, instance| {
                batch
                    .iter()
                    .filter(|m| {
                        m.buff_mutation().is_some_and(|b| {
                            b.target == u32::from(wire_id(id))
                                && b.instance == instance
                                && b.change == BuffChange::Cancel
                        })
                    })
                    .count()
            };
            assert_eq!(cancels(host, host_instance), usize::from(!died));
            assert_eq!(cancels(source, instance(BuffDefinition::IdrisCAttached)), 1);
            assert_eq!(
                batch
                    .iter()
                    .filter(|m| m.is(Opcode::ModifyCooldown))
                    .count(),
                1
            );
        }
    }
}

#[tokio::test]
async fn shimmer_strike_detach_stamina_resumes_until_expiry_death_or_reattach() {
    let (shared, ..) = setup_5v5_room_with_two_peers(
        EntityTemplate::Idris.as_raw(),
        EntityTemplate::Lorelai.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    let source = room.world.entities[0].id;
    let host = room.world.entities[1].id;
    let center = room.world.entities.position(1);
    let attach = || {
        Event::HeroAbility(HeroAbilityEvent::IdrisAttach {
            source,
            host,
            origin: center,
            center,
            hostile: false,
            duration: 1.,
            heal_fraction: 0.,
        })
    };
    let stamina = |messages: &[Message]| {
        messages
            .iter()
            .filter_map(|m| match m.fields().ok()? {
                Fields::BuffApplication(b)
                    if b.prefix.target == u32::from(wire_id(source))
                        && b.prefix.definition == BuffDefinition::IdrisStaminaPaused.as_raw() =>
                {
                    Some(b.prefix)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let resume = |room: &Room, state: &AbilityWireState| {
        let view = &room.scene_views[0];
        let player = state.reconnect_frames(&room.world, view, room.world.entities[0].team);
        let mut observer = Vec::new();
        state.append_observer_frames(&room.world, view, &mut observer);
        assert_eq!(stamina(&player), stamina(&observer));
        stamina(&player)
    };
    let death = Event::Lifecycle(LifecycleEvent::Death {
        id: source,
        killer: room.world.entities[5].id,
    });
    for ending in [None, Some(death), Some(attach())] {
        let mut state = AbilityWireState::default();
        tick_messages(&room, &mut state, &[attach()]);
        room.world.tick += TICK_HZ;
        let detach = Event::HeroAbility(HeroAbilityEvent::IdrisDetach {
            source,
            host,
            center,
            aim: None,
            cooldown: 60.,
        });
        let live = stamina(&tick_messages(&room, &mut state, &[detach]));
        assert_eq!(live.len(), 1);
        if let Some(event) = ending {
            room.world.tick += 5;
            let next = stamina(&tick_messages(&room, &mut state, &[event]));
            assert_eq!(resume(&room, &state), next);
            assert!(next.iter().all(|b| b.instance != live[0].instance));
        } else {
            room.world.tick += 10;
            let restored = resume(&room, &state);
            assert_eq!(restored.len(), 1);
            assert_eq!(restored[0].instance, live[0].instance);
            assert_eq!(restored[0].duration_bits, 0x3ecc);
            room.world.tick += 34;
            assert!(resume(&room, &state).is_empty());
        }
    }
}

#[tokio::test]
async fn idris_shimmer_strike_and_lorelai_untargetability_are_independent() {
    use halcyon_sim::Command;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Scenario {
        WaterwallOnly,
        ShimmerOnly,
        Overlap,
        EarlyLeap,
    }
    use Scenario::*;
    for scenario in [WaterwallOnly, ShimmerOnly, Overlap, EarlyLeap] {
        let waterwall = scenario != ShimmerOnly;
        let shimmer = scenario != WaterwallOnly;
        let (shared, _, _, _) = setup_room_with_two_peers(
            KnownQueue::BlitzBotsSolo,
            EntityTemplate::Idris.as_raw(),
            EntityTemplate::Lorelai.as_raw(),
            EntityTemplate::Ringo.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        let idris = room.world.entities[0].id;
        let lorelai = room.world.entities[1].id;
        let mut state = AbilityWireState::default();
        let cast = |target| Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Entity(target),
        };
        let advance = |room: &mut Room, state: &mut AbilityWireState, ticks| {
            let mut grants = Vec::new();
            for _ in 0..ticks {
                let events = room.world.step();
                for message in tick_messages(room, state, &events) {
                    if let Ok(Fields::BuffApplication(buff)) = message.fields()
                        && buff.prefix.target == u32::from(wire_id(idris))
                    {
                        grants.push(buff.prefix.definition);
                    }
                }
            }
            grants
        };
        if waterwall {
            room.world.entities.set_ability_ranks(1, [0, 0, 1]);
            room.world
                .set_named_talent(
                    lorelai,
                    Some(("Talent_Lorelai_TalentC", std::num::NonZeroU8::MIN)),
                    halcyon_data::GameData::builtin(),
                )
                .unwrap();
            room.world.command(lorelai, cast(idris)).unwrap();
        }
        let mut grants = advance(&mut room, &mut state, TICK_HZ);
        if shimmer {
            room.world.entities.set_ability_ranks(0, [0, 0, 1]);
            room.world.command(idris, cast(lorelai)).unwrap();
        }
        grants.extend(advance(&mut room, &mut state, TICK_HZ));
        assert!(room.world.entities.visibility_state(0).untargetable);
        let count = |def: BuffDefinition| grants.iter().filter(|&&d| d == def.as_raw()).count();
        for def in [
            BuffDefinition::IdrisCAttachmentHandler,
            BuffDefinition::IdrisCAttached,
            BuffDefinition::Invulnerable,
            BuffDefinition::IdrisCAttachedLeapModal,
        ] {
            assert_eq!(count(def), usize::from(shimmer), "{scenario:?} {def:?}");
        }
        assert_eq!(count(BuffDefinition::Untargetable), usize::from(waterwall));
        let generic = |room: &Room| {
            room.world
                .active_actor_buffs(idris)
                .iter()
                .any(|buff| buff.kind == SimBuffKind::Untargetable)
        };
        assert_eq!(generic(&room), waterwall);
        if scenario == EarlyLeap {
            // An early leap leaves Waterwall's shorter grant intact.
            mage_cast(
                &mut room,
                AbilitySlot::C,
                CastTarget::Point(Position { x: 10., y: 0. }),
            );
            advance(&mut room, &mut state, 1);
            assert!(!state.shimmer.contains_key(&idris));
            assert!(generic(&room));
            assert!(room.world.entities.visibility_state(0).untargetable);
        }
        // At four seconds Waterwall's talent has expired, but a full
        // ally attachment started one second later is still active.
        advance(&mut room, &mut state, 2 * TICK_HZ);
        assert!(!generic(&room), "{scenario:?}");
        assert_eq!(
            room.world.entities.visibility_state(0).untargetable,
            matches!(scenario, ShimmerOnly | Overlap),
            "{scenario:?}"
        );
        assert!(
            !state
                .sim_buffs
                .values()
                .any(|buff| buff.definition == BuffDefinition::Untargetable)
        );
        advance(&mut room, &mut state, TICK_HZ);
        assert!(!room.world.entities.visibility_state(0).untargetable);
    }
}

#[tokio::test]
async fn fold_varya_cast_energy_leaves_the_same_tick_chain_debit_to_its_delta() {
    let (shared, _owner, _ally, _enemy) = setup_room_with_two_peers(
        KnownQueue::BlitzBotsSolo,
        EntityTemplate::Varya.as_raw(),
        244,
        243,
    );
    let mut room = shared.lock().unwrap();
    room.world.entities.set_max_energy(0, 1_400.);
    room.world.entities.set_energy(0, 954.7);
    let varya = room.world.entities[0].id;
    let spent = [Event::HeroAbility(HeroAbilityEvent::VaryaChainSpent {
        source: varya,
        amount: 170.,
    })];
    let restored = restored_energy(&spent)[&varya];
    let mut batch = Vec::new();
    append_blitz_energy_set(
        &room.world,
        room.world.entities.view(0),
        u32::from(wire_id(varya)),
        AbilitySlot::C,
        restored,
        &mut batch,
    );
    let set = halcyon_protocol::ResourceChange::read(&batch[0]).unwrap();
    assert_eq!(set.set_mode, 1);
    assert!((set.value - 170. - 954.7).abs() < 0.01, "{}", set.value);
}

#[tokio::test]
async fn fold_arcane_fire_buff_lasts_as_long_as_its_ranked_burn() {
    let (shared, _owner, _ally, _enemy) =
        setup_room_with_two_peers(KnownQueue::BlitzBotsSolo, 244, 243, 243);
    let room = shared.lock().unwrap();
    assert_eq!(arcane_fire_burn(&room.world, 1), (5.0, 5.0));
    assert_eq!(arcane_fire_burn(&room.world, 4), (6.5, 5.0));
}
