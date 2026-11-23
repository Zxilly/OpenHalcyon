use super::{Error, Platform, now};
use crate::rpc::wire::{CompactJson, Empty, PartyNotice};
use axum::{
    Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use halcyon_platform::EventKind;
use serde::Deserialize;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct Grants(Mutex<GrantIndex>);

#[derive(Default)]
struct GrantIndex {
    sessions: HashMap<String, Uuid>,
    grants: HashMap<Uuid, Grant>,
    deadlines: BinaryHeap<Reverse<(u64, Uuid)>>,
}

#[derive(Clone)]
struct Grant {
    session: String,
    player: Uuid,
    expires: u64,
}

impl GrantIndex {
    fn expire(&mut self, current: u64) {
        while let Some(&Reverse((deadline, id))) = self.deadlines.peek() {
            if deadline > current {
                break;
            }
            self.deadlines.pop();
            if let Some(grant) = self.grants.get(&id)
                && grant.expires > current
            {
                // Each capability occupies exactly one timer entry even when renewed.
                self.deadlines.push(Reverse((grant.expires, id)));
            } else if let Some(grant) = self.grants.remove(&id) {
                self.sessions.remove(&grant.session);
            }
        }
    }
}
impl Grants {
    pub fn issue(&self, session: &str, player: Uuid) -> Result<Uuid, Error> {
        let mut grants = self.0.lock().map_err(|_| Error::Internal)?;
        let current = now();
        grants.expire(current);
        if let Some(id) = grants.sessions.get(session).copied()
            && let Some(grant) = grants.grants.get_mut(&id)
        {
            grant.expires = current + 86400;
            return Ok(id);
        }
        let id = Uuid::new_v4();
        grants.sessions.insert(session.to_owned(), id);
        grants.grants.insert(
            id,
            Grant {
                session: session.to_owned(),
                player,
                expires: current + 86400,
            },
        );
        grants.deadlines.push(Reverse((current + 86400, id)));
        Ok(id)
    }
    fn resolve(&self, id: Uuid) -> Option<Grant> {
        self.0
            .lock()
            .ok()?
            .grants
            .get(&id)
            .filter(|grant| grant.expires > now())
            .cloned()
    }
}

#[derive(Default, Deserialize)]
struct Cursor {
    tag: Option<String>,
    time: Option<String>,
}
#[derive(Clone, Copy)]
struct Position {
    after: i64,
    time: u64,
    initial: bool,
}

impl Cursor {
    fn position(&self) -> Result<Position, StatusCode> {
        let time = self.time.as_deref().filter(|time| !time.is_empty());
        let tag = self.tag.as_deref().filter(|tag| !tag.is_empty());
        let after = tag
            .map(|tag| {
                Uuid::parse_str(tag)
                    .ok()
                    .and_then(|id| i64::try_from(id.as_u128()).ok())
                    .ok_or(StatusCode::BAD_REQUEST)
            })
            .transpose()?
            .unwrap_or(0);
        let initial = time.is_none() && tag.is_none();
        let time = time
            .map(|time| time.parse::<u64>().map_err(|_| StatusCode::BAD_REQUEST))
            .transpose()?
            .unwrap_or(0);
        Ok(Position {
            after,
            time,
            initial,
        })
    }
}

fn platform_status(error: halcyon_platform::PlatformError) -> StatusCode {
    match error {
        halcyon_platform::PlatformError::Unauthorized => StatusCode::UNAUTHORIZED,
        halcyon_platform::PlatformError::Invalid(_) => StatusCode::BAD_REQUEST,
        _ => {
            tracing::warn!(%error, "notification storage unavailable");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

pub fn router(s: Arc<Platform>) -> Router {
    Router::new()
        .route("/lp/{grant}", get(poll))
        .route("/ws/{grant}", get(socket))
        .route("/chat/{grant}", get(chat))
        .with_state(s)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Notification {
    http_status: u16,
    time: String,
    tag: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<NotificationText>,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum NotificationText {
    Typed(TypedNotification),
    Party(PartyNotification),
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum TypedNotification {
    FriendsListUpdate {
        code: u8,
        #[serde(rename = "friendsListUpdate")]
        friends_list_update: bool,
    },
    StateUpdate {
        code: u8,
        states: std::collections::BTreeMap<String, String>,
        counts: [u8; 1],
    },
}

#[derive(serde::Serialize)]
struct PartyNotification {
    code: u8,
    #[serde(flatten, serialize_with = "serialize_party_marker")]
    notice: PartyNotice,
}

fn serialize_party_marker<S: serde::Serializer>(
    notice: &PartyNotice,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map([(notice, Empty {})])
}

async fn update(
    s: &Platform,
    grant: &Grant,
    old: Position,
) -> Result<(Position, Notification), StatusCode> {
    let event = s
        .app
        .next_notification(&grant.session, old.after, old.initial)
        .await
        .map_err(platform_status)?;
    if event.is_none() && !old.initial {
        return Ok((
            old,
            Notification {
                http_status: 304,
                time: old.time.to_string(),
                tag: Uuid::from_u128(old.after as u128),
                text: None,
            },
        ));
    }
    let next = Position {
        after: event.as_ref().map_or(0, |event| event.cursor),
        time: now(),
        initial: false,
    };
    let tag = Uuid::from_u128(next.after as u128);
    let kind = (!old.initial)
        .then(|| event.as_ref()?.body["type"].as_str())
        .flatten();
    let text = if !old.initial
        && event.as_ref().and_then(|event| event.kind()) == Some(EventKind::FriendsChanged)
    {
        NotificationText::Typed(TypedNotification::FriendsListUpdate {
            code: 0,
            friends_list_update: true,
        })
    } else if let Some(notice) = kind.and_then(|raw| raw.parse::<PartyNotice>().ok()) {
        NotificationText::Party(PartyNotification { code: 0, notice })
    } else {
        // The cursor read may wait for an event. Only serialize projection,
        // after the event has arrived, with queue RPCs for this player.
        let _turn = s.queue_order.lock(grant.player).await;
        let profile = s
            .app
            .profile(&grant.session)
            .await
            .map_err(platform_status)?;
        let mut state = s
            .projected_state(&grant.session, &profile)
            .await
            .map_err(platform_status)?;
        state.version = tag;
        state.last_version = Uuid::from_u128(old.after as u128);
        state.spectator_id = None;
        crate::rpc::queue_diagnostic::notification(
            old.initial,
            old.after,
            next.after,
            event.as_ref().and_then(|event| event.kind()),
            &state,
        );
        let state = serde_json::to_value(state).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let states = state
            .as_object()
            .expect("snapshot fields")
            .iter()
            .map(|(key, value)| {
                let value = value
                    .as_str()
                    .map_or_else(|| value.to_string(), ToOwned::to_owned);
                (key.clone(), value)
            })
            .collect();
        NotificationText::Typed(TypedNotification::StateUpdate {
            code: 0,
            states,
            counts: [1],
        })
    };
    Ok((
        next,
        Notification {
            http_status: 200,
            time: next.time.to_string(),
            tag,
            text: Some(text),
        },
    ))
}

async fn poll(
    State(s): State<Arc<Platform>>,
    Path(id): Path<Uuid>,
    Query(cursor): Query<Cursor>,
) -> Result<impl IntoResponse, StatusCode> {
    let grant = s.grants.resolve(id).ok_or(StatusCode::UNAUTHORIZED)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        CompactJson(update(&s, &grant, cursor.position()?).await?.1),
    ))
}

async fn socket(
    State(s): State<Arc<Platform>>,
    Path(id): Path<Uuid>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, StatusCode> {
    let ws = match upgrade {
        Ok(ws) => ws,
        Err(error) => {
            if headers.contains_key(header::UPGRADE)
                || headers.contains_key(header::SEC_WEBSOCKET_KEY)
                || headers.contains_key(header::SEC_WEBSOCKET_VERSION)
            {
                return Ok(error.into_response());
            }
            return Ok(poll(State(s), Path(id), Query(cursor))
                .await?
                .into_response());
        }
    };
    let grant = s.grants.resolve(id).ok_or(StatusCode::UNAUTHORIZED)?;
    let after = cursor.position()?;
    s.app
        .profile(&grant.session)
        .await
        .map_err(platform_status)?;
    Ok(ws.max_message_size(4096).on_upgrade(move |mut socket| async move {
        let mut cursor=after;
        loop {
            tokio::select!{
                res=update(&s,&grant,cursor)=>{
                    let Ok((seq,v))=res else {break};
                    let Ok(payload) = serde_json::to_string(&v) else {break};
                    if !send(&mut socket,Message::Text(payload.into())).await {break}
                    cursor=seq;
                }
                input=socket.recv()=>match input {Some(Ok(Message::Ping(_)|Message::Pong(_)))=>{}, _=>break}
            }
        }
    }).into_response())
}

async fn send(s: &mut WebSocket, msg: Message) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(5), s.send(msg)).await,
        Ok(Ok(()))
    )
}

#[derive(Deserialize)]
struct Chat {
    message: String,
}
async fn chat(
    State(s): State<Arc<Platform>>,
    Path(id): Path<Uuid>,
    ws: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let key = s
        .grants
        .resolve(id)
        .ok_or(StatusCode::UNAUTHORIZED)?
        .session;
    s.app.profile(&key).await.map_err(platform_status)?;
    Ok(ws.max_message_size(4096).on_upgrade(move |mut sock|async move{
        let mut cursor=0;
        loop {
            tokio::select!{
                batch=s.app.events(&key,cursor,true)=>{
                    let Ok(batch)=batch else{break};cursor=batch.cursor;
                    for event in batch.events {
                        if event.kind() == Some(EventKind::Chat) {
                            let Ok(payload) = serde_json::to_string(&event.body) else {
                                return;
                            };
                            if !send(&mut sock, Message::Text(payload.into())).await {
                                return;
                            }
                        }
                    }
                }
                msg=sock.recv()=>match msg {
                    Some(Ok(Message::Text(raw)))=>{
                        let Ok(item)=serde_json::from_str::<Chat>(&raw) else{break};
                        let Ok(profile)=s.app.profile(&key).await else{break};
                        let Some(room)=profile.lobby.and_then(|l|l.match_id) else{break};
                        if halcyon_platform::PublicMatches::match_chat(&*s,&key,room,item.message).await.is_err(){break}
                    }
                    Some(Ok(Message::Ping(_)|Message::Pong(_)))=>{},
                    _=>break
                }
            }
        }
    }).into_response())
}
