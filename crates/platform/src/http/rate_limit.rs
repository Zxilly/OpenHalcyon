//! Reusable pure-Rust token-bucket rate-limiting middleware for HTTP, CE RPC,
//! and WebSocket / chat handshakes with bounded memory eviction.

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{AUTHORIZATION, CACHE_CONTROL, RETRY_AFTER, UPGRADE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;

const DEFAULT_REQUESTS_PER_SECOND: f64 = 250.0;
const DEFAULT_BURST: u32 = 1_000;
const DEFAULT_WS_HANDSHAKES_PER_SECOND: f64 = 16.0;
const DEFAULT_WS_BURST: u32 = 64;
const DEFAULT_MAX_BUCKETS: usize = 16_384;
const DEFAULT_BUCKET_TTL_SECS: u64 = 300;
const MAX_RPC_PROBE_BYTES: usize = 256 * 1024;
const MAX_SWEEP_INTERVAL_SECS: u64 = 30;

const fn default_enabled() -> bool {
    true
}

const fn default_requests_per_second() -> f64 {
    DEFAULT_REQUESTS_PER_SECOND
}

const fn default_burst() -> u32 {
    DEFAULT_BURST
}

const fn default_ws_handshakes_per_second() -> f64 {
    DEFAULT_WS_HANDSHAKES_PER_SECOND
}

const fn default_ws_burst() -> u32 {
    DEFAULT_WS_BURST
}

const fn default_max_buckets() -> usize {
    DEFAULT_MAX_BUCKETS
}

const fn default_bucket_ttl_secs() -> u64 {
    DEFAULT_BUCKET_TTL_SECS
}

fn deserialize_rate_f64<'de, D>(deserializer: D) -> std::result::Result<f64, D::Error>
where
    D: Deserializer<'de>,
{
    struct RateVisitor;

    impl serde::de::Visitor<'_> for RateVisitor {
        type Value = f64;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a positive finite number")
        }

        fn visit_i64<E: serde::de::Error>(self, v: i64) -> std::result::Result<f64, E> {
            Ok(v as f64)
        }

        fn visit_u64<E: serde::de::Error>(self, v: u64) -> std::result::Result<f64, E> {
            Ok(v as f64)
        }

        fn visit_f64<E: serde::de::Error>(self, v: f64) -> std::result::Result<f64, E> {
            Ok(v)
        }
    }

    deserializer.deserialize_any(RateVisitor)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RateLimitConfig {
    pub enabled: bool,
    #[serde(deserialize_with = "deserialize_rate_f64")]
    pub requests_per_second: f64,
    pub burst: u32,
    #[serde(deserialize_with = "deserialize_rate_f64")]
    pub ws_handshakes_per_second: f64,
    pub ws_burst: u32,
    pub max_buckets: usize,
    pub bucket_ttl_secs: u64,
    pub trust_proxy_headers: bool,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            requests_per_second: default_requests_per_second(),
            burst: default_burst(),
            ws_handshakes_per_second: default_ws_handshakes_per_second(),
            ws_burst: default_ws_burst(),
            max_buckets: default_max_buckets(),
            bucket_ttl_secs: default_bucket_ttl_secs(),
            trust_proxy_headers: false,
        }
    }
}

impl RateLimitConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.enabled {
            return Ok(());
        }
        if !self.requests_per_second.is_finite() || self.requests_per_second <= 0.0 {
            return Err("requests_per_second must be finite and greater than zero");
        }
        if self.burst == 0 {
            return Err("burst must be at least 1");
        }
        if !self.ws_handshakes_per_second.is_finite() || self.ws_handshakes_per_second <= 0.0 {
            return Err("ws_handshakes_per_second must be finite and greater than zero");
        }
        if self.ws_burst == 0 {
            return Err("ws_burst must be at least 1");
        }
        if self.max_buckets == 0 {
            return Err("max_buckets must be at least 1");
        }
        if self.bucket_ttl_secs == 0 {
            return Err("bucket_ttl_secs must be at least 1");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitErrorBody {
    pub error: Cow<'static, str>,
    pub retry_after_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ClientKey {
    Ip(IpAddr),
    Session([u8; 32]),
    Grant(Uuid),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrafficClass {
    Http,
    WebSocketHandshake,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BucketKey {
    class: TrafficClass,
    client: ClientKey,
}

struct BucketEntry {
    tokens: f64,
    last_refill: Instant,
    last_seen: Instant,
    seq: u64,
}

struct BucketStore {
    seq: u64,
    map: HashMap<BucketKey, BucketEntry>,
    lru: BTreeMap<(Instant, u64), BucketKey>,
    last_sweep: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitDecision {
    Allowed { remaining: u32 },
    Rejected { retry_after_secs: u64 },
}

#[derive(Clone)]
pub struct ManualClock(Arc<Mutex<Instant>>);

impl ManualClock {
    pub fn new(start: Instant) -> Self {
        Self(Arc::new(Mutex::new(start)))
    }

    pub fn now(&self) -> Instant {
        *self.0.lock().expect("manual clock lock")
    }

    pub fn advance(&self, delta: Duration) {
        let mut guard = self.0.lock().expect("manual clock lock");
        *guard += delta;
    }
}

#[derive(Clone)]
enum Clock {
    System,
    Manual(ManualClock),
}

impl Clock {
    fn now(&self) -> Instant {
        match self {
            Self::System => Instant::now(),
            Self::Manual(clock) => clock.now(),
        }
    }
}

#[derive(Clone)]
pub struct RateLimiter {
    config: RateLimitConfig,
    clock: Clock,
    inner: Arc<Mutex<BucketStore>>,
}

impl RateLimiter {
    pub fn try_new(config: RateLimitConfig) -> Result<Self, &'static str> {
        config.validate()?;
        Ok(Self::new_unchecked(config, Clock::System))
    }

    pub fn new(config: RateLimitConfig) -> Self {
        Self::new_unchecked(config, Clock::System)
    }

    pub fn with_manual_clock(config: RateLimitConfig) -> (Self, ManualClock) {
        let clock = ManualClock::new(Instant::now());
        let limiter = Self::new_unchecked(config, Clock::Manual(clock.clone()));
        (limiter, clock)
    }

    fn new_unchecked(config: RateLimitConfig, clock: Clock) -> Self {
        Self {
            config,
            clock,
            inner: Arc::new(Mutex::new(BucketStore {
                seq: 0,
                map: HashMap::new(),
                lru: BTreeMap::new(),
                last_sweep: None,
            })),
        }
    }

    pub fn config(&self) -> &RateLimitConfig {
        &self.config
    }

    pub fn bucket_count(&self) -> usize {
        self.inner.lock().expect("rate limiter lock").map.len()
    }

    pub fn check(&self, client: ClientKey, class: TrafficClass) -> RateLimitDecision {
        let now = self.clock.now();
        self.check_at(client, class, now)
    }

    pub fn check_at(
        &self,
        client: ClientKey,
        class: TrafficClass,
        now: Instant,
    ) -> RateLimitDecision {
        if !self.config.enabled {
            return RateLimitDecision::Allowed {
                remaining: self.config.burst,
            };
        }

        let (capacity, rate) = match class {
            TrafficClass::Http => (
                f64::from(self.config.burst.max(1)),
                sanitize_rate(self.config.requests_per_second),
            ),
            TrafficClass::WebSocketHandshake => (
                f64::from(self.config.ws_burst.max(1)),
                sanitize_rate(self.config.ws_handshakes_per_second),
            ),
        };
        let max_buckets = self.config.max_buckets.max(1);
        let ttl = Duration::from_secs(self.config.bucket_ttl_secs.max(1));
        let sweep_interval = ttl.min(Duration::from_secs(MAX_SWEEP_INTERVAL_SECS));

        let mut store = self.inner.lock().expect("rate limiter lock");
        let last_sweep = *store.last_sweep.get_or_insert(now);
        if now.saturating_duration_since(last_sweep) >= sweep_interval {
            evict_expired(&mut store, now, ttl);
        }

        let key = BucketKey { class, client };
        if !store.map.contains_key(&key) {
            if store.map.len() >= max_buckets {
                evict_expired(&mut store, now, ttl);
            }
            while store.map.len() >= max_buckets {
                let Some((_, oldest_key)) = store.lru.pop_first() else {
                    break;
                };
                store.map.remove(&oldest_key);
            }
            store.seq = store.seq.wrapping_add(1);
            let seq = store.seq;
            store.lru.insert((now, seq), key.clone());
            store.map.insert(
                key.clone(),
                BucketEntry {
                    tokens: capacity,
                    last_refill: now,
                    last_seen: now,
                    seq,
                },
            );
        }

        let next_seq = store.seq.wrapping_add(1);
        store.seq = next_seq;
        let (old_seen, old_seq, decision) = {
            let entry = store.map.get_mut(&key).expect("bucket exists");
            let elapsed = now
                .saturating_duration_since(entry.last_refill)
                .as_secs_f64();
            entry.tokens = (entry.tokens + elapsed * rate).min(capacity);
            entry.last_refill = now;
            let old_seen = entry.last_seen;
            let old_seq = entry.seq;
            entry.last_seen = now;
            entry.seq = next_seq;
            let decision = if entry.tokens >= 1.0 {
                entry.tokens -= 1.0;
                RateLimitDecision::Allowed {
                    remaining: entry.tokens.floor() as u32,
                }
            } else {
                let deficit = 1.0 - entry.tokens;
                let wait_secs = deficit / rate;
                let retry_after_secs = if wait_secs.is_finite() && wait_secs > 0.0 {
                    (wait_secs.ceil() as u64).max(1)
                } else {
                    1
                };
                RateLimitDecision::Rejected { retry_after_secs }
            };
            (old_seen, old_seq, decision)
        };
        store.lru.remove(&(old_seen, old_seq));
        store.lru.insert((now, next_seq), key);
        decision
    }
}

fn evict_expired(store: &mut BucketStore, now: Instant, ttl: Duration) {
    while let Some(((ts, _), _)) = store.lru.first_key_value() {
        if now.saturating_duration_since(*ts) < ttl {
            break;
        }
        if let Some((_, key)) = store.lru.pop_first() {
            store.map.remove(&key);
        }
    }
    store.last_sweep = Some(now);
}

fn sanitize_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    }
}

pub fn wrap_rate_limit(router: Router, config: RateLimitConfig) -> Router {
    wrap_rate_limit_with(router, RateLimiter::new(config))
}

pub fn wrap_rate_limit_with(router: Router, limiter: RateLimiter) -> Router {
    router.layer(middleware::from_fn_with_state(
        limiter,
        rate_limit_middleware,
    ))
}

async fn rate_limit_middleware(
    State(limiter): State<RateLimiter>,
    request: Request,
    next: Next,
) -> Response {
    if !limiter.config().enabled {
        return next.run(request).await;
    }

    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let class = if is_websocket_upgrade(&parts.headers) || path.starts_with("/chat/") {
        TrafficClass::WebSocketHandshake
    } else {
        TrafficClass::Http
    };

    let mut session_key = extract_bearer_or_grant(&parts.headers, &path);
    let body =
        if session_key.is_none() && parts.method == Method::POST && path.starts_with("/JSONRpc/") {
            match to_bytes(body, MAX_RPC_PROBE_BYTES + 1).await {
                Ok(bytes) => {
                    if bytes.len() <= MAX_RPC_PROBE_BYTES {
                        let method = path.strip_prefix("/JSONRpc/").unwrap_or("");
                        session_key = extract_rpc_session(method, &bytes);
                    }
                    Body::from(bytes)
                }
                Err(_) => {
                    let ip = extract_ip(&parts.extensions, &parts.headers, limiter.config());
                    let client = ip.map_or(ClientKey::Unknown, ClientKey::Ip);
                    if let RateLimitDecision::Rejected { retry_after_secs } =
                        limiter.check(client, class)
                    {
                        return too_many_requests(retry_after_secs);
                    }
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
            }
        } else {
            body
        };

    let client = session_key.unwrap_or_else(|| {
        extract_ip(&parts.extensions, &parts.headers, limiter.config())
            .map_or(ClientKey::Unknown, ClientKey::Ip)
    });

    if let RateLimitDecision::Rejected { retry_after_secs } = limiter.check(client, class) {
        return too_many_requests(retry_after_secs);
    }

    let request = Request::from_parts(parts, body);
    next.run(request).await
}

fn too_many_requests(retry_after_secs: u64) -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(RateLimitErrorBody {
            error: Cow::Borrowed("rate limit exceeded"),
            retry_after_secs,
        }),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&retry_after_secs.to_string()) {
        response.headers_mut().insert(RETRY_AFTER, value);
    }
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

fn hash_session(token: &str) -> ClientKey {
    let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    ClientKey::Session(digest)
}

fn extract_bearer_or_grant(headers: &HeaderMap, path: &str) -> Option<ClientKey> {
    if let Some(token) = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Some(hash_session(token));
    }
    for prefix in ["/lp/", "/ws/", "/chat/"] {
        if let Some(raw_grant) = path.strip_prefix(prefix)
            && !raw_grant.contains('/')
            && let Ok(grant) = Uuid::parse_str(raw_grant)
        {
            return Some(ClientKey::Grant(grant));
        }
    }
    None
}

#[derive(Deserialize)]
struct RpcSessionProbe {
    #[serde(default)]
    params: Vec<serde_json::Value>,
}

fn extract_rpc_session(method: &str, body: &[u8]) -> Option<ClientKey> {
    if matches!(
        halcyon_types::ce::RpcMethod::from_wire(method),
        halcyon_types::ce::RpcMethod::CreateGuestPlayer
            | halcyon_types::ce::RpcMethod::GetPlayerFromPlatform
    ) {
        return None;
    }
    let parsed: RpcSessionProbe = serde_json::from_slice(body).ok()?;
    let first = parsed.params.first()?.as_str()?;
    // Authenticated CE RPC tokens are JWTs or opaque session strings (>= 32 chars).
    if first.len() >= 32 {
        Some(hash_session(first))
    } else {
        None
    }
}

fn extract_ip(
    extensions: &axum::http::Extensions,
    headers: &HeaderMap,
    config: &RateLimitConfig,
) -> Option<IpAddr> {
    if config.trust_proxy_headers {
        if let Some(forwarded) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.split(',').next())
            .and_then(|ip| ip.trim().parse::<IpAddr>().ok())
        {
            return Some(forwarded);
        }
        if let Some(real_ip) = headers
            .get("x-real-ip")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.trim().parse::<IpAddr>().ok())
        {
            return Some(real_ip);
        }
    }
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};

    #[test]
    fn token_bucket_refills_deterministically_and_bounds_buckets() {
        let cfg = RateLimitConfig {
            enabled: true,
            requests_per_second: 2.0,
            burst: 3,
            ws_handshakes_per_second: 1.0,
            ws_burst: 2,
            max_buckets: 3,
            bucket_ttl_secs: 60,
            trust_proxy_headers: false,
        };
        let (limiter, clock) = RateLimiter::with_manual_clock(cfg);
        let ip1 = ClientKey::Ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));
        let ip2 = ClientKey::Ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)));
        let ip3 = ClientKey::Ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 3)));
        let ip4 = ClientKey::Ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 4)));

        assert_eq!(
            limiter.check(ip1.clone(), TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 2 }
        );
        assert_eq!(
            limiter.check(ip1.clone(), TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 1 }
        );
        assert_eq!(
            limiter.check(ip1.clone(), TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 0 }
        );
        assert_eq!(
            limiter.check(ip1.clone(), TrafficClass::Http),
            RateLimitDecision::Rejected {
                retry_after_secs: 1
            }
        );

        // Distinct clients keep independent buckets.
        assert_eq!(
            limiter.check(ip2.clone(), TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 2 }
        );

        // Advancing manual clock by 1.0s refills 2 tokens at 2.0 req/s.
        clock.advance(Duration::from_secs(1));
        assert_eq!(
            limiter.check(ip1.clone(), TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 1 }
        );

        // Inserting more distinct keys than max_buckets evicts LRU without exceeding cap.
        let _ = limiter.check(ip3, TrafficClass::Http);
        assert_eq!(limiter.bucket_count(), 3);
        let _ = limiter.check(ip4, TrafficClass::Http);
        assert_eq!(limiter.bucket_count(), 3);
        // ip2 was oldest (not refreshed at t=1s), so ip2 was evicted while ip1 remained.
        assert_eq!(
            limiter.check(ip1.clone(), TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 0 }
        );

        // TTL sweep clears idle buckets.
        clock.advance(Duration::from_secs(61));
        assert_eq!(
            limiter.check(ip2, TrafficClass::Http),
            RateLimitDecision::Allowed { remaining: 2 }
        );
        assert_eq!(limiter.bucket_count(), 1);
    }

    #[test]
    fn config_validation_rejects_zero_or_non_finite_limits() {
        assert!(RateLimitConfig::default().validate().is_ok());
        assert!(RateLimitConfig::disabled().validate().is_ok());

        for bad in [
            RateLimitConfig {
                burst: 0,
                ..Default::default()
            },
            RateLimitConfig {
                requests_per_second: 0.0,
                ..Default::default()
            },
            RateLimitConfig {
                requests_per_second: f64::NAN,
                ..Default::default()
            },
            RateLimitConfig {
                ws_burst: 0,
                ..Default::default()
            },
            RateLimitConfig {
                ws_handshakes_per_second: -1.0,
                ..Default::default()
            },
            RateLimitConfig {
                max_buckets: 0,
                ..Default::default()
            },
            RateLimitConfig {
                bucket_ttl_secs: 0,
                ..Default::default()
            },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn proxy_headers_are_ignored_unless_trusted() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.7"));
        let mut ext = axum::http::Extensions::new();
        ext.insert(ConnectInfo(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::LOCALHOST,
            5000,
        ))));

        let untrusted = RateLimitConfig::default();
        assert_eq!(
            extract_ip(&ext, &headers, &untrusted),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );

        let trusted = RateLimitConfig {
            trust_proxy_headers: true,
            ..Default::default()
        };
        assert_eq!(
            extract_ip(&ext, &headers, &trusted),
            Some(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)))
        );
    }
}
