use crate::rpc::wire::Empty;
use crate::social::activity::PlayerActivityFields;
use crate::{ClientBuild, Platform};
use halcyon_platform::PlayerProfile;
use halcyon_storage::ce_stats::{
    PenaltyKind, karma_glory_bonus, vst_to_tier_info, xp_to_level_bounds,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// Currency IDs are operator-defined. These six are the native initial balances.
#[derive(Clone, Serialize)]
#[serde(transparent)]
pub(crate) struct Currency(BTreeMap<String, u32>);

impl Default for Currency {
    fn default() -> Self {
        Self(
            [
                "gold",
                "silver",
                "essence",
                "opal",
                "epic_key",
                "seasonal_key",
            ]
            .into_iter()
            .map(|id| (id.to_owned(), 0))
            .collect(),
        )
    }
}

impl Currency {
    pub(crate) fn extend(&mut self, balances: impl IntoIterator<Item = (String, u32)>) {
        self.0.extend(balances);
    }
}

/// Authoritative account hero/skin entitlement projection for `PlayerInfo`.
#[derive(Clone, Debug)]
pub(crate) struct PlayerEntitlements {
    pub can_use_all_heroes: bool,
    pub free_unlocks: Vec<String>,
    pub unlocks: Vec<String>,
}

impl PlayerEntitlements {
    pub(crate) fn open() -> Self {
        Self {
            can_use_all_heroes: true,
            free_unlocks: Vec::new(),
            unlocks: Vec::new(),
        }
    }
}

impl Default for PlayerEntitlements {
    fn default() -> Self {
        Self::open()
    }
}

impl Platform {
    pub(crate) fn player_info_with_entitlements(
        &self,
        build: ClientBuild,
        p: &PlayerProfile,
        fields: PlayerActivityFields,
        entitlements: PlayerEntitlements,
    ) -> Value {
        // The PC menu treats cohort as a Unix date. Local accounts have no
        // creation timestamp, so use the same fallback for this platform's lifetime.
        let cohort = match build {
            ClientBuild::Android147219 => 0,
            ClientBuild::Windows102405 => {
                u32::try_from(self.started_at_secs.max(1)).unwrap_or(u32::MAX)
            }
        };
        serde_json::to_value(PlayerInfo::new(&p.name, fields, entitlements, cohort))
            .expect("native player profile")
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RankedProgress {
    skill_tier: u8,
    season_max_skill_tier: u8,
    elo_bucket: u8,
    elo_earned: u32,
    elo_earned_decay_start: u64,
    elo_earned_decay: f64,
    skill_tier_progress: f64,
    skill_tier_silver_line: f64,
    skill_tier_gold_line: f64,
    skill_tier_bronze_line: f64,
}

impl RankedProgress {
    fn from_vst(vst: f64, season_max_stored: i32) -> Self {
        let info = vst_to_tier_info(vst);
        let season_max_skill_tier = season_max_stored.max(i32::from(info.tier)).clamp(0, 29) as u8;
        Self {
            skill_tier: info.tier,
            season_max_skill_tier,
            elo_bucket: info.major_tier,
            elo_earned: vst.max(0.0).round() as u32,
            elo_earned_decay_start: 0,
            elo_earned_decay: 0.0,
            skill_tier_progress: info.progress,
            skill_tier_silver_line: info.silver_line,
            skill_tier_gold_line: info.gold_line,
            skill_tier_bronze_line: info.bronze_line,
        }
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct BlitzProgress {
    elo_bucket: u8,
    elo_earned: f64,
}

#[derive(Default, Serialize)]
struct RankedModes {
    ranked: RankedProgress,
    #[serde(rename = "5v5_pvp_ranked")]
    five_vs_five: RankedProgress,
    blitz_pvp_ranked: BlitzProgress,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Spender {
    spender_level: u32,
    lifetime_spend: u64,
    last_spend_time: u64,
    lifetime_points: u64,
    lifetime_spend_count: u64,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Targeting {
    currency: Currency,
    offers: Empty,
    cohort: u32,
    spender_profile: Spender,
    level: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Penalties {
    match_rejection_count: u32,
    dodge_count: u32,
    afk_count: u32,
    lpq_matches_remaining: u32,
    reason: PenaltyReason,
    ttl: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
enum PenaltyReason {
    #[default]
    None,
    MatchRejection,
    Dodge,
    Afk,
    LowPriorityQueue,
}

impl From<PenaltyKind> for PenaltyReason {
    fn from(kind: PenaltyKind) -> Self {
        match kind {
            PenaltyKind::None => Self::None,
            PenaltyKind::MatchRejection => Self::MatchRejection,
            PenaltyKind::Dodge => Self::Dodge,
            PenaltyKind::Afk => Self::Afk,
            PenaltyKind::LowPriorityQueue => Self::LowPriorityQueue,
        }
    }
}

impl Default for Penalties {
    fn default() -> Self {
        Self {
            match_rejection_count: 0,
            dodge_count: 0,
            afk_count: 0,
            lpq_matches_remaining: 0,
            reason: PenaltyReason::None,
            ttl: -2,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TutorialState {
    state: i64,
    pub client_mode: i64,
}

impl Default for TutorialState {
    fn default() -> Self {
        Self {
            state: -1,
            client_mode: -1,
        }
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerInfo<'a> {
    handle: &'a str,
    player_handle: &'a str,
    level: u16,
    xp: u64,
    #[serde(rename = "levelMinXP")]
    level_min_xp: u64,
    #[serde(rename = "levelMaxXP")]
    level_max_xp: u64,
    karma_level: u8,
    karma_silver_bonus: f64,
    skill_tier: u8,
    skill_tier5v5: u8,
    season_max_skill_tier: u8,
    mmr_bucket: u8,
    skill_tier_bronze_line: f64,
    skill_tier_silver_line: f64,
    skill_tier_gold_line: f64,
    skill_tier_progress: f64,
    #[serde(rename = "elo_earned")]
    elo_earned: f64,
    #[serde(rename = "elo_earned_5v5")]
    elo_earned_5v5: f64,
    #[serde(rename = "elo_earned_blitz")]
    elo_earned_blitz: f64,
    #[serde(rename = "elo_earned_decay")]
    elo_earned_decay: f64,
    #[serde(rename = "elo_earned_decay_start")]
    elo_earned_decay_start: u64,
    skill_progression_info: RankedModes,
    #[serde(flatten)]
    activity: PlayerActivityFields,
    account_penalty_box_data: Penalties,
    can_use_all_heroes: bool,
    can_play_ranked: bool,
    can_play_draft: bool,
    #[serde(flatten)]
    entitlements: Entitlements,
    is_dev: bool,
    is_organizer: bool,
    freeunlocks: Vec<String>,
    unlocks: Vec<String>,
    player_buffs: [(); 0],
    player_chests: [(); 0],
    trophy_case: [(); 0],
    vg_supporter_end_time: u64,
    sinister_seven_progress: f64,
    targeting: Targeting,
    #[serde(flatten)]
    spender: Spender,
}

#[derive(Default, Serialize)]
struct Entitlements {
    entitlement_casual: bool,
    entitlement_5v5_casual: bool,
    entitlement_coopbots: bool,
    entitlement_practice: bool,
    entitlement_ranked: bool,
    entitlement_5v5_ranked: bool,
    entitlement_draft: bool,
}

impl<'a> PlayerInfo<'a> {
    fn new(
        handle: &'a str,
        activity: PlayerActivityFields,
        account_entitlements: PlayerEntitlements,
        cohort: u32,
    ) -> Self {
        let activity = activity.with_defaults();
        let currency = activity.currency.clone();
        let ratings = &activity.ratings;
        let penalties = &activity.penalties;

        let xp = ratings.account_xp.max(0) as u64;
        let (level, level_min_xp, level_max_xp) = xp_to_level_bounds(xp);
        let karma_level = ratings.karma_level.clamp(0, 2) as u8;
        let karma_silver_bonus = karma_glory_bonus(karma_level);

        let ranked_3v3 = RankedProgress::from_vst(ratings.vst_3v3, ratings.season_max_tier_3v3);
        let ranked_5v5 = RankedProgress::from_vst(ratings.vst_5v5, ratings.season_max_tier_5v5);
        let blitz_bucket = ((ratings.blitz_elo - 1000.0) / 200.0)
            .floor()
            .clamp(0.0, 9.0) as u8;
        let season_max_skill_tier = ranked_3v3
            .season_max_skill_tier
            .max(ranked_5v5.season_max_skill_tier);

        let now_ms = chrono::Utc::now().timestamp_millis();
        let locked_out = penalties.locked_until_ms > now_ms;
        let lpq_remaining = penalties.lpq_matches_remaining.max(0) as u32;
        let ttl = if locked_out {
            ((penalties.locked_until_ms - now_ms + 999) / 1000).min(i64::from(i32::MAX)) as i32
        } else {
            -2
        };
        let reason = if locked_out {
            PenaltyReason::from(PenaltyKind::parse(&penalties.reason))
        } else if lpq_remaining > 0 {
            PenaltyReason::LowPriorityQueue
        } else {
            PenaltyReason::None
        };
        let can_play_ranked = !locked_out && lpq_remaining == 0 && karma_level >= 1;
        let can_play_draft = !locked_out;

        let account_penalty_box_data = Penalties {
            match_rejection_count: penalties.rejection_count.max(0) as u32,
            dodge_count: penalties.dodge_count.max(0) as u32,
            afk_count: penalties.afk_count.max(0) as u32,
            lpq_matches_remaining: lpq_remaining,
            reason,
            ttl,
        };

        let skill_tier = ranked_3v3.skill_tier;
        let skill_tier5v5 = ranked_5v5.skill_tier;
        let mmr_bucket = ranked_3v3.elo_bucket;
        let skill_tier_bronze_line = ranked_3v3.skill_tier_bronze_line;
        let skill_tier_silver_line = ranked_3v3.skill_tier_silver_line;
        let skill_tier_gold_line = ranked_3v3.skill_tier_gold_line;
        let skill_tier_progress = ranked_3v3.skill_tier_progress;
        let elo_earned = ratings.vst_3v3;
        let elo_earned_5v5 = ratings.vst_5v5;
        let elo_earned_blitz = ratings.blitz_elo;

        Self {
            handle,
            player_handle: handle,
            level,
            xp,
            level_min_xp,
            level_max_xp,
            karma_level,
            karma_silver_bonus,
            skill_tier,
            skill_tier5v5,
            season_max_skill_tier,
            mmr_bucket,
            skill_tier_bronze_line,
            skill_tier_silver_line,
            skill_tier_gold_line,
            skill_tier_progress,
            elo_earned,
            elo_earned_5v5,
            elo_earned_blitz,
            skill_progression_info: RankedModes {
                ranked: ranked_3v3,
                five_vs_five: ranked_5v5,
                blitz_pvp_ranked: BlitzProgress {
                    elo_bucket: blitz_bucket,
                    elo_earned: ratings.blitz_elo,
                },
            },
            activity,
            account_penalty_box_data,
            can_use_all_heroes: account_entitlements.can_use_all_heroes,
            can_play_ranked,
            can_play_draft,
            freeunlocks: account_entitlements.free_unlocks,
            unlocks: account_entitlements.unlocks,
            entitlements: Entitlements {
                entitlement_casual: true,
                entitlement_5v5_casual: true,
                entitlement_coopbots: true,
                entitlement_practice: true,
                entitlement_ranked: can_play_ranked,
                entitlement_5v5_ranked: can_play_ranked,
                entitlement_draft: can_play_draft,
            },
            targeting: Targeting {
                level,
                currency,
                cohort,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

pub(crate) fn tutorial_state(value: &Value) -> Option<TutorialState> {
    if let Some(state) = value.as_i64() {
        return Some(TutorialState {
            state,
            client_mode: -1,
        });
    }
    Some(TutorialState {
        state: value.get("state")?.as_i64()?,
        client_mode: value.get("clientMode").map_or(Some(-1), Value::as_i64)?,
    })
}
