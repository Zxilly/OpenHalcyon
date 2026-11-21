use crate::{
    Result,
    ce_stats::{ModeKind, current_time_ms},
    schema::{chat_messages, community_groups, community_members, group_progression},
};
use diesel::{dsl::sql, prelude::*, sqlite::SqliteConnection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_GUILD_LEVEL: i32 = 100;
pub const MAX_SEASON_CHEST_LEVEL: i32 = 50;
pub const MAX_TEAM_TIER: i32 = 29;
pub const DEFAULT_REGION: &str = "na";
pub const DEFAULT_LANGUAGE_CODE: &str = "EN";
pub const DEFAULT_GUILD_TYPE: &str = "GUILD_TYPE_ANY";
pub const DEFAULT_MINIMUM_SKILL_TIER: i32 = -2;
pub const MAX_GUILD_MEMBERS: u8 = 50;

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable, Serialize, Deserialize)]
#[diesel(table_name = group_progression)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
#[serde(rename_all = "camelCase")]
pub struct GroupProgression {
    pub group_id: String,
    pub fame: i64,
    pub xp: i64,
    pub level: i32,
    pub season_chest_level: i32,
    pub tier: i32,
    pub region: String,
    pub language_code: String,
    pub guild_type: String,
    pub minimum_skill_tier: i32,
    pub updated_at_ms: i64,
}

impl GroupProgression {
    #[must_use]
    pub fn default_for(group_id: impl Into<String>) -> Self {
        Self {
            group_id: group_id.into(),
            fame: 0,
            xp: 0,
            level: 1,
            season_chest_level: 1,
            tier: 0,
            region: DEFAULT_REGION.to_owned(),
            language_code: DEFAULT_LANGUAGE_CODE.to_owned(),
            guild_type: DEFAULT_GUILD_TYPE.to_owned(),
            minimum_skill_tier: DEFAULT_MINIMUM_SKILL_TIER,
            updated_at_ms: 0,
        }
    }
}

/// Convert cumulative guild XP into `(level, level_min_xp, next_level_xp)`.
#[must_use]
pub fn guild_level_bounds(xp: i64) -> (i32, i64, i64) {
    let xp = xp.max(0);
    let mut level = 1_i32;
    let mut min_xp = 0_i64;
    let mut step = 100_i64;
    while level < MAX_GUILD_LEVEL && xp >= min_xp.saturating_add(step) {
        min_xp = min_xp.saturating_add(step);
        level += 1;
        step = step.saturating_add(50);
    }
    (level, min_xp, min_xp.saturating_add(step))
}

#[must_use]
pub fn guild_level_for_xp(xp: i64) -> i32 {
    guild_level_bounds(xp).0
}

#[must_use]
pub fn season_chest_level_for_fame(fame: i64) -> i32 {
    let fame = fame.max(0);
    let mut level = 1_i32;
    let mut min_fame = 0_i64;
    let mut step = 150_i64;
    while level < MAX_SEASON_CHEST_LEVEL && fame >= min_fame.saturating_add(step) {
        min_fame = min_fame.saturating_add(step);
        level += 1;
        step = step.saturating_add(50);
    }
    level
}

#[must_use]
pub fn team_tier_for_fame(fame: i64) -> i32 {
    (fame.max(0) / 100).min(i64::from(MAX_TEAM_TIER)) as i32
}

pub fn ensure_group_progression(db: &mut SqliteConnection, group_id: &str) -> Result<()> {
    diesel::insert_into(group_progression::table)
        .values(group_progression::group_id.eq(group_id))
        .on_conflict_do_nothing()
        .execute(db)?;
    Ok(())
}

pub fn read_group_progression(
    db: &mut SqliteConnection,
    group_id: &str,
) -> Result<GroupProgression> {
    Ok(group_progression::table
        .find(group_id)
        .select(GroupProgression::as_select())
        .first::<GroupProgression>(db)
        .optional()?
        .unwrap_or_else(|| GroupProgression::default_for(group_id)))
}

pub fn read_group_progressions(
    db: &mut SqliteConnection,
    group_ids: &[String],
) -> Result<BTreeMap<String, GroupProgression>> {
    if group_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = group_progression::table
        .filter(group_progression::group_id.eq_any(group_ids))
        .select(GroupProgression::as_select())
        .load::<GroupProgression>(db)?;
    Ok(rows
        .into_iter()
        .map(|row| (row.group_id.clone(), row))
        .collect())
}

pub fn update_group_metadata(
    db: &mut SqliteConnection,
    group_id: &str,
    region: Option<&str>,
    language_code: Option<&str>,
    guild_type: Option<&str>,
    minimum_skill_tier: Option<i32>,
) -> Result<()> {
    ensure_group_progression(db, group_id)?;
    let mut row = read_group_progression(db, group_id)?;
    let mut changed = false;
    if let Some(region) = region {
        row.region = region.to_owned();
        changed = true;
    }
    if let Some(language_code) = language_code {
        row.language_code = language_code.to_owned();
        changed = true;
    }
    if let Some(guild_type) = guild_type {
        row.guild_type = guild_type.to_owned();
        changed = true;
    }
    if let Some(minimum_skill_tier) = minimum_skill_tier {
        row.minimum_skill_tier = minimum_skill_tier;
        changed = true;
    }
    if changed {
        let now_ms = current_time_ms(db)?;
        diesel::update(group_progression::table.find(group_id))
            .set((
                group_progression::region.eq(&row.region),
                group_progression::language_code.eq(&row.language_code),
                group_progression::guild_type.eq(&row.guild_type),
                group_progression::minimum_skill_tier.eq(row.minimum_skill_tier),
                group_progression::updated_at_ms.eq(now_ms),
            ))
            .execute(db)?;
    }
    Ok(())
}

pub fn award_group_progression(
    db: &mut SqliteConnection,
    group_id: &str,
    kind: &str,
    fame_delta: i64,
    xp_delta: i64,
    now_ms: i64,
) -> Result<GroupProgression> {
    ensure_group_progression(db, group_id)?;
    let mut row = read_group_progression(db, group_id)?;
    row.fame = row.fame.saturating_add(fame_delta).max(0);
    row.xp = row.xp.saturating_add(xp_delta).max(0);
    row.level = guild_level_for_xp(row.xp);
    if kind == "guild" {
        row.season_chest_level = season_chest_level_for_fame(row.fame);
    } else if kind == "team" {
        row.tier = team_tier_for_fame(row.fame);
    }
    row.updated_at_ms = now_ms;
    diesel::update(group_progression::table.find(group_id))
        .set((
            group_progression::fame.eq(row.fame),
            group_progression::xp.eq(row.xp),
            group_progression::level.eq(row.level),
            group_progression::season_chest_level.eq(row.season_chest_level),
            group_progression::tier.eq(row.tier),
            group_progression::updated_at_ms.eq(row.updated_at_ms),
        ))
        .execute(db)?;
    Ok(row)
}

/// Apply guild/team progression for a member activity event outside match settlement.
pub fn record_player_group_activity(
    db: &mut SqliteConnection,
    player_id: &str,
    fame_delta: i64,
    xp_delta: i64,
) -> Result<()> {
    let memberships = community_members::table
        .filter(community_members::player.eq(player_id))
        .filter(community_members::kind.eq_any(["guild", "team"]))
        .select((community_members::group_id, community_members::kind))
        .load::<(String, String)>(db)?;
    if memberships.is_empty() {
        return Ok(());
    }
    let now_ms = current_time_ms(db)?;
    for (group_id, kind) in memberships {
        award_group_progression(db, &group_id, &kind, fame_delta, xp_delta, now_ms)?;
    }
    Ok(())
}

/// Update guild & team fame, XP, level, seasonal chest level, and team tier when a match completes.
pub(crate) fn settle_match_group_progression(
    db: &mut SqliteConnection,
    mode_kind: ModeKind,
    active_participants: &[(String, Option<bool>)],
    now_ms: i64,
) -> Result<()> {
    if active_participants.is_empty()
        || matches!(mode_kind, ModeKind::Practice | ModeKind::Tutorial)
    {
        return Ok(());
    }
    let player_ids: Vec<&str> = active_participants
        .iter()
        .map(|(p, _)| p.as_str())
        .collect();
    let outcomes: BTreeMap<&str, Option<bool>> = active_participants
        .iter()
        .map(|(p, won)| (p.as_str(), *won))
        .collect();
    let rows = community_members::table
        .filter(community_members::player.eq_any(&player_ids))
        .filter(community_members::kind.eq_any(["guild", "team"]))
        .select((
            community_members::group_id,
            community_members::kind,
            community_members::player,
        ))
        .load::<(String, String, String)>(db)?;
    if rows.is_empty() {
        return Ok(());
    }

    let mut grouped: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for (group_id, kind, player) in rows {
        grouped.entry((group_id, kind)).or_default().insert(player);
    }

    for ((group_id, kind), members) in grouped {
        let party_bonus_per_member =
            25_i64.saturating_mul((members.len() as i64).saturating_sub(1));
        let mut total_fame = 0_i64;
        let mut total_xp = 0_i64;
        for member in &members {
            let won = outcomes.get(member.as_str()).copied().flatten();
            let base = match (mode_kind, won) {
                (ModeKind::Bots, Some(true)) => 60,
                (ModeKind::Bots, _) => 40,
                (ModeKind::Blitz, Some(true)) => 80,
                (ModeKind::Blitz, _) => 50,
                (_, Some(true)) => 100,
                (_, _) => 60,
            };
            let contribution = base + party_bonus_per_member;
            total_fame = total_fame.saturating_add(contribution);
            total_xp = total_xp.saturating_add(contribution);
        }
        award_group_progression(db, &group_id, &kind, total_fame, total_xp, now_ms)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuildSearchFilter {
    pub query: Option<String>,
    pub name: Option<String>,
    pub tag: Option<String>,
    pub region: Option<String>,
    pub language_code: Option<String>,
    pub guild_type: Option<String>,
    pub minimum_skill_tier: Option<i32>,
    pub min_num_members: Option<u32>,
    pub max_num_members: Option<u32>,
    pub invite_only: Option<bool>,
    pub page: u32,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuildListingWithProgression {
    pub id: String,
    pub name: String,
    pub tag: String,
    pub motto: String,
    pub member_count: u8,
    pub max_members: u8,
    pub invite_only: bool,
    pub fame: i64,
    pub xp: i64,
    pub level: i32,
    pub season_chest_level: i32,
    pub region: String,
    pub guild_language_code: String,
    pub guild_type: String,
    pub minimum_skill_tier: i32,
}

fn normalized_filter_text(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

fn is_wildcard(value: &str) -> bool {
    matches!(value, "any" | "all" | "guild_type_any")
}

/// Search guilds using text, tag, region, language, guild type, skill tier, member count, and privacy filters.
pub fn search_guilds(
    db: &mut SqliteConnection,
    filter: &GuildSearchFilter,
) -> Result<Vec<GuildListingWithProgression>> {
    let page = filter.page.max(1);
    let limit = filter.limit.clamp(1, 100);
    let min_members = filter.min_num_members.unwrap_or(0);
    let max_members = filter.max_num_members.unwrap_or(200);
    if min_members > max_members {
        return Ok(Vec::new());
    }

    let query_term = normalized_filter_text(filter.query.as_deref());
    let name_term = normalized_filter_text(filter.name.as_deref());
    let tag_term = normalized_filter_text(filter.tag.as_deref());
    let region_filter =
        normalized_filter_text(filter.region.as_deref()).filter(|v| !is_wildcard(v));
    let lang_filter =
        normalized_filter_text(filter.language_code.as_deref()).filter(|v| !is_wildcard(v));
    let type_filter =
        normalized_filter_text(filter.guild_type.as_deref()).filter(|v| !is_wildcard(v));
    let min_tier_filter = filter.minimum_skill_tier;
    let invite_only_filter = filter.invite_only;

    let rows = community_groups::table
        .left_join(group_progression::table)
        .filter(community_groups::kind.eq("guild"))
        .order((
            sql::<diesel::sql_types::BigInt>("coalesce(group_progression.fame, 0)").desc(),
            sql::<diesel::sql_types::Text>("lower(community_groups.name)").asc(),
            community_groups::id.asc(),
        ))
        .select((
            community_groups::id,
            community_groups::name,
            community_groups::tag,
            community_groups::motto,
            community_groups::invite_only,
            group_progression::fame.nullable(),
            group_progression::xp.nullable(),
            group_progression::level.nullable(),
            group_progression::season_chest_level.nullable(),
            group_progression::region.nullable(),
            group_progression::language_code.nullable(),
            group_progression::guild_type.nullable(),
            group_progression::minimum_skill_tier.nullable(),
        ))
        .load::<(
            String,
            String,
            String,
            String,
            bool,
            Option<i64>,
            Option<i64>,
            Option<i32>,
            Option<i32>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i32>,
        )>(db)?;

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let group_ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let counts = community_members::table
        .filter(community_members::group_id.eq_any(&group_ids))
        .group_by(community_members::group_id)
        .select((community_members::group_id, diesel::dsl::count_star()))
        .load::<(String, i64)>(db)?
        .into_iter()
        .collect::<BTreeMap<_, _>>();

    let mut matched = Vec::new();
    for (
        id,
        name,
        tag,
        motto,
        invite_only,
        fame,
        xp,
        level,
        season_chest_level,
        region,
        language_code,
        guild_type,
        minimum_skill_tier,
    ) in rows
    {
        match invite_only_filter {
            None => {
                if invite_only {
                    continue;
                }
            }
            Some(expected) => {
                if invite_only != expected {
                    continue;
                }
            }
        }

        let name_lower = name.to_ascii_lowercase();
        let tag_lower = tag.to_ascii_lowercase();
        if let Some(q) = query_term.as_deref()
            && !name_lower.contains(q)
            && !tag_lower.contains(q)
        {
            continue;
        }
        if let Some(n) = name_term.as_deref()
            && !name_lower.contains(n)
        {
            continue;
        }
        if let Some(t) = tag_term.as_deref()
            && !tag_lower.contains(t)
        {
            continue;
        }

        let region = region.unwrap_or_else(|| DEFAULT_REGION.to_owned());
        let guild_language_code = language_code.unwrap_or_else(|| DEFAULT_LANGUAGE_CODE.to_owned());
        let guild_type = guild_type.unwrap_or_else(|| DEFAULT_GUILD_TYPE.to_owned());
        let minimum_skill_tier = minimum_skill_tier.unwrap_or(DEFAULT_MINIMUM_SKILL_TIER);

        if let Some(expected) = region_filter.as_deref()
            && region.to_ascii_lowercase() != expected
        {
            continue;
        }
        if let Some(expected) = lang_filter.as_deref()
            && guild_language_code.to_ascii_lowercase() != expected
        {
            continue;
        }
        if let Some(expected) = type_filter.as_deref()
            && guild_type.to_ascii_lowercase() != expected
        {
            continue;
        }
        if let Some(min_tier) = min_tier_filter
            && min_tier > DEFAULT_MINIMUM_SKILL_TIER
            && minimum_skill_tier < min_tier
        {
            continue;
        }

        let count_i64 = counts.get(&id).copied().unwrap_or(0).max(0);
        let count_u32 = u32::try_from(count_i64).unwrap_or(u32::MAX);
        if count_u32 < min_members || count_u32 > max_members {
            continue;
        }
        let member_count = u8::try_from(count_i64).unwrap_or(u8::MAX);

        matched.push(GuildListingWithProgression {
            id,
            name,
            tag,
            motto,
            member_count,
            max_members: MAX_GUILD_MEMBERS,
            invite_only,
            fame: fame.unwrap_or(0),
            xp: xp.unwrap_or(0),
            level: level.unwrap_or(1),
            season_chest_level: season_chest_level.unwrap_or(1),
            region,
            guild_language_code,
            guild_type,
            minimum_skill_tier,
        });
    }

    let offset = usize::try_from(page.saturating_sub(1))
        .unwrap_or(usize::MAX)
        .saturating_mul(limit);
    Ok(matched.into_iter().skip(offset).take(limit).collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable)]
#[diesel(table_name = chat_messages)]
#[diesel(check_for_backend(diesel::sqlite::Sqlite))]
pub struct ChatMessageRow {
    pub id: i64,
    pub room_jid: Option<String>,
    pub sender: String,
    pub recipient: Option<String>,
    pub stanza_type: String,
    pub body: String,
    pub created_at_ms: i64,
    pub delivered: i32,
}

pub fn persist_offline_chat_message(
    db: &mut SqliteConnection,
    sender: &str,
    recipient: &str,
    body: &str,
    created_at_ms: i64,
) -> Result<i64> {
    let row_id = diesel::insert_into(chat_messages::table)
        .values((
            chat_messages::room_jid.eq(None::<&str>),
            chat_messages::sender.eq(sender),
            chat_messages::recipient.eq(Some(recipient)),
            chat_messages::stanza_type.eq("chat"),
            chat_messages::body.eq(body),
            chat_messages::created_at_ms.eq(created_at_ms),
            chat_messages::delivered.eq(0_i32),
        ))
        .returning(chat_messages::id)
        .get_result::<i64>(db)?;
    Ok(row_id)
}

pub fn list_undelivered_chat_messages(
    db: &mut SqliteConnection,
    recipient_player_id: &str,
    limit: i64,
) -> Result<Vec<ChatMessageRow>> {
    let jid_prefix = format!("{recipient_player_id}@%");
    Ok(chat_messages::table
        .filter(chat_messages::stanza_type.eq("chat"))
        .filter(chat_messages::delivered.eq(0_i32))
        .filter(
            chat_messages::recipient
                .eq(recipient_player_id)
                .or(chat_messages::recipient.like(jid_prefix)),
        )
        .order(chat_messages::id.asc())
        .limit(limit.clamp(1, 500))
        .select(ChatMessageRow::as_select())
        .load::<ChatMessageRow>(db)?)
}

pub fn mark_chat_messages_delivered(
    db: &mut SqliteConnection,
    recipient_player_id: &str,
    ids: &[i64],
) -> Result<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let jid_prefix = format!("{recipient_player_id}@%");
    Ok(diesel::update(
        chat_messages::table
            .filter(chat_messages::id.eq_any(ids))
            .filter(chat_messages::stanza_type.eq("chat"))
            .filter(chat_messages::delivered.eq(0_i32))
            .filter(
                chat_messages::recipient
                    .eq(recipient_player_id)
                    .or(chat_messages::recipient.like(jid_prefix)),
            ),
    )
    .set(chat_messages::delivered.eq(1_i32))
    .execute(db)?)
}

pub fn persist_room_chat_message(
    db: &mut SqliteConnection,
    room_jid: &str,
    sender: &str,
    body: &str,
    created_at_ms: i64,
) -> Result<i64> {
    let row_id = diesel::insert_into(chat_messages::table)
        .values((
            chat_messages::room_jid.eq(Some(room_jid)),
            chat_messages::sender.eq(sender),
            chat_messages::recipient.eq(None::<&str>),
            chat_messages::stanza_type.eq("groupchat"),
            chat_messages::body.eq(body),
            chat_messages::created_at_ms.eq(created_at_ms),
            chat_messages::delivered.eq(1_i32),
        ))
        .returning(chat_messages::id)
        .get_result::<i64>(db)?;
    Ok(row_id)
}

pub fn list_recent_room_messages(
    db: &mut SqliteConnection,
    room_jid: &str,
    limit: i64,
) -> Result<Vec<ChatMessageRow>> {
    let mut rows = chat_messages::table
        .filter(chat_messages::room_jid.eq(room_jid))
        .filter(chat_messages::stanza_type.eq("groupchat"))
        .order(chat_messages::id.desc())
        .limit(limit.clamp(1, 200))
        .select(ChatMessageRow::as_select())
        .load::<ChatMessageRow>(db)?;
    rows.reverse();
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DatabaseAddress, ce_stats::record_match_finished, ensure_schema};
    use diesel::connection::SimpleConnection;
    use std::path::Path;

    fn open_mem_db() -> SqliteConnection {
        let addr = DatabaseAddress::new(Path::new(":memory:"));
        let mut db = addr.connect().unwrap();
        ensure_schema(&mut db).unwrap();
        db
    }

    #[test]
    fn migration_000008_and_ensure_schema_are_idempotent_and_backfill_legacy_groups() {
        let addr = DatabaseAddress::new(Path::new(":memory:"));
        let mut db = addr.connect().unwrap();
        ensure_schema(&mut db).unwrap();

        db.batch_execute(
            "INSERT INTO community_players(id, handle, online) VALUES('p1', 'One', 1);
             INSERT INTO community_groups(id, kind, name, tag, invite_only) VALUES('legacy-g', 'guild', 'Legacy Guild', 'LEG', 0);
             DROP TABLE chat_messages;
             DROP TABLE group_progression;",
        )
        .unwrap();

        ensure_schema(&mut db).unwrap();
        ensure_schema(&mut db).unwrap();

        let prog = read_group_progression(&mut db, "legacy-g").unwrap();
        assert_eq!(prog.fame, 0);
        assert_eq!(prog.xp, 0);
        assert_eq!(prog.level, 1);
        assert_eq!(prog.season_chest_level, 1);
        assert_eq!(prog.tier, 0);
        assert_eq!(prog.region, "na");
        assert_eq!(prog.language_code, "EN");
        assert_eq!(prog.guild_type, "GUILD_TYPE_ANY");
        assert_eq!(prog.minimum_skill_tier, -2);
    }

    #[test]
    fn guild_and_team_progression_settle_on_match_completion_and_filter_search() {
        #[derive(Serialize)]
        struct Seat<'a> {
            team: u8,
            victory: bool,
            hero: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            afk: Option<bool>,
        }
        #[derive(Serialize)]
        struct Outcome<'a> {
            reason: &'a str,
            players: BTreeMap<&'a str, Seat<'a>>,
        }

        let mut db = open_mem_db();
        db.batch_execute(
            "INSERT INTO community_players(id, handle, online) VALUES
                ('p1', 'Alpha', 1),
                ('p2', 'Bravo', 1),
                ('p3', 'Charlie', 1);
             INSERT INTO community_groups(id, kind, name, tag, invite_only) VALUES
                ('g1', 'guild', 'Vanguard', 'VAN', 0),
                ('g2', 'guild', 'Shadow Order', 'SHD', 1),
                ('t1', 'team', 'Tidebreakers', 'TIDE', 1);
             INSERT INTO community_members(group_id, kind, player, role) VALUES
                ('g1', 'guild', 'p1', 'owner'),
                ('g1', 'guild', 'p2', 'member'),
                ('g2', 'guild', 'p3', 'owner'),
                ('t1', 'team', 'p1', 'owner'),
                ('t1', 'team', 'p2', 'member');",
        )
        .unwrap();
        ensure_schema(&mut db).unwrap();
        update_group_metadata(
            &mut db,
            "g1",
            Some("eu"),
            Some("DE"),
            Some("COMPETITIVE"),
            Some(4),
        )
        .unwrap();

        let payload = serde_json::to_value(Outcome {
            reason: "completed",
            players: BTreeMap::from([
                (
                    "p1",
                    Seat {
                        team: 0,
                        victory: true,
                        hero: "Ringo",
                        afk: None,
                    },
                ),
                (
                    "p2",
                    Seat {
                        team: 0,
                        victory: true,
                        hero: "Ardan",
                        afk: None,
                    },
                ),
                (
                    "p3",
                    Seat {
                        team: 1,
                        victory: false,
                        hero: "Glaive",
                        afk: Some(true),
                    },
                ),
            ]),
        })
        .unwrap();

        record_match_finished(
            &mut db,
            "match-1",
            Some("ranked_5v5"),
            &["p1".into(), "p2".into(), "p3".into()],
            Some(&payload),
        )
        .unwrap();
        // Idempotent replay must not double-award guild/team progression.
        record_match_finished(
            &mut db,
            "match-1",
            Some("ranked_5v5"),
            &["p1".into(), "p2".into(), "p3".into()],
            Some(&payload),
        )
        .unwrap();

        let g1 = read_group_progression(&mut db, "g1").unwrap();
        assert_eq!(g1.fame, 250);
        assert_eq!(g1.xp, 250);
        assert_eq!(g1.level, 3);
        assert_eq!(g1.season_chest_level, 2);

        let g2 = read_group_progression(&mut db, "g2").unwrap();
        // AFK member does not earn guild progression.
        assert_eq!(g2.fame, 0);

        let t1 = read_group_progression(&mut db, "t1").unwrap();
        assert_eq!(t1.fame, 250);
        assert_eq!(t1.tier, 2);

        let eu_hits = search_guilds(
            &mut db,
            &GuildSearchFilter {
                region: Some("eu".into()),
                language_code: Some("de".into()),
                guild_type: Some("competitive".into()),
                minimum_skill_tier: Some(4),
                min_num_members: Some(2),
                max_num_members: Some(10),
                page: 1,
                limit: 50,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(eu_hits.len(), 1);
        assert_eq!(eu_hits[0].id, "g1");
        assert_eq!(eu_hits[0].fame, 250);
        assert_eq!(eu_hits[0].level, 3);
        assert_eq!(eu_hits[0].season_chest_level, 2);

        let na_miss = search_guilds(
            &mut db,
            &GuildSearchFilter {
                region: Some("na".into()),
                page: 1,
                limit: 50,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(na_miss.is_empty());

        let private_hits = search_guilds(
            &mut db,
            &GuildSearchFilter {
                invite_only: Some(true),
                tag: Some("shd".into()),
                page: 1,
                limit: 50,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(private_hits.len(), 1);
        assert_eq!(private_hits[0].id, "g2");
    }

    #[test]
    fn chat_messages_persist_offline_1v1_and_room_history_chronologically() {
        let mut db = open_mem_db();
        let m1 =
            persist_offline_chat_message(&mut db, "u1@localhost", "u2@localhost", "hello", 1000)
                .unwrap();
        let m2 =
            persist_offline_chat_message(&mut db, "u1@localhost", "u2", "world", 2000).unwrap();
        let pending = list_undelivered_chat_messages(&mut db, "u2", 50).unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].id, m1);
        assert_eq!(pending[0].body, "hello");
        assert_eq!(pending[1].id, m2);
        assert_eq!(pending[1].body, "world");
        assert_eq!(pending[0].delivered, 0);

        assert_eq!(
            mark_chat_messages_delivered(&mut db, "u2", &[m1]).unwrap(),
            1
        );
        let remaining = list_undelivered_chat_messages(&mut db, "u2", 50).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, m2);
        assert_eq!(
            mark_chat_messages_delivered(&mut db, "u2", &[m2]).unwrap(),
            1
        );
        assert!(
            list_undelivered_chat_messages(&mut db, "u2", 50)
                .unwrap()
                .is_empty()
        );

        for (i, ts) in [(1, 10), (2, 20), (3, 30)] {
            persist_room_chat_message(
                &mut db,
                "guild-g1@conference.localhost",
                &format!("u1@localhost/Nick{i}"),
                &format!("msg-{i}"),
                ts,
            )
            .unwrap();
        }
        let history =
            list_recent_room_messages(&mut db, "guild-g1@conference.localhost", 2).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].body, "msg-2");
        assert_eq!(history[1].body, "msg-3");
    }
}
