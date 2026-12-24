use super::*;
use crate::replication::messages;
use halcyon_protocol::{
    BuffApplication, BuffDefinition, BuffPrefix, EntitySpawnBody, Fields, HeroDeathState,
    HeroSpawnBody, ItemGrantBody, ReplayReader, WorldClockBody,
};
use halcyon_sim::{BasicItem, Kind, TICK_HZ};
use halcyon_types::{MatchHost, Reservation};
use tokio::sync::watch;

pub(super) fn control_scene(room: &mut crate::Room) -> Batch {
    let mut out = Vec::new();
    for message in [
        Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
        halcyon_protocol::ConfirmSceneOwnerBody {
            actor: 1500,
            flag: 1,
        }
        .encode_padded(),
    ] {
        out.extend(room.receive(0, 0, message).unwrap());
    }
    out
}

fn check_scout_camera(
    room: &mut crate::Room,
    mut rx: mpsc::Receiver<crate::transport::Delivery>,
    solo_rise: bool,
) {
    use halcyon_sim::{AralStarter, Command};
    let player = room.players[0];
    let generation = room.seats[0].gameplay_peer().unwrap().generation;
    room.world.tick = 30 * TICK_HZ;
    let point = room.world.entities.position(0);
    room.world
        .command(
            1,
            Command::DeployVisionTotem {
                point,
                instance: AralStarter::VisionTotem.grant().instance,
            },
        )
        .unwrap();
    let wire = u32::from(messages::wire_id(
        room.world
            .vision_devices()
            .find(|d| d.owner == 1)
            .unwrap()
            .id,
    ));
    let effects = keyframe::SharedEffects::default();
    let mut live = Vec::new();
    for age in [0, 2 * TICK_HZ] {
        room.world.tick = 30 * TICK_HZ + age;
        room.tick();
        let batch = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(crate::transport::Delivery::into_records)
            .collect::<Batch>();
        effects.lock().observe(room.world.tick, &batch);
        live.extend(batch);
    }
    let controls = |batch: &[Message]| {
        batch
            .iter()
            .filter_map(|m| {
                let Fields::BuffApplication(app) = m.fields().ok()? else {
                    return None;
                };
                (app.prefix.target == wire).then_some((app.prefix, app.extras, m.body.len()))
            })
            .collect::<Vec<_>>()
    };
    let expected = controls(&live);
    let reference =
        aral::fixtures::packets(include_str!("../../modes/aral/fixtures/aral_scout_cam.tsv"));
    assert_eq!(expected.len(), 2);
    for ((prefix, extras, _), sample) in expected.iter().zip([&reference[2], &reference[6]]) {
        let Fields::BuffApplication(recorded) = sample.fields().unwrap() else {
            panic!()
        };
        assert_eq!(prefix.definition, recorded.prefix.definition);
        assert_eq!(prefix.duration_bits, recorded.prefix.duration_bits);
        assert_eq!(prefix.source, 1500);
        assert!(extras.is_none());
    }
    let assert_snapshot = |batch: &[Message], expected: &[(BuffPrefix, _, usize)]| {
        let declarations = batch
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .filter_map(|m| EntitySpawnBody::read_padded(&m.body).ok())
            .filter(|(body, _)| body.actor == wire)
            .count();
        assert_eq!(declarations, 1);
        let camera_hp = batch
            .iter()
            .filter_map(halcyon_protocol::ResourceChange::read)
            .filter(|r| r.actor == wire && r.resource() == halcyon_protocol::ActorResource::Hp)
            .collect::<Vec<_>>();
        assert_eq!(camera_hp.len(), 1, "camera HP must be restored once");
        assert_eq!(camera_hp[0].set_mode, 1);
        let restored = controls(batch);
        assert_eq!(
            restored.len(),
            2,
            "duplicate camera controllers: {restored:?}"
        );
        for ((live, _, _), (actual, extra, len)) in expected.iter().zip(restored) {
            assert_eq!(*live, actual);
            assert_eq!(len, if solo_rise { 34 } else { 16 });
            assert_eq!(
                extra,
                solo_rise.then_some(halcyon_protocol::BuffExtras {
                    stacks: 1,
                    words: [0; 4]
                })
            );
        }
    };
    // The old socket can have missed a stealth cancellation. Restoring
    // a replacement must not append an older instance from the cache.
    let mut obsolete = expected[1].0;
    obsolete.instance += 1_000;
    effects.lock().observe(
        room.world.tick,
        &[BuffApplication {
            prefix: obsolete,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()],
    );
    let seek = keyframe::Snapshot::capture(room, 0, room.world.tick);
    assert_snapshot(&seek.render(&effects.lock()), &expected);
    if !solo_rise {
        let opposing = aral::opening(room, 1, Some(0));
        room.scene_views[1].declarations(&opposing);
        assert!(room.scene_views[1].knows(1));
        assert_ne!(room.world.entities[0].team, room.world.entities[1].team);
        let hidden = keyframe::Snapshot::capture(room, 1, room.world.tick).render(&effects.lock());
        assert!(controls(&hidden).is_empty());
        assert!(!hidden.iter().any(|m| m.is(Opcode::EntitySpawn)
            && EntitySpawnBody::read_padded(&m.body).is_ok_and(|(body, _)| body.actor == wire)));
    }

    room.detach(0, 0, generation);
    room.world.tick += TICK_HZ;
    let (tx, _rx) = mpsc::channel(64);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    let response = control_scene(room);
    assert_eq!(controls(&response), expected);
    let opening = Opening::capture(room, 0, &response);
    let (tx, mut samples) = mpsc::channel(QUEUE_DEPTH);
    let mut recorder = Recorder {
        wire_buffs: Default::default(),
        solo_rise,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects: effects.clone(),
        blitz: None,
    };
    recorder.wire_buffs.reserve(&response);
    let compact = controls(&recorder.wire_buffs.rewritten(&response).unwrap());
    recorder
        .record_scene(room.world.tick, response, Some(&opening.snapshot))
        .unwrap();
    let sample = samples.try_recv().unwrap();
    let mut saved = sample.checkpoint.unwrap().1;
    saved.extend(sample.records);
    assert_snapshot(&saved, &compact);
    if !solo_rise {
        // The team can still see the camera while its ARAL owner is dead.
        room.world.entities.set_hp(0, 0.);
        room.world
            .entities
            .set_respawn(0, room.world.tick + 20 * TICK_HZ);
        let seek = keyframe::Snapshot::capture(room, 0, room.world.tick);
        assert_snapshot(&seek.render(&effects.lock()), &expected);
    }
    // Miss the live 040B entirely. Old infinite grants must not reappear.
    room.world.tick = 181 * TICK_HZ;
    room.tick();
    assert!(
        room.world
            .vision_devices()
            .all(|d| u32::from(messages::wire_id(d.id)) != wire)
    );
    let expired = keyframe::Snapshot::capture(room, 0, room.world.tick).render(&effects.lock());
    assert!(controls(&expired).is_empty());
    assert!(!expired.iter().any(|m| m.is(Opcode::EntitySpawn)
        && EntitySpawnBody::read_padded(&m.body).is_ok_and(|(b, _)| b.actor == wire)));
}

#[test]
fn scout_camera_rejoin_keeps_changed_clocks_extensions_and_additive_drains() {
    let sample =
        aral::fixtures::packets(include_str!("../../modes/aral/fixtures/aral_scout_cam.tsv"));
    let Fields::BuffApplication(mut app) = sample[2].fields().unwrap() else {
        panic!()
    };
    let restored = BuffApplication {
        prefix: app.prefix,
        extras: Some(halcyon_protocol::BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .unwrap();
    let checkpoint = [sample[1].clone(), restored, sample[5].clone()];
    app.suffix = &[1, 0, 0, 0, 0, 0];
    let extension = app.to_message().unwrap();
    app.suffix = &[];
    app.prefix.set_duration(4.);
    let changed = app.to_message().unwrap();
    let later = [extension, changed, sample[5].clone()];
    let mut response = std::iter::once(sample[2].clone())
        .chain(later.iter().cloned())
        .collect();
    keyframe::remove_restored_effects(&checkpoint, &mut response);
    assert_eq!(response, later);
}

#[tokio::test]
async fn rise_scout_camera_lifecycle_across_live_seek_and_control_rejoin() {
    let (_rooms, _, shared, rx, _) =
        crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
    check_scout_camera(&mut shared.lock().unwrap(), rx, true);
}

#[tokio::test]
async fn aral_scout_camera_lifecycle_across_live_seek_and_control_rejoin() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let match_id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: halcyon_protocol::ce::KnownQueue::CasualAral.as_str().into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let player = room.players[0];
    let (tx, rx) = mpsc::channel(128);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    control_scene(&mut room);
    room.receive(0, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
        .unwrap();
    room.seats[0].world_actor_written = true;
    room.world_connected(0, 0);
    check_scout_camera(&mut room, rx, false);
}

/// A control reconnect can finish writing after the simulation buys
/// another item. Replay the first partial chunk, including the next delta.
#[tokio::test]
async fn aral_rejoin_records_the_requested_scene_before_any_later_purchase() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let match_id = Uuid::new_v4();
    let players = (0..6).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    let player = players[0];
    rooms
        .reserve(Reservation {
            match_id,
            players,
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "casual_aral".into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    let tick = 191 * TICK_HZ + 10;
    let (opening, response, pad, earlier, later, delta) = {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(32);
        let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        let initial = aral::opening(&mut room, 0, None);
        room.scene_views[0].declarations(&initial);
        room.phase(crate::RoomPhase::Running);
        room.world.tick = 160 * TICK_HZ;
        room.detach(0, 0, generation);
        // This purchase, level-up, death and tower loss happen offline.
        room.world.tick = 176 * TICK_HZ;
        room.world.entities.set_gold(1, 5000);
        let earlier = room
            .world
            .purchase(2, BasicItem::PoisonedShiv)
            .unwrap()
            .granted;
        room.world.entities.set_level(1, 6);
        let pad = room.world.aral_hero_pad(2).unwrap();
        let mut hidden = pad;
        hidden.x -= 4.;
        room.world.entities.set_position(1, hidden);
        room.world.entities.set_hp(1, 25.);
        room.world.entities.set_hp(4, 0.);
        room.world.entities.set_respawn(4, tick + 4 * TICK_HZ);
        let tower = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && room.world.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        room.world.entities.set_hp(tower, 0.);
        room.world.tick = tick;
        assert!(!room.world.visible_index(0, 1));
        let (tx, _rx) = mpsc::channel(32);
        let (seat, ch, _, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        assert_eq!((seat, ch), (0, 0));
        let mut response = room
            .receive(
                seat,
                ch,
                Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            )
            .unwrap();
        response.extend(
            room.receive(
                seat,
                ch,
                halcyon_protocol::ConfirmSceneOwnerBody {
                    actor: 1500,
                    flag: 1,
                }
                .encode_padded(),
            )
            .unwrap(),
        );
        assert!(response.iter().any(|m| m.is(Opcode::SceneSettings)));
        let opening = Opening::capture(&room, seat, &response);
        assert!(opening.records.is_none());
        let mut declared = response
            .iter()
            .find_map(|m| {
                m.is(Opcode::HeroSpawn)
                    .then(|| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
                    .filter(|h| h.actor == 1501)
            })
            .unwrap();
        assert!(opening.snapshot.covers_opening_record(&declared.encode()));
        declared.slot += 1;
        assert!(!opening.snapshot.covers_opening_record(&declared.encode()));
        declared.slot -= 1;
        declared.template += 1;
        assert!(!opening.snapshot.covers_opening_record(&declared.encode()));
        declared.template -= 1;
        declared.team = 1;
        assert!(!opening.snapshot.covers_opening_record(&declared.encode()));
        let mut structure = response
            .iter()
            .find_map(|m| {
                m.is(Opcode::EntitySpawn)
                    .then(|| EntitySpawnBody::read_body(&m.body).unwrap())
                    .filter(|s| s.hp > 0. && s.team_index == 1 && s.slot < 14)
            })
            .expect("live allied structure");
        assert!(opening.snapshot.covers_opening_record(&structure.encode()));
        let mut padded_entity = structure.encode();
        padded_entity.body.resize(EntitySpawnBody::PADDED_LEN, 0);
        assert!(opening.snapshot.covers_opening_record(&padded_entity));
        structure.slot += 1;
        assert!(!opening.snapshot.covers_opening_record(&structure.encode()));
        structure.slot -= 1;
        structure.team_index = 2;
        assert!(!opening.snapshot.covers_opening_record(&structure.encode()));
        structure.team_index = 1;
        structure.template += 1;
        assert!(!opening.snapshot.covers_opening_record(&structure.encode()));
        structure.actor = 1500;
        assert!(!opening.snapshot.covers_opening_record(&structure.encode()));
        let mut padded = messages::world_clock(tick);
        padded.pad_transport_body();
        assert!(opening.snapshot.covers_opening_record(&padded));
        assert!(
            !opening
                .snapshot
                .covers_opening_record(&messages::world_clock(tick + 1))
        );
        // The write is still outstanding. Mutate both seats to catch a
        // late snapshot, even if it happens to deduplicate item handles.
        room.world.tick += 2;
        room.world.entities.set_level(1, 7);
        room.world.entities.set_gold(0, 5000);
        let purchase = room.world.purchase(1, BasicItem::LightArmor).unwrap();
        let mut delta = Vec::new();
        messages::append_purchase(&mut delta, &room.world, &purchase, true);
        (opening, response, pad, earlier, purchase.granted, delta)
    };
    assert_eq!(opening.snapshot.tick, tick);
    let temp = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
    let mut recorder = Recorder {
        wire_buffs: Default::default(),
        solo_rise: false,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects: keyframe::SharedEffects::default(),
        blitz: None,
    };
    recorder.wire_buffs.reserve(&response);
    recorder
        .record_scene(tick, response, Some(&opening.snapshot))
        .unwrap();
    recorder.wire_buffs.reserve(&delta);
    recorder.record_scene(tick + 2, delta, None).unwrap();
    drop(recorder);
    save(temp.path().to_owned(), tick, rx).await.unwrap();
    let partial = std::fs::read(temp.path().join("00000019.vgr.partial")).unwrap();
    let mut reader = ReplayReader::new(&partial[..]);
    let mut heroes = BTreeMap::new();
    let mut clocks = Vec::new();
    let mut grants = Vec::new();
    let mut towers = Vec::new();
    let mut controllers = Vec::new();
    while let Some(record) = reader.next_record().unwrap() {
        let m = record.message;
        match m.known_opcode() {
            Some(Opcode::HeroSpawn) => {
                assert_eq!(record.time, tick as f32 / TICK_HZ as f32);
                let hero = HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
                assert!(heroes.insert(hero.actor, hero).is_none(), "duplicate hero");
            }
            Some(Opcode::EntitySpawn) => {
                let e = EntitySpawnBody::read_body(&m.body).unwrap();
                if e.slot == 7 {
                    towers.push(e)
                }
            }
            Some(Opcode::ItemGrant) => {
                let grant = ItemGrantBody::read_exact_or_padded(&m.body).unwrap();
                grants.push((record.time, grant.actor, grant.instance));
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                if let Ok(Fields::BuffApplication(effect)) = m.fields()
                    && effect.prefix.target == 1501
                    && effect.prefix.source == effect.prefix.target
                    && effect.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
                    && let Some(kind) = BuffDefinition::from_raw(effect.prefix.definition)
                    && kind != BuffDefinition::ItemTravel
                    && aral::inventory::equipment::is_controller(kind)
                {
                    assert!(effect.prefix.instance < 0x1_0000);
                    controllers.push(effect.prefix.definition);
                }
            }
            Some(Opcode::SyncWorldClock) => {
                clocks.push(
                    WorldClockBody::read_exact_or_padded(&m.body)
                        .unwrap()
                        .seconds,
                );
            }
            _ => {}
        }
    }
    assert_eq!(heroes.len(), 6);
    assert_eq!(towers.len(), 1);
    assert_eq!(
        towers[0].life_state(),
        halcyon_protocol::EntityLifeState::Dead
    );
    assert_eq!(clocks, [191.5]);
    let enemy = &heroes[&1501];
    assert_eq!(enemy.level, 6.);
    assert_eq!([enemy.position[0], enemy.position[2]], [pad.x, pad.y]);
    assert_ne!(enemy.hp, 25.);
    let held = (0..enemy.item_count as usize)
        .find(|&slot| enemy.item_handles[slot] == earlier.instance)
        .unwrap();
    assert_eq!(enemy.item_ids[held], earlier.kind.template());
    assert_eq!(
        controllers,
        [
            BuffDefinition::ItemMidVamp,
            BuffDefinition::ItemUnifiedVampControl,
            BuffDefinition::ItemPoisonedShiv,
            BuffDefinition::ItemBookOfEulogiesControl,
        ]
        .map(BuffDefinition::as_raw)
    );
    let owner = &heroes[&1500];
    assert!(!owner.item_handles.contains(&later.instance));
    assert_eq!(grants, [(191.6, 1500, later.instance)]);
    assert_eq!(heroes[&1504].death_state, HeroDeathState::Dead);
    assert!(heroes[&1504].respawn_seconds > 0.);
}

/// In a mixed 147219/102405 room the player's Barbed Needle contributed
/// definitions 327, 325 and 329 twice on every seek and three times on
/// rejoin. An offline sale must also remove them without a live cancel.
#[tokio::test]
async fn aral_equipment_follows_the_held_item_across_seek_and_missed_sale() {
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let match_id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id,
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: halcyon_protocol::ce::KnownQueue::CasualAral.as_str().into(),
            difficulty: None,
            talent_levels: Vec::new(),
        })
        .unwrap();
    let shared = rooms.room(match_id).unwrap();
    let mut room = shared.lock().unwrap();
    let initial = aral::opening(&mut room, 0, None);
    room.scene_views[0].declarations(&initial);
    room.world.tick = 101 * TICK_HZ;
    room.world.entities.set_gold(0, 5000);
    let purchase = room.world.purchase(1, BasicItem::BarbedNeedle).unwrap();
    let mut live = Vec::new();
    messages::append_purchase(&mut live, &room.world, &purchase, true);
    let effects = keyframe::SharedEffects::default();
    effects.lock().observe(room.world.tick, &live);
    let controllers = |rows: &[Message]| {
        rows.iter()
            .filter_map(|m| {
                if !m.is(Opcode::ApplyBuffCompact) {
                    return None;
                }
                let Fields::BuffApplication(effect) = m.fields().ok()? else {
                    return None;
                };
                aral::inventory::equipment::restored_by_inventory(effect.prefix)
                    .then_some(effect.prefix.definition)
            })
            .collect::<Vec<_>>()
    };
    let expected = [
        BuffDefinition::ItemMidVamp,
        BuffDefinition::ItemBookOfEulogiesControl,
        BuffDefinition::ItemUnifiedVampControl,
    ]
    .map(BuffDefinition::as_raw);
    assert_eq!(controllers(&live), expected);
    room.world.tick = 110 * TICK_HZ;
    let seek = keyframe::Snapshot::capture(&room, 0, room.world.tick);
    let checkpoint = seek.render(&effects.lock());
    assert_eq!(controllers(&checkpoint), expected);
    let mut rejoin = aral::opening(&mut room, 0, Some(0));
    assert_eq!(controllers(&rejoin), expected);
    keyframe::remove_restored_effects(&checkpoint, &mut rejoin);
    assert!(controllers(&rejoin).is_empty());
    room.world.sell_item(1, purchase.granted.instance).unwrap();
    room.world.tick = 120 * TICK_HZ;
    let fresh = keyframe::Snapshot::capture(&room, 0, room.world.tick);
    assert!(controllers(&fresh.render(&effects.lock())).is_empty());
}

/// The former recorder saw 683. The second lethal hit and its 684 went
/// entirely to the missing connection. The next writer starts mid-chunk.
#[tokio::test]
async fn aral_rejoin_after_a_missed_failed_reboot_restores_one_live_deadline() {
    use halcyon_protocol::{ActorResource, InitCooldownBody, ResourceChange};
    use halcyon_sim::AlphaRebootTimer;
    let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let match_id = Uuid::new_v4();
    let players = (0..6).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    let player = players[0];
    rooms
        .reserve(Reservation {
            match_id,
            players,
            teams: vec![0, 1, 0, 1, 0, 1],
            mode: "casual_aral".into(),
            difficulty: None,
            talent_levels: vec![],
        })
        .unwrap();
    let effects = keyframe::SharedEffects::default();
    let shared = rooms.room(match_id).unwrap();
    let (tick, response, opening, wire_instance) = {
        let mut room = shared.lock().unwrap();
        let (tx, _rx) = mpsc::channel(32);
        let (_, _, generation, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        room.world
            .select_hero(0, "Alpha", halcyon_data::GameData::builtin())
            .unwrap();
        room.picks[0].name = "Alpha".into();
        room.world.enable_builtin_hero_kits();
        let initial = aral::opening(&mut room, 0, None);
        effects.lock().observe(0, &initial);
        room.scene_views[0].declarations(&initial);
        room.phase(crate::RoomPhase::Running);
        room.world.tick = 191 * TICK_HZ;
        room.world.apply_true_damage(1, 50000.);
        let Some(AlphaRebootTimer::Rebooting { instance, .. }) = room.world.alpha_reboot_timer(1)
        else {
            panic!("first death must reboot")
        };
        let body = abilities::legacy::reboot::start_messages(1, instance).unwrap();
        effects.lock().observe(room.world.tick, &body);
        room.detach(0, 0, generation);
        room.world.tick += 4;
        room.world.apply_true_damage(1, 50000.);
        assert_eq!(room.world.entities.hp(0), 0.);
        room.world.tick += 7;
        let Some(AlphaRebootTimer::Recharging {
            instance,
            remaining: 84.65,
        }) = room.world.alpha_reboot_timer(1)
        else {
            panic!("missing frozen recharge")
        };
        let (tx, _rx) = mpsc::channel(32);
        let (seat, ch, _, _) = room.attach(player, tx, watch::channel(false).0).unwrap();
        assert_eq!((seat, ch), (0, 0));
        let mut response = room
            .receive(
                seat,
                ch,
                Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            )
            .unwrap();
        response.extend(
            room.receive(
                seat,
                ch,
                halcyon_protocol::ConfirmSceneOwnerBody {
                    actor: 1500,
                    flag: 1,
                }
                .encode_padded(),
            )
            .unwrap(),
        );
        assert!(response.iter().any(|m| m.is(Opcode::SceneSettings)));
        let opening = Opening::capture(&room, seat, &response);
        let tick = room.world.tick;
        room.world.tick += 20;
        (
            tick,
            response,
            opening,
            instance + u32::from(messages::wire_id(0)),
        )
    };
    let check = |rows: &[Message]| {
        let mut timers = Vec::new();
        let mut active = Vec::new();
        let mut spawns = Vec::new();
        for m in rows {
            if m.is(Opcode::HeroSpawn) {
                let h = HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
                if h.actor == 1500 {
                    spawns.push(h);
                }
            } else if m.is(Opcode::InitCooldown) {
                let body = InitCooldownBody::read_exact_or_padded(&m.body).unwrap();
                if body.owner == 1500 && body.key == abilities::cooldowns::ALPHA_REBOOT_KEY {
                    timers.push(body);
                }
            } else if let Ok(Fields::BuffApplication(b)) = m.fields()
                && b.prefix.target == 1500
                && matches!(
                    BuffDefinition::from_raw(b.prefix.definition),
                    Some(BuffDefinition::Rebooting | BuffDefinition::RebootCooldown)
                )
            {
                active.push(b.prefix);
            }
            assert!(!m.is(Opcode::ActorUndead));
            assert!(ResourceChange::read(m).is_none_or(|r| r.actor != 1500
                || !matches!(
                    r.resource(),
                    ActorResource::Hp | ActorResource::SecondaryResource
                )));
        }
        assert_eq!(
            spawns.len(),
            1,
            "opcodes: {:?}",
            rows.iter().map(|m| m.opcode).collect::<Vec<_>>()
        );
        assert_eq!(
            (spawns[0].hp, spawns[0].alt_energy),
            (0., 100. * 6. / 1700.)
        );
        assert_eq!(
            timers,
            [abilities::cooldowns::alpha_reboot_timer(1500, 84.65)]
        );
        assert_eq!(active.len(), 1);
        assert_eq!(
            active[0].definition,
            BuffDefinition::RebootCooldown.as_raw()
        );
        assert_eq!(active[0].instance, wire_instance);
        assert_eq!(active[0].duration(), 84.625);
    };
    check(&response);
    let temp = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
    let mut recorder = Recorder {
        wire_buffs: Default::default(),
        solo_rise: false,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects,
        blitz: None,
    };
    recorder.wire_buffs.reserve(&response);
    recorder
        .record_scene(tick, response, Some(&opening.snapshot))
        .unwrap();
    drop(recorder);
    save(temp.path().to_owned(), tick, rx).await.unwrap();
    let partial = std::fs::read(temp.path().join("00000019.vgr.partial")).unwrap();
    let mut reader = ReplayReader::new(&partial[..]);
    let mut saved = Vec::new();
    while let Some(row) = reader.next_record().unwrap() {
        saved.push(row.message);
    }
    check(&saved);
}

#[test]
fn rejoin_preserves_new_applications_and_live_stack_changes() {
    let application = |duration| {
        BuffApplication {
            prefix: BuffPrefix::timed_self(1500, 4100, BuffDefinition::Revealed, duration),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let stack = |count| {
        halcyon_protocol::BuffStack {
            target: 1500,
            instance: 4100,
            count,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let before = [application(1.), stack(2)];
    let fresh = [application(2.), stack(3), messages::world_clock(91)];
    let mut response = before.iter().chain(&fresh).cloned().collect();
    keyframe::remove_restored_effects(&before, &mut response);
    assert_eq!(response, fresh);
}
