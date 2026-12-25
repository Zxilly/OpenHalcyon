//! Typed decoders and encoders for 5v5 draft actions (`0x045D`–`0x046B`)
//! and Ranked Ban/Pick/Swap draft state snapshots (`0x045B`).

use crate::codec::{fixed_body, invalid};
use crate::{AndroidLayout, DraftHeroChoice, Message, Opcode, wire_opcode};
use binrw::{BinRead, BinWrite};
use serde::{Deserialize, Serialize};
use std::io::{self, Cursor, Read, Seek, Write};

/// Wire lane/position preference (`0x0461`), preserving the client's 1-byte wire codes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, BinRead, BinWrite)]
#[brw(big, repr = u8)]
#[repr(u8)]
pub enum DraftPosition {
    Top = 0,
    Jungle = 1,
    Mid = 2,
    Bot = 3,
    Carry = 4,
    Captain = 5,
}

impl DraftPosition {
    pub const fn from_wire(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Top),
            1 => Some(Self::Jungle),
            2 => Some(Self::Mid),
            3 => Some(Self::Bot),
            4 => Some(Self::Carry),
            5 => Some(Self::Captain),
            _ => None,
        }
    }

    pub const fn to_wire(self) -> u8 {
        self as u8
    }
}

/// Wire build-path preference (`0x0462`: Weapon / Crystal / Utility).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, BinRead, BinWrite)]
#[brw(big, repr = u8)]
#[repr(u8)]
pub enum DraftBuildPath {
    Weapon = 0,
    Crystal = 1,
    Utility = 2,
}

impl DraftBuildPath {
    pub const fn from_wire(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Weapon),
            1 => Some(Self::Crystal),
            2 => Some(Self::Utility),
            _ => None,
        }
    }

    pub const fn to_wire(self) -> u8 {
        self as u8
    }
}

/// Closed vocabulary for C->S / echoed draft protocol messages (`0x045D`–`0x046B`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum DraftAction {
    /// `0x045D`: select/cycle team or roster slot (`u32 BE`, low byte carries 1-based slot/team).
    SelectSlotOrTeam { slot: u8 },
    /// `0x045E`: hover/select hero template (`u32 BE hero_id`, `u16 BE flags`).
    SelectHero { hero_id: u32, flags: u16 },
    /// `0x045E`: native hero and skin words, optionally followed by six padding bytes.
    SelectHeroWithSkin {
        hero_id: u32,
        skin_id: u32,
        padding: Option<[u8; 6]>,
    },
    /// `0x045F`: select skin hash (`u32 BE skin_id`, `u16 BE flags`).
    SelectSkin { skin_id: u32, flags: u16 },
    /// `0x0460`: select role/selector byte (`u8`).
    SelectRole { selector: u8 },
    /// `0x0461`: select lane/position (`None` for `0xFF` clear).
    SelectPosition { position: Option<DraftPosition> },
    /// `0x0462`: select build path (`None` for `0xFF` clear).
    SelectBuildPath { build_path: Option<DraftBuildPath> },
    /// `0x0463`: lock currently hovered hero pick (`u8`).
    LockHero { confirm: u8 },
    /// `0x0464`: hover/select hero template to ban (`u32 BE hero_id`, `0` clears).
    SelectBan { hero_id: u32 },
    /// `0x0465`: confirm/lock active ban (`u8`).
    ConfirmBan { confirm: u8 },
    /// `0x0466`: skip active ban turn (`u32 LE flags`, meaning unknown).
    ///
    /// Unlike every other draft word, the native sender `0x82648c` stores its operand
    /// without a byte swap.
    SkipBan { flags: u32 },
    /// `0x0467`: propose hero swap (`[requester_seat, target_seat]`).
    SwapRequest { first: u8, second: u8 },
    /// `0x0468`: respond to pending hero swap (`[actor_seat, partner_seat]`).
    SwapResponse { first: u8, second: u8 },
    /// `0x0469`: cancel or secondary swap control (`[first, second]`).
    SwapCancel { first: u8, second: u8 },
    /// `0x046A`: decline or auxiliary draft option (`[first, second]`).
    SwapDecline { first: u8, second: u8 },
    /// `0x046B`: draft ready / phase control byte (`u8`).
    ReadyControl { control: u8 },
}

#[derive(BinRead, BinWrite)]
#[brw(big)]
struct DraftWordPayload {
    word: u32,
}

/// `0x0466` payload. The client copies the word in host order, so it is little-endian.
#[derive(BinRead, BinWrite)]
#[brw(little)]
struct DraftSkipBanPayload {
    flags: u32,
}

#[derive(BinRead, BinWrite)]
#[brw(big)]
struct DraftHeroSkinPayload {
    id: u32,
    flags: u16,
}

#[derive(BinRead, BinWrite)]
#[brw(big)]
struct DraftHeroWithSkinPayload {
    hero_id: u32,
    skin_id: u32,
}

pub(crate) const HERO_WITH_SKIN_LEN: usize = 8;
const HERO_WITH_FLAGS_LEN: usize = 6;

#[derive(BinRead, BinWrite)]
#[brw(big)]
struct DraftBytePayload {
    value: u8,
}

#[derive(BinRead, BinWrite)]
#[brw(big)]
struct DraftPairPayload {
    first: u8,
    second: u8,
}

fn accepts_body_len(opcode: u16, actual: usize, fallback_body: usize) -> Option<usize> {
    let body_bytes = match AndroidLayout::for_opcode(opcode) {
        AndroidLayout::Fixed { frame_bytes } => frame_bytes.checked_sub(4)?,
        _ => fallback_body,
    };
    let padded_bytes = (body_bytes + 2).next_multiple_of(8) - 2;
    (actual == body_bytes || actual == padded_bytes).then_some(body_bytes)
}

fn read_prefix<T>(body: &[u8]) -> Option<T>
where
    T: for<'a> BinRead<Args<'a> = ()>,
{
    T::read_be(&mut Cursor::new(body)).ok()
}

fn encode_padded_6<T>(opcode: Opcode, payload: &T) -> Message
where
    T: for<'a> BinWrite<Args<'a> = ()>,
{
    let mut body = [0u8; 6];
    let mut writer = Cursor::new(&mut body[..]);
    payload
        .write_be(&mut writer)
        .expect("draft action fits 6-byte wire frame");
    Message::known(opcode, body)
}

impl Message {
    pub fn draft_action(&self) -> Option<DraftAction> {
        DraftAction::decode(self)
    }
}

impl DraftAction {
    /// Resolve both observed hero selection layouts without interpreting skin bits as flags.
    pub fn hero_selection(self) -> Option<(u32, DraftHeroChoice)> {
        match self {
            Self::SelectHero { hero_id, flags } => Some((hero_id, DraftHeroChoice::Flags(flags))),
            Self::SelectHeroWithSkin {
                hero_id, skin_id, ..
            } => Some((hero_id, DraftHeroChoice::Skin(skin_id))),
            _ => None,
        }
    }

    pub fn decode(message: &Message) -> Option<Self> {
        Self::decode_raw(message.opcode, &message.body)
    }

    pub fn decode_raw(opcode: u16, body: &[u8]) -> Option<Self> {
        match opcode {
            wire_opcode::DraftSelectTeamOrSlot
                if accepts_body_len(opcode, body.len(), 4).is_some() =>
            {
                let payload: DraftWordPayload = read_prefix(body)?;
                Some(Self::SelectSlotOrTeam {
                    slot: (payload.word & 0xff) as u8,
                })
            }
            wire_opcode::DraftSelectHero if body.len() == HERO_WITH_FLAGS_LEN => {
                let payload: DraftHeroSkinPayload = read_prefix(body)?;
                Some(Self::SelectHero {
                    hero_id: payload.id,
                    flags: payload.flags,
                })
            }
            wire_opcode::DraftSelectHero => {
                let (payload, tail): (DraftHeroWithSkinPayload, _) =
                    fixed_body::read_with_padding(body, HERO_WITH_SKIN_LEN).ok()?;
                Some(Self::SelectHeroWithSkin {
                    hero_id: payload.hero_id,
                    skin_id: payload.skin_id,
                    padding: match tail {
                        [] => None,
                        bytes => Some(bytes.try_into().ok()?),
                    },
                })
            }
            wire_opcode::DraftSelectSkin if matches!(body.len(), 4 | 6 | 8) => {
                if body.len() >= 6 {
                    let payload: DraftHeroSkinPayload = read_prefix(body)?;
                    Some(Self::SelectSkin {
                        skin_id: payload.id,
                        flags: payload.flags,
                    })
                } else {
                    let payload: DraftWordPayload = read_prefix(body)?;
                    Some(Self::SelectSkin {
                        skin_id: payload.word,
                        flags: 0,
                    })
                }
            }
            wire_opcode::DraftSelectRole if accepts_body_len(opcode, body.len(), 1).is_some() => {
                let payload: DraftBytePayload = read_prefix(body)?;
                Some(Self::SelectRole {
                    selector: payload.value,
                })
            }
            wire_opcode::DraftSelectPosition
                if accepts_body_len(opcode, body.len(), 1).is_some() =>
            {
                let payload: DraftBytePayload = read_prefix(body)?;
                let position = if payload.value == u8::MAX {
                    None
                } else {
                    Some(DraftPosition::from_wire(payload.value)?)
                };
                Some(Self::SelectPosition { position })
            }
            wire_opcode::DraftSelectBuildPath
                if accepts_body_len(opcode, body.len(), 1).is_some() =>
            {
                let payload: DraftBytePayload = read_prefix(body)?;
                let build_path = if payload.value == u8::MAX {
                    None
                } else {
                    Some(DraftBuildPath::from_wire(payload.value)?)
                };
                Some(Self::SelectBuildPath { build_path })
            }
            wire_opcode::DraftLockHero if accepts_body_len(opcode, body.len(), 1).is_some() => {
                let payload: DraftBytePayload = read_prefix(body)?;
                Some(Self::LockHero {
                    confirm: payload.value,
                })
            }
            wire_opcode::DraftSelectBan if accepts_body_len(opcode, body.len(), 4).is_some() => {
                let payload: DraftWordPayload = read_prefix(body)?;
                Some(Self::SelectBan {
                    hero_id: payload.word,
                })
            }
            wire_opcode::DraftConfirmBan if accepts_body_len(opcode, body.len(), 1).is_some() => {
                let payload: DraftBytePayload = read_prefix(body)?;
                Some(Self::ConfirmBan {
                    confirm: payload.value,
                })
            }
            wire_opcode::DraftSkipBan if accepts_body_len(opcode, body.len(), 4).is_some() => {
                let payload: DraftSkipBanPayload = read_prefix(body)?;
                Some(Self::SkipBan {
                    flags: payload.flags,
                })
            }
            wire_opcode::DraftSwapRequest if accepts_body_len(opcode, body.len(), 2).is_some() => {
                let payload: DraftPairPayload = read_prefix(body)?;
                Some(Self::SwapRequest {
                    first: payload.first,
                    second: payload.second,
                })
            }
            wire_opcode::DraftSwapResponse if accepts_body_len(opcode, body.len(), 2).is_some() => {
                let payload: DraftPairPayload = read_prefix(body)?;
                Some(Self::SwapResponse {
                    first: payload.first,
                    second: payload.second,
                })
            }
            wire_opcode::DraftSwapCancel if accepts_body_len(opcode, body.len(), 2).is_some() => {
                let payload: DraftPairPayload = read_prefix(body)?;
                Some(Self::SwapCancel {
                    first: payload.first,
                    second: payload.second,
                })
            }
            wire_opcode::DraftSwapDecline if accepts_body_len(opcode, body.len(), 2).is_some() => {
                let payload: DraftPairPayload = read_prefix(body)?;
                Some(Self::SwapDecline {
                    first: payload.first,
                    second: payload.second,
                })
            }
            wire_opcode::DraftReadyControl if accepts_body_len(opcode, body.len(), 1).is_some() => {
                let payload: DraftBytePayload = read_prefix(body)?;
                Some(Self::ReadyControl {
                    control: payload.value,
                })
            }
            _ => None,
        }
    }

    pub fn encode(self) -> Message {
        match self {
            Self::SelectSlotOrTeam { slot } => encode_padded_6(
                Opcode::DraftSelectTeamOrSlot,
                &DraftWordPayload {
                    word: u32::from(slot),
                },
            ),
            Self::SelectHero { hero_id, flags } => encode_padded_6(
                Opcode::DraftSelectHero,
                &DraftHeroSkinPayload { id: hero_id, flags },
            ),
            Self::SelectHeroWithSkin {
                hero_id,
                skin_id,
                padding,
            } => fixed_body::message_with_padding(
                Opcode::DraftSelectHero,
                &DraftHeroWithSkinPayload { hero_id, skin_id },
                HERO_WITH_SKIN_LEN,
                padding.as_ref().map_or(&[][..], |bytes| &bytes[..]),
            )
            .expect("hero selection has zero or six padding bytes"),
            Self::SelectSkin { skin_id, flags } => encode_padded_6(
                Opcode::DraftSelectSkin,
                &DraftHeroSkinPayload { id: skin_id, flags },
            ),
            Self::SelectRole { selector } => encode_padded_6(
                Opcode::DraftSelectRole,
                &DraftBytePayload { value: selector },
            ),
            Self::SelectPosition { position } => encode_padded_6(
                Opcode::DraftSelectPosition,
                &DraftBytePayload {
                    value: position.map_or(u8::MAX, DraftPosition::to_wire),
                },
            ),
            Self::SelectBuildPath { build_path } => encode_padded_6(
                Opcode::DraftSelectBuildPath,
                &DraftBytePayload {
                    value: build_path.map_or(u8::MAX, DraftBuildPath::to_wire),
                },
            ),
            Self::LockHero { confirm } => {
                encode_padded_6(Opcode::DraftLockHero, &DraftBytePayload { value: confirm })
            }
            Self::SelectBan { hero_id } => {
                encode_padded_6(Opcode::DraftSelectBan, &DraftWordPayload { word: hero_id })
            }
            Self::ConfirmBan { confirm } => encode_padded_6(
                Opcode::DraftConfirmBan,
                &DraftBytePayload { value: confirm },
            ),
            Self::SkipBan { flags } => {
                encode_padded_6(Opcode::DraftSkipBan, &DraftSkipBanPayload { flags })
            }
            Self::SwapRequest { first, second } => encode_padded_6(
                Opcode::DraftSwapRequest,
                &DraftPairPayload { first, second },
            ),
            Self::SwapResponse { first, second } => encode_padded_6(
                Opcode::DraftSwapResponse,
                &DraftPairPayload { first, second },
            ),
            Self::SwapCancel { first, second } => {
                encode_padded_6(Opcode::DraftSwapCancel, &DraftPairPayload { first, second })
            }
            Self::SwapDecline { first, second } => encode_padded_6(
                Opcode::DraftSwapDecline,
                &DraftPairPayload { first, second },
            ),
            Self::ReadyControl { control } => encode_padded_6(
                Opcode::DraftReadyControl,
                &DraftBytePayload { value: control },
            ),
        }
    }
}

/// Phase byte at `+2132` of Ranked Ban/Pick/Swap `0x045B` snapshots.
///
/// `libGameKindred.so` copies the snapshot to draft UI `+0x1e8` (`0xacb7f8`) and
/// compares `[ui + 0xa3c]` against these values at `0xacb9d4`, `0xacba94`,
/// `0xaccb2c`, `0xaccb6c` and `0xaccb98`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, BinRead, BinWrite)]
#[brw(big, repr = u8)]
#[repr(u8)]
pub enum RankedDraftPhase {
    Ban = 1,
    Pick = 2,
    Swap = 3,
    Complete = 4,
}

impl RankedDraftPhase {
    pub const fn from_wire(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Ban),
            2 => Some(Self::Pick),
            3 => Some(Self::Swap),
            4 => Some(Self::Complete),
            _ => None,
        }
    }

    pub const fn to_wire(self) -> u8 {
        self as u8
    }
}

/// Per-seat row inside the 2134-byte Ranked draft snapshot (`0x045B`, 166B stride from `+264`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RankedDraftSeat {
    pub present: bool,
    pub seat_index: u8,
    pub selected: bool,
    pub locked: bool,
    pub position: u8,
    pub build_path: u8,
    pub team: u8,
    pub actor_wire_id: u16,
    pub hero_template: u16,
}

impl Default for RankedDraftSeat {
    fn default() -> Self {
        Self {
            present: false,
            seat_index: u8::MAX,
            selected: false,
            locked: false,
            position: u8::MAX,
            build_path: u8::MAX,
            team: 0,
            actor_wire_id: 0xffff,
            hero_template: 0xffff,
        }
    }
}

impl RankedDraftSeat {
    /// Row byte count (`0x82d574`: `add x8, x8, #0xa6`).
    pub const ROW_LEN: usize = 166;
    /// Row `+0`: nonzero when the seat is occupied (`0xacce68`).
    pub const PRESENT_OFFSET: usize = 0;
    /// Row `+3`: pick locked (`0xacb9a4`, UI `+0x10b`).
    pub const LOCKED_OFFSET: usize = 3;
    /// Row `+8`: 1-based team byte (UI `+0x2f8`).
    pub const TEAM_OFFSET: usize = 8;
    /// Row `+9`: BE16 hero template (`0x82d568` swap; mock draft store `0x8fcf70`).
    pub const HERO_TEMPLATE_OFFSET: usize = 9;
    /// Row `+11`: BE16 actor wire id passed to `IsLocalPlayer` (`0xacce70`, `0x8e1218`).
    pub const ACTOR_WIRE_ID_OFFSET: usize = 11;
}

#[derive(Clone, Copy, BinRead, BinWrite)]
#[brw(big)]
struct RankedDraftSeatWire {
    present: u8,
    seat_index: u8,
    selected: u8,
    locked: u8,
    reserved_4: u8,
    position: u8,
    build_path: u8,
    reserved_7: u8,
    team: u8,
    hero_template: u16,
    actor_wire_id: u16,
    reserved_13: [u8; 153],
}

impl From<RankedDraftSeat> for RankedDraftSeatWire {
    fn from(seat: RankedDraftSeat) -> Self {
        Self {
            present: u8::from(seat.present),
            seat_index: seat.seat_index,
            selected: u8::from(seat.selected),
            locked: u8::from(seat.locked),
            reserved_4: 0,
            position: seat.position,
            build_path: seat.build_path,
            reserved_7: 0,
            team: seat.team,
            actor_wire_id: seat.actor_wire_id,
            hero_template: seat.hero_template,
            reserved_13: [0; 153],
        }
    }
}

impl From<RankedDraftSeatWire> for RankedDraftSeat {
    fn from(wire: RankedDraftSeatWire) -> Self {
        Self {
            present: wire.present != 0,
            seat_index: wire.seat_index,
            selected: wire.selected != 0,
            locked: wire.locked != 0,
            position: wire.position,
            build_path: wire.build_path,
            team: wire.team,
            actor_wire_id: wire.actor_wire_id,
            hero_template: wire.hero_template,
        }
    }
}

impl BinRead for RankedDraftSeat {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        _args: Self::Args<'_>,
    ) -> binrw::BinResult<Self> {
        RankedDraftSeatWire::read_options(reader, endian, ()).map(Into::into)
    }
}

impl BinWrite for RankedDraftSeat {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        endian: binrw::Endian,
        _args: Self::Args<'_>,
    ) -> binrw::BinResult<()> {
        RankedDraftSeatWire::from(*self).write_options(writer, endian, ())
    }
}

#[derive(BinRead, BinWrite)]
#[brw(big)]
struct RankedDraftStateWire {
    ban_teams: [u8; 4],
    bans: [u32; 4],
    ban_locked: [u8; 4],
    reserved_seat_words: [[u32; 6]; 10],
    seats: [RankedDraftSeatWire; 10],
    reserved_1924: [u8; 200],
    timer_total_seconds: f32,
    timer_remaining_seconds: f32,
    phase: u8,
    active_turn: u8,
}

/// Authoritative Ranked Ban/Pick/Swap snapshot encoded to `0x045B` (`DraftRosterRanked`, 2134B).
///
/// The receiver `0x82d514` copies 2134 bytes and byte-swaps four BE32 bans at `+4..+20`,
/// ten rows of six BE32 words at `+24..+264`, the BE16 pair at seat row `+9`/`+11`, and
/// BE32 floats at `+2124`/`+2128`. The listener `0xacb7b8` copies the snapshot to draft UI
/// `+0x1e8`, so UI offset `0x1e8 + n` is snapshot byte `n`: ban teams `+0` (`0xacc848`),
/// ban locks `+20` (`0xacc87c`), phase `+2132` and active turn `+2133` (`0xacbaa4`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RankedDraftStatePacket {
    pub phase: RankedDraftPhase,
    /// Ban phase: 1-based ban slot (`0xacc96c` reads `ban_teams[active_turn - 1]`).
    /// Pick phase: 0-based pick index (`0xacbaa8` compares seat row `+162` minus one).
    pub active_turn: u8,
    /// 1-based team that owns each ban slot (`0xacc884` compares it with the local team).
    pub ban_teams: [u8; 4],
    pub bans: [u32; 4],
    pub ban_locked: [bool; 4],
    pub seats: [RankedDraftSeat; 10],
    /// Countdown that the client resynchronizes when it drifts by more than 1 s (`0xacb824`).
    pub timer_remaining_seconds: f32,
    /// Turn duration at `+2124`; the stock draft UI does not read it.
    pub timer_total_seconds: f32,
}

impl BinRead for RankedDraftStatePacket {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        _args: Self::Args<'_>,
    ) -> binrw::BinResult<Self> {
        let pos = reader.stream_position()?;
        let wire = RankedDraftStateWire::read_options(reader, endian, ())?;
        let phase =
            RankedDraftPhase::from_wire(wire.phase).ok_or_else(|| binrw::Error::AssertFail {
                pos: pos + Self::PHASE_OFFSET as u64,
                message: "invalid ranked draft phase".into(),
            })?;
        Ok(Self {
            phase,
            active_turn: wire.active_turn,
            ban_teams: wire.ban_teams,
            bans: wire.bans,
            ban_locked: wire.ban_locked.map(|locked| locked != 0),
            seats: wire.seats.map(Into::into),
            timer_remaining_seconds: wire.timer_remaining_seconds,
            timer_total_seconds: wire.timer_total_seconds,
        })
    }
}

impl BinWrite for RankedDraftStatePacket {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        endian: binrw::Endian,
        _args: Self::Args<'_>,
    ) -> binrw::BinResult<()> {
        RankedDraftStateWire {
            ban_teams: self.ban_teams,
            bans: self.bans,
            ban_locked: self.ban_locked.map(u8::from),
            reserved_seat_words: [[0; 6]; 10],
            seats: self.seats.map(Into::into),
            reserved_1924: [0; 200],
            timer_total_seconds: self.timer_total_seconds,
            timer_remaining_seconds: self.timer_remaining_seconds,
            phase: self.phase.to_wire(),
            active_turn: self.active_turn,
        }
        .write_options(writer, endian, ())
    }
}

impl RankedDraftStatePacket {
    /// Receiver copy length (`0x82d518`: `mov w2, #0x856`).
    pub const BODY_LEN: usize = 2134;
    pub const BAN_SLOTS: usize = 4;
    pub const BAN_TEAMS_OFFSET: usize = 0;
    pub const BANS_OFFSET: usize = 4;
    pub const BAN_LOCKED_OFFSET: usize = 20;
    /// Ten 24-byte rows of six BE32 words (`0x82d59c..0x82d5d0`).
    pub const SEAT_WORDS_OFFSET: usize = 24;
    pub const SEATS_OFFSET: usize = 264;
    pub const TIMER_TOTAL_OFFSET: usize = 2124;
    pub const TIMER_REMAINING_OFFSET: usize = 2128;
    pub const PHASE_OFFSET: usize = 2132;
    pub const ACTIVE_TURN_OFFSET: usize = 2133;

    /// Body offset of `field_offset` inside seat row `seat`.
    pub const fn seat_field_offset(seat: usize, field_offset: usize) -> usize {
        Self::SEATS_OFFSET + seat * RankedDraftSeat::ROW_LEN + field_offset
    }

    pub fn encode(&self) -> Message {
        let mut body = vec![0u8; Self::BODY_LEN];
        let mut writer = Cursor::new(&mut body[..]);
        self.write_be(&mut writer)
            .expect("ranked draft state fits 2134-byte buffer");
        debug_assert_eq!(writer.position(), Self::BODY_LEN as u64);
        Message::known(Opcode::DraftRosterRanked, body)
    }

    pub fn decode(body: &[u8]) -> io::Result<Self> {
        if body.len() != Self::BODY_LEN {
            return Err(invalid("invalid 0x045B ranked draft length"));
        }
        Self::read_be(&mut Cursor::new(body)).map_err(|_| invalid("invalid ranked draft phase"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StaticActionLayout;

    #[test]
    fn draft_select_hero_preserves_flags_or_full_skin_and_transport_tail() {
        use crate::{Fields, spec::Value};
        // The Windows practice and solo logs establish a 14-byte body. Synthetic
        // words and nonzero suffix distinguish both halves of the skin and padding.
        let native = [0, 0, 0, 0xf3, 0x83, 0x99, 0x71, 0x54];
        let extension = [0, 2, 3, 4, 5, 0xf1];
        for padding in [None, Some([0; 6]), Some(extension)] {
            let mut body = native.to_vec();
            if let Some(tail) = padding {
                body.extend(tail);
            }
            let message = Message::known(Opcode::DraftSelectHero, body);
            let action = message.draft_action().unwrap();
            assert_eq!(
                action,
                DraftAction::SelectHeroWithSkin {
                    hero_id: 243,
                    skin_id: 0x8399_7154,
                    padding,
                }
            );
            assert_eq!(action.encode(), message);
            assert!(matches!(
                message.fields(),
                Ok(Fields::HeroSelection {
                    template: 243,
                    choice: DraftHeroChoice::Skin(0x8399_7154)
                })
            ));
            let view = message.spec_view().unwrap();
            assert_eq!(view.padding(), padding.as_slice().as_flattened());
            assert_eq!(
                view.fields().map(|(f, v)| (f.name, v)).collect::<Vec<_>>(),
                [
                    ("hero_id", Value::Unsigned(243)),
                    ("skin_id", Value::Unsigned(0x8399_7154))
                ]
            );
        }
        let legacy = Message::known(Opcode::DraftSelectHero, [0, 0, 0, 0xf3, 0x83, 0x99]);
        let action = legacy.draft_action().unwrap();
        assert_eq!(
            action,
            DraftAction::SelectHero {
                hero_id: 243,
                flags: 0x8399
            }
        );
        assert_eq!(action.encode(), legacy);
        for len in [5, 7, 9, 13, 15] {
            let message = Message::known(Opcode::DraftSelectHero, vec![0x31; len]);
            assert!(message.draft_action().is_none());
            assert!(message.spec_view().is_none());
            assert!(
                matches!(message.fields(), Ok(Fields::Opaque(raw)) if raw == &message.body[..])
            );
        }
    }

    #[test]
    fn skip_ban_flags_use_native_host_order() {
        const NATIVE: [u8; 4] = [0x78, 0x56, 0x34, 0x12];
        const PADDED: [u8; 6] = [0x78, 0x56, 0x34, 0x12, 0, 0];
        let action = DraftAction::SkipBan { flags: 0x1234_5678 };
        assert_eq!(
            DraftAction::decode_raw(wire_opcode::DraftSkipBan, &NATIVE),
            Some(action)
        );
        assert_eq!(
            DraftAction::decode_raw(wire_opcode::DraftSkipBan, &PADDED),
            Some(action)
        );
        assert_eq!(&action.encode().body[..], &PADDED);
    }

    #[test]
    fn draft_actions_roundtrip_all_opcodes_045d_through_046b() {
        let cases = [
            DraftAction::SelectSlotOrTeam { slot: 7 },
            DraftAction::SelectHero {
                hero_id: 141,
                flags: 1,
            },
            DraftAction::SelectSkin {
                skin_id: 0x12345678,
                flags: 2,
            },
            DraftAction::SelectRole { selector: 3 },
            DraftAction::SelectPosition {
                position: Some(DraftPosition::Mid),
            },
            DraftAction::SelectPosition { position: None },
            DraftAction::SelectBuildPath {
                build_path: Some(DraftBuildPath::Crystal),
            },
            DraftAction::SelectBuildPath { build_path: None },
            DraftAction::LockHero { confirm: 1 },
            DraftAction::SelectBan { hero_id: 235 },
            DraftAction::ConfirmBan { confirm: 1 },
            DraftAction::SkipBan { flags: 1 },
            DraftAction::SwapRequest {
                first: 0,
                second: 3,
            },
            DraftAction::SwapResponse {
                first: 3,
                second: 0,
            },
            DraftAction::SwapCancel {
                first: 0,
                second: 3,
            },
            DraftAction::SwapDecline {
                first: 3,
                second: 0,
            },
            DraftAction::ReadyControl { control: 1 },
        ];
        for action in cases {
            let msg = action.encode();
            let decoded = DraftAction::decode(&msg).unwrap_or_else(|| {
                panic!(
                    "failed to decode opcode {:#06x} body {:?}",
                    msg.opcode, msg.body
                )
            });
            assert_eq!(decoded, action);
        }
        assert!(
            DraftAction::decode_raw(wire_opcode::DraftSelectPosition, &[9, 0, 0, 0, 0, 0])
                .is_none()
        );
        assert!(
            DraftAction::decode_raw(wire_opcode::DraftSelectBuildPath, &[9, 0, 0, 0, 0, 0])
                .is_none()
        );
    }

    fn sample_ranked_packet() -> RankedDraftStatePacket {
        let mut seats = [RankedDraftSeat::default(); 10];
        for (i, seat) in seats.iter_mut().enumerate() {
            seat.present = true;
            seat.seat_index = i as u8;
            seat.selected = i < 4;
            seat.locked = i < 2;
            seat.position = (i % 5) as u8;
            seat.build_path = (i % 3) as u8;
            seat.team = u8::from(i >= 5) + 1;
            seat.actor_wire_id = 1500 + i as u16;
            seat.hero_template = if i < 4 { 100 + i as u16 } else { u16::MAX };
        }
        RankedDraftStatePacket {
            phase: RankedDraftPhase::Pick,
            active_turn: 7,
            ban_teams: [1, 2, 1, 2],
            bans: [110, 141, 200, 0],
            ban_locked: [true, true, true, false],
            seats,
            timer_remaining_seconds: 24.5,
            timer_total_seconds: 30.0,
        }
    }

    /// Independent fixture laid out from `libGameKindred.so` offsets, not from the codec.
    fn ranked_wire_fixture() -> Vec<u8> {
        let mut body = vec![0u8; 2134];
        // +0..+4 ban owner teams (0xacc848), +4..+20 BE32 bans (0x82d540),
        // +20..+24 ban locks (0xacb94c).
        body[0..4].copy_from_slice(&[1, 2, 1, 2]);
        for (slot, hero) in [110u32, 141, 200, 0].into_iter().enumerate() {
            body[4 + slot * 4..8 + slot * 4].copy_from_slice(&hero.to_be_bytes());
        }
        body[20..24].copy_from_slice(&[1, 1, 1, 0]);
        for seat in 0..10usize {
            let row = 264 + seat * 166;
            body[row] = 1;
            body[row + 1] = seat as u8;
            body[row + 2] = u8::from(seat < 4);
            body[row + 3] = u8::from(seat < 2);
            body[row + 5] = (seat % 5) as u8;
            body[row + 6] = (seat % 3) as u8;
            body[row + 8] = u8::from(seat >= 5) + 1;
            let hero: u16 = if seat < 4 { 100 + seat as u16 } else { 0xffff };
            // Row +9 hero template (0x8fcf70), row +11 actor id (0xacce70 IsLocalPlayer).
            body[row + 9..row + 11].copy_from_slice(&hero.to_be_bytes());
            body[row + 11..row + 13].copy_from_slice(&(1500 + seat as u16).to_be_bytes());
        }
        body[2124..2128].copy_from_slice(&[0x41, 0xf0, 0x00, 0x00]); // 30.0
        body[2128..2132].copy_from_slice(&[0x41, 0xc4, 0x00, 0x00]); // 24.5
        body[2132] = 2; // phase Pick, [ui + 0xa3c]
        body[2133] = 7; // active turn, [ui + 0xa3d]
        body
    }

    #[test]
    fn ranked_draft_state_045b_matches_native_fixture_and_roundtrips() {
        let packet = sample_ranked_packet();
        let msg = packet.encode();
        assert_eq!(msg.opcode, wire_opcode::DraftRosterRanked);
        assert_eq!(msg.body.len(), RankedDraftStatePacket::BODY_LEN);
        assert_eq!(msg.body, ranked_wire_fixture());
        assert!(StaticActionLayout::for_opcode(msg.opcode).is_some());
        let decoded = RankedDraftStatePacket::decode(&ranked_wire_fixture()).unwrap();
        assert_eq!(decoded, packet);
    }

    #[test]
    fn ranked_draft_state_045b_named_offsets_match_native_reads() {
        type P = RankedDraftStatePacket;
        let body = sample_ranked_packet().encode().body;
        assert_eq!(body[P::BAN_TEAMS_OFFSET..P::BANS_OFFSET], [1, 2, 1, 2]);
        assert_eq!(
            body[P::BANS_OFFSET..P::BANS_OFFSET + 4],
            110u32.to_be_bytes()
        );
        assert_eq!(
            body[P::BAN_LOCKED_OFFSET..P::SEAT_WORDS_OFFSET],
            [1, 1, 1, 0]
        );
        assert!(
            body[P::SEAT_WORDS_OFFSET..P::SEATS_OFFSET]
                .iter()
                .all(|&b| b == 0)
        );
        let hero = P::seat_field_offset(1, RankedDraftSeat::HERO_TEMPLATE_OFFSET);
        let actor = P::seat_field_offset(1, RankedDraftSeat::ACTOR_WIRE_ID_OFFSET);
        // 0x82d568/0x82d570 swap row +0x111 and +0x113 (body 273/275 for seat 0).
        assert_eq!((hero, actor), (264 + 166 + 9, 264 + 166 + 11));
        assert_eq!(body[hero..hero + 2], 101u16.to_be_bytes());
        assert_eq!(body[actor..actor + 2], 1501u16.to_be_bytes());
        assert_eq!(
            body[P::seat_field_offset(9, RankedDraftSeat::TEAM_OFFSET)],
            2
        );
        assert_eq!(
            body[P::TIMER_TOTAL_OFFSET..P::TIMER_REMAINING_OFFSET],
            30.0f32.to_be_bytes()
        );
        assert_eq!(
            body[P::TIMER_REMAINING_OFFSET..P::PHASE_OFFSET],
            24.5f32.to_be_bytes()
        );
        assert_eq!(body[P::PHASE_OFFSET], RankedDraftPhase::Pick.to_wire());
        assert_eq!(body[P::ACTIVE_TURN_OFFSET], 7);
        assert_eq!(P::ACTIVE_TURN_OFFSET + 1, P::BODY_LEN);
        // Draft UI base +0x1e8 maps phase/turn to [x19 + 0xa3c] and [x19 + 0xa3d].
        assert_eq!(0x1e8 + P::PHASE_OFFSET, 0xa3c);
        assert_eq!(0x1e8 + P::ACTIVE_TURN_OFFSET, 0xa3d);
    }

    #[test]
    fn ranked_draft_state_045b_rejects_unknown_phase_and_bad_length() {
        for phase in [0u8, 5, 0xff] {
            let mut body = ranked_wire_fixture();
            body[RankedDraftStatePacket::PHASE_OFFSET] = phase;
            assert!(RankedDraftStatePacket::decode(&body).is_err());
        }
        for phase in [
            RankedDraftPhase::Ban,
            RankedDraftPhase::Pick,
            RankedDraftPhase::Swap,
            RankedDraftPhase::Complete,
        ] {
            assert_eq!(RankedDraftPhase::from_wire(phase.to_wire()), Some(phase));
        }
        assert!(RankedDraftStatePacket::decode(&ranked_wire_fixture()[..2133]).is_err());
    }
}
