//! Complete 5v5 Sovereign's Rise bot matches beyond the reference roster.
//! Set `HALCYON_ORACLE_STATE_DIR` to export the authoritative snapshots beside each VGR, and
//! `HALCYON_QA_SOLO_DIFFICULTY` to replace the difficulty a roster is assigned here.
//! Set `HALCYON_RISE_SEED_OFFSET` to add to the reference seed for all six rosters.
use super::*;
use crate::protocol_invariants_tests::drain;
use halcyon_data::playable_hero_ability_profiles;
use std::collections::BTreeSet;

const MODE: &str = "5v5_bots_solo";
const PLAYERS: usize = 10;
const MAX_TICKS: u64 = 3600 * TICK_HZ;

type Roster = ([&'static str; PLAYERS], BotDifficulty);

const BRUISERS_AND_CARRIES: Roster = (
    [
        "Sanfeng",
        "Reim",
        "Blackfeather",
        "Glaive",
        "Kestrel",
        "Samuel",
        "Celeste",
        "Lyra",
        "Lance",
        "Churnwalker",
    ],
    BotDifficulty::Medium,
);
const STANCES_AND_SUMMONS: Roster = (
    [
        "Grumpjaw", "Yates", "Karas", "Viola", "Miho", "Caine", "Ylva", "Lorelai", "Baptiste",
        "Magnus",
    ],
    BotDifficulty::Hard,
);
const SNIPERS_AND_CAPTAINS: Roster = (
    [
        "Kinetic",
        "Silvernail",
        "Gwen",
        "Baron",
        "Vox",
        "Hero009",
        "SAW",
        "Fortress",
        "Catherine",
        "Phinn",
    ],
    BotDifficulty::VeryHard,
);
const MAGES_AND_ASSASSINS: Roster = (
    [
        "Adagio", "Koshka", "Petal", "Joule", "Hero010", "Sayoc", "Hero016", "Malene", "Flicker",
        "Reza",
    ],
    BotDifficulty::Easy,
);
const LATE_RELEASES: Roster = (
    [
        "Grace", "Kensei", "Anka", "Leo", "Warhawk", "Ishtar", "Shin", "Ringo", "Ozo", "Skye",
    ],
    BotDifficulty::Medium,
);
const ROSTERS: [Roster; 5] = [
    BRUISERS_AND_CARRIES,
    STANCES_AND_SUMMONS,
    SNIPERS_AND_CAPTAINS,
    MAGES_AND_ASSASSINS,
    LATE_RELEASES,
];

async fn rise_match((heroes, difficulty): Roster) {
    let root = PathBuf::from(
        std::env::var_os("HALCYON_QA_AI_REPLAY_DIR")
            .expect("set HALCYON_QA_AI_REPLAY_DIR for this explicit offline run"),
    );
    assert!(
        root.is_absolute(),
        "use an absolute, separate QA output directory"
    );
    std::fs::create_dir_all(&root).expect("create QA output directory");
    let records = roster_match(
        &root,
        MODE,
        Some(&heroes),
        solo_difficulty().unwrap_or(difficulty),
        MAX_TICKS,
        rise_seed(seed_offset("HALCYON_RISE_SEED_OFFSET")),
    )
    .await;
    let spawned = records
        .iter()
        .filter(|record| record.message.is(Opcode::HeroSpawn))
        .map(|record| {
            HeroSpawnBody::read_unpadded_or_padded(&record.message.body)
                .unwrap()
                .actor
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(spawned.len(), PLAYERS);
    for opcode in [Opcode::ActorDeath, Opcode::ItemGrant, Opcode::LevelUp] {
        assert!(
            records.iter().any(|record| record.message.is(opcode)),
            "{opcode:?}"
        );
    }
}

#[test]
fn rise_rosters_and_the_reference_roster_field_every_playable_hero() {
    let fielded = ROSTERS
        .iter()
        .flat_map(|(heroes, _)| heroes)
        .chain(&SOLO_RISE_ROSTER)
        .copied()
        .collect::<BTreeSet<_>>();
    let playable = playable_hero_ability_profiles()
        .map(|profile| profile.hero_id)
        .collect::<BTreeSet<_>>();
    assert_eq!(fielded, playable);
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_rise_bruisers_and_carries() {
    rise_match(BRUISERS_AND_CARRIES).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_rise_stances_and_summons() {
    rise_match(STANCES_AND_SUMMONS).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_rise_snipers_and_captains() {
    rise_match(SNIPERS_AND_CAPTAINS).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_rise_mages_and_assassins() {
    rise_match(MAGES_AND_ASSASSINS).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_rise_late_releases() {
    rise_match(LATE_RELEASES).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_rise_medium_reference() {
    rise_match((SOLO_RISE_ROSTER, BotDifficulty::Medium)).await;
}

pub(super) fn seed_offset(name: &str) -> u64 {
    match std::env::var(name) {
        Ok(value) => value
            .parse()
            .unwrap_or_else(|_| panic!("{name} must be a decimal u64")),
        Err(std::env::VarError::NotPresent) => 0,
        Err(error) => panic!("invalid {name}: {error}"),
    }
}

fn rise_seed(offset: u64) -> Option<u64> {
    const REFERENCE_SEED: u64 = 20_261_124;
    (offset != 0).then(|| REFERENCE_SEED.wrapping_add(offset))
}

#[test]
fn rise_roster_seed_preserves_the_default_and_offsets_the_reference() {
    assert_eq!(rise_seed(0), None);
    assert_eq!(rise_seed(17), Some(20_261_141));
    assert_eq!(rise_seed(u64::MAX), Some(20_261_123));
}

/// The original runner fixes its own seed. Keep its default draft and recording
/// path intact, including Fold's post-lock picks. Nonzero offsets need a seeded
/// reservation before the scene opens, so both modes use the native draft.
pub(super) async fn roster_match(
    root: &Path,
    mode: &str,
    heroes: Option<&[&str]>,
    difficulty: BotDifficulty,
    max_ticks: u64,
    seed: Option<u64>,
) -> Vec<halcyon_protocol::ReplayRecord> {
    let Some(seed) = seed else {
        return run_match(root, mode, heroes, difficulty, false, max_ticks).await;
    };
    let (rooms, id, shared, mut rx, mut opening) =
        confirm_solo_roster(mode, heroes, Some(difficulty), Some(seed));
    let mut oracle = oracle::Oracle::from_env(id);
    rooms.set_replay_directory(root).unwrap();

    let (owner_wire, tick, winner, metadata, batches, settlement) = {
        // Run synchronously under the room lock. The regular socket tick task cannot race
        // this test's clock, and no wall-time pacing is fed to game AI.
        let mut room = shared.lock().unwrap();
        assert_eq!(room.world.tick, 0);
        assert!(!room.world.entities[0].bot);
        room.world.entities[0].bot = true;
        let id = room.world.entities[0].id;
        let mut movements = 0;
        let mut attacks = 0;
        let mut casts = 0;
        let mut damage = 0;
        let mut replay_health = health::ReplayHealth::default();
        let mut locomotion = locomotion::ReplayLocomotion::default();
        replay_health.append(&room, 0, &mut opening, true);
        oracle.observe(0, &opening);
        oracle.sample(&room.world);
        let mut batches = vec![(0, opening, Some(keyframe::Snapshot::capture(&room, 0, 0)))];
        while room.world.winner.is_none() && room.world.tick < max_ticks {
            let next = room.world.tick + 1;
            let checkpoint = next
                .is_multiple_of(CHUNK_TICKS)
                .then(|| keyframe::Snapshot::capture(&room, 0, next));
            let events = room.tick_capturing_events();
            for event in events {
                match event {
                    Event::Combat(CombatEvent::Attack { source, .. }) if source == id => {
                        attacks += 1
                    }
                    Event::Combat(CombatEvent::Cast { source, .. }) if source == id => casts += 1,
                    Event::Combat(CombatEvent::Damage { source, amount, .. })
                        if source == id && amount > 0.0 =>
                    {
                        damage += 1
                    }
                    Event::Lifecycle(LifecycleEvent::Move { id: actor, .. }) if actor == id => {
                        movements += 1
                    }
                    _ => {}
                }
            }
            let mut messages = drain(&mut rx);
            oracle.observe(room.world.tick, &messages);
            oracle.sample(&room.world);
            if checkpoint.is_some() {
                replay_health.append(&room, 0, &mut messages, true);
                locomotion.append(&room, 0, &mut messages, true);
            }
            if checkpoint.is_some() || !messages.is_empty() {
                batches.push((room.world.tick, messages, checkpoint));
            }
        }
        if room.world.winner.is_some()
            && room.phase == crate::RoomPhase::Ending
            && !*room.stop.borrow()
        {
            room.finish_world();
            let final_messages = drain(&mut rx);
            if !final_messages.is_empty() {
                batches.push((room.world.tick, final_messages, None));
            }
        }
        assert!(
            movements > 0 && attacks > 0 && damage > 0,
            "seat 0 sim movement={movements} attacks={attacks} casts={casts} damage={damage}"
        );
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
        (
            u32::from(wire_id(id)),
            room.world.tick,
            room.world.winner,
            metadata,
            batches,
            keyframe::BlitzSettlement::capture(&room, 0),
        )
    };

    oracle.finish();
    let (manifest, records) =
        record_replay(&rooms, root, id, tick, metadata, batches, settlement).await;
    let owner = &manifest.participants[0];
    assert_eq!((owner.slot, owner.team, owner.bot), (0, 0, true));
    assert!(manifest.participants.iter().all(|actor| actor.bot));
    if let Some(roster) = heroes {
        assert!(
            manifest
                .participants
                .iter()
                .map(|p| p.hero.as_str())
                .eq(roster.iter().copied())
        );
    }
    assert!(records.windows(2).all(|pair| pair[0].time <= pair[1].time));
    assert!(records.iter().any(|record| {
        record.time == 0.0
            && record.message.is(Opcode::HeroSpawn)
            && HeroSpawnBody::read_unpadded_or_padded(&record.message.body)
                .is_ok_and(|body| body.actor == owner_wire)
    }));
    if let Some(winner) = winner {
        assert!(
            records
                .iter()
                .any(|record| record.message.is(Opcode::PostMatchStats))
        );
        let game_over = records.last().expect("final VGR record");
        assert_eq!(game_over.time, tick as f32 / TICK_HZ as f32);
        assert!(game_over.message.is(Opcode::EndMatch));
        assert_eq!(
            game_over.message.body[..4],
            (u32::from(winner) + 1).to_be_bytes()
        );
    } else {
        assert_eq!(mode, MODE, "non-5v5 mode must finish naturally");
    }
    println!(
        "AI owner replay {id}, {mode}, {:?}, tick {tick}, winner {winner:?}, {} chunks, {} records, path {}",
        difficulty,
        manifest.chunk_count,
        records.len(),
        root.join(id.to_string()).display()
    );
    records
}
