use crate::{
    Error, LobbyState, Platform, now,
    rpc::wire::{self, Seconds, StateSnapshot},
};
use halcyon_platform::{LobbyPhase, NativeOffer, PlatformError, PlayerProfile};
use halcyon_types::ce::KnownQueue;
use serde_json::Value;
use uuid::Uuid;

impl Platform {
    async fn native_offer(
        &self,
        key: &str,
        p: &PlayerProfile,
    ) -> Result<Option<NativeOffer>, PlatformError> {
        let Some(id) = p
            .lobby
            .as_ref()
            .filter(|l| l.phase_kind() != Some(LobbyPhase::Spectating))
            .and_then(|l| l.match_id)
        else {
            return Ok(None);
        };
        let mut offer = self.app.native_offer(key).await?;
        if offer.is_none()
            && let Some(peers) = &self.peers
        {
            offer = peers.native_offer(key).await?;
        }
        Ok(offer.filter(|o| o.id == id && o.seats.iter().any(|s| s.player == p.player_id)))
    }

    pub(crate) async fn projected_state(
        &self,
        key: &str,
        p: &PlayerProfile,
    ) -> Result<StateSnapshot, PlatformError> {
        let mut rv = StateSnapshot::from_profile(p);
        if rv.state == LobbyState::PendingAuto {
            rv.num_players = self.app.native_queue_party_size(key).await? as usize;
        }
        if rv.state == LobbyState::PostMatch
            && let Some(settled) = p.lobby.as_ref().and_then(|l| l.settled_at_ms)
            && let Some(stamp) = chrono::DateTime::from_timestamp_millis(settled)
        {
            let expiry_ms = settled + wire::POST_MATCH_TTL_MS;
            let remaining_ms = (expiry_ms - chrono::Utc::now().timestamp_millis()).max(0);
            rv.ttl = Seconds::Whole(((remaining_ms + 999) / 1000).min(100));
            rv.expiry = Seconds::Fraction(expiry_ms as f64 / 1000.0);
            rv.timestamp = Some(stamp.format("%m/%d/%y %H:%M:%S").to_string());
            rv.site = Some("");
            rv.notify = true;
        }
        if let Some(o) = self.native_offer(key, p).await? {
            let l = p.lobby.as_ref().expect("bound offer");
            apply_offer_projection(&mut rv, l, &o, p.player_id, now() as i64);
        }
        Ok(rv)
    }

    pub(crate) async fn pending_match(&self, key: &str, p: &PlayerProfile) -> Result<Value, Error> {
        let phase = p.lobby.as_ref().and_then(|l| l.phase_kind());
        let now = now() as i64;
        // Assignment may commit before either client polls the last
        // acceptance. Keep that receipt visible for the offer's original
        // lifetime, scoped to its authenticated participants.
        let response = if matches!(
            phase,
            Some(LobbyPhase::Offered | LobbyPhase::Reserving | LobbyPhase::Playing)
        ) && let Some(o) = self.native_offer(key, p).await?
            && (phase != Some(LobbyPhase::Playing)
                || (o.expires.is_some_and(|deadline| deadline > now)
                    && o.seats.len() > 1
                    && o.seats.iter().all(|seat| seat.accepted)))
        {
            let responses = o
                .seats
                .iter()
                .map(|seat| OfferSeat {
                    player_uuid: seat.player,
                    response: u8::from(seat.accepted),
                    accept_delay: 0.0,
                })
                .collect();
            let remaining = o.expires.map(|exp| (exp - now).max(0));
            PendingMatch {
                match_id: o.id.to_string(),
                is_valid: remaining != Some(0) && o.seats.iter().any(|s| s.accepted),
                ttl: remaining.unwrap_or(1),
                responses,
            }
        } else {
            PendingMatch {
                match_id: String::new(),
                is_valid: false,
                ttl: 0,
                responses: Vec::new(),
            }
        };
        Ok(serde_json::to_value(response)?)
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingMatch {
    is_valid: bool,
    match_id: String,
    responses: Vec<OfferSeat>,
    ttl: i64,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferSeat {
    #[serde(rename = "playerUUID")]
    player_uuid: Uuid,
    response: u8,
    accept_delay: f64,
}

// Original CE exchange 21..34. The dialog's deadline belongs to
// queryPendingMatch, while the lobby keeps a separate allocation window.
const ALLOCATION_SECONDS: i64 = 60;

fn apply_offer_projection(
    rv: &mut StateSnapshot,
    lobby: &halcyon_platform::Lobby,
    offer: &NativeOffer,
    player_id: Uuid,
    now_secs: i64,
) {
    let known = KnownQueue::parse(&lobby.mode);
    rv.num_players = offer
        .seats
        .len()
        .max(known.map_or(0, |q| usize::from(q.is_single_human())));
    rv.num_queued_entries = Some(offer.entries as usize);
    rv.prev_state = Some(LobbyState::PendingAuto);
    if offer.local_offered_at.is_some() && known.is_some_and(|q| !q.is_single_human()) {
        rv.local_offer = Some(offer.id);
    }
    if lobby.phase_kind() == Some(LobbyPhase::Finished) {
        rv.notify = true;
    }
    if lobby.phase_kind() == Some(LobbyPhase::Offered) {
        // CE enters the accept dialog from matched_partners. Sending
        // match_pending first leaves both clients waiting for allocation
        // without ever calling queryPendingMatch or acceptMatch.
        if known.is_some_and(|queue| !queue.is_single_human())
            && offer
                .seats
                .iter()
                .any(|s| s.player == player_id && !s.accepted)
        {
            rv.state = LobbyState::MatchedPartners;
        }
        if let Some(exp) = offer.expires {
            if let Some(created) = offer.local_offered_at
                && known.is_some_and(|q| !q.is_single_human())
            {
                let state_end = if rv.state == LobbyState::MatchedPartners {
                    exp.saturating_add(ALLOCATION_SECONDS)
                } else {
                    now_secs.saturating_add(ALLOCATION_SECONDS)
                };
                rv.ttl = Seconds::Whole(state_end.saturating_sub(now_secs).max(0));
                rv.expiry = Seconds::Fraction(state_end as f64);
                rv.timestamp = chrono::DateTime::from_timestamp(created, 0)
                    .map(|t| t.format("%m/%d/%y %H:%M:%S").to_string());
            } else {
                rv.ttl = Seconds::Whole((exp - now_secs).max(0));
                rv.expiry = Seconds::Whole(exp);
            }
        }
    }
    rv.timestamp.get_or_insert_with(wire::timestamp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_platform::{Lobby, NativeSeat};

    fn sample_profile(player_id: Uuid, mode: &str, match_id: Uuid) -> PlayerProfile {
        PlayerProfile {
            player_id,
            name: "Player".into(),
            lobby: Some(Lobby {
                mode: mode.into(),
                phase: LobbyPhase::Offered.as_str().into(),
                queued_at_ms: Some(1_000),
                settled_at_ms: None,
                match_id: Some(match_id),
                address: None,
                result: None,
                spectator_id: None,
            }),
        }
    }

    #[test]
    fn projected_offers_report_expected_seats_and_states_across_modes() {
        for (mode, expected_seats, expected_state) in [
            ("casual_aral", 6, LobbyState::MatchedPartners),
            ("tutorial", 1, LobbyState::MatchPending),
            ("blitz_bots_solo", 1, LobbyState::MatchPending),
            ("ranked", 6, LobbyState::MatchedPartners),
            ("blitz_pvp_ranked", 6, LobbyState::MatchedPartners),
            ("blitz_pvp_pure", 6, LobbyState::MatchedPartners),
            ("onslaught", 6, LobbyState::MatchedPartners),
            ("rumble", 10, LobbyState::MatchedPartners),
            ("one_for_all", 10, LobbyState::MatchedPartners),
            ("aram", 10, LobbyState::MatchedPartners),
            ("bravery", 10, LobbyState::MatchedPartners),
        ] {
            let match_id = Uuid::new_v4();
            let players: Vec<Uuid> = (0..expected_seats).map(|_| Uuid::new_v4()).collect();
            let profile = sample_profile(players[0], mode, match_id);
            let offer = NativeOffer {
                id: match_id,
                seats: players
                    .iter()
                    .map(|&player| NativeSeat {
                        player,
                        accepted: false,
                    })
                    .collect(),
                entries: expected_seats as u32,
                expires: Some(250),
                local_offered_at: None,
            };
            let mut snapshot = StateSnapshot::from_profile(&profile);
            let lobby = profile.lobby.as_ref().unwrap();
            apply_offer_projection(&mut snapshot, lobby, &offer, players[0], 200);
            assert_eq!(snapshot.num_players, expected_seats, "mode={mode}");
            assert_eq!(snapshot.state, expected_state, "mode={mode}");
            assert_eq!(snapshot.prev_state, Some(LobbyState::PendingAuto));
            assert_eq!(snapshot.num_queued_entries, Some(expected_seats));
            let mut accepted = offer;
            accepted.seats[0].accepted = true;
            let mut next = StateSnapshot::from_profile(&profile);
            apply_offer_projection(&mut next, lobby, &accepted, players[0], 201);
            assert_eq!(next.state, LobbyState::MatchPending, "mode={mode}");
            if let Some(other) = players.get(1) {
                let mut waiting = StateSnapshot::from_profile(&profile);
                apply_offer_projection(&mut waiting, lobby, &accepted, *other, 201);
                assert_eq!(waiting.state, LobbyState::MatchedPartners, "mode={mode}");
            }
        }
    }
}
