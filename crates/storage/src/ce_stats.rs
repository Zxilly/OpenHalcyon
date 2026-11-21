use crate::{
    Result,
    schema::{
        ce_completed, ce_daily_wins, ce_hero_matches, ce_match_handles, ce_player_matches, ce_wait,
        ce_wait_history, community_players, community_quests, events, federated_queue, matches,
        player_penalties, player_ratings, players,
    },
};
use diesel::{
    connection::SimpleConnection,
    dsl::{exists, sql},
    prelude::*,
    sql_types::{BigInt, Bool, Double, Nullable, Text},
    sqlite::SqliteConnection,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

diesel::define_sql_function!(fn unixepoch() -> BigInt);

pub const DEFAULT_MMR: i32 = 1200;
pub const DEFAULT_BLITZ_ELO: f64 = 1000.0;
pub const DEFAULT_KARMA_SCORE: i32 = 50;
pub const DEFAULT_KARMA_LEVEL: i32 = 1;
pub const GREAT_KARMA_GLORY_BONUS: f64 = 0.20;

const MIN_MMR: i32 = 100;
const MAX_MMR: i32 = 4000;
const RANKED_K_FACTOR: f64 = 32.0;
const BLITZ_K_FACTOR: f64 = 24.0;
const MAX_ACCOUNT_LEVEL: u16 = 100;
const MAX_LPQ_MATCHES: i32 = 5;

#[derive(Default)]
pub struct ParsedPlayerOutcome {
    pub completed: bool,
    pub won: Option<bool>,
    pub hero: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeKind {
    Ranked3v3,
    Ranked5v5,
    Blitz,
    Casual,
    Bots,
    Practice,
    Tutorial,
}

impl ModeKind {
    pub fn parse(mode: Option<&str>) -> Self {
        let Some(raw) = mode else {
            return Self::Casual;
        };
        let lower = raw.to_ascii_lowercase();
        if lower.contains("tutorial") {
            return Self::Tutorial;
        }
        if lower.contains("practice") {
            return Self::Practice;
        }
        if lower.contains("bots") || lower.contains("coop") || lower == "solo" {
            return Self::Bots;
        }
        if matches!(
            lower.as_str(),
            "ranked" | "3v3_pvp_ranked" | "3v3_ranked" | "ranked_3v3"
        ) {
            return Self::Ranked3v3;
        }
        if matches!(
            lower.as_str(),
            "5v5_pvp_ranked" | "5v5_ranked" | "ranked_5v5"
        ) {
            return Self::Ranked5v5;
        }
        if matches!(
            lower.as_str(),
            "blitz"
                | "blitz_3v3"
                | "blitz_ranked"
                | "blitz_pvp_ranked"
                | "blitz_pvp_revamp"
                | "blitz_pvp_pure"
        ) {
            return Self::Blitz;
        }
        Self::Casual
    }

    pub const fn is_ranked(self) -> bool {
        matches!(self, Self::Ranked3v3 | Self::Ranked5v5)
    }

    pub const fn clears_lpq(self) -> bool {
        !matches!(self, Self::Tutorial | Self::Practice)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenaltyKind {
    None,
    MatchRejection,
    Dodge,
    Afk,
    LowPriorityQueue,
}

impl PenaltyKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::MatchRejection => "match_rejection",
            Self::Dodge => "dodge",
            Self::Afk => "afk",
            Self::LowPriorityQueue => "lpq",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "match_rejection" => Self::MatchRejection,
            "dodge" => Self::Dodge,
            "afk" => Self::Afk,
            "lpq" => Self::LowPriorityQueue,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueEligibility {
    Allowed,
    LockedOut {
        reason: PenaltyKind,
        remaining_ms: i64,
    },
    RankedBlockedByLpq {
        remaining_matches: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Queryable, Selectable)]
#[diesel(table_name = player_ratings)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct PlayerRatings {
    pub player: String,
    pub mmr_3v3: i32,
    pub vst_3v3: f64,
    pub tier_3v3: i32,
    pub season_max_tier_3v3: i32,
    pub mmr_5v5: i32,
    pub vst_5v5: f64,
    pub tier_5v5: i32,
    pub season_max_tier_5v5: i32,
    pub blitz_elo: f64,
    pub karma_score: i32,
    pub karma_level: i32,
    pub account_level: i32,
    pub account_xp: i64,
    pub updated_at_ms: i64,
}

impl Default for PlayerRatings {
    fn default() -> Self {
        Self {
            player: String::new(),
            mmr_3v3: DEFAULT_MMR,
            vst_3v3: 0.0,
            tier_3v3: 0,
            season_max_tier_3v3: 0,
            mmr_5v5: DEFAULT_MMR,
            vst_5v5: 0.0,
            tier_5v5: 0,
            season_max_tier_5v5: 0,
            blitz_elo: DEFAULT_BLITZ_ELO,
            karma_score: DEFAULT_KARMA_SCORE,
            karma_level: DEFAULT_KARMA_LEVEL,
            account_level: 1,
            account_xp: 0,
            updated_at_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = player_penalties)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct PlayerPenalties {
    pub player: String,
    pub rejection_count: i32,
    pub dodge_count: i32,
    pub afk_count: i32,
    pub reason: String,
    pub locked_until_ms: i64,
    pub lpq_matches_remaining: i32,
    pub updated_at_ms: i64,
}

impl Default for PlayerPenalties {
    fn default() -> Self {
        Self {
            player: String::new(),
            rejection_count: 0,
            dodge_count: 0,
            afk_count: 0,
            reason: PenaltyKind::None.as_str().to_owned(),
            locked_until_ms: 0,
            lpq_matches_remaining: 0,
            updated_at_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TierProgress {
    pub tier: u8,
    pub major_tier: u8,
    pub bronze_line: f64,
    pub silver_line: f64,
    pub gold_line: f64,
    pub progress: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchFinishReason {
    #[default]
    Completed,
    Dodged,
    AdminTerminated,
    Error,
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FinishPlayerEntry {
    team: Option<i64>,
    #[serde(deserialize_with = "deserialize_victory")]
    victory: Option<bool>,
    hero: Option<String>,
    afk: Option<bool>,
    dodged: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FinishPayload {
    reason: MatchFinishReason,
    winner: Option<i64>,
    deserters: Vec<String>,
    dodgers: Vec<String>,
    players: BTreeMap<String, FinishPlayerEntry>,
}

fn deserialize_victory<'de, D>(deserializer: D) -> std::result::Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Bool(v)) => Some(v),
        Some(Value::Number(n)) if n.as_i64() == Some(0) => Some(false),
        Some(Value::Number(n)) if n.as_i64() == Some(1) => Some(true),
        _ => None,
    })
}

fn parse_finish_payload(result: Option<&Value>) -> FinishPayload {
    let Some(value) = result else {
        return FinishPayload::default();
    };
    FinishPayload::deserialize(value).unwrap_or_default()
}

#[derive(QueryableByName)]
struct LegacyCompletedRow {
    #[diesel(sql_type = Text)]
    player: String,
    #[diesel(sql_type = Text)]
    room: String,
    #[diesel(sql_type = Nullable<Bool>)]
    won: Option<bool>,
    #[diesel(sql_type = Nullable<Text>)]
    hero: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    mode: Option<String>,
    #[diesel(sql_type = Nullable<BigInt>)]
    day: Option<i64>,
}

#[derive(QueryableByName)]
struct CompletedRow {
    #[diesel(sql_type = Text)]
    player: String,
    #[diesel(sql_type = Nullable<Bool>)]
    won: Option<bool>,
    #[diesel(sql_type = Nullable<Text>)]
    hero: Option<String>,
    #[diesel(sql_type = Nullable<Text>)]
    mode: Option<String>,
    #[diesel(sql_type = Nullable<BigInt>)]
    day: Option<i64>,
}

#[derive(QueryableByName)]
struct DayResult {
    #[diesel(sql_type = BigInt)]
    day: i64,
}

#[derive(QueryableByName)]
struct NowMsResult {
    #[diesel(sql_type = BigInt)]
    ms: i64,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct PlayerMatchStats {
    pub completed: u64,
    pub wins: u64,
    pub completed_non_tutorial: u64,
    #[serde(rename = "winsToday")]
    pub wins_today: u64,
    pub wins_aral: u64,
    pub wins_blitz: u64,
    pub wins_blitz_rounds_casual: u64,
    pub wins_casual: u64,
    pub wins_ranked: u64,
    #[serde(rename = "winStreak", skip_serializing_if = "Option::is_none")]
    pub win_streak: Option<u64>,
    #[serde(rename = "lossStreak", skip_serializing_if = "Option::is_none")]
    pub loss_streak: Option<u64>,
}

impl PlayerMatchStats {
    pub fn with_streak_defaults(mut self) -> Self {
        self.win_streak.get_or_insert(0);
        self.loss_streak.get_or_insert(0);
        self
    }
}

/// Convert Vainglory skill-tier VST (`0.0..=3000.0+`) into 10 major tiers with Bronze/Silver/Gold boundaries.
pub fn vst_to_tier_info(vst: f64) -> TierProgress {
    let vst = if vst.is_finite() { vst.max(0.0) } else { 0.0 };
    const TIER_BOUNDS: [(f64, f64, f64, f64); 10] = [
        (0.0, 200.0, 300.0, 400.0),
        (400.0, 600.0, 700.0, 800.0),
        (800.0, 1000.0, 1100.0, 1200.0),
        (1200.0, 1267.0, 1334.0, 1400.0),
        (1400.0, 1467.0, 1534.0, 1600.0),
        (1600.0, 1667.0, 1734.0, 1800.0),
        (1800.0, 1867.0, 1934.0, 2000.0),
        (2000.0, 2067.0, 2134.0, 2200.0),
        (2200.0, 2267.0, 2334.0, 2400.0),
        (2400.0, 2600.0, 2800.0, 3000.0),
    ];
    let major = TIER_BOUNDS
        .iter()
        .rposition(|(start, _, _, _)| vst >= *start)
        .unwrap_or(0);
    let (bronze_line, silver_line, gold_line, tier_max) = TIER_BOUNDS[major];
    let sub = if vst >= gold_line {
        2
    } else if vst >= silver_line {
        1
    } else {
        0
    };
    let tier = (major * 3 + sub).min(29) as u8;
    let progress = ((vst - bronze_line) / (tier_max - bronze_line)).clamp(0.0, 1.0);
    TierProgress {
        tier,
        major_tier: major as u8,
        bronze_line,
        silver_line,
        gold_line,
        progress,
    }
}

/// Convert cumulative account XP to `(level, level_min_xp, level_max_xp)`.
pub fn xp_to_level_bounds(xp: u64) -> (u16, u64, u64) {
    let mut level: u16 = 1;
    let mut min_xp: u64 = 0;
    let mut step: u64 = 100;
    while level < MAX_ACCOUNT_LEVEL && xp >= min_xp.saturating_add(step) {
        min_xp = min_xp.saturating_add(step);
        level += 1;
        step = step.saturating_add(50);
    }
    (level, min_xp, min_xp.saturating_add(step))
}

pub fn karma_level_from_score(score: i32) -> u8 {
    if score < 25 {
        0
    } else if score < 75 {
        1
    } else {
        2
    }
}

pub fn karma_glory_bonus(karma_level: u8) -> f64 {
    if karma_level >= 2 {
        GREAT_KARMA_GLORY_BONUS
    } else {
        0.0
    }
}

pub fn current_time_ms(db: &mut SqliteConnection) -> Result<i64> {
    let row = diesel::sql_query("SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER) AS ms")
        .get_result::<NowMsResult>(db)?;
    Ok(row.ms)
}

pub fn read_player_ratings(db: &mut SqliteConnection, player: &str) -> Result<PlayerRatings> {
    Ok(player_ratings::table
        .find(player)
        .select(PlayerRatings::as_select())
        .first::<PlayerRatings>(db)
        .optional()?
        .unwrap_or_else(|| PlayerRatings {
            player: player.to_owned(),
            ..Default::default()
        }))
}

pub fn read_player_penalties(db: &mut SqliteConnection, player: &str) -> Result<PlayerPenalties> {
    Ok(player_penalties::table
        .find(player)
        .select(PlayerPenalties::as_select())
        .first::<PlayerPenalties>(db)
        .optional()?
        .unwrap_or_else(|| PlayerPenalties {
            player: player.to_owned(),
            ..Default::default()
        }))
}

pub fn mode_mmr(ratings: &PlayerRatings, mode: &str) -> u32 {
    match ModeKind::parse(Some(mode)) {
        ModeKind::Ranked3v3 => ratings.mmr_3v3.clamp(MIN_MMR, MAX_MMR) as u32,
        ModeKind::Ranked5v5 => ratings.mmr_5v5.clamp(MIN_MMR, MAX_MMR) as u32,
        ModeKind::Blitz => ratings.blitz_elo.round().clamp(100.0, 4000.0) as u32,
        _ if mode.to_ascii_lowercase().contains("5v5") => {
            ratings.mmr_5v5.clamp(MIN_MMR, MAX_MMR) as u32
        }
        _ => ratings.mmr_3v3.clamp(MIN_MMR, MAX_MMR) as u32,
    }
}

pub fn read_party_mmr(db: &mut SqliteConnection, players: &[String], mode: &str) -> Result<u32> {
    let kind = ModeKind::parse(Some(mode));
    let default = if kind == ModeKind::Blitz {
        DEFAULT_BLITZ_ELO.round() as u32
    } else {
        DEFAULT_MMR as u32
    };
    if players.is_empty() {
        return Ok(default);
    }
    let rows = player_ratings::table
        .filter(player_ratings::player.eq_any(players))
        .select(PlayerRatings::as_select())
        .load::<PlayerRatings>(db)?;
    let by_player: BTreeMap<&str, &PlayerRatings> =
        rows.iter().map(|r| (r.player.as_str(), r)).collect();
    let total: u64 = players
        .iter()
        .map(|id| {
            u64::from(
                by_player
                    .get(id.as_str())
                    .map_or(default, |r| mode_mmr(r, mode)),
            )
        })
        .sum();
    let count = players.len() as u64;
    Ok(((total + count / 2) / count) as u32)
}

pub fn check_queue_eligibility(
    db: &mut SqliteConnection,
    players: &[String],
    mode: &str,
) -> Result<QueueEligibility> {
    if players.is_empty() {
        return Ok(QueueEligibility::Allowed);
    }
    let now_ms = current_time_ms(db)?;
    let kind = ModeKind::parse(Some(mode));
    let penalties = player_penalties::table
        .filter(player_penalties::player.eq_any(players))
        .select(PlayerPenalties::as_select())
        .load::<PlayerPenalties>(db)?;
    let mut blocked_lpq = None;
    for p in penalties {
        if p.locked_until_ms > now_ms {
            return Ok(QueueEligibility::LockedOut {
                reason: PenaltyKind::parse(&p.reason),
                remaining_ms: p.locked_until_ms - now_ms,
            });
        }
        if kind.is_ranked() && p.lpq_matches_remaining > 0 {
            blocked_lpq = Some(blocked_lpq.map_or(p.lpq_matches_remaining, |cur: i32| {
                cur.max(p.lpq_matches_remaining)
            }));
        }
    }
    if let Some(remaining_matches) = blocked_lpq {
        return Ok(QueueEligibility::RankedBlockedByLpq { remaining_matches });
    }
    Ok(QueueEligibility::Allowed)
}

fn ensure_rating_and_penalty_rows(
    db: &mut SqliteConnection,
    player: &str,
) -> Result<(PlayerRatings, PlayerPenalties)> {
    diesel::insert_into(player_ratings::table)
        .values(player_ratings::player.eq(player))
        .on_conflict_do_nothing()
        .execute(db)?;
    diesel::insert_into(player_penalties::table)
        .values(player_penalties::player.eq(player))
        .on_conflict_do_nothing()
        .execute(db)?;
    Ok((
        read_player_ratings(db, player)?,
        read_player_penalties(db, player)?,
    ))
}

fn save_ratings(db: &mut SqliteConnection, ratings: &PlayerRatings) -> Result<()> {
    diesel::update(player_ratings::table.find(&ratings.player))
        .set((
            player_ratings::mmr_3v3.eq(ratings.mmr_3v3),
            player_ratings::vst_3v3.eq(ratings.vst_3v3),
            player_ratings::tier_3v3.eq(ratings.tier_3v3),
            player_ratings::season_max_tier_3v3.eq(ratings.season_max_tier_3v3),
            player_ratings::mmr_5v5.eq(ratings.mmr_5v5),
            player_ratings::vst_5v5.eq(ratings.vst_5v5),
            player_ratings::tier_5v5.eq(ratings.tier_5v5),
            player_ratings::season_max_tier_5v5.eq(ratings.season_max_tier_5v5),
            player_ratings::blitz_elo.eq(ratings.blitz_elo),
            player_ratings::karma_score.eq(ratings.karma_score),
            player_ratings::karma_level.eq(ratings.karma_level),
            player_ratings::account_level.eq(ratings.account_level),
            player_ratings::account_xp.eq(ratings.account_xp),
            player_ratings::updated_at_ms.eq(ratings.updated_at_ms),
        ))
        .execute(db)?;
    Ok(())
}

fn save_penalties(db: &mut SqliteConnection, penalties: &PlayerPenalties) -> Result<()> {
    diesel::update(player_penalties::table.find(&penalties.player))
        .set((
            player_penalties::rejection_count.eq(penalties.rejection_count),
            player_penalties::dodge_count.eq(penalties.dodge_count),
            player_penalties::afk_count.eq(penalties.afk_count),
            player_penalties::reason.eq(&penalties.reason),
            player_penalties::locked_until_ms.eq(penalties.locked_until_ms),
            player_penalties::lpq_matches_remaining.eq(penalties.lpq_matches_remaining),
            player_penalties::updated_at_ms.eq(penalties.updated_at_ms),
        ))
        .execute(db)?;
    Ok(())
}

/// Record a queue offer rejection. The 1st rejection records a warning count;
/// subsequent rejections impose escalating match-rejection lockouts.
pub fn record_offer_rejection(db: &mut SqliteConnection, player: &str) -> Result<()> {
    let now_ms = current_time_ms(db)?;
    let (_, mut penalties) = ensure_rating_and_penalty_rows(db, player)?;
    penalties.rejection_count = penalties.rejection_count.saturating_add(1);
    let lockout_ms = match penalties.rejection_count {
        0 | 1 => 0,
        2 => 60_000,
        3 => 300_000,
        _ => 900_000,
    };
    if lockout_ms > 0 {
        penalties.locked_until_ms = penalties.locked_until_ms.max(now_ms + lockout_ms);
        penalties.reason = PenaltyKind::MatchRejection.as_str().to_owned();
    }
    penalties.updated_at_ms = now_ms;
    save_penalties(db, &penalties)
}

/// Increase target player's Karma when receiving a unique post-match honor.
pub fn record_honor_received(db: &mut SqliteConnection, target: &str, kind: &str) -> Result<()> {
    let _ = kind;
    let now_ms = current_time_ms(db)?;
    let (mut ratings, _) = ensure_rating_and_penalty_rows(db, target)?;
    ratings.karma_score = (ratings.karma_score + 5).clamp(0, 100);
    ratings.karma_level = i32::from(karma_level_from_score(ratings.karma_score));
    ratings.updated_at_ms = now_ms;
    save_ratings(db, &ratings)
}

fn apply_dodge_penalty(db: &mut SqliteConnection, player: &str, now_ms: i64) -> Result<()> {
    let (mut ratings, mut penalties) = ensure_rating_and_penalty_rows(db, player)?;
    penalties.dodge_count = penalties.dodge_count.saturating_add(1);
    let lockout_ms = match penalties.dodge_count {
        1 => 120_000,
        2 => 300_000,
        3 => 900_000,
        _ => 1_800_000,
    };
    penalties.locked_until_ms = penalties.locked_until_ms.max(now_ms + lockout_ms);
    penalties.reason = PenaltyKind::Dodge.as_str().to_owned();
    if penalties.dodge_count >= 2 {
        penalties.lpq_matches_remaining =
            (penalties.lpq_matches_remaining + 1).min(MAX_LPQ_MATCHES);
    }
    penalties.updated_at_ms = now_ms;
    save_penalties(db, &penalties)?;

    ratings.karma_score = (ratings.karma_score - 10).clamp(0, 100);
    ratings.karma_level = i32::from(karma_level_from_score(ratings.karma_score));
    ratings.updated_at_ms = now_ms;
    save_ratings(db, &ratings)
}

fn apply_afk_penalty(db: &mut SqliteConnection, player: &str, now_ms: i64) -> Result<()> {
    let (mut ratings, mut penalties) = ensure_rating_and_penalty_rows(db, player)?;
    penalties.afk_count = penalties.afk_count.saturating_add(1);
    let lockout_ms = match penalties.afk_count {
        1 => 300_000,
        2 => 900_000,
        _ => 3_600_000,
    };
    let added_lpq = if penalties.afk_count == 1 { 2 } else { 3 };
    penalties.locked_until_ms = penalties.locked_until_ms.max(now_ms + lockout_ms);
    penalties.reason = PenaltyKind::Afk.as_str().to_owned();
    penalties.lpq_matches_remaining =
        (penalties.lpq_matches_remaining + added_lpq).min(MAX_LPQ_MATCHES);
    penalties.updated_at_ms = now_ms;
    save_penalties(db, &penalties)?;

    ratings.karma_score = (ratings.karma_score - 20).clamp(0, 100);
    ratings.karma_level = i32::from(karma_level_from_score(ratings.karma_score));
    ratings.updated_at_ms = now_ms;
    save_ratings(db, &ratings)
}

fn elo_expected(player_rating: f64, opponent_avg_rating: f64) -> f64 {
    1.0 / (1.0 + 10_f64.powf((opponent_avg_rating - player_rating) / 400.0))
}

fn xp_reward(mode: ModeKind, won: Option<bool>) -> i64 {
    match mode {
        ModeKind::Practice => 0,
        ModeKind::Tutorial => i64::from(won != Some(false)) * 25,
        ModeKind::Bots => match won {
            Some(true) => 60,
            Some(false) => 35,
            None => 40,
        },
        ModeKind::Blitz => match won {
            Some(true) => 80,
            Some(false) => 50,
            None => 50,
        },
        ModeKind::Ranked3v3 | ModeKind::Ranked5v5 | ModeKind::Casual => match won {
            Some(true) => 120,
            Some(false) => 70,
            None => 70,
        },
    }
}

fn apply_ranked_update(
    mmr: &mut i32,
    vst: &mut f64,
    tier: &mut i32,
    season_max_tier: &mut i32,
    won: bool,
    opp_avg_mmr: f64,
    is_afk: bool,
) {
    let current_mmr = f64::from(*mmr);
    let expected = elo_expected(current_mmr, opp_avg_mmr);
    if is_afk {
        if !won {
            let delta = RANKED_K_FACTOR * (0.0 - expected);
            *mmr = (current_mmr + delta)
                .round()
                .clamp(f64::from(MIN_MMR), f64::from(MAX_MMR)) as i32;
            *vst = (*vst - RANKED_K_FACTOR * expected).max(0.0);
        }
    } else if won {
        let delta = (RANKED_K_FACTOR * (1.0 - expected)).max(8.0);
        *mmr = (current_mmr + delta)
            .round()
            .clamp(f64::from(MIN_MMR), f64::from(MAX_MMR)) as i32;
        let catchup = ((f64::from(*mmr) - *vst).max(0.0) * 0.12).min(40.0);
        let vst_gain = (RANKED_K_FACTOR * (1.0 - expected) + catchup).max(15.0);
        *vst = (*vst + vst_gain).min(3000.0);
    } else {
        let delta = RANKED_K_FACTOR * (0.0 - expected);
        *mmr = (current_mmr + delta)
            .round()
            .clamp(f64::from(MIN_MMR), f64::from(MAX_MMR)) as i32;
        let damp = if *vst < f64::from(*mmr) { 0.5 } else { 1.0 };
        *vst = (*vst - RANKED_K_FACTOR * expected * damp).max(0.0);
    }
    let progress = vst_to_tier_info(*vst);
    *tier = i32::from(progress.tier);
    *season_max_tier = (*season_max_tier).max(*tier);
}

pub fn extract_player_outcome(result: Option<&Value>, player: &str) -> ParsedPlayerOutcome {
    let payload = parse_finish_payload(result);
    let completed = payload.reason == MatchFinishReason::Completed;
    let seat = payload.players.get(player);
    let hero = seat.and_then(|entry| entry.hero.clone());
    let won = seat.and_then(|entry| entry.victory).or_else(|| {
        match (seat.and_then(|entry| entry.team), payload.winner) {
            (Some(team), Some(winner))
                if (team == 0 || team == 1) && (winner == 0 || winner == 1) =>
            {
                Some(team == winner)
            }
            _ => None,
        }
    });
    ParsedPlayerOutcome {
        completed,
        won,
        hero,
    }
}

pub fn record_queued(db: &mut SqliteConnection, players: &[String], mode: &str) -> Result<()> {
    for player in players {
        diesel::replace_into(ce_wait::table)
            .values((
                ce_wait::player.eq(player),
                ce_wait::mode.eq(mode),
                ce_wait::joined.eq(unixepoch()),
            ))
            .execute(db)?;
    }
    Ok(())
}

pub fn record_match_offered(db: &mut SqliteConnection, players: &[String]) -> Result<()> {
    for player in players {
        let wait = ce_wait::table
            .find(player)
            .select((ce_wait::mode, ce_wait::joined))
            .first::<(String, i64)>(db)
            .optional()?;
        if let Some((mode, joined)) = wait {
            let now = diesel::select(unixepoch()).get_result::<i64>(db)?;
            let sample = (now - joined) as f64;
            diesel::insert_into(ce_wait_history::table)
                .values((
                    ce_wait_history::mode.eq(&mode),
                    ce_wait_history::seconds.eq(sample),
                ))
                .on_conflict(ce_wait_history::mode)
                .do_update()
                .set(ce_wait_history::seconds.eq(sql::<Double>(
                    "0.875 * ce_wait_history.seconds + 0.125 * excluded.seconds",
                )))
                .execute(db)?;
            diesel::delete(ce_wait::table.find(player)).execute(db)?;
        }
    }
    Ok(())
}

/// Settle MMR, VST, Vainglory tier, Blitz Elo, Account XP/Level, Karma, and Penalty/LPQ state.
pub fn settle_match_ratings_and_penalties(
    db: &mut SqliteConnection,
    room: &str,
    mode: Option<&str>,
    participants: &[String],
    result: Option<&Value>,
) -> Result<()> {
    let resolved_mode = match mode {
        Some(m) => Some(m.to_owned()),
        None => resolve_match_mode(db, room)?,
    };
    let mode_kind = ModeKind::parse(resolved_mode.as_deref());
    let payload = parse_finish_payload(result);
    let now_ms = current_time_ms(db)?;

    let deserters: BTreeSet<&str> = payload.deserters.iter().map(String::as_str).collect();
    let dodgers: BTreeSet<&str> = payload.dodgers.iter().map(String::as_str).collect();

    if payload.reason == MatchFinishReason::Dodged {
        for player in participants {
            let seat_dodged = payload
                .players
                .get(player)
                .and_then(|seat| seat.dodged)
                .unwrap_or(false);
            if dodgers.contains(player.as_str()) || seat_dodged {
                apply_dodge_penalty(db, player, now_ms)?;
            }
        }
        return Ok(());
    }

    if payload.reason != MatchFinishReason::Completed {
        return Ok(());
    }

    // Snapshot pre-match ratings across all participants so Elo updates use pre-match team averages.
    let mut pre_ratings = BTreeMap::new();
    let mut pre_penalties = BTreeMap::new();
    for player in participants {
        let (ratings, penalties) = ensure_rating_and_penalty_rows(db, player)?;
        pre_ratings.insert(player.clone(), ratings);
        pre_penalties.insert(player.clone(), penalties);
    }

    let mut team_mmrs: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
    let mut win_mmrs = Vec::new();
    let mut loss_mmrs = Vec::new();
    for player in participants {
        let ratings = &pre_ratings[player];
        let val = match mode_kind {
            ModeKind::Ranked3v3 => f64::from(ratings.mmr_3v3),
            ModeKind::Ranked5v5 => f64::from(ratings.mmr_5v5),
            ModeKind::Blitz => ratings.blitz_elo,
            _ => f64::from(DEFAULT_MMR),
        };
        let seat = payload.players.get(player);
        if let Some(team) = seat.and_then(|s| s.team).filter(|t| *t == 0 || *t == 1) {
            team_mmrs[team as usize].push(val);
        }
        let outcome = extract_player_outcome(result, player);
        match outcome.won {
            Some(true) => win_mmrs.push(val),
            Some(false) => loss_mmrs.push(val),
            None => {}
        }
    }

    let avg = |vals: &[f64], fallback: f64| -> f64 {
        if vals.is_empty() {
            fallback
        } else {
            vals.iter().sum::<f64>() / vals.len() as f64
        }
    };
    let default_opp = if mode_kind == ModeKind::Blitz {
        DEFAULT_BLITZ_ELO
    } else {
        f64::from(DEFAULT_MMR)
    };

    let mut group_participants: Vec<(String, Option<bool>)> = Vec::new();
    for player in participants {
        let seat = payload.players.get(player);
        let outcome = extract_player_outcome(result, player);
        let is_dodger =
            dodgers.contains(player.as_str()) || seat.and_then(|s| s.dodged).unwrap_or(false);
        let is_afk =
            deserters.contains(player.as_str()) || seat.and_then(|s| s.afk).unwrap_or(false);

        if is_dodger {
            apply_dodge_penalty(db, player, now_ms)?;
            continue;
        }
        if is_afk {
            apply_afk_penalty(db, player, now_ms)?;
        } else {
            group_participants.push((player.clone(), outcome.won));
        }

        let mut ratings = pre_ratings
            .get(player)
            .cloned()
            .unwrap_or_else(|| PlayerRatings {
                player: player.clone(),
                ..Default::default()
            });
        let mut penalties = pre_penalties
            .get(player)
            .cloned()
            .unwrap_or_else(|| PlayerPenalties {
                player: player.clone(),
                ..Default::default()
            });

        let opp_avg = match seat.and_then(|s| s.team) {
            Some(0) => avg(&team_mmrs[1], default_opp),
            Some(1) => avg(&team_mmrs[0], default_opp),
            _ => match outcome.won {
                Some(true) => avg(&loss_mmrs, default_opp),
                Some(false) => avg(&win_mmrs, default_opp),
                None => default_opp,
            },
        };

        if let Some(won) = outcome.won {
            match mode_kind {
                ModeKind::Ranked3v3 => {
                    let mut mmr = ratings.mmr_3v3;
                    let mut vst = ratings.vst_3v3;
                    let mut tier = ratings.tier_3v3;
                    let mut max_tier = ratings.season_max_tier_3v3;
                    apply_ranked_update(
                        &mut mmr,
                        &mut vst,
                        &mut tier,
                        &mut max_tier,
                        won,
                        opp_avg,
                        is_afk,
                    );
                    ratings.mmr_3v3 = mmr;
                    ratings.vst_3v3 = vst;
                    ratings.tier_3v3 = tier;
                    ratings.season_max_tier_3v3 = max_tier;
                }
                ModeKind::Ranked5v5 => {
                    let mut mmr = ratings.mmr_5v5;
                    let mut vst = ratings.vst_5v5;
                    let mut tier = ratings.tier_5v5;
                    let mut max_tier = ratings.season_max_tier_5v5;
                    apply_ranked_update(
                        &mut mmr,
                        &mut vst,
                        &mut tier,
                        &mut max_tier,
                        won,
                        opp_avg,
                        is_afk,
                    );
                    ratings.mmr_5v5 = mmr;
                    ratings.vst_5v5 = vst;
                    ratings.tier_5v5 = tier;
                    ratings.season_max_tier_5v5 = max_tier;
                }
                ModeKind::Blitz if !is_afk || !won => {
                    let expected = elo_expected(ratings.blitz_elo, opp_avg);
                    let actual = if won { 1.0 } else { 0.0 };
                    ratings.blitz_elo =
                        (ratings.blitz_elo + BLITZ_K_FACTOR * (actual - expected)).max(0.0);
                }
                _ => {}
            }
        }

        if !is_afk {
            let gain = xp_reward(mode_kind, outcome.won);
            ratings.account_xp = ratings.account_xp.saturating_add(gain);
            let (level, _, _) = xp_to_level_bounds(ratings.account_xp.max(0) as u64);
            ratings.account_level = i32::from(level);

            if mode_kind.clears_lpq() {
                if penalties.lpq_matches_remaining > 0 {
                    penalties.lpq_matches_remaining -= 1;
                    if penalties.lpq_matches_remaining == 0 && penalties.locked_until_ms <= now_ms {
                        penalties.reason = PenaltyKind::None.as_str().to_owned();
                    }
                    penalties.updated_at_ms = now_ms;
                    save_penalties(db, &penalties)?;
                }
                // Re-read karma if AFK didn't run; clean completion bumps karma.
                ratings.karma_score = (ratings.karma_score + 3).clamp(0, 100);
                ratings.karma_level = i32::from(karma_level_from_score(ratings.karma_score));
            }
            ratings.updated_at_ms = now_ms;
            save_ratings(db, &ratings)?;
        } else {
            // Re-apply only rating updates above if any without overwriting AFK karma drop.
            let latest = read_player_ratings(db, player)?;
            ratings.karma_score = latest.karma_score;
            ratings.karma_level = latest.karma_level;
            ratings.updated_at_ms = now_ms;
            save_ratings(db, &ratings)?;
        }
    }

    crate::social::settle_match_group_progression(db, mode_kind, &group_participants, now_ms)?;
    Ok(())
}

/// Update `ce_match_handles`, `ce_completed`, aggregate match totals, and quest progress.
/// Returns the subset of participants newly marked completed for this `(player, room)`.
pub fn record_ce_match_progress(
    db: &mut SqliteConnection,
    room: &str,
    mode: Option<&str>,
    participants: &[String],
    result: Option<&Value>,
) -> Result<Vec<String>> {
    let seats = result
        .and_then(|v| v.get("players"))
        .and_then(Value::as_object);
    let now_day = current_day(db)?;
    let resolved_mode = match mode {
        Some(m) => Some(m.to_owned()),
        None => resolve_match_mode(db, room)?,
    };
    let mut newly_completed = Vec::new();

    for player in participants {
        if let Some(seats) = seats
            && seats.contains_key(player)
            && let Some(handle) = players::table
                .find(player)
                .select(players::name)
                .first::<String>(db)
                .optional()?
        {
            diesel::insert_into(ce_match_handles::table)
                .values((
                    ce_match_handles::room.eq(room),
                    ce_match_handles::player.eq(player),
                    ce_match_handles::handle.eq(handle),
                ))
                .on_conflict_do_nothing()
                .execute(db)?;
        }

        let outcome = extract_player_outcome(result, player);
        if !outcome.completed {
            continue;
        }
        let inserted = diesel::insert_into(ce_completed::table)
            .values((
                ce_completed::player.eq(player),
                ce_completed::room.eq(room),
                ce_completed::won.eq(outcome.won),
                ce_completed::hero.eq(outcome.hero.as_deref()),
                ce_completed::mode.eq(resolved_mode.as_deref()),
                ce_completed::day.eq(Some(now_day)),
            ))
            .on_conflict_do_nothing()
            .execute(db)?;
        if inserted == 1 {
            apply_completed_totals(
                db,
                player,
                outcome.won,
                outcome.hero.as_deref(),
                resolved_mode.as_deref(),
                Some(now_day),
                true,
            )?;
            newly_completed.push(player.clone());
        }
    }
    Ok(newly_completed)
}

pub fn record_match_finished(
    db: &mut SqliteConnection,
    room: &str,
    mode: Option<&str>,
    participants: &[String],
    result: Option<&Value>,
) -> Result<()> {
    let resolved_mode = match mode {
        Some(m) => Some(m.to_owned()),
        None => resolve_match_mode(db, room)?,
    };
    let payload = parse_finish_payload(result);
    if payload.reason == MatchFinishReason::Dodged {
        return settle_match_ratings_and_penalties(
            db,
            room,
            resolved_mode.as_deref(),
            participants,
            result,
        );
    }
    let newly_completed =
        record_ce_match_progress(db, room, resolved_mode.as_deref(), participants, result)?;
    if !newly_completed.is_empty() {
        settle_match_ratings_and_penalties(
            db,
            room,
            resolved_mode.as_deref(),
            &newly_completed,
            result,
        )?;
    }
    Ok(())
}

pub(crate) fn migrate_legacy_completed(
    db: &mut SqliteConnection,
    has_mode: bool,
    has_day: bool,
) -> Result<()> {
    struct Evidence {
        completed: bool,
        won: Option<bool>,
        hero: Option<String>,
        cursor: i64,
    }

    let old_mode = if has_mode { "mode" } else { "NULL" };
    let old_day = if has_day { "day" } else { "NULL" };
    let legacy_sql = format!(
        "SELECT player, room, won, hero, {old_mode} AS mode, {old_day} AS day
         FROM ce_completed_legacy ORDER BY rowid"
    );

    db.batch_execute(
        "ALTER TABLE ce_completed RENAME TO ce_completed_legacy;
         CREATE TABLE ce_completed (
             player TEXT NOT NULL,
             room TEXT NOT NULL,
             won INTEGER,
             hero TEXT,
             mode TEXT,
             day INTEGER,
             PRIMARY KEY(player, room)
         );",
    )?;

    let legacy_rows = diesel::sql_query(&legacy_sql).load::<LegacyCompletedRow>(db)?;
    let event_rows = events::table
        .order(events::cursor)
        .select((events::cursor, events::player, events::body))
        .load::<(i64, String, String)>(db)?;

    let mut evidence: BTreeMap<(String, String), Evidence> = BTreeMap::new();
    for (cursor, player, raw_body) in event_rows {
        let Ok(body) = serde_json::from_str::<Value>(&raw_body) else {
            continue;
        };
        if body.get("type").and_then(Value::as_str) != Some("match_finished") {
            continue;
        }
        let Some(room) = body.get("matchId").and_then(Value::as_str) else {
            continue;
        };
        let outcome = extract_player_outcome(body.get("result"), &player);
        let key = (player, room.to_owned());
        match evidence.get_mut(&key) {
            Some(existing) if existing.completed && !outcome.completed => {}
            Some(existing) if !existing.completed && outcome.completed => {
                *existing = Evidence {
                    completed: outcome.completed,
                    won: outcome.won,
                    hero: outcome.hero,
                    cursor,
                };
            }
            Some(_) => {}
            None => {
                evidence.insert(
                    key,
                    Evidence {
                        completed: outcome.completed,
                        won: outcome.won,
                        hero: outcome.hero,
                        cursor,
                    },
                );
            }
        }
    }

    let mut migrated_from_legacy = Vec::with_capacity(legacy_rows.len());
    for old in legacy_rows {
        let key = (old.player.clone(), old.room.clone());
        let ev = evidence.get(&key);
        if let Some(ev) = ev
            && !ev.completed
        {
            continue;
        }
        let won = match ev {
            None => old.won,
            Some(ev) => ev.won,
        };
        let hero = ev.and_then(|ev| ev.hero.clone()).or(old.hero);
        let mode = match old.mode {
            Some(mode) => Some(mode),
            None => resolve_match_mode(db, &old.room)?,
        };
        let inserted = diesel::insert_into(ce_completed::table)
            .values((
                ce_completed::player.eq(&old.player),
                ce_completed::room.eq(&old.room),
                ce_completed::won.eq(won),
                ce_completed::hero.eq(hero.as_deref()),
                ce_completed::mode.eq(mode.as_deref()),
                ce_completed::day.eq(old.day),
            ))
            .on_conflict_do_nothing()
            .execute(db)?;
        if inserted == 1 {
            migrated_from_legacy.push(key);
        }
    }

    let mut extra_evidence: Vec<_> = evidence
        .into_iter()
        .filter(|(key, ev)| ev.completed && !migrated_from_legacy.contains(key))
        .collect();
    extra_evidence.sort_by_key(|(_, ev)| ev.cursor);

    for ((player, room), ev) in extra_evidence {
        let mode = resolve_match_mode(db, &room)?;
        diesel::insert_into(ce_completed::table)
            .values((
                ce_completed::player.eq(&player),
                ce_completed::room.eq(&room),
                ce_completed::won.eq(ev.won),
                ce_completed::hero.eq(ev.hero.as_deref()),
                ce_completed::mode.eq(mode.as_deref()),
                ce_completed::day.eq(None::<i64>),
            ))
            .on_conflict_do_nothing()
            .execute(db)?;
    }

    db.batch_execute(
        "DROP TABLE ce_completed_legacy;
         DELETE FROM ce_player_matches;
         DELETE FROM ce_daily_wins;
         DELETE FROM ce_hero_matches;",
    )?;

    let all_completed =
        diesel::sql_query("SELECT player, won, hero, mode, day FROM ce_completed ORDER BY rowid")
            .load::<CompletedRow>(db)?;
    for row in all_completed {
        apply_completed_totals(
            db,
            &row.player,
            row.won,
            row.hero.as_deref(),
            row.mode.as_deref(),
            row.day,
            false,
        )?;
    }
    Ok(())
}

fn apply_completed_totals(
    db: &mut SqliteConnection,
    player: &str,
    won: Option<bool>,
    hero: Option<&str>,
    mode: Option<&str>,
    day: Option<i64>,
    update_quests: bool,
) -> Result<()> {
    let won_flag = i64::from(won == Some(true));
    let mode_lower = mode.map(str::to_ascii_lowercase);
    let has_mode = |needle: &str| mode_lower.as_deref().is_some_and(|m| m.contains(needle));
    let non_tutorial = i64::from(
        mode_lower
            .as_deref()
            .is_some_and(|m| !m.contains("tutorial")),
    );
    let aral = i64::from(won == Some(true) && has_mode("aral"));
    let blitz = i64::from(won == Some(true) && has_mode("blitz"));
    let blitz_rounds_casual = i64::from(won == Some(true) && mode == Some("blitz_rounds_casual"));
    let casual = i64::from(won == Some(true) && has_mode("casual"));
    let ranked = i64::from(won == Some(true) && has_mode("ranked"));
    let initial_streak = i64::from(won.is_some());

    let existing_streak = ce_player_matches::table
        .find(player)
        .select((ce_player_matches::last_won, ce_player_matches::streak))
        .first::<(Option<bool>, i64)>(db)
        .optional()?;

    if let Some((prev_last_won, prev_streak)) = existing_streak {
        let next_streak = match won {
            None => 0,
            Some(_) if won == prev_last_won => prev_streak + 1,
            Some(_) => 1,
        };
        diesel::update(ce_player_matches::table.find(player))
            .set((
                ce_player_matches::completed.eq(ce_player_matches::completed + 1),
                ce_player_matches::wins.eq(ce_player_matches::wins + won_flag),
                ce_player_matches::non_tutorial.eq(ce_player_matches::non_tutorial + non_tutorial),
                ce_player_matches::aral.eq(ce_player_matches::aral + aral),
                ce_player_matches::blitz.eq(ce_player_matches::blitz + blitz),
                ce_player_matches::blitz_rounds_casual
                    .eq(ce_player_matches::blitz_rounds_casual + blitz_rounds_casual),
                ce_player_matches::casual.eq(ce_player_matches::casual + casual),
                ce_player_matches::ranked.eq(ce_player_matches::ranked + ranked),
                ce_player_matches::last_won.eq(won),
                ce_player_matches::streak.eq(next_streak),
            ))
            .execute(db)?;
    } else {
        diesel::insert_into(ce_player_matches::table)
            .values((
                ce_player_matches::player.eq(player),
                ce_player_matches::completed.eq(1_i64),
                ce_player_matches::wins.eq(won_flag),
                ce_player_matches::non_tutorial.eq(non_tutorial),
                ce_player_matches::aral.eq(aral),
                ce_player_matches::blitz.eq(blitz),
                ce_player_matches::blitz_rounds_casual.eq(blitz_rounds_casual),
                ce_player_matches::casual.eq(casual),
                ce_player_matches::ranked.eq(ranked),
                ce_player_matches::last_won.eq(won),
                ce_player_matches::streak.eq(initial_streak),
            ))
            .execute(db)?;
    }

    if won == Some(true)
        && let Some(day) = day
    {
        diesel::insert_into(ce_daily_wins::table)
            .values((
                ce_daily_wins::player.eq(player),
                ce_daily_wins::day.eq(day),
                ce_daily_wins::wins.eq(1_i64),
            ))
            .on_conflict((ce_daily_wins::player, ce_daily_wins::day))
            .do_update()
            .set(ce_daily_wins::wins.eq(ce_daily_wins::wins + 1))
            .execute(db)?;
    }

    if let Some(hero) = hero {
        diesel::insert_into(ce_hero_matches::table)
            .values((
                ce_hero_matches::player.eq(player),
                ce_hero_matches::hero.eq(hero),
                ce_hero_matches::completed.eq(1_i64),
                ce_hero_matches::wins.eq(won_flag),
            ))
            .on_conflict((ce_hero_matches::player, ce_hero_matches::hero))
            .do_update()
            .set((
                ce_hero_matches::completed.eq(ce_hero_matches::completed + 1),
                ce_hero_matches::wins.eq(ce_hero_matches::wins + won_flag),
            ))
            .execute(db)?;
    }

    if update_quests
        && diesel::select(exists(community_players::table.find(player))).get_result::<bool>(db)?
    {
        let quests = if won == Some(true) {
            community_quests::table
                .filter(
                    community_quests::category
                        .eq("complete_match")
                        .or(community_quests::category.eq("win_match")),
                )
                .select((community_quests::id, community_quests::goal))
                .load::<(String, i64)>(db)?
        } else {
            community_quests::table
                .filter(community_quests::category.eq("complete_match"))
                .select((community_quests::id, community_quests::goal))
                .load::<(String, i64)>(db)?
        };
        for (quest_id, goal) in quests {
            diesel::sql_query(
                "INSERT INTO community_quest_states(player, quest, progress)
                 VALUES(?1, ?2, 1)
                 ON CONFLICT(player, quest) DO UPDATE SET progress = min(progress + 1, ?3)
                 WHERE state = 'active'",
            )
            .bind::<Text, _>(player)
            .bind::<Text, _>(&quest_id)
            .bind::<BigInt, _>(goal)
            .execute(db)?;
        }
    }

    Ok(())
}

pub fn read_player_matches(db: &mut SqliteConnection, player: &str) -> Result<PlayerMatchStats> {
    let today = current_day(db)?;
    let stats = ce_player_matches::table
        .find(player)
        .select((
            ce_player_matches::completed,
            ce_player_matches::wins,
            ce_player_matches::non_tutorial,
            ce_player_matches::aral,
            ce_player_matches::blitz,
            ce_player_matches::blitz_rounds_casual,
            ce_player_matches::casual,
            ce_player_matches::ranked,
            ce_player_matches::last_won,
            ce_player_matches::streak,
        ))
        .first::<(i64, i64, i64, i64, i64, i64, i64, i64, Option<bool>, i64)>(db)
        .optional()?;
    let wins_today = ce_daily_wins::table
        .find((player, today))
        .select(ce_daily_wins::wins)
        .first::<i64>(db)
        .optional()?
        .unwrap_or(0) as u64;
    let Some((
        completed,
        wins,
        non_tutorial,
        aral,
        blitz,
        blitz_rounds_casual,
        casual,
        ranked,
        last_won,
        streak,
    )) = stats
    else {
        return Ok(PlayerMatchStats {
            wins_today,
            ..Default::default()
        });
    };
    let streak = streak as u64;
    Ok(PlayerMatchStats {
        completed: completed as u64,
        wins: wins as u64,
        completed_non_tutorial: non_tutorial as u64,
        wins_today,
        wins_aral: aral as u64,
        wins_blitz: blitz as u64,
        wins_blitz_rounds_casual: blitz_rounds_casual as u64,
        wins_casual: casual as u64,
        wins_ranked: ranked as u64,
        win_streak: last_won.filter(|w| *w).map(|_| streak),
        loss_streak: last_won.filter(|w| !*w).map(|_| streak),
    })
}

fn current_day(db: &mut SqliteConnection) -> Result<i64> {
    let row = diesel::sql_query("SELECT unixepoch() / 86400 AS day").get_result::<DayResult>(db)?;
    Ok(row.day)
}

fn resolve_match_mode(db: &mut SqliteConnection, room: &str) -> Result<Option<String>> {
    if let Some(mode) = matches::table
        .find(room)
        .select(matches::mode)
        .first::<String>(db)
        .optional()?
    {
        return Ok(Some(mode));
    }
    Ok(federated_queue::table
        .filter(federated_queue::match_id.eq(room))
        .select(federated_queue::mode)
        .first::<String>(db)
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DatabaseAddress, ensure_schema};
    use serde::Serialize;
    use std::path::Path;

    #[derive(Serialize)]
    struct TestPlayer<'a> {
        team: u8,
        victory: Option<bool>,
        hero: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        afk: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        dodged: Option<bool>,
    }

    #[derive(Serialize)]
    struct TestFinish<'a> {
        reason: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        deserters: Vec<&'a str>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        dodgers: Vec<&'a str>,
        players: BTreeMap<&'a str, TestPlayer<'a>>,
    }

    fn open_mem_db() -> SqliteConnection {
        let addr = DatabaseAddress::new(Path::new(":memory:"));
        let mut db = addr.connect().unwrap();
        ensure_schema(&mut db).unwrap();
        db
    }

    #[test]
    fn ensure_schema_is_idempotent_and_adopts_legacy_dropped_tables() {
        let addr = DatabaseAddress::new(Path::new(":memory:"));
        let mut db = addr.connect().unwrap();
        ensure_schema(&mut db).unwrap();
        ensure_schema(&mut db).unwrap();

        db.batch_execute(
            "INSERT INTO players(id, name, recovery) VALUES('legacy-p', 'Legacy', X'01');
             DROP TABLE player_ratings;
             DROP TABLE player_penalties;",
        )
        .unwrap();
        ensure_schema(&mut db).unwrap();

        let ratings = read_player_ratings(&mut db, "legacy-p").unwrap();
        assert_eq!(ratings.mmr_3v3, 1200);
        assert_eq!(ratings.mmr_5v5, 1200);
        assert_eq!(ratings.blitz_elo, 1000.0);
        assert_eq!(ratings.karma_score, 50);
        assert_eq!(ratings.karma_level, 1);
        assert_eq!(ratings.account_level, 1);

        let penalties = read_player_penalties(&mut db, "legacy-p").unwrap();
        assert_eq!(penalties.reason, "none");
        assert_eq!(penalties.locked_until_ms, 0);
    }

    #[test]
    fn vst_tier_bounds_and_xp_curve_align_across_all_thresholds() {
        assert_eq!(vst_to_tier_info(0.0).tier, 0);
        assert_eq!(vst_to_tier_info(250.0).tier, 1);
        assert_eq!(vst_to_tier_info(350.0).tier, 2);
        assert_eq!(vst_to_tier_info(1200.0).tier, 9);
        assert_eq!(vst_to_tier_info(1300.0).tier, 10);
        assert_eq!(vst_to_tier_info(2850.0).tier, 29);

        assert_eq!(xp_to_level_bounds(0), (1, 0, 100));
        assert_eq!(xp_to_level_bounds(99), (1, 0, 100));
        assert_eq!(xp_to_level_bounds(100), (2, 100, 250));
        assert_eq!(xp_to_level_bounds(250), (3, 250, 450));
    }

    #[test]
    fn ranked_blitz_karma_xp_and_penalties_settle_transactionally_and_idempotently() {
        let mut db = open_mem_db();
        let participants = vec!["p1".to_owned(), "p2".to_owned()];

        let payload = serde_json::to_value(TestFinish {
            reason: "completed",
            deserters: Vec::new(),
            dodgers: Vec::new(),
            players: BTreeMap::from([
                (
                    "p1",
                    TestPlayer {
                        team: 0,
                        victory: Some(true),
                        hero: "Ringo",
                        afk: None,
                        dodged: None,
                    },
                ),
                (
                    "p2",
                    TestPlayer {
                        team: 1,
                        victory: Some(false),
                        hero: "Ardan",
                        afk: Some(true),
                        dodged: None,
                    },
                ),
            ]),
        })
        .unwrap();

        record_match_finished(
            &mut db,
            "r1",
            Some("ranked_5v5"),
            &participants,
            Some(&payload),
        )
        .unwrap();
        // Second call for same completed room must be a no-op.
        record_match_finished(
            &mut db,
            "r1",
            Some("ranked_5v5"),
            &participants,
            Some(&payload),
        )
        .unwrap();

        let r1 = read_player_ratings(&mut db, "p1").unwrap();
        assert_eq!(r1.mmr_5v5, 1216);
        assert!(r1.vst_5v5 > 0.0);
        assert_eq!(r1.mmr_3v3, 1200);
        assert_eq!(r1.account_xp, 120);
        assert_eq!(r1.account_level, 2);
        assert_eq!(r1.karma_score, 53);

        let r2 = read_player_ratings(&mut db, "p2").unwrap();
        assert_eq!(r2.mmr_5v5, 1184);
        assert_eq!(r2.account_xp, 0);
        assert_eq!(r2.karma_score, 30);
        let pen2 = read_player_penalties(&mut db, "p2").unwrap();
        assert_eq!(pen2.afk_count, 1);
        assert_eq!(pen2.reason, "afk");
        assert!(pen2.locked_until_ms > 0);
        assert_eq!(pen2.lpq_matches_remaining, 2);
        assert!(matches!(
            check_queue_eligibility(&mut db, &["p2".into()], "ranked_5v5").unwrap(),
            QueueEligibility::LockedOut {
                reason: PenaltyKind::Afk,
                ..
            }
        ));

        // Clear lockout timestamp manually and verify ranked is still blocked by LPQ until 2 clean casual games complete.
        db.batch_execute("UPDATE player_penalties SET locked_until_ms = 0 WHERE player = 'p2';")
            .unwrap();
        assert_eq!(
            check_queue_eligibility(&mut db, &["p2".into()], "ranked_5v5").unwrap(),
            QueueEligibility::RankedBlockedByLpq {
                remaining_matches: 2
            }
        );
        assert_eq!(
            check_queue_eligibility(&mut db, &["p2".into()], "casual_5v5").unwrap(),
            QueueEligibility::Allowed
        );

        let clean = serde_json::to_value(TestFinish {
            reason: "completed",
            deserters: Vec::new(),
            dodgers: Vec::new(),
            players: BTreeMap::from([(
                "p2",
                TestPlayer {
                    team: 0,
                    victory: Some(true),
                    hero: "Ardan",
                    afk: Some(false),
                    dodged: None,
                },
            )]),
        })
        .unwrap();
        record_match_finished(
            &mut db,
            "r2",
            Some("casual_5v5"),
            &["p2".into()],
            Some(&clean),
        )
        .unwrap();
        record_match_finished(
            &mut db,
            "r3",
            Some("casual_5v5"),
            &["p2".into()],
            Some(&clean),
        )
        .unwrap();
        assert_eq!(
            read_player_penalties(&mut db, "p2")
                .unwrap()
                .lpq_matches_remaining,
            0
        );
        assert_eq!(
            check_queue_eligibility(&mut db, &["p2".into()], "ranked_5v5").unwrap(),
            QueueEligibility::Allowed
        );

        // Blitz Elo + Honor Great Karma 20% glory bonus.
        let blitz = serde_json::to_value(TestFinish {
            reason: "completed",
            deserters: Vec::new(),
            dodgers: Vec::new(),
            players: BTreeMap::from([(
                "p1",
                TestPlayer {
                    team: 0,
                    victory: Some(true),
                    hero: "Ringo",
                    afk: None,
                    dodged: None,
                },
            )]),
        })
        .unwrap();
        record_match_finished(
            &mut db,
            "r4",
            Some("blitz_pvp_ranked"),
            &["p1".into()],
            Some(&blitz),
        )
        .unwrap();
        assert_eq!(
            read_player_ratings(&mut db, "p1").unwrap().blitz_elo,
            1012.0
        );
        for _ in 0..5 {
            record_honor_received(&mut db, "p1", "honor").unwrap();
        }
        let honored = read_player_ratings(&mut db, "p1").unwrap();
        assert_eq!(honored.karma_level, 2);
        assert_eq!(karma_glory_bonus(honored.karma_level as u8), 0.20);

        // Draft dodge penalty.
        let dodge = serde_json::to_value(TestFinish {
            reason: "dodged",
            deserters: Vec::new(),
            dodgers: vec!["p1"],
            players: BTreeMap::from([(
                "p1",
                TestPlayer {
                    team: 0,
                    victory: None,
                    hero: "",
                    afk: None,
                    dodged: Some(true),
                },
            )]),
        })
        .unwrap();
        record_match_finished(
            &mut db,
            "r5",
            Some("ranked_3v3"),
            &["p1".into()],
            Some(&dodge),
        )
        .unwrap();
        let pen1 = read_player_penalties(&mut db, "p1").unwrap();
        assert_eq!(pen1.dodge_count, 1);
        assert_eq!(pen1.reason, "dodge");
        assert!(pen1.locked_until_ms > 0);
    }
}
