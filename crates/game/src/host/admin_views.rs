use crate::room::Combat;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub(crate) fn value(dto: impl Serialize) -> Value {
    serde_json::to_value(dto).expect("room response uses serializable protocol fields")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomPhase {
    Allocated,
    HeroSelect,
    Loading,
    Running,
    Ending,
    Ended,
}
impl RoomPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allocated => "allocated",
            Self::HeroSelect => "hero_select",
            Self::Loading => "loading",
            Self::Running => "running",
            Self::Ending => "ending",
            Self::Ended => "ended",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomEndReason {
    Completed,
    Dodged,
    AdminTerminated,
    Error,
}

impl RoomEndReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Dodged => "dodged",
            Self::AdminTerminated => "admin_terminated",
            Self::Error => "error",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TickLatencyReport {
    pub count: u64,
    pub total_us: u64,
    pub max_us: u64,
    pub missed_deadlines: u64,
    pub over40ms: u64,
    pub recent_sample_count: usize,
    pub p99_us: Option<u64>,
    pub stages: TickStages,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TickStages {
    pub wake_delay: TickStageReport,
    pub lock_wait: TickStageReport,
    pub room_work: TickStageReport,
}

#[derive(Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TickStageReport {
    pub total_us: u64,
    pub max_us: u64,
    pub over40ms: u64,
    pub dominant_over40ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventPage<'a> {
    pub items: &'a [RoomEvent],
    pub has_more: bool,
    pub next_after: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Termination {
    pub match_id: Uuid,
    pub requested_at: String,
    pub requested_by: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EventKind {
    PhaseChanged,
    AdminAction,
    Connection,
    Protocol,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RoomEvent {
    pub seq: usize,
    pub at: String,
    pub kind: EventKind,
    pub message: String,
    #[serde(flatten)]
    pub detail: EventDetail,
}
#[derive(Clone, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub(crate) enum EventDetail {
    Phase {},
    Admin {
        actor: String,
    },
    Connection {
        player_id: Uuid,
        channel: Channel,
        generation: Option<u64>,
        #[serde(flatten)]
        opcode: Option<EventOpcode>,
    },
    Action {
        player_id: Uuid,
        #[serde(flatten)]
        opcode: EventOpcode,
    },
    DraftDelivery {
        seat: usize,
        generation: u64,
        stage: DraftDeliveryStage,
        opcodes: Vec<EventOpcode>,
        message_count: usize,
        wire_bytes: usize,
        fingerprint: DraftFingerprint,
    },
    ReplayStopped {
        generation: u64,
        tick: u64,
        reason: ReplayStopReason,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReplayStopReason {
    UnmappedBuffInstance,
    BatchByteLimit,
    MatchByteLimit,
    QueueCapacity,
    WriterClosed,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DraftDeliveryStage {
    Setup,
    Refresh,
    Ready,
    Selection,
    Countdown,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftFingerprint {
    pub normalized_sha256: String,
    pub frames: Vec<DraftFrameFingerprint>,
    pub roster: Option<DraftRosterFingerprint>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftFrameFingerprint {
    pub index: usize,
    #[serde(flatten)]
    pub opcode: EventOpcode,
    pub body_bytes: usize,
    pub normalized_sha256: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftRosterFingerprint {
    pub remaining_seconds: f32,
    pub allotted_seconds: f32,
    pub slots: Vec<DraftSlotFingerprint>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftSlotFingerprint {
    pub slot: u8,
    pub team: u8,
    pub template: u16,
    pub skin: u32,
    pub selected: u8,
    pub locked: u8,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventOpcode {
    opcode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    opcode_name: Option<halcyon_protocol::Opcode>,
}

impl From<u16> for EventOpcode {
    fn from(raw: u16) -> Self {
        Self {
            opcode: format!("0x{raw:04X}"),
            opcode_name: halcyon_protocol::Opcode::try_from(raw).ok(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Channel {
    Control,
    Game,
}
impl Channel {
    pub fn for_game(game: bool) -> Self {
        if game { Self::Game } else { Self::Control }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomSummary {
    pub id: Uuid,
    pub queue: String,
    pub phase: RoomPhase,
    pub created_at: String,
    pub phase_since: String,
    pub ended_at: Option<String>,
    pub end_reason: Option<&'static str>,
    pub human_players: usize,
    pub bot_players: usize,
    pub pool_id: Option<Uuid>,
    pub tick_latency: TickLatencyReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difficulty: Option<halcyon_data::BotDifficulty>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participants: Option<Vec<RoomParticipant>>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomParticipant {
    pub slot: usize,
    pub team: u8,
    pub player_id: Option<Uuid>,
    pub home_instance_id: Option<Uuid>,
    pub bot_profile: Option<&'static str>,
    pub display_name: String,
    pub hero: String,
    pub locked: bool,
    pub control_connected: bool,
    pub game_connected: bool,
    pub last_event_at: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResultReport<'a> {
    pub reason: &'a str,
    pub surrendered_team: Option<usize>,
    pub winner: Option<u8>,
    pub ticks: u64,
    pub dodgers: Vec<Uuid>,
    pub deserters: Vec<Uuid>,
    pub players: BTreeMap<Uuid, PlayerResult<'a>>,
    pub teams: &'a [halcyon_sim::TeamScore; 2],
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlayerResult<'a> {
    #[serde(flatten)]
    pub score: &'a halcyon_sim::PlayerScore,
    #[serde(flatten)]
    pub combat: &'a Combat,
    pub team: u8,
    pub victory: Option<bool>,
    pub dodged: bool,
    pub afk: bool,
    pub hero: &'a str,
    pub gold: u32,
    pub item_templates: Vec<u32>,
    pub level: u8,
    pub xp: f32,
}

#[cfg(test)]
mod opcode_tests {
    use super::*;
    use crate::Opcode;

    #[test]
    fn room_events_keep_hex_ids_and_publish_registered_names() {
        let action = |raw| {
            value(EventDetail::Action {
                player_id: Uuid::nil(),
                opcode: EventOpcode::from(raw),
            })
        };
        let event = action(Opcode::ModifyCooldown.raw());
        assert_eq!(event["opcode"], "0x0428");
        assert_eq!(event["opcodeName"], "ActionModifyCooldown");
        let extension = action(u16::MAX);
        assert_eq!(extension["opcode"], "0xFFFF");
        assert!(extension.get("opcodeName").is_none());
        let connection = value(EventDetail::Connection {
            player_id: Uuid::nil(),
            channel: Channel::Control,
            generation: None,
            opcode: None,
        });
        assert!(connection.get("opcode").is_none() && connection.get("opcodeName").is_none());
    }
}
