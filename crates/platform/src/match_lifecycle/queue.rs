use diesel::{
    OptionalExtension, RunQueryDsl, dsl::exists, prelude::*, sql_types::BigInt,
    sqlite::SqliteConnection,
};
use halcyon_community::{CommunityError, queue as community_queue};
use halcyon_data::{BotDifficulty, THREE_PER_SIDE_SEATS, three_per_side_map};
use halcyon_types::Reservation;
use uuid::Uuid;

use crate::{
    AbortReason, EventBody, LobbyPhase, PlatformError, Result,
    events::orm_schema::{
        community_party_queues, federated_queue_members, matches, players, pooled_spectators,
        spectator_sessions, tickets,
    },
    service::{AppState, abort, announce, digest, insert_event, parse_id, player},
};

#[derive(QueryableByName)]
struct NowMs {
    #[diesel(sql_type = BigInt)]
    ms: i64,
}

pub(crate) fn validate_difficulty(mode: &str, difficulty: Option<BotDifficulty>) -> Result<()> {
    if difficulty.is_some() && !BotDifficulty::supports_queue(mode) {
        return Err(PlatformError::Invalid(
            "difficulty requires a supported bot queue",
        ));
    }
    Ok(())
}

pub(crate) fn validate_mode(mode: &str, seats: usize) -> Result<()> {
    if !(1..=64).contains(&seats) {
        return Err(PlatformError::Invalid(
            "seat count must be between 1 and 64",
        ));
    }
    if let Some(queue) = halcyon_data::KnownQueue::parse(mode) {
        if queue.is_single_human() && seats != 1 {
            return Err(PlatformError::Invalid(
                "solo bot or practice queue requires one human seat",
            ));
        }
        if queue.requires_six_humans() && seats != THREE_PER_SIDE_SEATS {
            return Err(PlatformError::Invalid(
                "three-per-side queue requires six human seats",
            ));
        }
    }
    if mode.is_empty()
        || mode.len() > 32
        || !mode
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(PlatformError::Invalid("invalid mode"));
    }
    Ok(())
}

pub(crate) fn community_error(error: CommunityError) -> PlatformError {
    match error {
        CommunityError::Forbidden => {
            PlatformError::Conflict("only the party leader can enter matchmaking")
        }
        CommunityError::Storage(error) => PlatformError::Database(error),
        CommunityError::Invalid(message) => PlatformError::Invalid(message),
        CommunityError::Conflict(message) | CommunityError::Missing(message) => {
            PlatformError::Conflict(message)
        }
        CommunityError::Serialization(error) => {
            tracing::error!(%error, "could not encode community response");
            PlatformError::WorkerUnavailable
        }
        CommunityError::WorkerUnavailable => PlatformError::WorkerUnavailable,
    }
}

pub(crate) fn parse_difficulty(raw: Option<String>) -> Result<Option<BotDifficulty>> {
    raw.map(|value| BotDifficulty::from_wire(&value).ok_or(PlatformError::WorkerUnavailable))
        .transpose()
}

pub(crate) struct Roster {
    pub(crate) party: Option<String>,
    pub(crate) players: Vec<String>,
}

impl Roster {
    pub(crate) fn select(
        db: &mut SqliteConnection,
        actor: String,
        mode: &str,
        seats: usize,
        with_party: bool,
    ) -> Result<Self> {
        if with_party
            && let Some(party) =
                community_queue::roster(db, &actor, mode).map_err(community_error)?
        {
            if party.players.len() > seats {
                return Err(PlatformError::Conflict("party is larger than this queue"));
            }
            return Ok(Self {
                party: Some(party.id),
                players: party.players,
            });
        }
        Ok(Self {
            party: None,
            players: vec![actor],
        })
    }

    pub(crate) fn ensure_free(&self, db: &mut SqliteConnection, mode: &str) -> Result<()> {
        for member in &self.players {
            let registered =
                diesel::select(exists(players::table.find(member))).get_result::<bool>(db)?;
            if !registered {
                return Err(PlatformError::Conflict(
                    "party member is not a platform player",
                ));
            }
            let occupied =
                diesel::select(exists(tickets::table.filter(tickets::player.eq(member))))
                    .get_result::<bool>(db)?
                    || diesel::select(exists(
                        federated_queue_members::table
                            .filter(federated_queue_members::player.eq(member))
                            .filter(federated_queue_members::released.eq(false)),
                    ))
                    .get_result::<bool>(db)?
                    || diesel::select(exists(spectator_sessions::table.find(member)))
                        .get_result::<bool>(db)?
                    || diesel::select(exists(pooled_spectators::table.find(member)))
                        .get_result::<bool>(db)?;
            if occupied {
                return Err(PlatformError::Conflict(
                    "a player is already queued or in a match",
                ));
            }
        }
        match halcyon_storage::ce_stats::check_queue_eligibility(db, &self.players, mode)? {
            halcyon_storage::ce_stats::QueueEligibility::Allowed => Ok(()),
            halcyon_storage::ce_stats::QueueEligibility::LockedOut { .. } => Err(
                PlatformError::Conflict("player is locked out from matchmaking due to a penalty"),
            ),
            halcyon_storage::ce_stats::QueueEligibility::RankedBlockedByLpq { .. } => {
                Err(PlatformError::Conflict(
                    "low priority queue matches must be completed before ranked",
                ))
            }
        }
    }

    pub(crate) fn claim(&self, db: &mut SqliteConnection, ticket: &str) -> Result<()> {
        if let Some(party) = self.party.as_deref() {
            community_queue::claim(db, party, ticket).map_err(community_error)?;
        }
        Ok(())
    }
}

pub(crate) fn release_matches(db: &mut SqliteConnection, match_id: &str) -> Result<()> {
    diesel::delete(
        community_party_queues::table.filter(
            community_party_queues::ticket.eq_any(
                tickets::table
                    .filter(tickets::match_id.eq(match_id))
                    .filter(tickets::batch.is_not_null())
                    .select(tickets::batch.assume_not_null()),
            ),
        ),
    )
    .execute(db)?;
    Ok(())
}

impl AppState {
    pub async fn join(&self, session_token: &str, mode: String) -> Result<()> {
        let seats = self.seats_for_mode(&mode);
        self.join_with_seats(session_token, mode, seats).await
    }

    pub async fn join_with_seats(
        &self,
        session_token: &str,
        mode: String,
        seats: usize,
    ) -> Result<()> {
        self.join_local(session_token, mode, seats, None, false)
            .await
    }

    pub async fn join_with_difficulty(
        &self,
        session_token: &str,
        mode: String,
        seats: usize,
        difficulty: Option<BotDifficulty>,
    ) -> Result<()> {
        self.join_local(session_token, mode, seats, difficulty, false)
            .await
    }

    /// Enqueue the authenticated leader's entire party or that player alone.
    /// The community and platform must use the same SQLite database.
    pub async fn join_party_or_solo(
        &self,
        session_token: &str,
        mode: String,
        seats: usize,
    ) -> Result<()> {
        self.join_local(session_token, mode, seats, None, true)
            .await
    }

    pub async fn join_party_with_difficulty(
        &self,
        session_token: &str,
        mode: String,
        seats: usize,
        difficulty: Option<BotDifficulty>,
    ) -> Result<()> {
        self.join_local(session_token, mode, seats, difficulty, true)
            .await
    }

    async fn join_local(
        &self,
        session_token: &str,
        mode: String,
        seats: usize,
        difficulty: Option<BotDifficulty>,
        with_party: bool,
    ) -> Result<()> {
        validate_mode(&mode, seats)?;
        validate_difficulty(&mode, difficulty)?;
        let difficulty = difficulty.map(BotDifficulty::as_str);
        let key = digest(session_token);
        self.expire_offers().await?;
        self.run(move |state| {
            let observer = state.observer()?;
            state.transaction(|db| {
                let actor = player(db, &key)?;
                let roster = Roster::select(db, actor, &mode, seats, with_party)?;
                roster.ensure_free(db, &mode)?;
                let batch = roster.party.as_ref().map(|_| Uuid::new_v4().to_string());
                if let Some(batch) = &batch {
                    roster.claim(db, batch)?;
                }
                let queued_at_ms =
                    diesel::sql_query("SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER) AS ms")
                        .get_result::<NowMs>(db)?
                        .ms;
                let seat_limit =
                    i64::try_from(seats).map_err(|_| PlatformError::WorkerUnavailable)?;
                for participant in &roster.players {
                    diesel::insert_into(tickets::table)
                        .values((
                            tickets::player.eq(participant),
                            tickets::mode.eq(&mode),
                            tickets::batch.eq(batch.as_deref()),
                            tickets::seat_limit.eq(Some(seat_limit)),
                            tickets::difficulty.eq(difficulty),
                            tickets::queued_at_ms.eq(Some(queued_at_ms)),
                        ))
                        .execute(db)?;
                    insert_event(db, participant, EventBody::Queued { mode: &mode })?;
                }
                if let Some(obs) = &observer {
                    obs.on_queued(db, &roster.players, &mode)?;
                }
                if let Some(participants) =
                    find_group(db, &mode, seats, state.seats_per_match(), difficulty)?
                {
                    let match_uuid = Uuid::new_v4();
                    let match_id = match_uuid.to_string();
                    diesel::insert_into(matches::table)
                        .values((
                            matches::id.eq(&match_id),
                            matches::mode.eq(&mode),
                            matches::phase.eq("offered"),
                            matches::difficulty.eq(difficulty),
                        ))
                        .execute(db)?;
                    for participant in &participants {
                        diesel::update(tickets::table.filter(tickets::player.eq(participant)))
                            .set(tickets::match_id.eq(Some(&match_id)))
                            .execute(db)?;
                    }
                    announce(
                        db,
                        &match_id,
                        EventBody::MatchOffered {
                            match_id: match_uuid,
                            mode: &mode,
                        },
                    )?;
                    if let Some(obs) = &observer {
                        obs.on_match_offered(db, &participants)?;
                    }
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn leave(&self, session_token: &str) -> Result<()> {
        let key = digest(session_token);
        self.run(move |state| {
            state.transaction(|db| {
                let id = player(db, &key)?;
                let lobby = tickets::table
                    .inner_join(matches::table)
                    .filter(tickets::player.eq(&id))
                    .select((matches::id, matches::phase))
                    .first::<(String, String)>(db)
                    .optional()?;
                if let Some((match_id, phase)) = lobby {
                    match LobbyPhase::parse(&phase) {
                        Some(LobbyPhase::Offered) => abort(db, &match_id, AbortReason::PlayerLeft)?,
                        Some(LobbyPhase::Finished) => acknowledge_local_result(db, &id, &match_id)?,
                        _ => {
                            return Err(PlatformError::Conflict(
                                "match is already starting or playing",
                            ));
                        }
                    }
                } else {
                    let batch = tickets::table
                        .filter(tickets::player.eq(&id))
                        .select(tickets::batch)
                        .first::<Option<String>>(db)
                        .optional()?
                        .flatten();
                    if let Some(batch) = batch {
                        let members = tickets::table
                            .filter(tickets::batch.eq(&batch))
                            .order(tickets::serial)
                            .select(tickets::player)
                            .load::<String>(db)?;
                        if !members.is_empty() {
                            let encoded = EventBody::QueueLeft.encode()?;
                            let rows: Vec<_> = members
                                .iter()
                                .map(|member| {
                                    (
                                        crate::events::orm_schema::events::player.eq(member),
                                        crate::events::orm_schema::events::body.eq(&encoded),
                                    )
                                })
                                .collect();
                            diesel::insert_into(crate::events::orm_schema::events::table)
                                .values(&rows)
                                .execute(db)?;
                        }
                        diesel::delete(tickets::table.filter(tickets::batch.eq(&batch)))
                            .execute(db)?;
                        community_queue::release(db, &batch).map_err(community_error)?;
                    } else if diesel::delete(tickets::table.filter(tickets::player.eq(&id)))
                        .execute(db)?
                        != 0
                    {
                        insert_event(db, &id, EventBody::QueueLeft)?;
                    }
                }
                Ok(())
            })
        })
        .await
    }

    pub async fn accept(&self, session_token: &str, match_uuid: Uuid) -> Result<()> {
        let key = digest(session_token);
        let match_id = match_uuid.to_string();
        self.expire_offers().await?;
        self.run(move |state| {
            let reservation = state.transaction(|db| {
                let id = player(db, &key)?;
                let (mode, phase, difficulty, offered_at) = tickets::table
                    .inner_join(matches::table)
                    .filter(tickets::player.eq(&id))
                    .filter(matches::id.eq(&match_id))
                    .select((
                        matches::mode,
                        matches::phase,
                        matches::difficulty,
                        matches::offered_at,
                    ))
                    .first::<(String, String, Option<String>, i64)>(db)
                    .optional()?
                    .ok_or(PlatformError::Conflict("no offer for this match"))?;
                let difficulty = parse_difficulty(difficulty)?;
                match LobbyPhase::parse(&phase) {
                    Some(LobbyPhase::Playing | LobbyPhase::Reserving) => return Ok(None),
                    Some(LobbyPhase::Offered) => {
                        if super::native_offer::offer_deadline(&mode, offered_at)
                            <= super::native_offer::offer_time(db)?
                        {
                            return Err(PlatformError::Conflict("no offer for this match"));
                        }
                    }
                    _ => return Err(PlatformError::Conflict("match is already starting")),
                }
                let changed = diesel::update(
                    tickets::table
                        .filter(tickets::player.eq(&id))
                        .filter(tickets::accepted.eq(false)),
                )
                .set(tickets::accepted.eq(true))
                .execute(db)?;
                let (players, teams, confirmed) = match_players(db, &match_id, &mode)?;
                if !confirmed {
                    // Only a new native response advances the acceptance UI.
                    // The final response is announced by the Playing transition.
                    if changed != 0
                        && halcyon_data::KnownQueue::parse(&mode)
                            .is_some_and(|queue| !queue.is_single_human())
                    {
                        announce(
                            db,
                            &match_id,
                            EventBody::MatchResponse {
                                match_id: match_uuid,
                                player_id: parse_id(&id)?,
                            },
                        )?;
                    }
                    return Ok(None);
                }
                let talent_levels = state.resolve_talent_levels(db, &mode, &players)?;
                let stored = serde_json::to_string(&talent_levels)
                    .map_err(|_| PlatformError::WorkerUnavailable)?;
                diesel::update(matches::table.find(&match_id))
                    .set((
                        matches::phase.eq("reserving"),
                        matches::talent_levels.eq(&stored),
                    ))
                    .execute(db)?;
                Ok(Some(Reservation {
                    match_id: match_uuid,
                    players,
                    teams,
                    mode,
                    difficulty,
                    talent_levels,
                }))
            })?;
            if let Some(reservation) = reservation {
                state.reserve_match(reservation)?;
            }
            Ok(())
        })
        .await
    }

    pub async fn send_chat(&self, session_token: &str, id: Uuid, message: String) -> Result<()> {
        let key = digest(session_token);
        let message = message.trim().to_owned();
        if message.is_empty() || message.len() > 512 || message.chars().any(char::is_control) {
            return Err(PlatformError::Invalid("invalid message"));
        }
        self.run(move |state| {
            state.transaction(|db| {
                let player_id = player(db, &key)?;
                let match_id = id.to_string();
                let active = diesel::select(exists(
                    tickets::table
                        .filter(tickets::player.eq(&player_id))
                        .filter(tickets::match_id.eq(&match_id)),
                ))
                .get_result::<bool>(db)?;
                if !active {
                    return Err(PlatformError::Conflict("no active seat in this match"));
                }
                announce(
                    db,
                    &match_id,
                    EventBody::Chat {
                        match_id: id,
                        player_id: parse_id(&player_id)?,
                        text: &message,
                    },
                )?;
                Ok(())
            })
        })
        .await
    }
}

fn acknowledge_local_result(db: &mut SqliteConnection, id: &str, match_id: &str) -> Result<()> {
    diesel::delete(tickets::table.filter(tickets::player.eq(id))).execute(db)?;
    insert_event(
        db,
        id,
        EventBody::PostMatchLeft {
            match_id: Some(parse_id(match_id)?),
        },
    )?;
    Ok(())
}

const BASE_MMR_SPREAD: u32 = 150;
const MAX_MMR_SPREAD: u32 = 600;
const SPREAD_EXPAND_PER_SEC: u32 = 15;

fn is_unrestricted_queue(mode: &str, seats: usize) -> bool {
    if seats <= 1 {
        return true;
    }
    halcyon_data::KnownQueue::parse(mode).is_some_and(|known| {
        known.is_single_human()
            || matches!(
                known.mode(),
                halcyon_data::NativeMode::CoopBots
                    | halcyon_data::NativeMode::SoloBots
                    | halcyon_data::NativeMode::Practice
                    | halcyon_data::NativeMode::Tutorial
                    | halcyon_data::NativeMode::Private
                    | halcyon_data::NativeMode::PrivateDraft
                    | halcyon_data::NativeMode::PrivateBots
            )
            || matches!(
                known,
                halcyon_data::KnownQueue::OnslaughtPrivate | halcyon_data::KnownQueue::HordePrivate
            )
    })
}

fn batch_spread(queued_at_ms: i64, now_ms: i64) -> u32 {
    let wait_ms = if queued_at_ms > 0 && now_ms > queued_at_ms {
        (now_ms - queued_at_ms) as u64
    } else {
        0
    };
    let expansion = (wait_ms / 1000)
        .saturating_mul(u64::from(SPREAD_EXPAND_PER_SEC))
        .min(u64::from(MAX_MMR_SPREAD - BASE_MMR_SPREAD)) as u32;
    (BASE_MMR_SPREAD + expansion).min(MAX_MMR_SPREAD)
}

fn find_group(
    db: &mut SqliteConnection,
    mode: &str,
    seats: usize,
    legacy_seats: usize,
    difficulty: Option<&str>,
) -> Result<Option<Vec<String>>> {
    struct QueueBatch {
        players: Vec<String>,
        mmr: u32,
        queued_at_ms: i64,
        serial_idx: usize,
    }

    let legacy = i64::try_from(legacy_seats).map_err(|_| PlatformError::WorkerUnavailable)?;
    let target = i64::try_from(seats).map_err(|_| PlatformError::WorkerUnavailable)?;
    let mut query = tickets::table
        .filter(tickets::mode.eq(mode))
        .filter(tickets::match_id.is_null())
        .into_boxed();
    query = if legacy == target {
        query.filter(
            tickets::seat_limit
                .eq(target)
                .or(tickets::seat_limit.is_null()),
        )
    } else {
        query.filter(tickets::seat_limit.eq(target))
    };
    query = match difficulty {
        Some(diff) => query.filter(tickets::difficulty.eq(diff)),
        None => query.filter(tickets::difficulty.is_null()),
    };
    let rows = query
        .order(tickets::serial)
        .select((tickets::player, tickets::batch, tickets::queued_at_ms))
        .load::<(String, Option<String>, Option<i64>)>(db)?;
    let mut grouped: Vec<(Option<String>, Vec<String>, i64)> = Vec::new();
    for (player, batch, queued_at_ms) in rows {
        // A party's rows are always inserted contiguously in one transaction.
        if let Some((previous, players, _)) = grouped.last_mut()
            && batch.is_some()
            && *previous == batch
        {
            players.push(player);
        } else {
            grouped.push((batch, vec![player], queued_at_ms.unwrap_or(0)));
        }
    }

    let now_ms = halcyon_storage::ce_stats::current_time_ms(db)?;
    let unrestricted = is_unrestricted_queue(mode, seats);
    let mut batches = Vec::with_capacity(grouped.len());
    for (serial_idx, (_, players, queued_at_ms)) in grouped.into_iter().enumerate() {
        let mmr = if unrestricted {
            halcyon_storage::ce_stats::DEFAULT_MMR as u32
        } else {
            halcyon_storage::ce_stats::read_party_mmr(db, &players, mode)?
        };
        batches.push(QueueBatch {
            players,
            mmr,
            queued_at_ms,
            serial_idx,
        });
    }

    if unrestricted {
        let mut exact: Vec<Option<Vec<String>>> = vec![None; seats + 1];
        exact[0] = Some(Vec::new());
        for batch in batches {
            let count = batch.players.len();
            if count > seats {
                continue;
            }
            for used in (0..=seats - count).rev() {
                if exact[used + count].is_none()
                    && let Some(selected) = &exact[used]
                {
                    let mut result = selected.clone();
                    result.extend(batch.players.iter().cloned());
                    exact[used + count] = Some(result);
                }
            }
            if exact[seats].is_some() {
                break;
            }
        }
        return Ok(exact.pop().flatten());
    }

    let compatible = |a: &QueueBatch, b: &QueueBatch| -> bool {
        let allowed =
            batch_spread(a.queued_at_ms, now_ms).max(batch_spread(b.queued_at_ms, now_ms));
        a.mmr.abs_diff(b.mmr) <= allowed
    };

    for (anchor_idx, anchor) in batches.iter().enumerate() {
        if anchor.players.len() > seats {
            continue;
        }
        let mut candidates: Vec<&QueueBatch> = batches
            .iter()
            .enumerate()
            .filter(|(idx, cand)| *idx != anchor_idx && compatible(anchor, cand))
            .map(|(_, cand)| cand)
            .collect();
        candidates.sort_unstable_by_key(|cand| (cand.mmr.abs_diff(anchor.mmr), cand.serial_idx));

        let mut exact: Vec<Option<Vec<&QueueBatch>>> = vec![None; seats + 1];
        exact[anchor.players.len()] = Some(vec![anchor]);
        for cand in candidates {
            let count = cand.players.len();
            if count > seats {
                continue;
            }
            for used in (anchor.players.len()..=seats - count).rev() {
                if exact[used + count].is_some() {
                    continue;
                }
                let Some(selected) = &exact[used] else {
                    continue;
                };
                if selected.iter().any(|other| !compatible(other, cand)) {
                    continue;
                }
                let mut next = selected.clone();
                next.push(cand);
                exact[used + count] = Some(next);
            }
            if exact[seats].is_some() {
                break;
            }
        }
        if let Some(selected) = exact[seats].take() {
            let mut result = Vec::with_capacity(seats);
            for batch in selected {
                result.extend(batch.players.iter().cloned());
            }
            return Ok(Some(result));
        }
    }
    Ok(None)
}

pub(crate) fn match_players(
    db: &mut SqliteConnection,
    match_id: &str,
    mode: &str,
) -> Result<(Vec<Uuid>, Vec<u8>, bool)> {
    let rows = tickets::table
        .filter(tickets::match_id.eq(match_id))
        .order(tickets::serial)
        .select((tickets::player, tickets::batch, tickets::accepted))
        .load::<(String, Option<String>, bool)>(db)?;
    let mut previous = None;
    let mut party_groups: Vec<Vec<String>> = Vec::new();
    let mut players = Vec::new();
    let mut confirmed = true;
    for (player, batch, accepted) in rows {
        if batch.is_some()
            && batch == previous
            && let Some(group) = party_groups.last_mut()
        {
            group.push(player.clone());
        } else {
            party_groups.push(vec![player.clone()]);
        }
        previous = batch;
        players.push(parse_id(&player)?);
        confirmed &= accepted;
    }
    let sizes: Vec<usize> = party_groups.iter().map(Vec::len).collect();
    let mut mmrs = Vec::with_capacity(party_groups.len());
    for group in &party_groups {
        mmrs.push(halcyon_storage::ce_stats::read_party_mmr(db, group, mode)?);
    }
    Ok((
        players,
        plan_teams_for_mode_with_mmr(mode, &sizes, &mmrs),
        confirmed,
    ))
}

/// Return a stable side for each human in contiguous party rosters.
/// A room's sides each hold at most five humans. Among feasible layouts,
/// minimize split parties first and then minimize the difference in human counts.
/// Solo-only rooms retain their existing alternating seat assignment.
pub fn plan_teams(party_sizes: &[usize]) -> Vec<u8> {
    plan_sides(party_sizes, 5)
}

pub fn plan_teams_for_mode(mode: &str, party_sizes: &[usize]) -> Vec<u8> {
    let side_capacity = if three_per_side_map(mode) {
        THREE_PER_SIDE_SEATS / 2
    } else {
        5
    };
    plan_sides(party_sizes, side_capacity)
}

/// Partition contiguous party rosters for `mode` into two balanced teams,
/// minimizing `|team0_avg_mmr - team1_avg_mmr|` and party-size asymmetry (premade parity).
pub fn plan_teams_for_mode_with_mmr(
    mode: &str,
    party_sizes: &[usize],
    party_mmrs: &[u32],
) -> Vec<u8> {
    let side_capacity = if three_per_side_map(mode) {
        THREE_PER_SIDE_SEATS / 2
    } else {
        5
    };
    if party_sizes.len() != party_mmrs.len()
        || party_sizes.is_empty()
        || party_sizes.iter().any(|&s| s == 0 || s > 2 * side_capacity)
        || party_sizes.iter().sum::<usize>() > 2 * side_capacity
    {
        return Vec::new();
    }
    if party_sizes.iter().all(|&s| s == 1) && party_mmrs.windows(2).all(|w| w[0] == w[1]) {
        return Vec::new();
    }
    if party_sizes.len() <= 16
        && let Some(teams) = search_balanced_teams(party_sizes, party_mmrs, side_capacity)
    {
        return teams;
    }
    plan_sides(party_sizes, side_capacity)
}

fn party_asymmetry(left_sizes: &[usize], right_sizes: &[usize]) -> usize {
    let mut left = left_sizes.to_vec();
    let mut right = right_sizes.to_vec();
    left.sort_unstable_by(|a, b| b.cmp(a));
    right.sort_unstable_by(|a, b| b.cmp(a));
    let len = left.len().max(right.len());
    left.resize(len, 0);
    right.resize(len, 0);
    left.into_iter()
        .zip(right)
        .map(|(a, b)| a.abs_diff(b))
        .sum()
}

fn search_balanced_teams(
    party_sizes: &[usize],
    party_mmrs: &[u32],
    side_capacity: usize,
) -> Option<Vec<u8>> {
    let k = party_sizes.len();
    let mut best_rank: Option<(usize, usize, u128, usize)> = None;
    for mask in 0..(1usize << (k - 1)) {
        let mut count0 = party_sizes[0];
        let mut count1 = 0usize;
        let mut sum0 = (party_sizes[0] as u128) * u128::from(party_mmrs[0]);
        let mut sum1 = 0u128;
        let mut left_parties = vec![party_sizes[0]];
        let mut right_parties = Vec::new();
        for idx in 1..k {
            let size = party_sizes[idx];
            let mmr = party_mmrs[idx];
            if (mask >> (idx - 1)) & 1 == 0 {
                count0 += size;
                sum0 += (size as u128) * u128::from(mmr);
                left_parties.push(size);
            } else {
                count1 += size;
                sum1 += (size as u128) * u128::from(mmr);
                right_parties.push(size);
            }
        }
        if count0 > side_capacity || count1 > side_capacity {
            continue;
        }
        let count_diff = count0.abs_diff(count1);
        let asymmetry = party_asymmetry(&left_parties, &right_parties);
        let mmr_diff_milli = if count0 > 0 && count1 > 0 {
            ((sum0 * count1 as u128).abs_diff(sum1 * count0 as u128) * 1000)
                / (count0 as u128 * count1 as u128)
        } else {
            0
        };
        let rank = (count_diff, asymmetry, mmr_diff_milli, mask);
        if best_rank.is_none_or(|best| rank < best) {
            best_rank = Some(rank);
        }
    }
    let (_, _, _, mask) = best_rank?;
    let mut out = Vec::with_capacity(party_sizes.iter().sum());
    out.extend(std::iter::repeat_n(0u8, party_sizes[0]));
    for (idx, &size) in party_sizes.iter().enumerate().skip(1) {
        let team = u8::from(((mask >> (idx - 1)) & 1) != 0);
        out.extend(std::iter::repeat_n(team, size));
    }
    Some(out)
}

fn plan_sides(party_sizes: &[usize], side_capacity: usize) -> Vec<u8> {
    if party_sizes.iter().all(|&size| size == 1)
        || party_sizes
            .iter()
            .any(|&size| size == 0 || size > 2 * side_capacity)
        || party_sizes.iter().sum::<usize>() > 2 * side_capacity
    {
        return Vec::new();
    }
    let mut placed = 0;
    type Layout = (usize, Vec<u8>);
    let mut routes: [Option<Layout>; 6] = Default::default();
    routes[0] = Some((0, Vec::new()));
    for &size in party_sizes {
        let mut next: [Option<Layout>; 6] = Default::default();
        for (left, entry) in routes.iter().enumerate().rev() {
            let Some((cost, assignments)) = entry else {
                continue;
            };
            let right = placed - left;
            for add_left in (0..=size.min(side_capacity - left)).rev() {
                let add_right = size - add_left;
                if right + add_right > side_capacity {
                    continue;
                }
                let new_cost = cost + usize::from(add_left > 0 && add_right > 0);
                let option = &mut next[left + add_left];
                if option.as_ref().is_none_or(|(best, _)| new_cost < *best) {
                    let mut new = assignments.clone();
                    new.extend(std::iter::repeat_n(0, add_left));
                    new.extend(std::iter::repeat_n(1, add_right));
                    *option = Some((new_cost, new));
                }
            }
        }
        routes = next;
        placed += size;
    }
    routes
        .into_iter()
        .enumerate()
        .rev()
        .filter_map(|(left, entry)| {
            entry.map(|(cost, layout)| ((cost, left.abs_diff(placed - left)), layout))
        })
        .min_by_key(|(rank, _)| *rank)
        .map_or_else(Vec::new, |(_, layout)| layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_validation_unrestricted_and_team_planning_support_all_six_new_modes() {
        assert!(validate_mode("tutorial", 1).is_ok());
        assert!(validate_mode("tutorial", 2).is_err());
        assert!(is_unrestricted_queue("tutorial", 1));

        assert!(validate_mode("onslaught", 6).is_ok());
        assert!(validate_mode("onslaught", 2).is_err());
        assert!(validate_mode("onslaught_private", 2).is_ok());
        assert!(is_unrestricted_queue("onslaught_private", 2));
        assert!(!is_unrestricted_queue("onslaught", 6));

        for mode in ["rumble", "one_for_all", "aram", "bravery"] {
            assert!(validate_mode(mode, 10).is_ok());
            assert!(!is_unrestricted_queue(mode, 10));
            let teams = plan_teams_for_mode(mode, &[3, 2, 3, 2]);
            assert_eq!(teams.len(), 10);
            assert_eq!(teams.iter().filter(|&&t| t == 0).count(), 5);
            assert_eq!(teams.iter().filter(|&&t| t == 1).count(), 5);
        }

        let onslaught_teams = plan_teams_for_mode("onslaught", &[2, 1, 2, 1]);
        assert_eq!(onslaught_teams.len(), 6);
        assert_eq!(onslaught_teams.iter().filter(|&&t| t == 0).count(), 3);
        assert_eq!(onslaught_teams.iter().filter(|&&t| t == 1).count(), 3);
    }
}
