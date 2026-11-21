use super::manager::Rooms;
use crate::modes::draft_5v5::{self, OwnershipPolicy, SeatEntitlements};
use chrono::{DateTime, Utc};
use cpu_time::ProcessTime;
use halcyon_protocol::skin_hash;
use halcyon_types::{HostError, HostResult, HostedMatch, MatchHost, Reservation};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::{IpAddr, SocketAddr, TcpListener},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const POLL: Duration = Duration::from_secs(2);
const WEEKLY_FREE_ROTATION_COUNT: usize = 6;
const CANONICAL_PLAYABLE_HEROES: &[&str] = &[
    "Adagio",
    "Alpha",
    "Amael",
    "Anka",
    "Ardan",
    "Baptiste",
    "Baron",
    "Blackfeather",
    "Caine",
    "Catherine",
    "Celeste",
    "Churnwalker",
    "Flicker",
    "Fortress",
    "Glaive",
    "Grace",
    "Grumpjaw",
    "Gwen",
    "Hero009",
    "Hero010",
    "Hero016",
    "Idris",
    "Inara",
    "Ishtar",
    "Joule",
    "Karas",
    "Kensei",
    "Kestrel",
    "Kinetic",
    "Koshka",
    "Lance",
    "Leo",
    "Lorelai",
    "Lyra",
    "Magnus",
    "Malene",
    "Miho",
    "Ozo",
    "Petal",
    "Phinn",
    "Reim",
    "Reza",
    "Ringo",
    "SAW",
    "Samuel",
    "Sanfeng",
    "Sayoc",
    "Shin",
    "Silvernail",
    "Skye",
    "Tony",
    "Varya",
    "Viola",
    "Vox",
    "Warhawk",
    "Yates",
    "Ylva",
];
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdmissionPolicy {
    pub tick_p99_ms: Option<u64>,
    /// 100 percent is one logical processor, regardless of host core count.
    pub process_cpu_percent: Option<f64>,
    pub rss_bytes: Option<u64>,
    /// Game-socket payload plus the GS length headers.
    pub egress_bytes_per_second: Option<u64>,
}
impl Default for AdmissionPolicy {
    fn default() -> Self {
        Self {
            tick_p99_ms: Some(40),
            process_cpu_percent: None,
            rss_bytes: None,
            egress_bytes_per_second: None,
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortRange {
    pub first: u16,
    pub last: u16,
}
pub(crate) struct Ports {
    range: Option<PortRange>,
    next: AtomicU32,
    retry: Mutex<Option<Instant>>,
}
impl Ports {
    pub fn new(range: Option<PortRange>) -> HostResult<Self> {
        if range.is_some_and(|r| r.first == 0 || r.last < r.first) {
            return Err(HostError::Invalid("invalid game port range"));
        }
        Ok(Self {
            range,
            next: AtomicU32::new(0),
            retry: Mutex::default(),
        })
    }
    pub fn slots(&self) -> usize {
        self.range
            .map(|r| usize::from(r.last - r.first) + 1)
            .unwrap_or(usize::MAX)
    }
    pub fn exhausted(&self) -> bool {
        self.retry
            .lock()
            .unwrap()
            .is_some_and(|t| t > Instant::now())
    }
    pub fn bind(&self, ip: IpAddr) -> io::Result<TcpListener> {
        self.bind_with(|port| TcpListener::bind(SocketAddr::new(ip, port)))
    }

    fn bind_with<T>(&self, mut bind: impl FnMut(u16) -> io::Result<T>) -> io::Result<T> {
        let Some(range) = self.range else {
            return bind(0);
        };
        let total = self.slots() as u32;
        let start = self.next.load(Ordering::Relaxed);
        for offset in 0..total {
            let index = (start + offset) % total;
            let port = range.first + index as u16;
            match bind(port) {
                Ok(listener) => {
                    self.next.store((index + 1) % total, Ordering::Relaxed);
                    *self.retry.lock().unwrap() = None;
                    return Ok(listener);
                }
                Err(err) if err.kind() == io::ErrorKind::AddrInUse => continue,
                Err(err) => return Err(err),
            }
        }
        *self.retry.lock().unwrap() = Some(Instant::now() + POLL);
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "configured game ports are occupied",
        ))
    }
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceMetrics {
    pub sampled_at: DateTime<Utc>,
    pub process_cpu_percent: Option<f64>,
    pub rss_bytes: Option<u64>,
    pub egress_bytes_per_second: Option<u64>,
    pub tick_p99_ms: Option<f64>,
    pub overloaded: bool,
    pub reason: Option<&'static str>,
}
#[derive(Clone, Default)]
struct HostOwnershipConfig {
    enforce_ownership: bool,
    free_hero_rotation: Option<Vec<String>>,
    player_entitlements: HashMap<Uuid, SeatEntitlements>,
}

impl HostOwnershipConfig {
    fn effective_rotation(&self, week_index: i64) -> Vec<String> {
        if let Some(configured) = &self.free_hero_rotation {
            return configured.clone();
        }
        deterministic_weekly_rotation(
            CANONICAL_PLAYABLE_HEROES,
            week_index,
            WEEKLY_FREE_ROTATION_COUNT,
        )
    }

    fn policy_for_players(&self, players: &[Uuid]) -> OwnershipPolicy {
        let free_hero_rotation = self
            .effective_rotation(current_utc_week_index())
            .into_iter()
            .map(|hero| draft_5v5::canonical_hero_id(&hero))
            .collect();
        let mut seat_entitlements = BTreeMap::new();
        for (seat, player_id) in players.iter().enumerate() {
            if let Some(ent) = self.player_entitlements.get(player_id) {
                seat_entitlements.insert(seat, ent.clone());
            }
        }
        OwnershipPolicy {
            enforce_ownership: self.enforce_ownership,
            free_hero_rotation,
            seat_entitlements,
        }
    }
}

fn current_utc_week_index() -> i64 {
    Utc::now().timestamp().div_euclid(7 * 86_400)
}

fn deterministic_weekly_rotation(pool: &[&str], week_index: i64, count: usize) -> Vec<String> {
    if pool.is_empty() || count == 0 {
        return Vec::new();
    }
    let len = pool.len();
    let take = count.min(len);
    let stride_start = (week_index.rem_euclid(len as i64) as usize * take) % len;
    (0..take)
        .map(|offset| pool[(stride_start + offset) % len].to_owned())
        .collect()
}

fn is_known_hero_token(raw: &str) -> bool {
    let canon = draft_5v5::canonical_hero_id(raw);
    CANONICAL_PLAYABLE_HEROES.contains(&canon.as_str())
}

fn parse_unlocks(unlocks: &[String]) -> SeatEntitlements {
    let mut parsed = SeatEntitlements::default();
    for raw in unlocks {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(skin) = trimmed.strip_prefix("skin:") {
            let trimmed_skin = skin.trim();
            if trimmed_skin.is_empty() {
                continue;
            }
            if let Ok(id) = trimmed_skin.parse::<u32>() {
                parsed.owned_skins.insert(id);
            } else if let Some(hex) = trimmed_skin.strip_prefix("0x")
                && let Ok(id) = u32::from_str_radix(hex, 16)
            {
                parsed.owned_skins.insert(id);
            } else {
                parsed.owned_skins.insert(skin_hash(trimmed_skin));
            }
            continue;
        }
        if trimmed.starts_with("hero:")
            || (trimmed.starts_with('*') && trimmed.ends_with('*'))
            || is_known_hero_token(trimmed)
        {
            let hero = draft_5v5::canonical_hero_id(trimmed);
            if !hero.is_empty() {
                parsed.owned_heroes.insert(hero);
            }
            continue;
        }
        if let Ok(id) = trimmed.parse::<u32>() {
            parsed.owned_skins.insert(id);
        } else {
            parsed.owned_skins.insert(skin_hash(trimmed));
        }
    }
    parsed
}

fn apply_ownership_to_room(room: &mut crate::Room, policy: &OwnershipPolicy) {
    if let Some(draft) = room.draft_5v5.as_mut() {
        draft.configure_ownership(policy.clone());
    }
    if !policy.enforce_ownership {
        return;
    }
    let data = room.data.clone();
    for (seat, pick) in room.picks.iter_mut().enumerate() {
        let is_bot = room.world.entities.get(seat).is_some_and(|e| e.bot);
        if is_bot {
            continue;
        }
        policy.sanitize_pick_skin(seat, false, pick, data.as_deref());
        if pick.selected && !pick.locked && !policy.is_hero_usable(seat, &pick.name, false) {
            pick.selected = false;
        }
    }
}

pub(crate) struct Gate {
    policy: AdmissionPolicy,
    last: Instant,
    cpu: Option<ProcessTime>,
    bytes: u64,
    hot: u8,
    cool: u8,
    metrics: ResourceMetrics,
    ownership: HostOwnershipConfig,
}
impl Gate {
    pub fn new(policy: AdmissionPolicy) -> HostResult<Self> {
        if policy.tick_p99_ms == Some(0)
            || policy.rss_bytes == Some(0)
            || policy.egress_bytes_per_second == Some(0)
            || policy
                .process_cpu_percent
                .is_some_and(|p| !p.is_finite() || p <= 0.)
        {
            return Err(HostError::Invalid("invalid resource admission budget"));
        }
        let rss = memory_stats::memory_stats().map(|m| m.physical_mem as u64);
        let mut this = Self {
            policy,
            last: Instant::now(),
            cpu: ProcessTime::try_now().ok(),
            bytes: 0,
            hot: 0,
            cool: 0,
            metrics: ResourceMetrics {
                sampled_at: Utc::now(),
                rss_bytes: rss,
                process_cpu_percent: None,
                egress_bytes_per_second: None,
                tick_p99_ms: None,
                overloaded: false,
                reason: None,
            },
            ownership: HostOwnershipConfig::default(),
        };
        this.evaluate();
        Ok(this)
    }
    fn evaluate(&mut self) {
        let m = &mut self.metrics;
        // The configured RSS cap is a hard boundary. Rate and latency budgets
        // require two consecutive hot samples. Reopen only after three cool ones.
        let hard = self
            .policy
            .rss_bytes
            .is_some_and(|limit| m.rss_bytes.is_none_or(|rss| rss >= limit));
        let tests = [
            (
                "rss",
                m.rss_bytes.map(|v| v as f64),
                self.policy.rss_bytes.map(|v| v as f64),
            ),
            (
                "cpu",
                m.process_cpu_percent,
                self.policy.process_cpu_percent,
            ),
            (
                "egress",
                m.egress_bytes_per_second.map(|v| v as f64),
                self.policy.egress_bytes_per_second.map(|v| v as f64),
            ),
            (
                "tick",
                m.tick_p99_ms,
                self.policy.tick_p99_ms.map(|v| v as f64),
            ),
        ];
        let culprit = tests
            .iter()
            .find(|(_, v, max)| v.zip(*max).is_some_and(|(v, max)| v > max))
            .map(|t| t.0);
        if hard || culprit.is_some() {
            self.hot = self.hot.saturating_add(1);
            self.cool = 0;
            if hard || self.hot >= 2 {
                m.overloaded = true;
                m.reason = if hard { Some("rss") } else { culprit };
            }
        } else {
            self.hot = 0;
            let cool = tests
                .iter()
                .all(|(_, v, max)| v.zip(*max).is_none_or(|(v, max)| v <= max * 0.85));
            if cool {
                self.cool = self.cool.saturating_add(1)
            } else {
                self.cool = 0
            }
            if self.cool >= 3 {
                m.overloaded = false;
                m.reason = None;
            }
        }
    }
    fn observe(&mut self, bytes: u64, p99: Option<u64>) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        if elapsed < 1. {
            return;
        }
        let cpu = ProcessTime::try_now().ok();
        let pct = cpu
            .zip(self.cpu)
            .map(|(n, o)| 100. * n.duration_since(o).as_secs_f64() / elapsed);
        let m = &mut self.metrics;
        m.sampled_at = Utc::now();
        m.process_cpu_percent = pct;
        m.rss_bytes = memory_stats::memory_stats().map(|m| m.physical_mem as u64);
        m.egress_bytes_per_second =
            Some((bytes.saturating_sub(self.bytes) as f64 / elapsed).round() as u64);
        m.tick_p99_ms = p99.map(|us| us as f64 / 1000.);
        self.last = now;
        self.cpu = cpu;
        self.bytes = bytes;
        self.evaluate();
    }
}
impl Rooms {
    pub(crate) fn monitor_resources(&self) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.0.monitor_started.swap(true, Ordering::Relaxed) {
            return;
        }
        let weak = Arc::downgrade(&self.0);
        rt.spawn(async move {
            loop {
                tokio::time::sleep(POLL).await;
                let Some(m) = weak.upgrade() else { break };
                let _ = tokio::task::spawn_blocking(move || {
                    let rooms = m.rooms.lock().unwrap().handles();
                    let peak = rooms
                        .into_iter()
                        .filter_map(|r| {
                            let r = r.lock().unwrap();
                            if r.phase != crate::RoomPhase::Running || r.latency.recent.len() < 20 {
                                return None;
                            }
                            let mut tail: Vec<_> = r.latency.recent.iter().copied().collect();
                            drop(r);
                            let nth = (tail.len() * 99).div_ceil(100) - 1;
                            let (_, p, _) = tail.select_nth_unstable(nth);
                            Some(*p)
                        })
                        .max();
                    m.gate
                        .lock()
                        .unwrap()
                        .observe(m.bytes.load(Ordering::Relaxed), peak);
                })
                .await;
            }
        });
    }
    pub fn resource_metrics(&self) -> ResourceMetrics {
        self.0.gate.lock().unwrap().metrics.clone()
    }
    pub fn available_rooms(&self) -> usize {
        self.free_with_count(self.active_rooms())
    }
    pub(crate) fn free_with_count(&self, occupied: usize) -> usize {
        if self.0.ports.exhausted() || self.0.gate.lock().unwrap().metrics.overloaded {
            return 0;
        }
        self.capacity().saturating_sub(occupied)
    }

    fn ownership_snapshot(&self) -> HostOwnershipConfig {
        self.0.gate.lock().unwrap().ownership.clone()
    }

    fn apply_ownership_to_all_rooms(&self, config: &HostOwnershipConfig) {
        let handles = self.0.rooms.lock().unwrap().handles();
        for shared in handles {
            let mut room = shared.lock().unwrap();
            let policy = config.policy_for_players(&room.players);
            apply_ownership_to_room(&mut room, &policy);
        }
    }

    /// Enable or disable authoritative hero and skin ownership enforcement (`false` by default).
    pub fn set_enforce_ownership(&self, enabled: bool) {
        let config = {
            let mut gate = self.0.gate.lock().unwrap();
            gate.ownership.enforce_ownership = enabled;
            gate.ownership.clone()
        };
        self.apply_ownership_to_all_rooms(&config);
    }

    /// Returns whether hero and skin ownership enforcement is enabled.
    pub fn enforce_ownership(&self) -> bool {
        self.0.gate.lock().unwrap().ownership.enforce_ownership
    }

    /// Override the active free-hero rotation with an explicit list of hero IDs.
    pub fn set_free_hero_rotation(&self, heroes: Vec<String>) {
        let normalized = heroes
            .into_iter()
            .map(|h| draft_5v5::canonical_hero_id(&h))
            .filter(|h| !h.is_empty())
            .collect();
        let config = {
            let mut gate = self.0.gate.lock().unwrap();
            gate.ownership.free_hero_rotation = Some(normalized);
            gate.ownership.clone()
        };
        self.apply_ownership_to_all_rooms(&config);
    }

    /// Clear any explicit rotation override and resume deterministic weekly rotation.
    pub fn clear_free_hero_rotation(&self) {
        let config = {
            let mut gate = self.0.gate.lock().unwrap();
            gate.ownership.free_hero_rotation = None;
            gate.ownership.clone()
        };
        self.apply_ownership_to_all_rooms(&config);
    }

    /// Returns the active weekly free-hero rotation (explicit override or current UTC week).
    pub fn free_hero_rotation(&self) -> Vec<String> {
        self.free_hero_rotation_for_week(current_utc_week_index())
    }

    /// Returns the active free-hero rotation for `week_index` when not explicitly overridden.
    pub fn free_hero_rotation_for_week(&self, week_index: i64) -> Vec<String> {
        self.0
            .gate
            .lock()
            .unwrap()
            .ownership
            .effective_rotation(week_index)
    }

    /// Cache a player's persisted hero and skin unlock tokens and sync active rooms containing them.
    pub fn set_player_entitlements(&self, player: Uuid, unlocks: &[String]) {
        let ent = parse_unlocks(unlocks);
        let config = {
            let mut gate = self.0.gate.lock().unwrap();
            gate.ownership.player_entitlements.insert(player, ent);
            gate.ownership.clone()
        };
        self.apply_ownership_to_all_rooms(&config);
    }

    /// Remove cached ownership entitlements for `player` and sync active rooms.
    pub fn clear_player_entitlements(&self, player: Uuid) {
        let config = {
            let mut gate = self.0.gate.lock().unwrap();
            gate.ownership.player_entitlements.remove(&player);
            gate.ownership.clone()
        };
        self.apply_ownership_to_all_rooms(&config);
    }

    /// Cache `player_unlocks` and immediately configure ownership policy on `room_id`.
    pub fn configure_room_ownership(
        &self,
        room_id: Uuid,
        player_unlocks: &BTreeMap<Uuid, Vec<String>>,
    ) -> bool {
        let config = {
            let mut gate = self.0.gate.lock().unwrap();
            for (&player, unlocks) in player_unlocks {
                gate.ownership
                    .player_entitlements
                    .insert(player, parse_unlocks(unlocks));
            }
            gate.ownership.clone()
        };
        let Some(shared) = self.room(room_id) else {
            return false;
        };
        let mut room = shared.lock().unwrap();
        let policy = config.policy_for_players(&room.players);
        apply_ownership_to_room(&mut room, &policy);
        true
    }

    /// Apply the host's current ownership configuration and cached entitlements to `room_id`.
    pub fn sync_room_ownership(&self, room_id: Uuid) -> bool {
        let config = self.ownership_snapshot();
        let Some(shared) = self.room(room_id) else {
            return false;
        };
        let mut room = shared.lock().unwrap();
        let policy = config.policy_for_players(&room.players);
        apply_ownership_to_room(&mut room, &policy);
        true
    }

    /// Reserve and activate a room while atomically applying player ownership entitlements.
    pub fn reserve_with_ownership(
        &self,
        req: Reservation,
        player_unlocks: &BTreeMap<Uuid, Vec<String>>,
    ) -> HostResult<HostedMatch> {
        let match_id = req.match_id;
        let hosted = MatchHost::reserve(self, req)?;
        self.configure_room_ownership(match_id, player_unlocks);
        Ok(hosted)
    }

    /// Prepare a room while applying player ownership entitlements prior to activation.
    pub fn prepare_with_ownership(
        &self,
        req: Reservation,
        player_unlocks: &BTreeMap<Uuid, Vec<String>>,
    ) -> HostResult<HostedMatch> {
        let match_id = req.match_id;
        let hosted = self.prepare(req)?;
        self.configure_room_ownership(match_id, player_unlocks);
        Ok(hosted)
    }

    /// Validate whether `seat` in `room_id` is entitled to pick `hero_name` with `skin_id`.
    pub fn validate_seat_pick(
        &self,
        room_id: Uuid,
        seat: usize,
        hero_name: &str,
        skin_id: u32,
    ) -> HostResult<()> {
        let config = self.ownership_snapshot();
        let shared = self.room(room_id).ok_or(HostError::HostUnavailable)?;
        let room = shared.lock().unwrap();
        if seat >= room.picks.len() {
            return Err(HostError::Invalid("seat out of range"));
        }
        let policy = room.draft_5v5.as_ref().map_or_else(
            || config.policy_for_players(&room.players),
            |d| d.ownership.clone(),
        );
        let is_bot = room.world.entities.get(seat).is_some_and(|e| e.bot);
        if !policy.is_hero_usable(seat, hero_name, is_bot) {
            return Err(HostError::Invalid("unowned hero"));
        }
        if !policy.is_skin_usable(seat, hero_name, skin_id, is_bot, room.data.as_deref()) {
            return Err(HostError::Invalid("unowned skin"));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_types::{MatchHost, Reservation};
    use uuid::Uuid;
    #[test]
    fn overload_and_recovery_require_sustained_samples() {
        let mut g = Gate::new(AdmissionPolicy {
            egress_bytes_per_second: Some(100),
            ..AdmissionPolicy::default()
        })
        .unwrap();
        g.metrics.egress_bytes_per_second = Some(110);
        g.evaluate();
        assert!(!g.metrics.overloaded);
        g.evaluate();
        assert_eq!(g.metrics.reason, Some("egress"));
        g.metrics.egress_bytes_per_second = Some(90);
        for _ in 0..4 {
            g.evaluate()
        }
        assert!(g.metrics.overloaded);
        g.metrics.egress_bytes_per_second = Some(70);
        for _ in 0..3 {
            g.evaluate()
        }
        assert!(!g.metrics.overloaded);
        g.metrics.tick_p99_ms = Some(44.);
        g.evaluate();
        g.evaluate();
        assert_eq!(g.metrics.reason, Some("tick"));
    }
    #[tokio::test]
    async fn pressure_blocks_new_matches_and_preserves_reservations() {
        let rooms = Rooms::new(IpAddr::from([127, 0, 0, 1]), "127.0.0.1".into(), 2, None);
        let req = Reservation {
            talent_levels: Vec::new(),
            match_id: Uuid::new_v4(),
            players: vec![Uuid::new_v4()],
            teams: vec![],
            mode: "practice".into(),
            difficulty: None,
        };
        let first = rooms.prepare(req.clone()).unwrap();
        {
            let mut gate = rooms.0.gate.lock().unwrap();
            gate.metrics.tick_p99_ms = Some(50.);
            gate.evaluate();
            gate.evaluate();
        }
        assert_eq!(rooms.available_rooms(), 0);
        assert_eq!(rooms.prepare(req.clone()).unwrap().address, first.address);
        rooms.activate(req.match_id).unwrap();
        assert!(matches!(
            rooms.reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: Uuid::new_v4(),
                ..req
            }),
            Err(HostError::HostUnavailable)
        ));
        assert_eq!(rooms.active_rooms(), 1);
    }
    #[test]
    fn range_scans_occupied_ports_and_wraps() {
        let ports = Ports::new(Some(PortRange {
            first: 54000,
            last: 54001,
        }))
        .unwrap();
        let try_bind = |occupied: &[u16], port| {
            if occupied.contains(&port) {
                Err(io::Error::from(io::ErrorKind::AddrInUse))
            } else {
                Ok(port)
            }
        };
        assert_eq!(
            ports
                .bind_with(|port| try_bind(&[54000, 54001], port))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AddrInUse
        );
        assert!(ports.exhausted());
        assert_eq!(
            ports.bind_with(|port| try_bind(&[54000], port)).unwrap(),
            54001
        );
        assert!(!ports.exhausted());
        assert_eq!(ports.bind_with(Ok).unwrap(), 54000);
        assert_eq!(Ports::new(None).unwrap().bind_with(Ok).unwrap(), 0);
    }

    #[test]
    fn deterministic_weekly_rotation_rotates_cleanly_across_weeks() {
        let rooms = Rooms::new(IpAddr::from([127, 0, 0, 1]), "127.0.0.1".into(), 1, None);
        assert!(!rooms.enforce_ownership());

        let week0 = rooms.free_hero_rotation_for_week(0);
        let week1 = rooms.free_hero_rotation_for_week(1);
        assert_eq!(week0.len(), WEEKLY_FREE_ROTATION_COUNT);
        assert_eq!(week1.len(), WEEKLY_FREE_ROTATION_COUNT);
        assert_ne!(week0, week1);
        assert_eq!(week0, rooms.free_hero_rotation_for_week(0));

        rooms.set_free_hero_rotation(vec!["Ringo".into(), "Skaarf".into()]);
        assert_eq!(
            rooms.free_hero_rotation(),
            vec!["Ringo".to_owned(), "Hero010".to_owned()]
        );
        rooms.clear_free_hero_rotation();
        assert_eq!(rooms.free_hero_rotation_for_week(1), week1);
    }

    #[tokio::test]
    async fn ownership_disabled_room_retains_open_picks_and_skins() {
        let rooms = Rooms::new(IpAddr::from([127, 0, 0, 1]), "127.0.0.1".into(), 2, None);
        assert!(!rooms.enforce_ownership());

        let match_id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        rooms
            .prepare_with_ownership(
                Reservation {
                    talent_levels: Vec::new(),
                    match_id,
                    players,
                    teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
                    mode: "5v5_pvp_casual".into(),
                    difficulty: None,
                },
                &BTreeMap::new(),
            )
            .unwrap();

        let shogun = skin_hash("Ringo_Skin_Shogun_T1");
        rooms
            .validate_seat_pick(match_id, 0, "Ringo", shogun)
            .unwrap();

        let shared = rooms.room(match_id).unwrap();
        let mut r = shared.lock().unwrap();
        let ringo_tpl = u32::from(halcyon_data::EntityTemplate::Ringo.as_raw());
        r.receive(
            0,
            0,
            halcyon_protocol::DraftAction::SelectHero {
                hero_id: ringo_tpl,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
        r.receive(
            0,
            0,
            halcyon_protocol::DraftAction::SelectSkin {
                skin_id: shogun,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
        r.receive(
            0,
            0,
            halcyon_protocol::DraftAction::LockHero { confirm: 1 }.encode(),
        )
        .unwrap();
        assert!(r.seats[0].locked);
    }

    #[tokio::test]
    async fn ownership_enabled_room_enforces_owned_rotation_and_reverts_unowned_skin() {
        let delivery = std::env::var_os("HALCYON_DELIVERY");
        let extra = std::env::var_os("HALCYON_DATA_EXTRA");
        let data = delivery.and_then(|d| {
            halcyon_data::GameData::load_with_extra(
                std::path::Path::new(&d),
                extra.as_deref().map(std::path::Path::new),
            )
            .ok()
            .map(Arc::new)
        });
        let rooms = Rooms::new(
            IpAddr::from([127, 0, 0, 1]),
            "127.0.0.1".into(),
            2,
            data.clone(),
        );
        rooms.set_enforce_ownership(true);
        rooms.set_free_hero_rotation(vec!["Koshka".into()]);

        let p0 = Uuid::new_v4();
        let p1 = Uuid::new_v4();
        let mut players = vec![p0, p1];
        players.extend((2..10).map(|_| Uuid::new_v4()));
        let mut unlocks = BTreeMap::new();
        unlocks.insert(
            p0,
            vec!["*Ringo*".to_owned(), "Ringo_Skin_Shogun_T1".to_owned()],
        );
        unlocks.insert(p1, vec!["*Catherine*".to_owned()]);

        let match_id = Uuid::new_v4();
        rooms
            .prepare_with_ownership(
                Reservation {
                    talent_levels: Vec::new(),
                    match_id,
                    players,
                    teams: vec![0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
                    mode: "5v5_pvp_casual".into(),
                    difficulty: None,
                },
                &unlocks,
            )
            .unwrap();

        let owned_skin = skin_hash("Ringo_Skin_Shogun_T1");
        let unowned_skin = skin_hash("Ringo_Skin_Bakuto_T1");
        rooms
            .validate_seat_pick(match_id, 0, "Ringo", owned_skin)
            .unwrap();
        assert!(
            rooms
                .validate_seat_pick(match_id, 0, "Ringo", unowned_skin)
                .is_err()
        );
        // Player 1 owns Catherine & rotation Koshka, NOT Ringo.
        assert!(rooms.validate_seat_pick(match_id, 1, "Ringo", 0).is_err());
        rooms
            .validate_seat_pick(match_id, 1, "Catherine", 0)
            .unwrap();
        rooms.validate_seat_pick(match_id, 1, "Koshka", 0).unwrap();

        // Exercise live room DraftAction dispatch for SelectSkin revert and unowned LockHero rejection.
        let shared = rooms.room(match_id).unwrap();
        let mut r = shared.lock().unwrap();
        let (tx0, _rx0) = tokio::sync::mpsc::channel(16);
        let (tx1, _rx1) = tokio::sync::mpsc::channel(16);
        r.attach(p0, tx0, tokio::sync::watch::channel(false).0)
            .unwrap();
        r.attach(p1, tx1, tokio::sync::watch::channel(false).0)
            .unwrap();
        let ringo_tpl = u32::from(halcyon_data::EntityTemplate::Ringo.as_raw());
        r.receive(
            0,
            0,
            halcyon_protocol::DraftAction::SelectHero {
                hero_id: ringo_tpl,
                flags: 0,
            }
            .encode(),
        )
        .unwrap();
        let reply = r
            .receive(
                0,
                0,
                halcyon_protocol::DraftAction::SelectSkin {
                    skin_id: unowned_skin,
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
        assert!(reply.is_empty());
        assert_eq!(
            r.picks[0].skin,
            draft_5v5::default_skin_for(r.data.as_deref(), "Ringo")
        );

        let ok_reply = r
            .receive(
                0,
                0,
                halcyon_protocol::DraftAction::SelectSkin {
                    skin_id: owned_skin,
                    flags: 0,
                }
                .encode(),
            )
            .unwrap();
        assert!(!ok_reply.is_empty());
        assert_eq!(r.picks[0].skin, owned_skin);

        // Seat 1 cannot lock default unowned Ringo.
        let p1_lock = r
            .receive(
                1,
                0,
                halcyon_protocol::DraftAction::LockHero { confirm: 1 }.encode(),
            )
            .unwrap();
        assert!(p1_lock.is_empty());
        assert!(!r.seats[1].locked);

        // If entitlements are later updated dynamically, unowned equipped skin reverts cleanly.
        drop(r);
        rooms.set_player_entitlements(p0, &["*Ringo*".to_owned()]);
        let r = shared.lock().unwrap();
        assert_eq!(
            r.picks[0].skin,
            draft_5v5::default_skin_for(r.data.as_deref(), "Ringo")
        );
    }
}
