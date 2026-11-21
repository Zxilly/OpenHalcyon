use std::{fmt::Write as _, sync::Arc, time::Duration};

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{
        FromRequestParts, Path, Query, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{
        HeaderMap, StatusCode,
        header::{ACCEPT, CONTENT_TYPE, UPGRADE},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use halcyon_data::BotDifficulty;
use halcyon_types::player_actions;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod rate_limit;
pub use rate_limit::{
    ClientKey, ManualClock, RateLimitConfig, RateLimitDecision, RateLimitErrorBody, RateLimiter,
    TrafficClass, wrap_rate_limit, wrap_rate_limit_with,
};

use crate::{
    PlatformError, PlayerProfile, Result,
    events::action_api,
    service::{
        AppState, EventBatch, Guest, digest,
        state::{
            ReplayLookupError, ReplayManifest, list_replay_manifests, load_replay_manifest,
            parse_safe_chunk_index, parse_safe_replay_match_id, read_replay_chunk,
            read_replay_stream_bundle,
        },
    },
};

pub fn router(state: AppState) -> Router {
    router_with_rate_limit(state, RateLimitConfig::default())
}

pub fn router_with_rate_limit(state: AppState, rate_limit: RateLimitConfig) -> Router {
    router_with_matches_and_rate_limit(state.clone(), Arc::new(state), rate_limit)
}

/// Match operations selected by the home service. The public API authenticates
/// with the same opaque bearer token regardless of the configured authority.
#[async_trait::async_trait]
pub trait PublicMatches: Send + Sync {
    async fn player_action(
        &self,
        _token: &str,
        _room: Uuid,
        _call: player_actions::ActionCall,
    ) -> Result<player_actions::ActionReply> {
        Err(PlatformError::HostUnavailable)
    }

    async fn enqueue(
        &self,
        token: &str,
        mode: String,
        difficulty: Option<BotDifficulty>,
    ) -> Result<()>;
    async fn cancel_queue(&self, token: &str) -> Result<()>;
    async fn accept_offer(&self, token: &str, id: Uuid) -> Result<()>;
    async fn match_chat(&self, token: &str, id: Uuid, text: String) -> Result<()>;
}

pub fn router_with_matches(state: AppState, matches: Arc<dyn PublicMatches>) -> Router {
    router_with_matches_and_rate_limit(state, matches, RateLimitConfig::default())
}

pub fn router_with_matches_and_rate_limit(
    state: AppState,
    matches: Arc<dyn PublicMatches>,
    rate_limit: RateLimitConfig,
) -> Router {
    wrap_rate_limit(unthrottled_router_with_matches(state, matches), rate_limit)
}

fn unthrottled_router_with_matches(state: AppState, matches: Arc<dyn PublicMatches>) -> Router {
    Router::new()
        .route("/bootstrap", get(bootstrap))
        .route("/api/v1/guests", post(create_guest))
        .route("/api/v1/sessions", post(resume_guest))
        .route("/api/v1/me", get(profile))
        .route("/api/v1/queue", post(queue).delete(leave))
        .route("/api/v1/matches/{id}/accept", post(accept))
        .route("/api/v1/matches/{id}/chat", post(chat))
        .route(
            "/api/v1/matches/{id}/actions",
            get(action_api::inspect)
                .post(action_api::execute)
                .layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route("/api/v1/events", get(poll))
        .route("/api/v1/events/ws", get(websocket))
        .route("/replays", get(list_replays))
        .route("/replays/{match_id}", get(get_replay_manifest))
        .route("/replays/{match_id}/chunks/{index}", get(get_replay_chunk))
        .route("/replays/{match_id}/stream", get(stream_replay))
        .layer(Extension(matches))
        .with_state(state)
}

#[async_trait::async_trait]
impl PublicMatches for AppState {
    async fn player_action(
        &self,
        token: &str,
        room: Uuid,
        call: player_actions::ActionCall,
    ) -> Result<player_actions::ActionReply> {
        let player = self.playing_player(token, room).await?;
        self.host
            .local_action(room, player, call)
            .map_err(Into::into)
    }

    async fn enqueue(
        &self,
        token: &str,
        mode: String,
        difficulty: Option<BotDifficulty>,
    ) -> Result<()> {
        let seats = self.seats_for_mode(&mode);
        self.join_with_difficulty(token, mode, seats, difficulty)
            .await
    }

    async fn cancel_queue(&self, token: &str) -> Result<()> {
        self.leave(token).await
    }

    async fn accept_offer(&self, token: &str, id: Uuid) -> Result<()> {
        self.accept(token, id).await
    }

    async fn match_chat(&self, token: &str, id: Uuid, text: String) -> Result<()> {
        self.send_chat(token, id, text).await
    }
}

pub(crate) fn bearer(headers: &HeaderMap) -> Result<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() == 64)
        .ok_or(PlatformError::Unauthorized)
}

#[derive(Deserialize, Serialize)]
pub struct CreateGuest {
    pub name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeGuest {
    pub recovery_token: String,
}

#[derive(Deserialize, Serialize)]
pub struct Queue {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difficulty: Option<BotDifficulty>,
}

#[derive(Deserialize, Serialize)]
pub struct Chat {
    pub text: String,
}

#[derive(Clone, Copy, Deserialize)]
struct Cursor {
    #[serde(default)]
    after: i64,
}

async fn bootstrap(State(state): State<AppState>) -> String {
    format!("{}\n", state.config.public_address)
}

async fn create_guest(
    State(state): State<AppState>,
    Json(input): Json<CreateGuest>,
) -> Result<Json<Guest>> {
    state.create_guest(input.name).await.map(Json)
}

async fn resume_guest(
    State(state): State<AppState>,
    Json(input): Json<ResumeGuest>,
) -> Result<Json<Guest>> {
    state.resume_guest(input.recovery_token).await.map(Json)
}

async fn profile(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<PlayerProfile>> {
    state.profile(bearer(&headers)?).await.map(Json)
}

async fn queue(
    Extension(matches): Extension<Arc<dyn PublicMatches>>,
    headers: HeaderMap,
    Json(input): Json<Queue>,
) -> Result<StatusCode> {
    let session = bearer(&headers)?;
    matches
        .enqueue(session, input.mode, input.difficulty)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn leave(
    Extension(matches): Extension<Arc<dyn PublicMatches>>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    matches.cancel_queue(bearer(&headers)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn accept(
    Extension(matches): Extension<Arc<dyn PublicMatches>>,
    headers: HeaderMap,
    Path(match_uuid): Path<Uuid>,
) -> Result<StatusCode> {
    matches.accept_offer(bearer(&headers)?, match_uuid).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn chat(
    Extension(matches): Extension<Arc<dyn PublicMatches>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Chat>,
) -> Result<StatusCode> {
    matches
        .match_chat(bearer(&headers)?, id, input.text)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn poll(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(cursor): Query<Cursor>,
) -> Result<Json<EventBatch>> {
    if cursor.after < 0 {
        return Err(PlatformError::Invalid("invalid event cursor"));
    }
    let key = digest(bearer(&headers)?);
    state.wait_events(&key, cursor.after).await.map(Json)
}

async fn websocket(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(cursor): Query<Cursor>,
    ws: WebSocketUpgrade,
) -> Result<Response> {
    if cursor.after < 0 {
        return Err(PlatformError::Invalid("invalid event cursor"));
    }
    let key = digest(bearer(&headers)?);
    state.read_events(key.clone(), cursor.after).await?;
    Ok(ws
        .max_message_size(1024)
        .on_upgrade(move |socket| stream(state, key, cursor.after, socket)))
}

async fn stream(state: AppState, key: Vec<u8>, mut after: i64, mut socket: WebSocket) {
    loop {
        let update = state.wait_events(&key, after);
        tokio::pin!(update);
        let batch = loop {
            tokio::select! {
                result = &mut update => match result {
                    Ok(batch) => break batch,
                    Err(_) => {
                        let _ = socket.send(Message::Close(None)).await;
                        return;
                    },
                },
                input = socket.recv() => match input {
                    Some(Ok(Message::Pong(_) | Message::Ping(_))) => {},
                    _ => return,
                }
            }
        };
        after = batch.cursor;
        let message = if batch.events.is_empty() {
            Message::Ping(Vec::new().into())
        } else if let Ok(body) = serde_json::to_string(&batch) {
            Message::Text(body.into())
        } else {
            return;
        };
        if !matches!(
            tokio::time::timeout(Duration::from_secs(10), socket.send(message)).await,
            Ok(Ok(()))
        ) {
            return;
        }
    }
}

#[derive(Serialize)]
struct ReplayErrorBody {
    error: &'static str,
}

fn replay_error_response(err: ReplayLookupError) -> Response {
    let (status, message) = match err {
        ReplayLookupError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
        ReplayLookupError::NotFound(msg) => (StatusCode::NOT_FOUND, msg),
        ReplayLookupError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "replay read failed"),
    };
    (status, Json(ReplayErrorBody { error: message })).into_response()
}

#[derive(Serialize)]
struct ReplayListResponse {
    replays: Vec<ReplayManifest>,
}

#[derive(Clone, Default, Deserialize)]
struct ReplayStreamQuery {
    format: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayFrameMetadata {
    time_sec: f32,
    opcode: String,
    opcode_raw: u16,
    body_len: usize,
    payload_hex: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayStreamDocument {
    manifest: ReplayManifest,
    total_records: usize,
    frames: Vec<ReplayFrameMetadata>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ReplayStreamEvent {
    #[serde(rename_all = "camelCase")]
    Manifest { manifest: ReplayManifest },
    #[serde(rename_all = "camelCase")]
    Frame {
        time_sec: f32,
        opcode: String,
        opcode_raw: u16,
        body_len: usize,
        payload_hex: String,
    },
    #[serde(rename_all = "camelCase")]
    End { total_records: usize },
}

struct ParsedVgrRecord<'a> {
    raw_record: &'a [u8],
    time_sec: f32,
    opcode_raw: u16,
    body: &'a [u8],
}

fn parse_vgr_records(bytes: &[u8]) -> Vec<ParsedVgrRecord<'_>> {
    let mut records = Vec::new();
    let mut offset = 0usize;
    while offset + 8 <= bytes.len() {
        let time_sec = f32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let len = u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if !(2..=1024 * 1024).contains(&len) || offset + 8 + len > bytes.len() {
            break;
        }
        let opcode_raw = u16::from_be_bytes(bytes[offset + 8..offset + 10].try_into().unwrap());
        let body = &bytes[offset + 10..offset + 8 + len];
        let raw_record = &bytes[offset..offset + 8 + len];
        records.push(ParsedVgrRecord {
            raw_record,
            time_sec,
            opcode_raw,
            body,
        });
        offset += 8 + len;
    }
    records
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn to_frame_metadata(record: &ParsedVgrRecord<'_>) -> ReplayFrameMetadata {
    ReplayFrameMetadata {
        time_sec: record.time_sec,
        opcode: format!("0x{:04X}", record.opcode_raw),
        opcode_raw: record.opcode_raw,
        body_len: record.body.len(),
        payload_hex: encode_hex(record.body),
    }
}

async fn list_replays(State(state): State<AppState>) -> Response {
    let result = tokio::task::spawn_blocking(move || list_replay_manifests(&state)).await;
    match result {
        Ok(Ok(replays)) => (StatusCode::OK, Json(ReplayListResponse { replays })).into_response(),
        Ok(Err(err)) => replay_error_response(err),
        Err(_) => replay_error_response(ReplayLookupError::Internal),
    }
}

async fn get_replay_manifest(
    State(state): State<AppState>,
    Path(raw_match_id): Path<String>,
) -> Response {
    let match_id = match parse_safe_replay_match_id(&raw_match_id) {
        Ok(id) => id,
        Err(err) => return replay_error_response(err),
    };
    let result = tokio::task::spawn_blocking(move || load_replay_manifest(&state, match_id)).await;
    match result {
        Ok(Ok(manifest)) => (StatusCode::OK, Json(manifest)).into_response(),
        Ok(Err(err)) => replay_error_response(err),
        Err(_) => replay_error_response(ReplayLookupError::Internal),
    }
}

async fn get_replay_chunk(
    State(state): State<AppState>,
    Path((raw_match_id, raw_index)): Path<(String, String)>,
) -> Response {
    let match_id = match parse_safe_replay_match_id(&raw_match_id) {
        Ok(id) => id,
        Err(err) => return replay_error_response(err),
    };
    let index = match parse_safe_chunk_index(&raw_index) {
        Ok(idx) => idx,
        Err(err) => return replay_error_response(err),
    };
    let result =
        tokio::task::spawn_blocking(move || read_replay_chunk(&state, match_id, index)).await;
    match result {
        Ok(Ok(bytes)) => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| replay_error_response(ReplayLookupError::Internal)),
        Ok(Err(err)) => replay_error_response(err),
        Err(_) => replay_error_response(ReplayLookupError::Internal),
    }
}

async fn stream_replay(
    State(state): State<AppState>,
    Path(raw_match_id): Path<String>,
    Query(query): Query<ReplayStreamQuery>,
    request: Request,
) -> Response {
    let match_id = match parse_safe_replay_match_id(&raw_match_id) {
        Ok(id) => id,
        Err(err) => return replay_error_response(err),
    };
    let state_for_load = state.clone();
    let loaded =
        tokio::task::spawn_blocking(move || read_replay_stream_bundle(&state_for_load, match_id))
            .await;
    let (manifest, raw_stream) = match loaded {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => return replay_error_response(err),
        Err(_) => return replay_error_response(ReplayLookupError::Internal),
    };

    let is_ws = request
        .headers()
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    if is_ws {
        let (mut parts, _) = request.into_parts();
        return match WebSocketUpgrade::from_request_parts(&mut parts, &state).await {
            Ok(ws) => ws
                .max_message_size(4096)
                .on_upgrade(move |socket| serve_replay_ws(socket, manifest, raw_stream, query)),
            Err(rejection) => rejection.into_response(),
        };
    }

    let wants_json = query.format.as_deref() == Some("json")
        || request
            .headers()
            .get(ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("application/json"));
    if wants_json {
        let frames: Vec<_> = parse_vgr_records(&raw_stream)
            .iter()
            .map(to_frame_metadata)
            .collect();
        let total_records = frames.len();
        return (
            StatusCode::OK,
            Json(ReplayStreamDocument {
                manifest,
                total_records,
                frames,
            }),
        )
            .into_response();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(raw_stream))
        .unwrap_or_else(|_| replay_error_response(ReplayLookupError::Internal))
}

async fn serve_replay_ws(
    mut socket: WebSocket,
    manifest: ReplayManifest,
    raw_stream: Vec<u8>,
    query: ReplayStreamQuery,
) {
    let Ok(header_text) = serde_json::to_string(&ReplayStreamEvent::Manifest { manifest }) else {
        let _ = socket.send(Message::Close(None)).await;
        return;
    };
    if socket
        .send(Message::Text(header_text.into()))
        .await
        .is_err()
    {
        return;
    }

    let json_frames = query.format.as_deref() == Some("json");
    let records = parse_vgr_records(&raw_stream);
    let total_records = records.len();
    for record in records {
        let msg = if json_frames {
            let meta = to_frame_metadata(&record);
            let Ok(text) = serde_json::to_string(&ReplayStreamEvent::Frame {
                time_sec: meta.time_sec,
                opcode: meta.opcode,
                opcode_raw: meta.opcode_raw,
                body_len: meta.body_len,
                payload_hex: meta.payload_hex,
            }) else {
                return;
            };
            Message::Text(text.into())
        } else {
            Message::Binary(record.raw_record.to_vec().into())
        };
        if socket.send(msg).await.is_err() {
            return;
        }
    }

    if let Ok(end_text) = serde_json::to_string(&ReplayStreamEvent::End { total_records }) {
        let _ = socket.send(Message::Text(end_text.into())).await;
    }
    let _ = socket.send(Message::Close(None)).await;
}

#[cfg(test)]
mod replay_http_tests {
    use super::*;
    use crate::service::state::{
        REPLAY_MANIFEST_FILE, ReplayChunkMetadata, ReplayParticipantSummary,
    };
    use crate::{HostResult, HostedMatch, MatchHost, PlatformConfig, Reservation};
    use axum::body::to_bytes;
    use std::path::Path;
    use tower::ServiceExt;

    #[derive(Clone, Default)]
    struct DummyHost;

    impl MatchHost for DummyHost {
        fn reserve(&self, _req: Reservation) -> HostResult<HostedMatch> {
            Ok(HostedMatch {
                address: "127.0.0.1:12345".into(),
            })
        }
    }

    fn vgr_record(time_sec: f32, opcode: u16, body: &[u8]) -> Vec<u8> {
        let len = (body.len() + 2) as u32;
        let mut out = Vec::with_capacity(8 + len as usize);
        out.extend_from_slice(&time_sec.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&opcode.to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn seed_replay(root: &Path, match_id: Uuid) -> (Vec<u8>, Vec<u8>) {
        let match_dir = root.join(match_id.hyphenated().to_string());
        let segment = match_dir.join(format!("seat-0-1-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&segment).unwrap();
        let chunk0 = [
            vgr_record(0.0, 0x0451, &0.0f32.to_be_bytes()),
            vgr_record(0.05, 0x042e, &[0, 0, 5, 220, 0, 0, 0, 0, 0, 0, 0, 0]),
        ]
        .concat();
        let chunk1 = vgr_record(10.0, 0x03f1, &[0, 0, 0, 1, 0, 0]);
        std::fs::write(segment.join("00000000.vgr"), &chunk0).unwrap();
        std::fs::write(segment.join("00000001.vgr.partial"), &chunk1).unwrap();

        let manifest = ReplayManifest {
            version: 1,
            match_id: match_id.hyphenated().to_string(),
            queue: "5v5_bots_solo".into(),
            started_at: "2026-11-21T16:45:00Z".into(),
            chunk_count: 2,
            duration_ticks: 201,
            total_bytes: (chunk0.len() + chunk1.len()) as u64,
            participants: vec![ReplayParticipantSummary {
                slot: 0,
                team: 0,
                hero: "Ringo".into(),
                skin: 0xf240_ebfe,
                bot: false,
            }],
            chunks: vec![
                ReplayChunkMetadata {
                    index: 0,
                    file_name: "00000000.vgr".into(),
                    complete: true,
                    bytes: chunk0.len() as u64,
                    first_tick: 0,
                    last_tick: 1,
                    record_count: 2,
                },
                ReplayChunkMetadata {
                    index: 1,
                    file_name: "00000001.vgr.partial".into(),
                    complete: false,
                    bytes: chunk1.len() as u64,
                    first_tick: 200,
                    last_tick: 200,
                    record_count: 1,
                },
            ],
        };
        std::fs::write(
            match_dir.join(REPLAY_MANIFEST_FILE),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        (chunk0, chunk1)
    }

    #[tokio::test]
    async fn replays_http_endpoints_serve_manifests_chunks_streams_and_reject_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("platform.sqlite");
        let replay_root = dir.path().join("replays");
        let state = AppState::open(
            PlatformConfig {
                database_path: db_path,
                public_address: "127.0.0.1:8443".into(),
                seats_per_match: 10,
            },
            Arc::new(DummyHost),
        )
        .unwrap()
        .with_replay_directory(&replay_root)
        .unwrap();

        let match_id = Uuid::new_v4();
        let (chunk0, chunk1) = seed_replay(&replay_root, match_id);
        let app = router(state);

        // 1. GET /replays
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/replays")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(list["replays"].as_array().unwrap().len(), 1);
        assert_eq!(
            list["replays"][0]["match_id"],
            match_id.hyphenated().to_string()
        );

        // 2. GET /replays/{match_id}
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/replays/{match_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let manifest: ReplayManifest = serde_json::from_slice(&body).unwrap();
        assert_eq!(manifest.chunk_count, 2);
        assert_eq!(manifest.duration_ticks, 201);

        // 3. GET /replays/{match_id}/chunks/{index}
        for (idx, expected) in [(0u64, &chunk0), (1u64, &chunk1)] {
            let resp = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(format!("/replays/{match_id}/chunks/{idx}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
            assert_eq!(&bytes[..], expected.as_slice());
        }

        // 4. GET /replays/{match_id}/stream (raw VGR stream and JSON frame view)
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/replays/{match_id}/stream"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let streamed = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(
            &streamed[..],
            &[chunk0.as_slice(), chunk1.as_slice()].concat()
        );

        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/replays/{match_id}/stream?format=json"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json_stream = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&json_stream).unwrap();
        assert_eq!(doc["totalRecords"], 3);
        assert_eq!(doc["frames"].as_array().unwrap().len(), 3);

        // 5. Strict UUID & numeric index validation (400 / 404 for traversal & invalid inputs)
        for bad_uri in [
            "/replays/..",
            "/replays/%2e%2e",
            "/replays/not-a-uuid",
            "/replays/..%2F..%2Fetc%2Fpasswd",
            &format!("/replays/{match_id}/chunks/.."),
            &format!("/replays/{match_id}/chunks/%2e%2e"),
            &format!("/replays/{match_id}/chunks/-1"),
            &format!("/replays/{match_id}/chunks/00000000.vgr"),
            &format!("/replays/{match_id}/chunks/..%2F0"),
            "/replays/not-a-uuid/stream",
        ] {
            let resp = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(bad_uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(
                matches!(
                    resp.status(),
                    StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
                ),
                "unexpected status {} for {bad_uri}",
                resp.status()
            );
        }

        let missing_id = Uuid::new_v4();
        for missing_uri in [
            format!("/replays/{missing_id}"),
            format!("/replays/{match_id}/chunks/99"),
            format!("/replays/{missing_id}/stream"),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(&missing_uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{missing_uri}");
        }
    }

    #[tokio::test]
    async fn replay_stream_supports_websocket_upgrade() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("platform_ws.sqlite");
        let replay_root = dir.path().join("replays_ws");
        let state = AppState::open(
            PlatformConfig {
                database_path: db_path,
                public_address: "127.0.0.1:8443".into(),
                seats_per_match: 10,
            },
            Arc::new(DummyHost),
        )
        .unwrap()
        .with_replay_directory(&replay_root)
        .unwrap();

        let match_id = Uuid::new_v4();
        let (chunk0, chunk1) = seed_replay(&replay_root, match_id);
        let app = router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET /replays/{match_id}/stream HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        sock.write_all(req.as_bytes()).await.unwrap();

        let mut response_buf = Vec::new();
        loop {
            let mut byte = [0u8; 1];
            sock.read_exact(&mut byte).await.unwrap();
            response_buf.push(byte[0]);
            if response_buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let header_text = std::str::from_utf8(&response_buf).unwrap();
        assert!(
            header_text.starts_with("HTTP/1.1 101"),
            "expected 101 Switching Protocols, got: {header_text}"
        );

        let mut saw_manifest = false;
        let mut binary_stream = Vec::new();
        let mut saw_end = false;
        loop {
            let mut hdr = [0u8; 2];
            if sock.read_exact(&mut hdr).await.is_err() {
                break;
            }
            const WS_TEXT_FRAME: u8 = 0x1;
            const WS_BINARY_FRAME: u8 = 0x2;
            const WS_CLOSE_FRAME: u8 = 0x8;
            let frame_kind = hdr[0] & 0x0f;
            let len_byte = hdr[1] & 0x7f;
            let len = match len_byte {
                126 => {
                    let mut ext = [0u8; 2];
                    sock.read_exact(&mut ext).await.unwrap();
                    usize::from(u16::from_be_bytes(ext))
                }
                127 => {
                    let mut ext = [0u8; 8];
                    sock.read_exact(&mut ext).await.unwrap();
                    u64::from_be_bytes(ext) as usize
                }
                n => usize::from(n),
            };
            let mut payload = vec![0u8; len];
            sock.read_exact(&mut payload).await.unwrap();
            match frame_kind {
                WS_TEXT_FRAME => {
                    let event: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                    if event["type"] == "manifest" {
                        assert_eq!(event["manifest"]["match_id"], match_id.to_string());
                        saw_manifest = true;
                    } else if event["type"] == "end" {
                        assert_eq!(event["totalRecords"], 3);
                        saw_end = true;
                    }
                }
                WS_BINARY_FRAME => binary_stream.extend_from_slice(&payload),
                WS_CLOSE_FRAME => break,
                _ => {}
            }
        }
        assert!(saw_manifest);
        assert!(saw_end);
        assert_eq!(
            binary_stream,
            [chunk0.as_slice(), chunk1.as_slice()].concat()
        );
        server.abort();
    }

    #[tokio::test]
    async fn router_with_rate_limit_enforces_429_retry_after_refill_and_ws_throttling() {
        use axum::extract::ConnectInfo;
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};

        let dir = tempfile::tempdir().unwrap();
        let state = AppState::open(
            PlatformConfig {
                database_path: dir.path().join("rl.sqlite"),
                public_address: "127.0.0.1:8443".into(),
                seats_per_match: 10,
            },
            Arc::new(DummyHost),
        )
        .unwrap();

        let guest1 = state.create_guest("PlayerOne".into()).await.unwrap();
        let guest2 = state.create_guest("PlayerTwo".into()).await.unwrap();

        let cfg = RateLimitConfig {
            enabled: true,
            requests_per_second: 1.0,
            burst: 2,
            ws_handshakes_per_second: 1.0,
            ws_burst: 1,
            max_buckets: 32,
            bucket_ttl_secs: 60,
            trust_proxy_headers: false,
        };
        let (limiter, clock) = RateLimiter::with_manual_clock(cfg.clone());
        let app = wrap_rate_limit_with(
            unthrottled_router_with_matches(state.clone(), Arc::new(state.clone())),
            limiter,
        );
        let _public_router = router_with_rate_limit(state, cfg);

        let ip_a = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 1000);
        let ip_b = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 20)), 1001);

        let build_req = |uri: &str, ip: SocketAddr, bearer: Option<&str>, ws: bool| {
            let mut builder = axum::http::Request::builder().uri(uri);
            if let Some(token) = bearer {
                builder =
                    builder.header(axum::http::header::AUTHORIZATION, format!("Bearer {token}"));
            }
            if ws {
                builder = builder
                    .header(axum::http::header::UPGRADE, "websocket")
                    .header(axum::http::header::CONNECTION, "Upgrade")
                    .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                    .header("sec-websocket-version", "13");
            }
            let mut req = builder.body(Body::empty()).unwrap();
            req.extensions_mut().insert(ConnectInfo(ip));
            req
        };

        // IP A consumes burst=2 on /bootstrap, 3rd returns 429 + Retry-After + typed JSON body.
        for _ in 0..2 {
            let resp = app
                .clone()
                .oneshot(build_req("/bootstrap", ip_a, None, false))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
        }
        let limited = app
            .clone()
            .oneshot(build_req("/bootstrap", ip_a, None, false))
            .await
            .unwrap();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            limited
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        let err_bytes = to_bytes(limited.into_body(), 64 * 1024).await.unwrap();
        let err_body: RateLimitErrorBody = serde_json::from_slice(&err_bytes).unwrap();
        assert_eq!(err_body.error, "rate limit exceeded");
        assert_eq!(err_body.retry_after_secs, 1);

        // IP B is unaffected while IP A is throttled.
        let other_ip = app
            .clone()
            .oneshot(build_req("/bootstrap", ip_b, None, false))
            .await
            .unwrap();
        assert_eq!(other_ip.status(), StatusCode::OK);

        // Advancing time refills IP A's token bucket.
        clock.advance(Duration::from_secs(1));
        let refilled = app
            .clone()
            .oneshot(build_req("/bootstrap", ip_a, None, false))
            .await
            .unwrap();
        assert_eq!(refilled.status(), StatusCode::OK);

        // Authenticated sessions on the SAME IP have independent per-session buckets.
        for _ in 0..2 {
            let r1 = app
                .clone()
                .oneshot(build_req(
                    "/api/v1/me",
                    ip_a,
                    Some(&guest1.session_token),
                    false,
                ))
                .await
                .unwrap();
            assert_eq!(r1.status(), StatusCode::OK);
        }
        let r1_limited = app
            .clone()
            .oneshot(build_req(
                "/api/v1/me",
                ip_a,
                Some(&guest1.session_token),
                false,
            ))
            .await
            .unwrap();
        assert_eq!(r1_limited.status(), StatusCode::TOO_MANY_REQUESTS);

        let r2_ok = app
            .clone()
            .oneshot(build_req(
                "/api/v1/me",
                ip_a,
                Some(&guest2.session_token),
                false,
            ))
            .await
            .unwrap();
        assert_eq!(r2_ok.status(), StatusCode::OK);

        // WebSocket upgrade handshake uses ws_burst=1 independently of HTTP bucket.
        let ws_ok = app
            .clone()
            .oneshot(build_req(
                "/api/v1/events/ws",
                ip_a,
                Some(&guest2.session_token),
                true,
            ))
            .await
            .unwrap();
        assert_ne!(ws_ok.status(), StatusCode::TOO_MANY_REQUESTS);
        let ws_limited = app
            .clone()
            .oneshot(build_req(
                "/api/v1/events/ws",
                ip_a,
                Some(&guest2.session_token),
                true,
            ))
            .await
            .unwrap();
        assert_eq!(ws_limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(
            ws_limited
                .headers()
                .contains_key(axum::http::header::RETRY_AFTER)
        );
    }
}
