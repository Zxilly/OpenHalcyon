//! Same-queue ARAL comparisons. Match the public roster, skins, talent choices and
//! receiver. Combat, vision and match duration come from the simulated room.
//! Set `HALCYON_ARAL_SEED_OFFSET` to add to each roster's world seed.
use super::super::*;
use crate::modes::aral::{DRAFT_SECONDS, SEATS};
use crate::replication::wire_buffs::BuffReservation;
use crate::transport::Delivery;
use crate::{Room, RoomPhase};
use halcyon_data::EntityTemplate::{self, *};
use halcyon_protocol::TalentSelection::{self, NoTalent, Slot0, Slot1, Slot2};
use halcyon_protocol::{
    ConfirmSceneOwnerBody, MatchSettingsBody, ReplayReader, SceneReadinessRowsBody,
    SceneSettingsBody, ce::KnownQueue,
};
use halcyon_types::{MatchHost, Reservation};
use std::time::Instant;
use tokio::sync::watch;

mod lyra;

const FIRST_ACTOR: u32 = 1500;

struct Reference {
    sample: u32,
    // Elapsed microseconds from the last 045A timestamp plus its remaining
    // draft duration to 03EF in the complete recording.
    loading_us: u64,
    // First +15 gold 041D / 6 for actor 1505, measured from 03EF.
    first_ordinary_seconds: Option<f32>,
    // 03F3 in wire actor order. Teams below are zero-based simulation teams.
    heroes: [EntityTemplate; SEATS],
    // 03F3 bytes 4..8. Tracked projectiles can depend on the equipped skin.
    // `None` resolves each hero's indexed default skin from `GameData`.
    skins: Option<[u32; SEATS]>,
    // 0481 in observed order. A missing selection differs from explicit NoTalent.
    talents: &'static [(usize, TalentSelection, u8)],
    teams: [u8; SEATS],
    viewer: usize,
}

const REFERENCES: [Reference; 3] = [
    Reference {
        sample: 0xff8a_37e1,
        loading_us: 34_102_934,
        first_ordinary_seconds: Some(30.9438),
        heroes: [Idris, Alpha, Lyra, Lorelai, Varya, Lance],
        talents: &[
            (0, Slot0, 5),
            (5, Slot0, 20),
            (4, Slot0, 20),
            (1, Slot0, 20),
            (3, NoTalent, 0),
            (2, Slot1, 10),
        ],
        skins: Some([
            0x39d5_d855,
            0x9a23_08ff,
            0x34bd_643e,
            0x0f1c_4fd8,
            0x8e2c_73de,
            0x0be3_631a,
        ]),
        teams: [0, 0, 1, 0, 1, 1],
        viewer: 3,
    },
    Reference {
        sample: 0x8033_dd36,
        loading_us: 27_395_292,
        first_ordinary_seconds: Some(30.6343),
        heroes: [Caine, Kinetic, Celeste, Ylva, Amael, Reim],
        talents: &[
            (2, Slot0, 20),
            (0, Slot2, 5),
            (4, Slot0, 20),
            (3, Slot2, 5),
            (5, Slot1, 10),
        ],
        skins: Some([
            0x42bf_a311,
            0x3f89_7905,
            0xc860_f103,
            0xaa0e_dcc6,
            0x4260_123e,
            0x14fe_9f03,
        ]),
        teams: [0, 1, 0, 1, 0, 1],
        viewer: 1,
    },
    Reference {
        sample: 0xb98d_3255,
        loading_us: 23_049_958,
        first_ordinary_seconds: Some(30.9771),
        heroes: [Amael, Lance, Rona, Inara, Glaive, Ringo],
        talents: &[
            (5, Slot1, 10),
            (2, NoTalent, 0),
            (1, Slot1, 10),
            (0, Slot0, 20),
            (3, Slot0, 20),
            (4, Slot1, 10),
        ],
        skins: Some([
            0x4260_123e,
            0xdd8e_01e6,
            0x7bd2_186c,
            0xc4d0_8943,
            0x7164_7cbd,
            0xf6a7_2bf1,
        ]),
        teams: [0, 1, 0, 1, 0, 1],
        viewer: 2,
    },
];

/// Seven rotating 6-hero ARAL bot rosters covering all 41 non-reference playable heroes
/// (every playable hero absent from `REFERENCES`) with mixed Rare/Epic/Legendary/NoTalent
/// selections and rotated viewer seats.
const NON_REFERENCE_SWEEP: [Reference; 7] = [
    Reference {
        sample: 0x1101_a101,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Catherine, Adagio, Saw, Ardan, Vox, Koshka],
        talents: &[
            (0, Slot0, 10),
            (1, Slot1, 10),
            (2, Slot2, 5),
            (3, Slot0, 10),
            (4, Slot1, 10),
            (5, NoTalent, 0),
        ],
        skins: None,
        teams: [0, 0, 0, 1, 1, 1],
        viewer: 0,
    },
    Reference {
        sample: 0x1102_a102,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Petal, Joule, Skaarf, Hero009, Sayoc, Fortress],
        talents: &[
            (0, Slot1, 10),
            (1, Slot2, 5),
            (2, Slot0, 10),
            (3, Slot1, 10),
            (4, Slot2, 5),
            (5, Slot0, 10),
        ],
        skins: None,
        teams: [0, 1, 0, 1, 0, 1],
        viewer: 1,
    },
    Reference {
        sample: 0x1103_a103,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Baron, Skye, Phinn, Kestrel, Ozo, Samuel],
        talents: &[
            (0, Slot2, 5),
            (1, Slot0, 10),
            (2, Slot1, 10),
            (3, Slot2, 5),
            (4, NoTalent, 0),
            (5, Slot1, 10),
        ],
        skins: None,
        teams: [0, 0, 1, 0, 1, 1],
        viewer: 2,
    },
    Reference {
        sample: 0x1104_a104,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Blackfeather, Malene, Flicker, Gwen, Grumpjaw, Tony],
        talents: &[
            (0, Slot0, 10),
            (1, Slot1, 10),
            (2, Slot2, 5),
            (3, Slot0, 10),
            (4, Slot1, 10),
            (5, Slot2, 5),
        ],
        skins: None,
        teams: [0, 1, 0, 1, 0, 1],
        viewer: 3,
    },
    Reference {
        sample: 0x1105_a105,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Baptiste, Reza, Grace, Churnwalker, Kensei, Magnus],
        talents: &[
            (0, Slot1, 10),
            (1, Slot2, 5),
            (2, Slot0, 10),
            (3, Slot1, 10),
            (4, Slot2, 5),
            (5, NoTalent, 0),
        ],
        skins: None,
        teams: [0, 0, 0, 1, 1, 1],
        viewer: 4,
    },
    Reference {
        sample: 0x1106_a106,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Anka, Silvernail, Yates, Sanfeng, Leo, Warhawk],
        talents: &[
            (0, Slot2, 5),
            (1, Slot0, 10),
            (2, Slot1, 10),
            (3, Slot2, 5),
            (4, Slot0, 10),
            (5, Slot1, 10),
        ],
        skins: None,
        teams: [0, 1, 1, 0, 1, 0],
        viewer: 5,
    },
    Reference {
        sample: 0x1107_a107,
        loading_us: 30_000_000,
        first_ordinary_seconds: None,
        heroes: [Miho, Ishtar, Viola, Karas, Shin, Catherine],
        talents: &[
            (0, Slot0, 10),
            (1, Slot1, 10),
            (2, Slot2, 5),
            (3, Slot0, 10),
            (4, Slot1, 10),
            (5, Slot2, 5),
        ],
        skins: None,
        teams: [0, 0, 1, 0, 1, 1],
        viewer: 0,
    },
];

// A comparison still uses exactly one receiver. Keep the other five
// deliveries separate so an outcome audit can check victim and owner views.
type Deliveries = [Batch; SEATS];

type Reservations = [Option<BuffReservation>; SEATS];

fn drain(streams: &mut [mpsc::Receiver<Delivery>], out: &mut Deliveries) -> Reservations {
    let mut reserved = Reservations::default();
    for ((batch, stream), slot) in out.iter_mut().zip(streams).zip(&mut reserved) {
        let mut parts = Vec::new();
        while let Ok(delivery) = stream.try_recv() {
            parts.extend(delivery.reservation().cloned());
            batch.extend(delivery.into_records());
        }
        *slot = BuffReservation::combine(parts);
    }
    reserved
}

fn resolve_skins(data: &halcyon_data::GameData, reference: &Reference) -> [u32; SEATS] {
    std::array::from_fn(|seat| {
        let hero = reference.heroes[seat].hero_id().unwrap();
        match reference.skins {
            Some(skins) => {
                let skin = skins[seat];
                assert_eq!(data.indexed_skin(hero, Some(skin)), Some(skin), "{hero}");
                skin
            }
            None => data
                .indexed_skin(hero, None)
                .unwrap_or_else(|| panic!("missing default indexed skin for {hero}")),
        }
    })
}

fn enter_scene(
    room: &mut Room,
    reference: &Reference,
    skins: [u32; SEATS],
) -> (Vec<mpsc::Receiver<Delivery>>, Deliveries) {
    room.admitted = true;
    let data = room.data.clone().unwrap();
    let mut streams = Vec::new();
    let mut opening: Deliveries = Default::default();
    for (seat, template) in reference.heroes.into_iter().enumerate() {
        let hero = template.hero_id().unwrap();
        room.world.select_hero(seat, hero, &data).unwrap();
        room.picks[seat].name = hero.into();
        room.picks[seat].skin = skins[seat];
        let (tx, rx) = mpsc::channel(1024);
        let (_, _, _, draft) = room
            .attach(room.players[seat], tx, watch::channel(false).0)
            .unwrap();
        opening[seat].push(
            draft
                .into_iter()
                .find(|m| m.is(Opcode::MatchSettings))
                .unwrap(),
        );
        streams.push(rx);
    }
    room.phase_start = Instant::now() - Duration::from_secs_f32(DRAFT_SECONDS);
    room.tick();
    assert_eq!(room.phase, RoomPhase::Loading);
    // Keep the recorded loading phase independent of host speed. No
    // simulation time elapses while the six offline peers confirm.
    // Instant::elapsed saturates at zero until this deadline, so a busy
    // host cannot age the opening shop grants between seat snapshots.
    let loading_end = Instant::now() + Duration::from_micros(reference.loading_us);
    room.phase_start = loading_end;
    room.world
        .set_aral_income_phase(reference.loading_us * TICK_HZ / 1_000_000);
    let viewer = reference.viewer;
    drain(&mut streams, &mut Default::default());
    for seat in 0..SEATS {
        let actor = u32::from(wire_id(room.world.entities[seat].id));
        for request in [
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
            ConfirmSceneOwnerBody { actor, flag: 1 }.encode_padded(),
        ] {
            let response = room.receive(seat, 0, request).unwrap();
            opening[seat].extend(response);
            drain(&mut streams, &mut opening);
        }
        room.seats[seat].world_actor_written = true;
    }
    for seat in 0..SEATS {
        // Advance only the readiness broadcast, leaving the shop and income clock alone.
        room.last_readiness -= Duration::from_secs(1);
        room.tick();
        drain(&mut streams, &mut opening);
        let response = room
            .receive(seat, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
            .unwrap();
        opening[seat].extend(response);
        drain(&mut streams, &mut opening);
    }
    if room.phase == RoomPhase::Loading {
        room.tick();
        drain(&mut streams, &mut opening);
    }
    assert_eq!(room.phase, RoomPhase::Running);
    assert!(
        Instant::now() < loading_end,
        "offline loading clock advanced"
    );
    assert_eq!(room.world.tick, 0);
    let ready_counts: Vec<_> = opening[viewer]
        .iter()
        .filter(|m| m.is(Opcode::SceneReadinessRows))
        .map(|m| {
            let table = SceneReadinessRowsBody::read_body(&m.body).unwrap();
            table.rows.iter().filter(|row| row.flag == 1).count()
        })
        .collect();
    assert_eq!(ready_counts, [0, 1, 2, 3, 4, 5]);
    assert!(
        opening
            .iter()
            .all(|batch| batch.iter().any(|m| m.is(Opcode::StartMatch)))
    );
    // Preview records preserve order, not timestamps. Submit the recorded
    // choices after StartMatch and before the first bot decision. Never copy
    // output packets into the comparison stream.
    for &(seat, selection, level) in reference.talents {
        let response = room.receive(seat, 0, selection.request()).unwrap();
        opening[seat].extend(response);
        drain(&mut streams, &mut opening);
        let equipped = room.seats[seat]
            .equipped_talent
            .expect("accepted talent choice");
        assert_eq!((equipped.selection, equipped.level), (selection, level));
    }
    let seen: Vec<_> = opening[viewer]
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
    (streams, opening)
}

struct LiveStreams {
    viewer: usize,
    live_count: usize,
    writers: [ReplayWriter<Vec<u8>>; SEATS],
}

impl LiveStreams {
    fn new(viewer: usize) -> Self {
        Self {
            live_count: 0,
            viewer,
            writers: std::array::from_fn(|_| ReplayWriter::new(Vec::new())),
        }
    }

    // Only the primary seat enters the native replay machinery. No
    // synthetic seek snapshots or simulation scores enter a witness VGR.
    fn record(
        &mut self,
        recorder: &mut Recorder,
        tick: u64,
        mut deliveries: Deliveries,
        mut reserved: Reservations,
        checkpoint: Option<&keyframe::Snapshot>,
    ) {
        let time = tick as f32 / TICK_HZ as f32;
        for (seat, ((writer, batch), reservation)) in self
            .writers
            .iter_mut()
            .zip(&deliveries)
            .zip(&mut reserved)
            .enumerate()
        {
            // Direct scene responses bypass Peer::send. From tick one onward
            // the room already reserved all six streams in delivery order.
            if tick == 0 {
                *reservation = Some(recorder.wire_buffs.reserve(batch));
            }
            // A cancel and its replacement share an internal key. Resolving
            // both after the tick would bind the cancel to the new grant.
            let wire = match reservation {
                Some(ids) => ids.rewritten(batch),
                None => recorder.wire_buffs.rewritten(batch),
            }
            .unwrap();
            for mut message in wire.into_owned() {
                if message.is(Opcode::PlayerInfo) {
                    assert!(sanitize(&mut message));
                }
                message.pad_transport_body();
                writer.write_record(time, &message).unwrap();
                // Rose Offensive can expand one delivery into two grants.
                if seat == self.viewer {
                    self.live_count += 1;
                }
            }
        }
        let mut primary = std::mem::take(&mut deliveries[self.viewer]);
        if tick == 0 {
            assert!(primary.remove(0).is(Opcode::MatchSettings));
        }
        // Reconcile internal IDs and encode the native sample before another
        // tick can recycle a slot. Checkpoints use the same room assignments.
        recorder
            .record_scene_with_settlement(
                tick,
                primary,
                reserved[self.viewer].take(),
                checkpoint,
                None,
            )
            .unwrap();
    }

    fn write(self, path: &Path) -> Vec<u8> {
        use sha2::{Digest, Sha256};

        #[derive(serde::Serialize)]
        struct OutcomeStreams {
            viewer: u32,
            seat_sha256: [String; SEATS],
        }

        let directory = path.with_file_name("outcome-seats");
        std::fs::create_dir(&directory).unwrap();
        let mut streams = self.writers.map(ReplayWriter::into_inner);
        let index = OutcomeStreams {
            viewer: FIRST_ACTOR + self.viewer as u32,
            seat_sha256: std::array::from_fn(|i| format!("{:x}", Sha256::digest(&streams[i]))),
        };
        for (seat, bytes) in streams.iter().enumerate() {
            if seat != self.viewer {
                let actor = FIRST_ACTOR + seat as u32;
                std::fs::write(directory.join(format!("{actor}.vgr")), bytes).unwrap();
            }
        }
        let file = std::fs::File::create(directory.join("index.json")).unwrap();
        serde_json::to_writer(file, &index).unwrap();
        std::mem::take(&mut streams[self.viewer])
    }
}

#[test]
fn native_replay_and_live_seats_agree_after_a_private_grant() {
    use crate::replication::attack_reveal_buff_message;
    use halcyon_protocol::BuffDefinition;

    let table = SharedWireBuffInstances::default();
    let (tx, mut samples) = mpsc::channel(2);
    let mut recorder = Recorder {
        solo_rise: false,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects: keyframe::SharedEffects::default(),
        wire_buffs: table.clone(),
        blitz: None,
    };
    let mut live = LiveStreams::new(0);
    let mut private = Deliveries::default();
    private[1].push(attack_reveal_buff_message(2, 0x50_0001, BuffDefinition::Revealed).unwrap());
    table.reserve(&private[1]);
    live.record(&mut recorder, 1, private, Reservations::default(), None);

    let grant = attack_reveal_buff_message(1, 0x50_0002, BuffDefinition::Revealed).unwrap();
    let shared = std::array::from_fn(|_| vec![grant.clone()]);
    table.reserve(&shared[0]);
    live.record(&mut recorder, 2, shared, Reservations::default(), None);
    let sample = samples.try_recv().unwrap();
    assert_eq!(sample.tick, 2);
    let instance = |message: &Message| {
        let Fields::BuffApplication(buff) = message.fields().unwrap() else {
            panic!("expected a buff application");
        };
        buff.prefix.instance
    };
    let native = instance(&sample.records[0]);
    assert_eq!(native, 7_001);
    for (seat, writer) in live.writers.into_iter().enumerate() {
        let bytes = writer.into_inner();
        let mut reader = ReplayReader::new(bytes.as_slice());
        if seat == 1 {
            assert_eq!(
                instance(&reader.next_record().unwrap().unwrap().message),
                7_000
            );
        }
        assert_eq!(
            instance(&reader.next_record().unwrap().unwrap().message),
            native
        );
    }
}

#[test]
fn aral_live_count_includes_each_rose_grant_only_for_the_selected_seat() {
    use crate::abilities::hero_wire::packets::apply_buff;
    use crate::replication::wire_buffs::Viewer;
    use halcyon_protocol::BuffDefinition;

    let table = SharedWireBuffInstances::default();
    let (tx, _samples) = mpsc::channel(2);
    let mut recorder = Recorder {
        solo_rise: false,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects: keyframe::SharedEffects::default(),
        wire_buffs: table.clone(),
        blitz: None,
    };
    // 1104a104 +1429 at 200.80. One hit and one logical Heartthrob.
    let mut live = LiveStreams::new(3);
    let mut deliveries = Deliveries::default();
    let mut reserved = Reservations::default();
    for seat in [0, 3] {
        deliveries[seat] = vec![
            Message::health_impact(2596, 1500, -60., 67, 1, 0),
            apply_buff(
                2596,
                1500,
                0x40_0042,
                BuffDefinition::BlackfeatherHeartThrob,
                7.,
            )
            .unwrap(),
        ];
        reserved[seat] = Some(table.reserve_for(Viewer::Peer(seat as u64), &deliveries[seat]));
    }
    live.record(&mut recorder, 4016, deliveries, reserved, None);
    assert_eq!(live.live_count, 3);
    let bytes = live.writers.into_iter().nth(3).unwrap().into_inner();
    let mut reader = ReplayReader::new(bytes.as_slice());
    assert!(
        reader
            .next_record()
            .unwrap()
            .unwrap()
            .message
            .is(Opcode::HealthImpact)
    );
    for expected in [(645, 0x2e66), (641, 0x4700)] {
        let row = reader.next_record().unwrap().unwrap();
        let Fields::BuffApplication(b) = row.message.fields().unwrap() else {
            panic!("missing Rose grant")
        };
        assert_eq!((b.prefix.definition, b.prefix.duration_bits), expected);
    }
    assert!(reader.next_record().unwrap().is_none());
}

fn check_live_stream(path: &Path, viewer: u32, count: usize, reference: &Reference) {
    use halcyon_protocol::{
        ActorResource, AnnouncementBody, AnnouncementKey, EndMatchBody, EndMatchReason,
        ResourceChange, WorldClockBody,
    };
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
    let mut first_income = None;
    let mut next_clock = 10.;
    while let Some(record) = reader.next_record().unwrap() {
        assert!(record.time >= last.time);
        assert!(!record.message.is(Opcode::MatchSettings));
        if record.message.is(Opcode::SyncWorldClock) {
            let clock = WorldClockBody::read_exact_or_padded(&record.message.body).unwrap();
            assert_eq!(clock.seconds, record.time);
            if clock.seconds > 0. {
                assert_eq!(clock.seconds, next_clock);
                next_clock += 10.;
            }
        }
        if first_income.is_none()
            && let Some(delta) = ResourceChange::read(&record.message)
            && delta.actor == FIRST_ACTOR + SEATS as u32 - 1
            && delta.resource() == ActorResource::SpendableGold
            && delta.set_mode == 0
            && delta.flags == [0, 0]
            && delta.value == 15.
        {
            first_income = Some(record.time);
        }
        scenes += usize::from(record.message.is(Opcode::SceneSettings));
        records += 1;
        last = record;
        if last.message.is(Opcode::EndMatch) {
            break;
        }
    }
    assert_eq!(scenes, 1);
    assert!(last.time <= next_clock);
    if let Some(expected_income) = reference.first_ordinary_seconds {
        assert!((first_income.unwrap() - expected_income).abs() < 0.07);
    } else {
        assert!(first_income.is_some());
    }
    assert!(last.message.is(Opcode::EndMatch));
    let end = EndMatchBody::read_exact_or_padded(&last.message.body).unwrap();
    assert_eq!(end.reason, EndMatchReason::CrystalShattered);
    let winner = reference
        .teams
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

fn aral_match_id(sample: u32, offset: u64) -> Uuid {
    // Keep the roster prefix stable. Rooms::reserve seeds the world from the low 64 bits.
    let seed = u64::from(sample).wrapping_add(offset);
    Uuid::from_u128((u128::from(sample) << 96) | u128::from(seed))
}

#[test]
fn aral_seed_offset_preserves_roster_and_wraps_only_the_seed() {
    let sample = 0x1107_a107;
    assert_eq!(
        aral_match_id(sample, 0),
        Uuid::from_u128(0x1107_a107_0000_0000_0000_0000_1107_a107)
    );
    assert_eq!(
        aral_match_id(sample, 17),
        Uuid::from_u128(0x1107_a107_0000_0000_0000_0000_1107_a118)
    );
    assert_eq!(
        aral_match_id(sample, u64::MAX),
        Uuid::from_u128(0x1107_a107_0000_0000_0000_0000_1107_a106)
    );
}

async fn play(root: &Path, reference: &Reference) {
    let rooms = Rooms::new(
        "127.0.0.1".parse().unwrap(),
        "127.0.0.1".into(),
        1,
        Some(Arc::clone(halcyon_data::GameData::builtin())),
    );
    let offset = rise_rosters::seed_offset("HALCYON_ARAL_SEED_OFFSET");
    let id = aral_match_id(reference.sample, offset);
    rooms.set_replay_directory(root).unwrap();
    // Test-only named talent simulation, with levels supplied by the fixture.
    rooms.set_unlock_all_talents(true);
    let mut talent_levels = vec![halcyon_data::TalentLevels::default(); SEATS];
    if reference.skins.is_some() {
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
    let mut live_streams = LiveStreams::new(viewer);
    let mut oracle = oracle::Oracle::from_env(id);
    let skins = resolve_skins(halcyon_data::GameData::builtin(), reference);
    let (mut streams, mut recorder) = {
        let mut room = shared.lock().unwrap();
        let (streams, opening) = enter_scene(&mut room, reference, skins);
        oracle.observe(0, &opening[viewer]);
        oracle.sample(&room.world);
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
        let mut recorder =
            Recorder::start_with_metadata(root.to_path_buf(), id, 1, 0, Arc::default(), metadata)
                .with_wire_buffs(room.wire_buff_instances.clone());
        let snapshot = keyframe::Snapshot::capture(&room, viewer, 0);
        live_streams.record(
            &mut recorder,
            0,
            opening,
            Reservations::default(),
            Some(&snapshot),
        );
        // Rooms::reserve also starts the real-time ticker. Admit ticks only
        // under this producer's lock, including when the writer yields.
        room.admitted = false;
        (streams, recorder)
    };
    let tick = loop {
        wait_for_capacity(&recorder).await;
        let mut room = shared.lock().unwrap();
        room.admitted = true;
        let mut deliveries = Deliveries::default();
        if room.world.winner.is_some() {
            // The final tick already signalled `stop`, so the background room task
            // can commit Ending -> Ended while this producer awaits capacity.
            assert!(matches!(room.phase, RoomPhase::Ending | RoomPhase::Ended));
            room.finish_world();
            let reserved = drain(&mut streams, &mut deliveries);
            live_streams.record(&mut recorder, room.world.tick, deliveries, reserved, None);
            break room.world.tick;
        }
        assert!(
            room.world.tick < super::MAX_TICKS,
            "ARAL {id} must end naturally"
        );
        let next = room.world.tick + 1;
        let checkpoint = next
            .is_multiple_of(CHUNK_TICKS)
            .then(|| keyframe::Snapshot::capture(&room, viewer, next));
        let events = room.tick_capturing_events();
        assert_eq!(room.world.tick, next);
        let reserved = drain(&mut streams, &mut deliveries);
        oracle.observe(next, &deliveries[viewer]);
        oracle.sample(&room.world);
        energy.observe(
            &room.scene_views[viewer],
            &events,
            &deliveries[viewer],
            live_streams.live_count,
        );
        live_streams.record(
            &mut recorder,
            next,
            deliveries,
            reserved,
            checkpoint.as_ref(),
        );
        room.admitted = false;
    };
    drop(recorder);
    oracle.finish();
    let live_count = live_streams.live_count;
    let (manifest, records) = read_finished_replay(&rooms, id, tick).await;
    let path = root.join(id.to_string()).join("live.vgr");
    let live = live_streams.write(&path);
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
    check_live_stream(&path, settings.local_actor, live_count, reference);
    for (seat, hero) in reference.heroes.into_iter().enumerate() {
        let actor = FIRST_ACTOR + seat as u32;
        let spawn = opening()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|body| body.actor == actor)
            .unwrap();
        assert_eq!(spawn.template, u32::from(hero.as_raw()));
        assert_eq!(spawn.skin, skins[seat]);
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

#[test]
fn non_reference_sweep_covers_all_remaining_playable_heroes() {
    let reference_set: std::collections::BTreeSet<u16> = REFERENCES
        .iter()
        .flat_map(|r| r.heroes.iter().map(|h| h.as_raw()))
        .collect();
    let sweep_set: std::collections::BTreeSet<u16> = NON_REFERENCE_SWEEP
        .iter()
        .flat_map(|r| r.heroes.iter().map(|h| h.as_raw()))
        .collect();
    let expected: std::collections::BTreeSet<u16> = halcyon_data::playable_hero_ability_profiles()
        .map(|profile| profile.template.as_raw())
        .filter(|raw| !reference_set.contains(raw))
        .collect();
    assert_eq!(sweep_set, expected);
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

#[tokio::test]
#[ignore = "explicit offline non-reference ARAL sweep; set HALCYON_QA_AI_REPLAY_DIR to a fresh directory"]
async fn offline_ai_aral_non_reference_sweep() {
    let root = PathBuf::from(std::env::var_os("HALCYON_QA_AI_REPLAY_DIR").unwrap());
    assert!(root.is_absolute());
    std::fs::create_dir_all(&root).unwrap();
    assert!(
        root.read_dir().unwrap().next().is_none(),
        "choose a fresh ARAL output directory"
    );
    for reference in &NON_REFERENCE_SWEEP {
        play(&root, reference).await;
    }
}
