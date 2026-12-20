use crate::{
    Message, Opcode, Rooms,
    modes::aral::{self, fixtures},
};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{Fields, HeroSpawnBody};
use halcyon_types::{MatchHost, Reservation};
use uuid::Uuid;

#[tokio::test]
async fn all_aral_opening_effects_match_the_original_seven_rosters() {
    use halcyon_protocol::BuffApplication;
    use std::collections::BTreeSet;
    let data = halcyon_data::GameData::builtin();
    let rows = include_str!("aral_opening_effects.tsv")
        .lines()
        .skip(1)
        .map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [sample, packet, actor, hero, team, hex] = fields[..] else {
                panic!("{line}")
            };
            (
                sample,
                packet,
                actor.parse::<u32>().unwrap(),
                hero.parse::<u16>().unwrap(),
                team.parse::<u8>().unwrap(),
                fixtures::bytes(hex),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 391);
    let spawns = fixtures::indexed(include_str!("hero_openings.tsv"))
        .map(|(game, index, message)| {
            assert!(message.is(Opcode::HeroSpawn));
            let hero = HeroSpawnBody::read_body(&message.body).unwrap();
            assert_eq!(hero.encode(), message, "{game} #{index}");
            (game, index, hero)
        })
        .collect::<Vec<_>>();
    let mut openings = spawns.chunk_by(|left, right| left.0 == right.0);
    let mut games = 0;
    for sample in rows.chunk_by(|a, b| a.0 == b.0) {
        games += 1;
        let original = openings.next().unwrap();
        assert_eq!(original.len(), aral::SEATS);
        let roster = sample
            .chunk_by(|a, b| a.2 == b.2)
            .map(|group| &group[0])
            .rev()
            .collect::<Vec<_>>();
        assert_eq!(roster.len(), aral::SEATS);
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(std::sync::Arc::clone(data)),
        );
        // The first three games used the older max-level grant. Later
        // players had a level-one grant for each slot, including Idris.
        let max_grant = original[0].0 <= 2;
        rooms.set_unlock_all_talents(max_grant);
        let talent_levels = if max_grant {
            Vec::new()
        } else {
            roster
                .iter()
                .map(|row| {
                    let mut levels = halcyon_data::TalentLevels::default();
                    levels.insert(row.3, std::num::NonZeroU8::MIN);
                    levels
                })
                .collect()
        };
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..aral::SEATS).map(|_| Uuid::new_v4()).collect(),
                teams: roster.iter().map(|row| row.4 - 1).collect(),
                mode: "casual_aral".into(),
                difficulty: None,
                talent_levels: Vec::new(),
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        // Replay the catalogue inputs at the encoder boundary. Legacy 243,
        // 409, 246 and 927 grants in these snapshots are outside the local
        // inventory's verified triplets. Do not extend reservation authority.
        room.talent_levels = talent_levels;
        for (seat, row) in roster.iter().enumerate() {
            let hero = EntityTemplate::from_raw(row.3).unwrap().hero_id().unwrap();
            room.world.select_hero(seat, hero, data).unwrap();
            room.picks[seat].name = hero.into();
            let pick = &original[aral::SEATS - 1 - seat].2;
            assert_eq!(pick.actor, row.2);
            assert_eq!(pick.template, u32::from(row.3));
            room.picks[seat].skin = pick.skin;
        }
        let opening = aral::opening(&mut room, 0, None);
        let heroes = opening
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .enumerate()
            .map(|(ordinal, m)| {
                let body = HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
                let (game, index, recorded) = &original[ordinal];
                compare_opening_hero(*game, *index, recorded, &body);
                let speed = if body.template == 250 { 0.41 } else { 0.5 };
                assert!(
                    (body.move_speed_bonus - speed).abs() < 1e-5,
                    "{} actor {} move bonus {}",
                    sample[0].0,
                    body.actor,
                    body.move_speed_bonus
                );
                if body.template == 250 {
                    assert!((body.attack_speed_bonus - 0.15).abs() < 1e-5);
                }
                (body.actor, body.template, body.team)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            heroes,
            roster
                .iter()
                .rev()
                .map(|r| (r.2, u32::from(r.3), u32::from(r.4)))
                .collect::<Vec<_>>()
        );
        let start = opening
            .iter()
            .rposition(|m| m.is(Opcode::EntitySpawn))
            .unwrap()
            + 1;
        let mut instances = BTreeSet::new();
        let mut handles = std::collections::BTreeMap::new();
        for (message, (sample, packet, _, _, _, expected)) in opening[start..].iter().zip(sample) {
            let context = format!("{sample} #{packet}");
            assert!(message.is(Opcode::ApplyBuffExtended), "{context}");
            let Fields::BuffApplication(actual) = message.fields().unwrap() else {
                panic!("{context}")
            };
            assert!(instances.insert(actual.prefix.instance), "{context}");
            let mut want = expected.clone();
            handles.insert(
                u32::from_be_bytes(want[10..14].try_into().unwrap()),
                actual.prefix.instance,
            );
            // Scene handles are allocated per connection. The reference
            // scene was sampled partway through a 0.5s pad refresh.
            want[10..14].copy_from_slice(&actual.prefix.instance.to_be_bytes());
            if matches!(actual.prefix.definition, 121 | 174 | 254) {
                let recorded = Message::new(Opcode::ApplyBuffExtended.raw(), expected.clone());
                let Fields::BuffApplication(BuffApplication { prefix, .. }) =
                    recorded.fields().unwrap()
                else {
                    panic!("{context}")
                };
                let full = if actual.prefix.definition == 254 {
                    20.0
                } else {
                    1.5
                };
                assert!(
                    (full - 0.51..=full).contains(&prefix.duration()),
                    "{context}"
                );
                assert_eq!(actual.prefix.duration(), full, "{context}");
                want[8..10].copy_from_slice(&actual.prefix.duration_bits.to_be_bytes());
            }
            assert_eq!(message.body[..34], want, "{context}");
            assert!(actual.suffix.iter().all(|&v| v == 0));
        }
        assert_eq!(instances.len(), sample.len());
        assert_match_start(&mut room.world, sample[0].0, &handles);
    }
    assert_eq!(games, 7);
    assert!(openings.next().is_none());
}

fn compare_opening_hero(game: u8, index: usize, recorded: &HeroSpawnBody, sent: &HeroSpawnBody) {
    let mut expected = recorded.clone();
    // The current CE guest has Rare 10. The first three archived
    // matches predate that grant. Check the original before substituting.
    if game <= 2 {
        let rare = if halcyon_data::hero_talent_slot_is_reversed(recorded.template as u16) {
            2
        } else {
            0
        };
        assert_eq!(expected.talent_levels[rare], 20);
        expected.talent_levels[rare] = 10;
    }
    // Four descriptors have an extra byte with no known draft input.
    // Keep their raw values in the fixtures and enforce the host default.
    let descriptor = match (game, recorded.actor) {
        (0, 1501) | (2, 1505) => 0xff00,
        (1, 1504) => 0xff02,
        (6, 1502) => 0xff01,
        _ => HeroSpawnBody::DEFAULT_FLAGS16,
    };
    assert_eq!(recorded.flags16, descriptor);
    expected.flags16 = HeroSpawnBody::DEFAULT_FLAGS16;
    // Two east pad headings and SAW's speed layer vary by a single ULP.
    if matches!((game, recorded.actor), (4 | 7, 1501)) {
        assert!(
            expected.forward[2]
                .to_bits()
                .abs_diff(sent.forward[2].to_bits())
                <= 1
        );
        expected.forward[2] = sent.forward[2];
    }
    if recorded.template == u32::from(EntityTemplate::Saw.as_raw()) {
        assert!(
            expected
                .move_speed_bonus
                .to_bits()
                .abs_diff(sent.move_speed_bonus.to_bits())
                <= 1
        );
        expected.move_speed_bonus = sent.move_speed_bonus;
    }
    assert_eq!(
        sent, &expected,
        "ARAL {game} #{index}, actor {}",
        recorded.actor
    );
    assert_eq!(sent.encode(), expected.encode());
}

fn assert_match_start(
    world: &mut halcyon_sim::World,
    sample: &str,
    handles: &std::collections::BTreeMap<u32, u32>,
) {
    let expected = include_str!("aral_start.tsv")
        .lines()
        .skip(1)
        .filter(|line| line.starts_with(sample))
        .collect::<Vec<_>>();
    let mut messages = Vec::new();
    aral::match_started(world, &mut messages);
    assert_eq!(messages.len(), expected.len(), "{sample}");
    for (mut m, line) in messages.into_iter().zip(expected) {
        let values: Vec<_> = line.split_whitespace().collect();
        let [_, _, opcode, body] = values[..] else {
            panic!("{line}")
        };
        m.pad_transport_body();
        let mut want = fixtures::bytes(body);
        assert_eq!(m.opcode, u16::from_str_radix(opcode, 16).unwrap(), "{line}");
        if m.is(Opcode::ModifyBuffStack) {
            let handle = u32::from_be_bytes(want[4..8].try_into().unwrap());
            want[4..8].copy_from_slice(&handles[&handle].to_be_bytes());
        } else if m.is(Opcode::ApplyBuffCompact) {
            want[10..14].copy_from_slice(&m.body[10..14]);
        }
        assert_eq!(m.body, want, "{line}");
    }
    let tick = world.tick;
    world.tick = 1;
    let mut reconnect = Vec::new();
    aral::match_started(world, &mut reconnect);
    assert!(reconnect.is_empty());
    world.tick = tick;
}
