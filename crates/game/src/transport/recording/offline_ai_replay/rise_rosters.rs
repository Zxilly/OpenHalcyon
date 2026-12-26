//! Complete 5v5 Sovereign's Rise bot matches beyond the reference roster.
//! Set `HALCYON_ORACLE_STATE_DIR` to export the authoritative snapshots beside each VGR, and
//! `HALCYON_QA_SOLO_DIFFICULTY` to replace the difficulty a roster is assigned here.
use super::*;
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
    let records = run_match(
        &root,
        MODE,
        Some(&heroes),
        solo_difficulty().unwrap_or(difficulty),
        false,
        MAX_TICKS,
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
