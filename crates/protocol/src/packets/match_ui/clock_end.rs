//! World clock, mode variables, match start/end markers, replay manifest/header frames, and spectator timeline controls.

use crate::codec::fixed_body::fixed_packet;
use crate::codec::invalid;
use crate::codec::wire_text::FixedAscii;
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};
use serde::{Deserialize, Serialize};
use std::io::{self, Cursor};

/// `0x041f ModifyGameModeVar`: 8-byte game mode variable assignment (often padded to 14 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct ModifyGameModeVarBody {
    /// Variable key hash/identifier.
    pub key: u32,
    /// Assigned integer value.
    pub value: u32,
}
fixed_packet!(ModifyGameModeVarBody, Opcode::ModifyGameModeVar, 8);

/// `0x0451 SyncWorldClock`: 4-byte authoritative match clock synchronization packet.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct WorldClockBody {
    /// Elapsed world time in seconds.
    pub seconds: f32,
}
fixed_packet!(WorldClockBody, Opcode::SyncWorldClock, 4);

/// `0x0000 ClockSync`: 4-byte heartbeat/clock synchronization packet.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct ClockSyncBody {
    /// Clock value in seconds.
    pub seconds: f32,
}
fixed_packet!(ClockSyncBody, Opcode::ClockSync, 4);

/// Known `0x03f1 EndMatch` completion reason codes, preserving unknown bytes losslessly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, BinRead, BinWrite)]
#[brw(big)]
pub enum EndMatchReason {
    /// Vain crystal shattered (`0`).
    #[brw(magic = 0u8)]
    CrystalShattered,
    /// Match ended by team surrender (`2`).
    #[brw(magic = 2u8)]
    Surrender,
    /// Match ended by score or time limit (`3`).
    #[brw(magic = 3u8)]
    ScoreOrTimeLimit,
    /// Match ended during draft/early termination (`8`).
    #[brw(magic = 8u8)]
    DraftSync,
    /// Uncatalogued match end reason byte.
    Unknown(u8),
}

impl EndMatchReason {
    /// Converts a raw wire byte into [`EndMatchReason`].
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::CrystalShattered,
            2 => Self::Surrender,
            3 => Self::ScoreOrTimeLimit,
            8 => Self::DraftSync,
            other => Self::Unknown(other),
        }
    }

    /// Converts [`EndMatchReason`] into its wire byte.
    #[must_use]
    pub const fn to_wire(self) -> u8 {
        match self {
            Self::CrystalShattered => 0,
            Self::Surrender => 2,
            Self::ScoreOrTimeLimit => 3,
            Self::DraftSync => 8,
            Self::Unknown(other) => other,
        }
    }
}

/// `0x03f1 EndMatch`: 5-byte match result frame (often padded to 6 bytes on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct EndMatchBody {
    /// Winning wire team word (`1` = Left, `2` = Right).
    pub team_word: u32,
    /// Match termination reason code.
    pub reason: EndMatchReason,
}
fixed_packet!(EndMatchBody, Opcode::EndMatch, 5);

/// `0x0452 CrystalShattered`: 0-byte vain-crystal destruction marker frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct CrystalShatteredBody;
fixed_packet!(CrystalShatteredBody, Opcode::CrystalShattered, 0);

/// `0x03ef StartMatch`: 0-byte match start marker frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct StartMatchBody;
fixed_packet!(StartMatchBody, Opcode::StartMatch, 0);

/// Minimum supported spectator timeline playback speed factor (`0.25x`).
pub const MIN_PLAYBACK_SPEED: f32 = 0.25;
/// Maximum supported spectator timeline playback speed factor (`4.0x`).
pub const MAX_PLAYBACK_SPEED: f32 = 4.0;
/// Extension wire opcode carried by [`VgrHeaderFrame`] inside `header.vgr`.
pub const VGR_HEADER_EXTENSION_OPCODE: u16 = 0xff01;
/// Current schema version for [`ReplayManifest`] and [`VgrHeaderFrame`].
pub const REPLAY_FORMAT_VERSION: u16 = 1;

/// Decoded command carried in `0x0475` (`PauseTutorial`).
///
/// The word is the requested state. The client handler `0xc05f68` sets its time scale to
/// `1.0` for zero and `0.0` otherwise, so repeating a command must not flip the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseCommand {
    /// Resume playback/simulation (`0`).
    Resume,
    /// Pause playback/simulation (`1`).
    Pause,
    /// Uncatalogued control word preserved losslessly.
    Unknown(u32),
}

impl PauseCommand {
    /// Converts a raw big-endian control word into [`PauseCommand`].
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::Resume,
            1 => Self::Pause,
            other => Self::Unknown(other),
        }
    }

    /// Converts [`PauseCommand`] into its raw wire word.
    #[must_use]
    pub const fn to_wire(self) -> u32 {
        match self {
            Self::Resume => 0,
            Self::Pause => 1,
            Self::Unknown(other) => other,
        }
    }
}

/// `0x0475 PauseTutorial`: 4-byte pause/resume control packet (6 bytes Blowfish-padded).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct PauseTutorialBody {
    /// Raw control word (`0` = resume, `1` = pause).
    pub state: u32,
}
fixed_packet!(PauseTutorialBody, Opcode::PauseTutorial, 4);

impl PauseTutorialBody {
    /// Constructs a resume (`0`) control frame.
    #[must_use]
    pub const fn resume() -> Self {
        Self { state: 0 }
    }

    /// Constructs a pause (`1`) control frame.
    #[must_use]
    pub const fn pause() -> Self {
        Self { state: 1 }
    }

    /// Constructs from a typed [`PauseCommand`].
    #[must_use]
    pub const fn from_command(command: PauseCommand) -> Self {
        Self {
            state: command.to_wire(),
        }
    }

    /// Returns the typed [`PauseCommand`] for [`Self::state`].
    #[must_use]
    pub const fn command(self) -> PauseCommand {
        PauseCommand::from_wire(self.state)
    }
}

/// `0x0476 SetSimulationSpeed`: 4-byte playback speed multiplier packet (6 bytes Blowfish-padded).
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct SetSimulationSpeedBody {
    /// Playback speed multiplier (valid spectator range: `0.25..=4.0`).
    pub speed: f32,
}
fixed_packet!(SetSimulationSpeedBody, Opcode::SetSimulationSpeed, 4);

impl SetSimulationSpeedBody {
    /// Returns `true` when `speed` is finite and within `0.25..=4.0`.
    #[must_use]
    pub fn is_valid_spectator_speed(self) -> bool {
        self.speed.is_finite() && (MIN_PLAYBACK_SPEED..=MAX_PLAYBACK_SPEED).contains(&self.speed)
    }

    /// Returns `Some(speed)` if finite and within `0.25..=4.0`.
    #[must_use]
    pub fn validated_spectator_speed(self) -> Option<f32> {
        self.is_valid_spectator_speed().then_some(self.speed)
    }

    /// Returns `speed` clamped to `0.25..=4.0`, or `None` if `speed` is non-finite.
    #[must_use]
    pub fn clamped_spectator_speed(self) -> Option<f32> {
        self.speed
            .is_finite()
            .then(|| self.speed.clamp(MIN_PLAYBACK_SPEED, MAX_PLAYBACK_SPEED))
    }
}

/// Unit discriminator byte in `0x0477` (`SetPlayerAsSpectator`) spectator seek payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpectatorSeekUnit {
    /// Target is an authoritative simulation tick (`0`).
    Tick,
    /// Target is IEEE-754 `f32` seconds bits (`1`).
    SecondsFloatBits,
    /// Target is whole milliseconds (`2`).
    Milliseconds,
    /// Uncatalogued mode byte preserved losslessly.
    Unknown(u8),
}

impl SpectatorSeekUnit {
    /// Converts a raw mode byte into [`SpectatorSeekUnit`].
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Tick,
            1 => Self::SecondsFloatBits,
            2 => Self::Milliseconds,
            other => Self::Unknown(other),
        }
    }

    /// Converts [`SpectatorSeekUnit`] into its wire byte.
    #[must_use]
    pub const fn to_wire(self) -> u8 {
        match self {
            Self::Tick => 0,
            Self::SecondsFloatBits => 1,
            Self::Milliseconds => 2,
            Self::Unknown(other) => other,
        }
    }
}

/// Native server-to-client `0x0477 SetPlayerAsSpectator`: actor word and flag byte (5 bytes).
///
/// Receiver `0x82d654`, handler `0xc06eb8`: when `actor` is the local player
/// (`0xbed270`), the client enters or leaves spectator mode (`0xbeab70`). The stock
/// client has no sender for this opcode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct PlayerSpectatorState {
    pub actor: u32,
    /// The client treats every non-zero byte as `true`.
    #[br(map = |raw: u8| raw != 0)]
    #[bw(map = |flag: &bool| u8::from(*flag))]
    pub is_spectator: bool,
}
fixed_packet!(PlayerSpectatorState, Opcode::SetPlayerAsSpectator, 5);

/// `OpenHalcyon` client-to-server timeline seek that reuses `0x0477` (5 bytes, 6 padded).
///
/// Accepted only from observer and playback connections. Never send it to a stock
/// client, which reads the same bytes as [`PlayerSpectatorState`]: `target` becomes an
/// actor id and any `mode` other than ticks turns that player into a spectator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct SetPlayerAsSpectatorBody {
    /// Seek target tick, IEEE-754 `f32` seconds bits, or milliseconds depending on `mode`.
    pub target: u32,
    /// Target unit discriminator (`0` = ticks, `1` = `f32` seconds bits, `2` = milliseconds).
    pub mode: u8,
}
fixed_packet!(SetPlayerAsSpectatorBody, Opcode::SetPlayerAsSpectator, 5);

impl SetPlayerAsSpectatorBody {
    /// Constructs a tick-based seek command (`mode = 0`).
    #[must_use]
    pub const fn seek_tick(tick: u32) -> Self {
        Self {
            target: tick,
            mode: 0,
        }
    }

    /// Constructs a seconds-based seek command (`mode = 1`, IEEE-754 `f32` bits).
    #[must_use]
    pub fn seek_seconds(seconds: f32) -> Self {
        Self {
            target: seconds.to_bits(),
            mode: 1,
        }
    }

    /// Constructs a millisecond-based seek command (`mode = 2`).
    #[must_use]
    pub const fn seek_millis(millis: u32) -> Self {
        Self {
            target: millis,
            mode: 2,
        }
    }

    /// Returns the typed [`SpectatorSeekUnit`] for [`Self::mode`].
    #[must_use]
    pub const fn unit(self) -> SpectatorSeekUnit {
        SpectatorSeekUnit::from_wire(self.mode)
    }

    /// Resolves the seek target into a simulation tick using `tick_hz`, rejecting non-finite or negative values.
    #[must_use]
    pub fn resolve_tick(self, tick_hz: u64) -> Option<u64> {
        if tick_hz == 0 {
            return None;
        }
        match self.unit() {
            SpectatorSeekUnit::Tick => Some(u64::from(self.target)),
            SpectatorSeekUnit::SecondsFloatBits => {
                let seconds = f32::from_bits(self.target);
                if !seconds.is_finite() || seconds < 0.0 {
                    return None;
                }
                let ticks = (f64::from(seconds) * tick_hz as f64).round();
                if !ticks.is_finite() || ticks < 0.0 || ticks > u64::MAX as f64 {
                    return None;
                }
                Some(ticks as u64)
            }
            SpectatorSeekUnit::Milliseconds => {
                Some((u64::from(self.target).saturating_mul(tick_hz)) / 1000)
            }
            SpectatorSeekUnit::Unknown(_) => None,
        }
    }

    /// Resolves the seek target into simulation seconds using `tick_hz`.
    #[must_use]
    pub fn resolve_seconds(self, tick_hz: u64) -> Option<f32> {
        if tick_hz == 0 {
            return None;
        }
        match self.unit() {
            SpectatorSeekUnit::Tick => Some(self.target as f32 / tick_hz as f32),
            SpectatorSeekUnit::SecondsFloatBits => {
                let seconds = f32::from_bits(self.target);
                (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
            }
            SpectatorSeekUnit::Milliseconds => Some(self.target as f32 / 1000.0),
            SpectatorSeekUnit::Unknown(_) => None,
        }
    }
}

/// Typed spectator timeline control commands (`0x0475`, `0x0476`, `0x0477`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpectatorTimelineControl {
    Pause(PauseTutorialBody),
    Speed(SetSimulationSpeedBody),
    Seek(SetPlayerAsSpectatorBody),
}

impl SpectatorTimelineControl {
    /// Decodes a spectator timeline control frame when `opcode` is `0x0475`, `0x0476`, or `0x0477`.
    /// Returns `Ok(None)` for unrelated opcodes, and `Err` when a matching opcode has an invalid body length.
    pub fn decode(opcode: u16, body: &[u8]) -> io::Result<Option<Self>> {
        match Opcode::try_from(opcode) {
            Ok(Opcode::PauseTutorial) => {
                PauseTutorialBody::read_exact_or_padded(body).map(|b| Some(Self::Pause(b)))
            }
            Ok(Opcode::SetSimulationSpeed) => {
                SetSimulationSpeedBody::read_exact_or_padded(body).map(|b| Some(Self::Speed(b)))
            }
            Ok(Opcode::SetPlayerAsSpectator) => {
                SetPlayerAsSpectatorBody::read_exact_or_padded(body).map(|b| Some(Self::Seek(b)))
            }
            _ => Ok(None),
        }
    }

    /// Encodes the control command as a native unpadded [`Message`].
    #[must_use]
    pub fn encode(self) -> Message {
        match self {
            Self::Pause(body) => body.encode(),
            Self::Speed(body) => body.encode(),
            Self::Seek(body) => body.encode(),
        }
    }

    /// Encodes the control command as a Blowfish-aligned zero-padded [`Message`].
    #[must_use]
    pub fn encode_padded(self) -> Message {
        match self {
            Self::Pause(body) => body.encode_padded(),
            Self::Speed(body) => body.encode_padded(),
            Self::Seek(body) => body.encode_padded(),
        }
    }
}

/// Structured `.vgr` header frame emitted as `header.vgr` via `ReplayWriter` (`VGRH`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big, magic = b"VGRH")]
pub struct VgrHeaderFrame {
    /// Header format version (`1`).
    pub version: u16,
    /// Authoritative simulation tick rate in Hz (`20`).
    pub tick_hz: u16,
    /// First simulation tick recorded in this segment.
    pub first_tick: u64,
    /// Recording connection generation for this segment.
    pub generation: u64,
    /// Number of hero participants in the room roster.
    pub participant_count: u8,
    /// Match UUID encoded as 16 raw bytes.
    pub match_id: [u8; 16],
    /// NUL-padded queue identifier (e.g. `5v5_bots_solo`).
    pub queue: FixedAscii<64>,
}

impl VgrHeaderFrame {
    /// Fixed byte length of the serialized [`VgrHeaderFrame`] payload (including `VGRH` magic).
    pub const BODY_LEN: usize = 105;

    /// Serializes this header frame into big-endian bytes.
    pub fn write_bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(Self::BODY_LEN);
        self.write_be(&mut Cursor::new(&mut out))
            .map_err(|_| invalid("failed to encode VGR header frame"))?;
        Ok(out)
    }

    /// Parses a [`VgrHeaderFrame`] from exact big-endian bytes.
    pub fn read_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != Self::BODY_LEN {
            return Err(invalid("unexpected VGR header frame length"));
        }
        Self::read_be(&mut Cursor::new(bytes))
            .map_err(|_| invalid("invalid VGR header frame payload"))
    }

    /// Wraps this header frame inside a [`Message`] tagged with [`VGR_HEADER_EXTENSION_OPCODE`].
    pub fn to_message(&self) -> io::Result<Message> {
        Ok(Message::new(
            VGR_HEADER_EXTENSION_OPCODE,
            self.write_bytes()?,
        ))
    }

    /// Decodes a [`VgrHeaderFrame`] from a [`Message`] tagged with [`VGR_HEADER_EXTENSION_OPCODE`].
    pub fn from_message(message: &Message) -> io::Result<Self> {
        if message.opcode != VGR_HEADER_EXTENSION_OPCODE {
            return Err(invalid("unexpected VGR header record opcode"));
        }
        Self::read_bytes(&message.body)
    }
}

/// Companion JSON manifest filename written alongside recorded `.vgr` chunks.
pub const REPLAY_MANIFEST_FILE: &str = "replay_manifest.json";

/// Redacted participant summary stored in [`ReplayManifest`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayParticipantSummary {
    pub slot: u8,
    pub team: u8,
    pub hero: String,
    pub skin: u32,
    pub bot: bool,
}

/// Per-chunk index metadata stored in [`ReplayManifest`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayChunkMetadata {
    pub index: u64,
    #[serde(alias = "fileName")]
    pub file_name: String,
    pub complete: bool,
    pub bytes: u64,
    #[serde(alias = "firstTick")]
    pub first_tick: u64,
    #[serde(alias = "lastTick")]
    pub last_tick: u64,
    #[serde(alias = "recordCount")]
    pub record_count: u64,
}

/// Companion JSON manifest (`replay_manifest.json`) describing a recorded `.vgr` match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayManifest {
    #[serde(default = "default_replay_version")]
    pub version: u16,
    #[serde(alias = "matchId")]
    pub match_id: String,
    pub queue: String,
    #[serde(alias = "startedAt")]
    pub started_at: String,
    #[serde(alias = "chunkCount")]
    pub chunk_count: u64,
    #[serde(alias = "durationTicks")]
    pub duration_ticks: u64,
    #[serde(alias = "totalBytes")]
    pub total_bytes: u64,
    #[serde(default)]
    pub participants: Vec<ReplayParticipantSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chunks: Vec<ReplayChunkMetadata>,
}

const fn default_replay_version() -> u16 {
    REPLAY_FORMAT_VERSION
}

impl Message {
    /// The Android spectator-exit wrapper writes one zero operand before block padding.
    pub fn is_spectator_exit(&self) -> bool {
        Self::is_spectator_exit_frame(self.opcode, &self.body)
    }

    pub fn is_spectator_exit_frame(opcode: u16, body: &[u8]) -> bool {
        opcode == Opcode::SpectatorExitMatchRequest.raw() && (body == [0] || body == [0; 6])
    }

    /// Decodes a spectator timeline control frame (`0x0475`, `0x0476`, `0x0477`), if applicable.
    pub fn spectator_timeline_control(&self) -> io::Result<Option<SpectatorTimelineControl>> {
        SpectatorTimelineControl::decode(self.opcode, &self.body)
    }

    pub fn clock(time: f32) -> Self {
        ClockSyncBody { seconds: time }.encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_clock_sync_and_mode_var_roundtrip() {
        let clock = WorldClockBody { seconds: 42.25 };
        assert_eq!(clock.encode().body, 42.25f32.to_be_bytes());
        assert_eq!(
            WorldClockBody::read_exact(&clock.encode().body).ok(),
            Some(clock)
        );

        let sync = ClockSyncBody { seconds: 7.5 };
        assert_eq!(
            ClockSyncBody::read_exact(&sync.encode().body).ok(),
            Some(sync)
        );

        let mode_var = ModifyGameModeVarBody {
            key: 0x1234_5678,
            value: 5,
        };
        let mode_msg = mode_var.encode_padded();
        assert_eq!(mode_msg.body.len(), 14);
        assert_eq!(
            ModifyGameModeVarBody::read_padded_zero(&mode_msg.body).ok(),
            Some(mode_var)
        );
    }

    #[test]
    fn end_match_and_start_match_markers_roundtrip() {
        let end = EndMatchBody {
            team_word: 2,
            reason: EndMatchReason::ScoreOrTimeLimit,
        };
        assert_eq!(end.encode_padded().body, [0, 0, 0, 2, 3, 0]);
        assert_eq!(
            EndMatchBody::read_padded_zero(&end.encode_padded().body).ok(),
            Some(end)
        );

        let unknown_end = EndMatchBody {
            team_word: 1,
            reason: EndMatchReason::Unknown(99),
        };
        assert_eq!(
            EndMatchBody::read_padded_zero(&unknown_end.encode_padded().body).ok(),
            Some(unknown_end)
        );

        assert!(CrystalShatteredBody.encode().body.is_empty());
        assert!(StartMatchBody.encode().body.is_empty());
        assert_eq!(
            CrystalShatteredBody::read_exact(&[]).ok(),
            Some(CrystalShatteredBody)
        );
    }

    #[test]
    fn native_spectator_state_is_an_actor_and_a_flag() {
        for (is_spectator, flag) in [(false, 0), (true, 1)] {
            let state = PlayerSpectatorState {
                actor: 1500,
                is_spectator,
            };
            let message = state.encode();
            assert!(message.is(Opcode::SetPlayerAsSpectator));
            assert_eq!(message.body, [0, 0, 0x05, 0xdc, flag]);
            assert_eq!(
                PlayerSpectatorState::read_exact(&message.body).unwrap(),
                state
            );
        }
        // The native receiver compares the byte with zero, not with one.
        let state = PlayerSpectatorState::read_exact(&[0, 0, 0x05, 0xdc, 0x80]).unwrap();
        assert!(state.is_spectator);
    }

    #[test]
    fn a_seek_sent_to_a_stock_client_would_be_a_spectator_toggle() {
        let native = |seek: SetPlayerAsSpectatorBody| {
            PlayerSpectatorState::read_exact(&seek.encode().body).unwrap()
        };
        assert_eq!(
            native(SetPlayerAsSpectatorBody {
                target: 1500,
                mode: SpectatorSeekUnit::Milliseconds.to_wire(),
            }),
            PlayerSpectatorState {
                actor: 1500,
                is_spectator: true,
            }
        );
        assert!(!native(SetPlayerAsSpectatorBody::seek_tick(1500)).is_spectator);
    }

    #[test]
    fn spectator_timeline_controls_and_vgr_header_roundtrip() {
        let pause = PauseTutorialBody::pause();
        assert_eq!(pause.command(), PauseCommand::Pause);
        assert_eq!(pause.encode().body, [0, 0, 0, 1]);
        assert_eq!(pause.encode_padded().body, [0, 0, 0, 1, 0, 0]);
        assert_eq!(
            pause.encode_padded().spectator_timeline_control().unwrap(),
            Some(SpectatorTimelineControl::Pause(pause))
        );
        let unknown_pause = PauseTutorialBody { state: 99 };
        assert_eq!(unknown_pause.command(), PauseCommand::Unknown(99));

        let speed = SetSimulationSpeedBody { speed: 2.5 };
        assert!(speed.is_valid_spectator_speed());
        assert_eq!(speed.validated_spectator_speed(), Some(2.5));
        assert_eq!(speed.encode_padded().body.len(), 6);
        assert_eq!(
            speed.encode_padded().spectator_timeline_control().unwrap(),
            Some(SpectatorTimelineControl::Speed(speed))
        );
        assert!(!SetSimulationSpeedBody { speed: 0.1 }.is_valid_spectator_speed());
        assert!(!SetSimulationSpeedBody { speed: 4.5 }.is_valid_spectator_speed());
        assert!(!SetSimulationSpeedBody { speed: f32::NAN }.is_valid_spectator_speed());
        assert_eq!(
            SetSimulationSpeedBody {
                speed: f32::INFINITY
            }
            .clamped_spectator_speed(),
            None
        );

        let seek_tick = SetPlayerAsSpectatorBody::seek_tick(120);
        assert_eq!(seek_tick.unit(), SpectatorSeekUnit::Tick);
        assert_eq!(seek_tick.resolve_tick(20), Some(120));
        assert_eq!(seek_tick.resolve_seconds(20), Some(6.0));
        assert_eq!(seek_tick.encode().body, [0, 0, 0, 120, 0]);
        assert_eq!(seek_tick.encode_padded().body, [0, 0, 0, 120, 0, 0]);
        assert_eq!(
            seek_tick
                .encode_padded()
                .spectator_timeline_control()
                .unwrap(),
            Some(SpectatorTimelineControl::Seek(seek_tick))
        );

        let seek_secs = SetPlayerAsSpectatorBody::seek_seconds(12.5);
        assert_eq!(seek_secs.unit(), SpectatorSeekUnit::SecondsFloatBits);
        assert_eq!(seek_secs.resolve_tick(20), Some(250));
        assert_eq!(seek_secs.resolve_seconds(20), Some(12.5));

        let seek_ms = SetPlayerAsSpectatorBody::seek_millis(1500);
        assert_eq!(seek_ms.unit(), SpectatorSeekUnit::Milliseconds);
        assert_eq!(seek_ms.resolve_tick(20), Some(30));

        let unknown_seek = SetPlayerAsSpectatorBody {
            target: 7,
            mode: 42,
        };
        assert_eq!(unknown_seek.unit(), SpectatorSeekUnit::Unknown(42));
        assert_eq!(unknown_seek.resolve_tick(20), None);
        assert_eq!(
            SetPlayerAsSpectatorBody::read_padded_zero(&unknown_seek.encode_padded().body).unwrap(),
            unknown_seek
        );

        let header = VgrHeaderFrame {
            version: REPLAY_FORMAT_VERSION,
            tick_hz: 20,
            first_tick: 40,
            generation: 3,
            participant_count: 6,
            match_id: [0x11; 16],
            queue: FixedAscii::from_str_trunc("casual_aral"),
        };
        let msg = header.to_message().unwrap();
        assert_eq!(msg.body.len(), VgrHeaderFrame::BODY_LEN);
        assert_eq!(VgrHeaderFrame::from_message(&msg).unwrap(), header);
    }

    #[test]
    fn replay_manifest_serde_roundtrip() {
        let manifest = ReplayManifest {
            version: REPLAY_FORMAT_VERSION,
            match_id: "550e8400-e29b-41d4-a716-446655440000".into(),
            queue: "5v5_bots_solo".into(),
            started_at: "2026-11-21T00:00:00Z".into(),
            chunk_count: 2,
            duration_ticks: 350,
            total_bytes: 4096,
            participants: vec![ReplayParticipantSummary {
                slot: 0,
                team: 0,
                hero: "Ringo".into(),
                skin: 0xf240_ebfe,
                bot: false,
            }],
            chunks: vec![ReplayChunkMetadata {
                index: 0,
                file_name: "00000000.vgr".into(),
                complete: true,
                bytes: 2048,
                first_tick: 0,
                last_tick: 199,
                record_count: 40,
            }],
        };
        let encoded = serde_json::to_string(&manifest).unwrap();
        assert!(encoded.contains("\"match_id\""));
        assert!(encoded.contains("\"chunk_count\""));
        assert!(encoded.contains("\"duration_ticks\""));
        assert!(encoded.contains("\"total_bytes\""));
        let decoded: ReplayManifest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, manifest);
    }
}
