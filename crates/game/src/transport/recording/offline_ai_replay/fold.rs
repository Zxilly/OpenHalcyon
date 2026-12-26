//! Complete 3v3 Halcyon Fold bot matches for the client memory oracle.
//! Set `HALCYON_ORACLE_STATE_JSONL` or `HALCYON_ORACLE_STATE_DIR` to export the
//! authoritative snapshots beside each VGR. Set `HALCYON_FOLD_SEED_OFFSET`
//! for a different world seed on the default and all eleven audit rosters.
use super::*;
use halcyon_data::EntityTemplate;
use halcyon_protocol::{ActorRespawnBody, DeathBody, EntitySpawnBody, ReplayRecord};
use std::collections::BTreeSet;

const MODE: &str = "standard_bots_solo";
const PLAYERS: usize = 6;
const MAX_TICKS: u64 = 3600 * TICK_HZ;

/// What the seat-zero client was told about one match.
#[derive(Debug, Default)]
struct FoldCoverage {
    heroes: BTreeSet<u32>,
    hero_deaths: usize,
    hero_respawns: usize,
    item_grants: usize,
    level_ups: usize,
    /// Announced deaths of anything other than a hero, by template.
    deaths: BTreeMap<u16, usize>,
}

impl FoldCoverage {
    fn from_records(records: &[ReplayRecord]) -> Self {
        let mut coverage = Self::default();
        let mut templates = BTreeMap::new();
        for ReplayRecord { message, .. } in records {
            match message.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body).unwrap();
                    coverage.heroes.insert(spawn.actor);
                }
                Some(Opcode::EntitySpawn) => {
                    let spawn = EntitySpawnBody::read_body(&message.body).unwrap();
                    templates.insert(spawn.actor, u16::try_from(spawn.template).unwrap());
                }
                Some(Opcode::ActorDeath) => {
                    let death = DeathBody::read_body(&message.body).unwrap();
                    if coverage.heroes.contains(&death.victim) {
                        coverage.hero_deaths += 1;
                    } else if let Some(template) = templates.get(&death.victim) {
                        *coverage.deaths.entry(*template).or_default() += 1;
                    }
                }
                Some(Opcode::ActorRespawn) => {
                    let respawn = ActorRespawnBody::read_body(&message.body).unwrap();
                    coverage.hero_respawns += usize::from(coverage.heroes.contains(&respawn.actor));
                }
                Some(Opcode::ItemGrant) => coverage.item_grants += 1,
                Some(Opcode::LevelUp) => coverage.level_ups += 1,
                _ => {}
            }
        }
        coverage
    }

    fn deaths_of(&self, templates: &[EntityTemplate]) -> usize {
        templates
            .iter()
            .filter_map(|template| self.deaths.get(&template.as_raw()))
            .sum()
    }

    fn assert_complete_match(&self) {
        assert_eq!(self.heroes.len(), PLAYERS, "{self:?}");
        assert!(self.hero_deaths > 0, "{self:?}");
        assert!(self.hero_respawns > 0, "{self:?}");
        assert!(self.item_grants > 0, "{self:?}");
        assert!(self.level_ups > 0, "{self:?}");
        let minions = [
            EntityTemplate::RangedMinion,
            EntityTemplate::LeadMinion,
            EntityTemplate::TankMinion,
        ];
        assert!(self.deaths_of(&minions) > 0, "{self:?}");
    }
}

fn output_root() -> PathBuf {
    let root = PathBuf::from(
        std::env::var_os("HALCYON_QA_AI_REPLAY_DIR")
            .expect("set HALCYON_QA_AI_REPLAY_DIR for this explicit offline run"),
    );
    assert!(
        root.is_absolute(),
        "use an absolute, separate QA output directory"
    );
    std::fs::create_dir_all(&root).expect("create QA output directory");
    root
}

fn fold_seed(offset: u64) -> Option<u64> {
    // Even Some(0) would select the pre-lock draft instead of the original fixture.
    (offset != 0).then_some(offset)
}

#[test]
fn fold_zero_offset_keeps_the_original_draft() {
    assert_eq!(fold_seed(0), None);
    assert_eq!(fold_seed(17), Some(17));
}

async fn fold_match(root: &Path, heroes: Option<&[&str]>, difficulty: BotDifficulty) {
    let offset = rise_rosters::seed_offset("HALCYON_FOLD_SEED_OFFSET");
    let records =
        rise_rosters::roster_match(root, MODE, heroes, difficulty, MAX_TICKS, fold_seed(offset))
            .await;
    let coverage = FoldCoverage::from_records(&records);
    println!("Fold coverage {coverage:?}");
    coverage.assert_complete_match();
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_generates_native_owner_replay() {
    fold_match(&output_root(), None, BotDifficulty::Medium).await;
}

/// The audit rosters, from easy to very hard bots. Use
/// `HALCYON_ORACLE_STATE_DIR` here, since every room needs its own JSONL.
#[tokio::test]
#[ignore = "explicit offline QA batch; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_rosters_generate_native_owner_replays() {
    let root = output_root();
    for (heroes, difficulty) in audit::ROSTERS {
        fold_match(&root, Some(&heroes), difficulty).await;
    }
}

type Roster = ([&'static str; PLAYERS], BotDifficulty);

const SUPPLEMENTAL: [Roster; 5] = [
    (
        ["Phinn", "Karas", "Kensei", "Ardan", "SAW", "Koshka"],
        BotDifficulty::Medium,
    ),
    (
        ["Hero009", "Flicker", "Anka", "Tony", "Celeste", "Alpha"],
        BotDifficulty::Hard,
    ),
    (
        ["Hero010", "Caine", "Baptiste", "Ylva", "Leo", "Malene"],
        BotDifficulty::VeryHard,
    ),
    (
        ["Silvernail", "Miho", "Samuel", "Warhawk", "Shin", "Reza"],
        BotDifficulty::Easy,
    ),
    (
        ["Magnus", "Sayoc", "Skye", "Lance", "Vox", "Grace"],
        BotDifficulty::Medium,
    ),
];

#[tokio::test]
async fn fold_rosters_field_every_playable_hero() {
    use crate::protocol_invariants_tests::confirm_solo_roster;
    use halcyon_data::{hero_ability_profile, playable_hero_ability_profiles};

    let (_, _, shared, _, _) =
        confirm_solo_roster(MODE, None, Some(BotDifficulty::Medium), fold_seed(0));
    let room = shared.lock().unwrap();
    let mut fielded = (0..PLAYERS)
        .map(|seat| {
            hero_ability_profile(room.world.entities[seat].type_id)
                .unwrap()
                .hero_id
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(1 + audit::ROSTERS.len() + SUPPLEMENTAL.len(), 12);
    for (heroes, _) in audit::ROSTERS.into_iter().chain(SUPPLEMENTAL) {
        assert_eq!(heroes.into_iter().collect::<BTreeSet<_>>().len(), PLAYERS);
        fielded.extend(heroes);
    }
    let playable = playable_hero_ability_profiles()
        .map(|profile| profile.hero_id)
        .collect::<BTreeSet<_>>();
    assert_eq!(fielded, playable);
    assert_eq!(fielded.len(), 57);
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_r7() {
    let (heroes, difficulty) = SUPPLEMENTAL[0];
    fold_match(&output_root(), Some(&heroes), difficulty).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_r8() {
    let (heroes, difficulty) = SUPPLEMENTAL[1];
    fold_match(&output_root(), Some(&heroes), difficulty).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_r9() {
    let (heroes, difficulty) = SUPPLEMENTAL[2];
    fold_match(&output_root(), Some(&heroes), difficulty).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_r10() {
    let (heroes, difficulty) = SUPPLEMENTAL[3];
    fold_match(&output_root(), Some(&heroes), difficulty).await;
}

#[tokio::test]
#[ignore = "explicit offline QA artifact; set HALCYON_QA_AI_REPLAY_DIR to a separate output directory"]
async fn offline_ai_fold_r11() {
    let (heroes, difficulty) = SUPPLEMENTAL[4];
    fold_match(&output_root(), Some(&heroes), difficulty).await;
}
