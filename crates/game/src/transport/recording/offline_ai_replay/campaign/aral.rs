//! Same-queue ARAL comparisons. Match the public roster, skins, talent choices and
//! receiver. Combat, vision and match duration come from the simulated room.
use super::super::*;
use crate::modes::aral::{DRAFT_SECONDS, SEATS};
use crate::transport::Delivery;
use crate::{Room, RoomPhase};
use halcyon_data::EntityTemplate::{self, *};
use halcyon_protocol::TalentSelection::{self, NoTalent, Slot0, Slot1, Slot2};
use halcyon_protocol::{
    ConfirmSceneOwnerBody, MatchSettingsBody, ReplayReader, SceneSettingsBody, ce::KnownQueue,
};
use halcyon_types::{MatchHost, Reservation};
use std::time::Instant;
use tokio::sync::watch;

mod lyra;

const FIRST_ACTOR: u32 = 1500;

struct Reference {
    sample: u32,
    // 03F3 in wire actor order. Teams below are zero-based simulation teams.
    heroes: [EntityTemplate; SEATS],
    // 03F3 bytes 4..8. Tracked projectiles can depend on the equipped skin.
    skins: [u32; SEATS],
    // 0481 in observed order. A missing selection differs from explicit NoTalent.
    talents: &'static [(usize, TalentSelection, u8)],
    teams: [u8; SEATS],
    viewer: usize,
}

const REFERENCES: [Reference; 3] = [
    Reference {
        sample: 0xff8a_37e1,
        heroes: [Idris, Alpha, Lyra, Lorelai, Varya, Lance],
        talents: &[
            (0, Slot0, 5),
            (5, Slot0, 20),
            (4, Slot0, 20),
            (1, Slot0, 20),
            (3, NoTalent, 0),
            (2, Slot1, 10),
        ],
        skins: [
            0x39d5_d855,
            0x9a23_08ff,
            0x34bd_643e,
            0x0f1c_4fd8,
            0x8e2c_73de,
            0x0be3_631a,
        ],
        teams: [0, 0, 1, 0, 1, 1],
        viewer: 3,
    },
    Reference {
        sample: 0x8033_dd36,
        heroes: [Caine, Kinetic, Celeste, Ylva, Amael, Reim],
        talents: &[
            (2, Slot0, 20),
            (0, Slot2, 5),
            (4, Slot0, 20),
            (3, Slot2, 5),
            (5, Slot1, 10),
        ],
        skins: [
            0x42bf_a311,
            0x3f89_7905,
            0xc860_f103,
            0xaa0e_dcc6,
            0x4260_123e,
            0x14fe_9f03,
        ],
        teams: [0, 1, 0, 1, 0, 1],
        viewer: 1,
    },
    Reference {
        sample: 0xb98d_3255,
        heroes: [Amael, Lance, Rona, Inara, Glaive, Ringo],
        talents: &[
            (5, Slot1, 10),
            (2, NoTalent, 0),
            (1, Slot1, 10),
            (0, Slot0, 20),
            (3, Slot0, 20),
            (4, Slot1, 10),
        ],
        skins: [
            0x4260_123e,
            0xdd8e_01e6,
            0x7bd2_186c,
            0xc4d0_8943,
            0x7164_7cbd,
            0xf6a7_2bf1,
        ],
        teams: [0, 1, 0, 1, 0, 1],
        viewer: 2,
    },
];

// All six control connections stay live, but only one seat's deliveries
// belong to the comparison. Never combine the two teams' visibility.
fn drain(streams: &mut [mpsc::Receiver<Delivery>], viewer: usize) -> Batch {
    let mut batch = Vec::new();
    for (seat, stream) in streams.iter_mut().enumerate() {
        while let Ok(delivery) = stream.try_recv() {
            if seat == viewer {
                batch.extend(delivery.into_records());
            }
        }
    }
    batch
}

fn enter_scene(
    room: &mut Room,
    reference: &Reference,
) -> (Vec<mpsc::Receiver<Delivery>>, Message, Batch) {
    room.admitted = true;
    let data = room.data.clone().unwrap();
    let mut streams = Vec::new();
    let mut settings = None;
    for (seat, template) in reference.heroes.into_iter().enumerate() {
        let hero = template.hero_id().unwrap();
        room.world.select_hero(seat, hero, &data).unwrap();
        room.picks[seat].name = hero.into();
        let skin = reference.skins[seat];
        assert_eq!(data.indexed_skin(hero, Some(skin)), Some(skin), "{hero}");
        room.picks[seat].skin = skin;
        let (tx, rx) = mpsc::channel(1024);
        let (_, _, _, draft) = room
            .attach(room.players[seat], tx, watch::channel(false).0)
            .unwrap();
        if seat == reference.viewer {
            settings = draft.into_iter().find(|m| m.is(Opcode::MatchSettings));
        }
        streams.push(rx);
    }
    room.phase_start = Instant::now() - Duration::from_secs_f32(DRAFT_SECONDS);
    room.tick();
    assert_eq!(room.phase, RoomPhase::Loading);
    let viewer = reference.viewer;
    let _ = drain(&mut streams, viewer);
    let mut opening = Vec::new();
    for seat in 0..SEATS {
        let actor = u32::from(wire_id(room.world.entities[seat].id));
        for request in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
        ] {
            let response = room.receive(seat, 0, request).unwrap();
            if seat == viewer {
                opening.extend(response);
            }
            opening.extend(drain(&mut streams, viewer));
        }
        room.seats[seat].world_actor_written = true;
    }
    for seat in 0..SEATS {
        let response = room
            .receive(seat, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
            .unwrap();
        if seat == viewer {
            opening.extend(response);
        }
        opening.extend(drain(&mut streams, viewer));
    }
    if room.phase == RoomPhase::Loading {
        room.tick();
        opening.extend(drain(&mut streams, viewer));
    }
    assert_eq!(room.phase, RoomPhase::Running);
    assert_eq!(room.world.tick, 0);
    assert!(opening.iter().any(|m| m.is(Opcode::StartMatch)));
    // Preview records preserve order, not timestamps. Submit the recorded
    // choices after StartMatch and before the first bot decision. Never copy
    // output packets into the comparison stream.
    for &(seat, selection, level) in reference.talents {
        let response = room.receive(seat, 0, selection.request()).unwrap();
        if seat == viewer {
            opening.extend(response);
        }
        opening.extend(drain(&mut streams, viewer));
        let equipped = room.seats[seat]
            .equipped_talent
            .expect("accepted talent choice");
        assert_eq!((equipped.selection, equipped.level), (selection, level));
    }
    let seen: Vec<_> = opening
        .iter()
        .filter(|m| m.is(Opcode::EquipTalent))
        .map(|m| {
            let equipped = halcyon_protocol::EquippedTalent::read_exact_or_padded(&m.body).unwrap();
            (
                (equipped.actor - FIRST_ACTOR) as usize,
                equipped.selection,
                equipped.level,
            )
        })
        .collect();
    assert_eq!(seen, reference.talents);
    for seat in 0..SEATS {
        room.world.entities[seat].bot = true;
    }
    (streams, settings.unwrap(), opening)
}

// The reference is one receiver's stream. Include its actual draft settings,
// never synthetic seek snapshots, and keep events even if the native replay
// writer has no projection for them yet. All participants here are synthetic.
fn live_stream(mut settings: Message, batches: &[TickBatch]) -> Vec<u8> {
    let mut writer = ReplayWriter::new(Vec::new());
    settings.pad_transport_body();
    writer.write_record(0., &settings).unwrap();
    for (tick, messages, _) in batches {
        let time = *tick as f32 / TICK_HZ as f32;
        for mut message in messages.iter().cloned() {
            if message.is(Opcode::PlayerInfo) {
                assert!(sanitize(&mut message));
            }
            message.pad_transport_body();
            writer.write_record(time, &message).unwrap();
        }
    }
    writer.into_inner()
}

fn check_live_stream(path: &Path, viewer: u32, count: usize, teams: &[u8; SEATS]) {
    use halcyon_protocol::{AnnouncementBody, AnnouncementKey, EndMatchBody, EndMatchReason};
    let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    let mut reader = ReplayReader::new(file);
    let first = reader.next_record().unwrap().unwrap();
    assert!(first.message.is(Opcode::MatchSettings));
    let settings = MatchSettingsBody::read_padded(&first.message.body)
        .unwrap()
        .0;
    assert_eq!(settings.local_actor, viewer);
    assert_eq!(settings.state_input, 1);
    let mut records = 1;
    let mut scenes = 0;
    let mut last = first;
    while let Some(record) = reader.next_record().unwrap() {
        assert!(record.time >= last.time);
        assert!(!record.message.is(Opcode::MatchSettings));
        scenes += usize::from(record.message.is(Opcode::SceneSettings));
        records += 1;
        last = record;
        if last.message.is(Opcode::EndMatch) {
            break;
        }
    }
    assert_eq!(scenes, 1);
    assert!(last.message.is(Opcode::EndMatch));
    let end = EndMatchBody::read_exact_or_padded(&last.message.body).unwrap();
    assert_eq!(end.reason, EndMatchReason::CrystalShattered);
    let winner = teams
        .iter()
        .rposition(|team| u32::from(*team) + 1 == end.team_word)
        .unwrap();
    // The live TCP stream carries one further group. The replay assertion
    // in play() independently checks that its last record is EndMatch.
    for recipient in (FIRST_ACTOR..FIRST_ACTOR + SEATS as u32)
        .rev()
        .chain([AnnouncementBody::NONE])
    {
        let row = reader.next_record().unwrap().unwrap();
        assert_eq!(row.time, last.time);
        assert!(row.message.is(Opcode::MakeAnnouncement));
        assert_eq!(
            AnnouncementBody::read_exact_or_padded(&row.message.body).unwrap(),
            AnnouncementBody {
                recipient,
                subject: FIRST_ACTOR + winner as u32,
                key: AnnouncementKey::GameOver,
                arg: end.team_word,
                param1: AnnouncementBody::NONE,
                param2: AnnouncementBody::NONE,
            }
        );
        records += 1;
    }
    assert_eq!(records, count);
    assert!(reader.next_record().unwrap().is_none());
}

async fn play(root: &Path, reference: &Reference) {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(Arc::clone(halcyon_data::GameData::builtin())),
    );
    // Synthetic, deterministic room and participant IDs. The low word seeds the world.
    let sample = u128::from(reference.sample);
    let id = Uuid::from_u128((sample << 96) | sample);
    rooms.set_replay_directory(root).unwrap();
    // Test-only named talent simulation, with levels supplied by the fixture.
    rooms.set_unlock_all_talents(true);
    let mut talent_levels = vec![halcyon_data::TalentLevels::default(); SEATS];
    for &(seat, selection, level) in reference.talents {
        // All observed second-slot choices use the offline room's standard
        // level 10. This includes Ringo, who has no ARAL inventory grant.
        if selection == TalentSelection::Slot1 {
            assert_eq!(level, 10);
        } else if let Some(level) = std::num::NonZeroU8::new(level) {
            talent_levels[seat].insert(reference.heroes[seat].as_raw(), level);
        } else {
            assert_eq!(selection, NoTalent);
        }
    }
    rooms
        .reserve(Reservation {
            match_id: id,
            players: (1..=SEATS).map(|n| Uuid::from_u128(n as u128)).collect(),
            teams: reference.teams.to_vec(),
            mode: KnownQueue::CasualAral.as_str().into(),
            difficulty: None,
            talent_levels,
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    let viewer = reference.viewer;
    let mut energy = lyra::Evidence::default();
    let (tick, metadata, settings, batches) = {
        let mut room = shared.lock().unwrap();
        let (mut streams, settings, opening) = enter_scene(&mut room, reference);
        let mut live_records = 1 + opening.len(); // MatchSettings precedes the opening.
        let mut batches = vec![(
            0,
            opening,
            Some(keyframe::Snapshot::capture(&room, viewer, 0)),
        )];
        while room.world.winner.is_none() && room.world.tick < super::MAX_TICKS {
            let next = room.world.tick + 1;
            let checkpoint = next
                .is_multiple_of(CHUNK_TICKS)
                .then(|| keyframe::Snapshot::capture(&room, viewer, next));
            let events = room.tick_capturing_events();
            assert_eq!(room.world.tick, next);
            let messages = drain(&mut streams, viewer);
            energy.observe(&room.scene_views[viewer], &events, &messages, live_records);
            live_records += messages.len();
            if checkpoint.is_some() || !messages.is_empty() {
                batches.push((next, messages, checkpoint));
            }
        }
        assert!(room.world.winner.is_some(), "ARAL {id} must end naturally");
        assert_eq!(room.phase, RoomPhase::Ending);
        room.finish_world();
        batches.push((room.world.tick, drain(&mut streams, viewer), None));
        let metadata = RecordingMetadata {
            queue: room.queue.clone(),
            started_at: room.created.to_rfc3339(),
            participants: room
                .picks
                .iter()
                .enumerate()
                .map(|(slot, pick)| {
                    let actor = room.world.entities.view(slot);
                    ReplayParticipantSummary {
                        slot: u8::try_from(slot).unwrap(),
                        team: actor.team,
                        hero: pick.name.clone(),
                        skin: pick.skin,
                        bot: actor.bot,
                    }
                })
                .collect(),
        };
        (room.world.tick, metadata, settings, batches)
    };
    let live_count = 1 + batches
        .iter()
        .map(|(_, batch, _)| batch.len())
        .sum::<usize>();
    let live = live_stream(settings, &batches);
    let (manifest, records) = record_replay(&rooms, root, id, tick, metadata, batches, None).await;
    let path = root.join(id.to_string()).join("live.vgr");
    energy.write(&path, &live);
    std::fs::write(&path, live).unwrap();
    let opening = || {
        records
            .iter()
            .take_while(|r| r.time == 0.)
            .map(|r| &r.message)
    };
    let scene = opening().find(|m| m.is(Opcode::SceneSettings)).unwrap();
    assert_eq!(
        SceneSettingsBody::read_body(&scene.body).unwrap().mode,
        FixedAscii::from_str_trunc(KnownQueue::CasualAral.asset())
    );
    let settings = opening().find(|m| m.is(Opcode::MatchSettings)).unwrap();
    let settings = MatchSettingsBody::read_padded(&settings.body).unwrap().0;
    assert_eq!(settings.local_actor, FIRST_ACTOR + viewer as u32);
    check_live_stream(&path, settings.local_actor, live_count, &reference.teams);
    for (seat, hero) in reference.heroes.into_iter().enumerate() {
        let actor = FIRST_ACTOR + seat as u32;
        let spawn = opening()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|body| body.actor == actor)
            .unwrap();
        assert_eq!(spawn.template, u32::from(hero.as_raw()));
        assert_eq!(spawn.skin, reference.skins[seat]);
        assert_eq!(spawn.team, u32::from(reference.teams[seat]) + 1);
    }
    assert!(records.last().unwrap().message.is(Opcode::EndMatch));
    println!(
        "casual_aral {id} viewer={} tick={tick} chunks={} records={} live={live_count}",
        settings.local_actor,
        manifest.chunk_count,
        records.len()
    );
}

#[tokio::test]
#[ignore = "explicit offline ARAL comparison; set HALCYON_QA_AI_REPLAY_DIR to a fresh directory"]
async fn offline_ai_aral_reference_rosters() {
    let root = PathBuf::from(std::env::var_os("HALCYON_QA_AI_REPLAY_DIR").unwrap());
    assert!(root.is_absolute());
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        root.read_dir().unwrap().next().is_none(),
        "choose a fresh ARAL output directory"
    );
    for reference in &REFERENCES {
        play(&root, reference).await;
    }
}
