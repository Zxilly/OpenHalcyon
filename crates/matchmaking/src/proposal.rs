use super::{Entry, MAX_SEATS, Pool, Queue, Ticket, TicketPhase, TicketRef};
use halcyon_data::{KnownQueue, NativeMode, THREE_PER_SIDE_SEATS, three_per_side_map};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const BASE_MMR_SPREAD: u32 = 150;
pub const MAX_MMR_SPREAD: u32 = 600;
pub const SPREAD_EXPAND_PER_SEC: u32 = 15;

/// The caller filters expired offers before invoking the planner.
#[derive(Debug, Clone)]
pub struct HostOffer {
    pub id: Uuid,
    pub queue: Queue,
    pub free_seats: usize,
    pub total_seats: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchPlan {
    pub host: Uuid,
    pub tickets: Vec<TicketRef>,
}

pub fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// True when a queue does not enforce MMR spread (single-human, bot, practice, or private rooms).
pub fn is_unrestricted_queue(queue: &Queue) -> bool {
    if queue.seats <= 1 {
        return true;
    }
    KnownQueue::parse(&queue.name).is_some_and(|known| {
        known.is_single_human()
            || matches!(
                known.mode(),
                NativeMode::CoopBots
                    | NativeMode::SoloBots
                    | NativeMode::Practice
                    | NativeMode::Private
                    | NativeMode::PrivateDraft
                    | NativeMode::PrivateBots
            )
    })
}

/// Compute the allowed MMR spread for `ticket` at `now_ms`, or `None` when unrestricted.
pub fn spread_for_ticket(ticket: &Ticket, now_ms: i64) -> Option<u32> {
    if is_unrestricted_queue(&ticket.queue) {
        return None;
    }
    let wait_ms = if ticket.queued_at_ms > 0 && now_ms > ticket.queued_at_ms {
        (now_ms - ticket.queued_at_ms) as u64
    } else {
        0
    };
    let expansion = (wait_ms / 1000)
        .saturating_mul(u64::from(SPREAD_EXPAND_PER_SEC))
        .min(u64::from(MAX_MMR_SPREAD - BASE_MMR_SPREAD)) as u32;
    Some((BASE_MMR_SPREAD + expansion).min(MAX_MMR_SPREAD))
}

pub(crate) fn tickets_compatible(a: &Ticket, b: &Ticket, now_ms: i64) -> bool {
    match (spread_for_ticket(a, now_ms), spread_for_ticket(b, now_ms)) {
        (Some(sa), Some(sb)) => a.mmr.abs_diff(b.mmr) <= sa.max(sb),
        _ => true,
    }
}

/// Keep parties intact and include the anchor. A bounded subset-sum table
/// avoids greedily picking parties whose sizes leave an unfillable last seat.
pub fn plan(pool: &Pool, anchor: Uuid, hosts: &[HostOffer]) -> Option<MatchPlan> {
    plan_at(pool, anchor, hosts, current_time_ms())
}

pub fn plan_at(pool: &Pool, anchor: Uuid, hosts: &[HostOffer], now_ms: i64) -> Option<MatchPlan> {
    plan_active(
        pool.tickets().get(&anchor)?,
        pool.active_tickets.iter().map(|id| &pool.tickets()[id]),
        hosts,
        now_ms,
    )
}

pub(crate) fn plan_active<'a>(
    first: &'a Entry,
    entries: impl Iterator<Item = &'a Entry>,
    hosts: &[HostOffer],
    now_ms: i64,
) -> Option<MatchPlan> {
    if first.phase != TicketPhase::Queued {
        return None;
    }
    let anchor = first.ticket.id;
    let seats = usize::from(first.ticket.queue.seats);
    let mut waiting: Vec<_> = entries
        .filter(|entry| {
            entry.phase == TicketPhase::Queued
                && entry.ticket.queue == first.ticket.queue
                && entry.ticket.id != anchor
                && tickets_compatible(&first.ticket, &entry.ticket, now_ms)
        })
        .collect();
    waiting.sort_unstable_by_key(|entry| {
        (entry.ticket.mmr.abs_diff(first.ticket.mmr), entry.sequence)
    });
    hosts
        .iter()
        .filter_map(|offer| {
            if offer.queue != first.ticket.queue
                || offer.free_seats < seats
                || offer.total_seats < offer.free_seats
            {
                return None;
            }
            let latency = |ticket: &Ticket| {
                ticket
                    .latency_ms
                    .get(&offer.id)
                    .copied()
                    .filter(|ms| *ms <= ticket.max_latency_ms)
            };
            latency(&first.ticket)?;
            let mut by_size: [Option<Vec<&Entry>>; MAX_SEATS + 1] = Default::default();
            by_size[first.ticket.players.len()] = Some(vec![first]);
            for candidate in &waiting {
                if by_size[seats].is_some() {
                    break;
                }
                if latency(&candidate.ticket).is_none() {
                    continue;
                }
                let n = candidate.ticket.players.len();
                for used in (1..=seats - n).rev() {
                    if by_size[used + n].is_some() {
                        continue;
                    }
                    let Some(team) = &by_size[used] else { continue };
                    if team.iter().any(|other| {
                        !tickets_compatible(&other.ticket, &candidate.ticket, now_ms)
                            || other
                                .ticket
                                .players
                                .iter()
                                .any(|id| candidate.ticket.players.contains(id))
                    }) {
                        continue;
                    }
                    let mut next = team.clone();
                    next.push(candidate);
                    by_size[used + n] = Some(next);
                }
            }
            let team = by_size[seats].take()?;
            let oldest: Vec<_> = team.iter().map(|e| e.sequence).collect();
            let worst_ms = team.iter().filter_map(|e| latency(&e.ticket)).max()?;
            let load =
                (offer.total_seats - offer.free_seats) as u128 * 10_000 / offer.total_seats as u128;
            let tickets = team
                .iter()
                .map(|e| TicketRef {
                    id: e.ticket.id,
                    generation: e.ticket.generation,
                })
                .collect();
            Some((
                (oldest, worst_ms, load, offer.id),
                MatchPlan {
                    host: offer.id,
                    tickets,
                },
            ))
        })
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, plan)| plan)
}

/// Partition matched tickets for `mode` into two teams minimizing both
/// `|team0_avg_mmr - team1_avg_mmr|` and party-size asymmetry (premade parity).
pub fn partition_teams_for_mode(mode: &str, tickets: &[&Ticket]) -> Vec<u8> {
    let side_capacity = if three_per_side_map(mode) {
        THREE_PER_SIDE_SEATS / 2
    } else {
        5
    };
    partition_teams(tickets, side_capacity)
}

/// Partition matched tickets into two teams of at most `side_capacity` players each,
/// keeping parties intact whenever possible and minimizing `|team0_avg_mmr - team1_avg_mmr|`
/// and party-size asymmetry.
pub fn partition_teams(tickets: &[&Ticket], side_capacity: usize) -> Vec<u8> {
    let entries: Vec<(usize, u32)> = tickets.iter().map(|t| (t.players.len(), t.mmr)).collect();
    partition_entries(&entries, side_capacity)
}

fn partition_entries(entries: &[(usize, u32)], side_capacity: usize) -> Vec<u8> {
    let total: usize = entries.iter().map(|(s, _)| *s).sum();
    if entries.is_empty()
        || side_capacity == 0
        || entries
            .iter()
            .any(|&(s, _)| s == 0 || s > 2 * side_capacity)
        || total > 2 * side_capacity
    {
        return Vec::new();
    }
    if entries.len() <= 16
        && let Some(teams) = search_unsplit(entries, side_capacity)
    {
        return teams;
    }
    fallback_split_sides(entries, side_capacity)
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

fn search_unsplit(entries: &[(usize, u32)], side_capacity: usize) -> Option<Vec<u8>> {
    let k = entries.len();
    let mut best_rank: Option<(usize, usize, u128, usize)> = None;
    for mask in 0..(1usize << (k - 1)) {
        let mut count0 = entries[0].0;
        let mut count1 = 0usize;
        let mut sum0 = (entries[0].0 as u128) * u128::from(entries[0].1);
        let mut sum1 = 0u128;
        let mut left_parties = vec![entries[0].0];
        let mut right_parties = Vec::new();

        for (idx, &(size, mmr)) in entries.iter().enumerate().skip(1) {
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
    let mut out = Vec::with_capacity(entries.iter().map(|(s, _)| *s).sum());
    out.extend(std::iter::repeat_n(0u8, entries[0].0));
    for (idx, &(size, _)) in entries.iter().enumerate().skip(1) {
        let team = u8::from(((mask >> (idx - 1)) & 1) != 0);
        out.extend(std::iter::repeat_n(team, size));
    }
    Some(out)
}

fn fallback_split_sides(entries: &[(usize, u32)], side_capacity: usize) -> Vec<u8> {
    let mut placed = 0;
    type Layout = (usize, Vec<u8>);
    let mut routes: [Option<Layout>; 6] = Default::default();
    if side_capacity > 5 {
        return Vec::new();
    }
    routes[0] = Some((0, Vec::new()));
    for &(size, _) in entries {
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
