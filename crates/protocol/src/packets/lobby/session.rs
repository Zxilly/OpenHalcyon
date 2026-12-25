//! Admission UUID, scene entry, scene owner confirmation, and PlayerInfo packets.

use super::{encode_bin, read_bin, read_bin_variable, write_bin};
use crate::{FixedAscii, Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io::{self, Read, Seek, SeekFrom, Write};

/// `0x03E8` (`Opcode::RegisterPlayerUuid`, 64B) player UUID admission / notification frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct RegisterPlayerUuidBody {
    pub player_uuid: FixedAscii<64>,
}

impl RegisterPlayerUuidBody {
    pub const BODY_LEN: usize = 64;

    pub fn from_str_trunc(uuid: &str) -> Self {
        Self {
            player_uuid: FixedAscii::from_str_trunc(uuid),
        }
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid RegisterPlayerUuid body")
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::RegisterPlayerUuid, self, Self::BODY_LEN)
    }
}

/// `0x03ED` (`Opcode::PlayerLoadedScene`, 72B native / 78B padded) peer scene-entry notice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct PlayerLoadedSceneBody {
    pub player_name: FixedAscii<64>,
    pub seat: u32,
    pub actor: u32,
}

impl PlayerLoadedSceneBody {
    pub const BODY_LEN: usize = 72;
    pub const PADDED_LEN: usize = 78;

    pub fn new(player_name: &str, seat: u32, actor: u32) -> Self {
        Self {
            player_name: FixedAscii::from_str_trunc(player_name),
            seat,
            actor,
        }
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid PlayerLoadedScene body")
    }

    /// Reads the 72-byte prefix from any `PlayerLoadedScene` body with optional trailing bytes.
    pub fn read_prefix(body: &[u8]) -> io::Result<Self> {
        read_bin_variable(body, "truncated PlayerLoadedScene body")
    }

    /// Reads the 78-byte cipher-padded frame, returning `(body, trailing_pad)`.
    pub fn read_padded(body: &[u8]) -> io::Result<(Self, [u8; 6])> {
        #[derive(BinRead)]
        #[br(big)]
        struct Padded {
            inner: PlayerLoadedSceneBody,
            pad: [u8; 6],
        }
        let parsed: Padded = read_bin(
            body,
            Self::PADDED_LEN,
            "invalid padded PlayerLoadedScene body",
        )?;
        Ok((parsed.inner, parsed.pad))
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::PlayerLoadedScene, self, Self::BODY_LEN)
    }

    pub fn encode_padded(&self) -> Message {
        let mut body = vec![0u8; Self::PADDED_LEN];
        self.write_body(&mut body)
            .expect("PlayerLoadedScene fits padded buffer");
        Message::known(Opcode::PlayerLoadedScene, body)
    }
}

/// `0x0471` (`Opcode::ConfirmSceneOwner`, 5B native / 6B cipher-padded) scene-owner confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct ConfirmSceneOwnerBody {
    pub actor: u32,
    pub flag: u8,
}

impl ConfirmSceneOwnerBody {
    pub const BODY_LEN: usize = 5;
    pub const PADDED_LEN: usize = 6;

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid ConfirmSceneOwner body")
    }

    /// Reads the 5-byte prefix from any `ConfirmSceneOwner` body with optional trailing bytes.
    pub fn read_prefix(body: &[u8]) -> io::Result<Self> {
        read_bin_variable(body, "truncated ConfirmSceneOwner body")
    }

    /// Reads the 6-byte cipher-padded frame, returning `(body, trailing_pad_byte)`.
    pub fn read_padded(body: &[u8]) -> io::Result<(Self, u8)> {
        #[derive(BinRead)]
        #[br(big)]
        struct Padded {
            inner: ConfirmSceneOwnerBody,
            pad: u8,
        }
        let parsed: Padded = read_bin(
            body,
            Self::PADDED_LEN,
            "invalid padded ConfirmSceneOwner body",
        )?;
        Ok((parsed.inner, parsed.pad))
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::ConfirmSceneOwner, self, Self::BODY_LEN)
    }

    pub fn encode_padded(&self) -> Message {
        let mut body = [0u8; Self::PADDED_LEN];
        self.write_body(&mut body)
            .expect("ConfirmSceneOwner fits padded buffer");
        Message::known(Opcode::ConfirmSceneOwner, body)
    }
}

/// Rank-based recall effect selector at offset `208` inside `0x03EE` (`PlayerInfo`).
///
/// CE 4.13.x (`0xc43ae4` + string table `0x271b798`) maps `0..=2` -> `"Effect_Nothing"`,
/// `3` -> `"Effect_Recall_Rank_Gold"`, `4` -> `"Effect_Recall_Rank_Plat"`,
/// `5` -> `"Effect_Recall_Rank_Diamond"`, `6` -> `"Effect_Recall_Rank_VG"`.
/// Unrecognized values roundtrip losslessly via [`Self::Unknown`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecallRank {
    #[default]
    None0,
    None1,
    None2,
    Gold,
    Platinum,
    Diamond,
    Vainglorious,
    Unknown(u8),
}

impl RecallRank {
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::None0,
            1 => Self::None1,
            2 => Self::None2,
            3 => Self::Gold,
            4 => Self::Platinum,
            5 => Self::Diamond,
            6 => Self::Vainglorious,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn wire(self) -> u8 {
        match self {
            Self::None0 => 0,
            Self::None1 => 1,
            Self::None2 => 2,
            Self::Gold => 3,
            Self::Platinum => 4,
            Self::Diamond => 5,
            Self::Vainglorious => 6,
            Self::Unknown(raw) => raw,
        }
    }
}

impl BinRead for RecallRank {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        args: Self::Args<'_>,
    ) -> binrw::BinResult<Self> {
        u8::read_options(reader, endian, args).map(Self::from_wire)
    }
}

impl BinWrite for RecallRank {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        endian: binrw::Endian,
        args: Self::Args<'_>,
    ) -> binrw::BinResult<()> {
        self.wire().write_options(writer, endian, args)
    }
}

/// 172-byte identity & hero summary prefix of `0x03EE` (`Opcode::PlayerInfo`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct PlayerInfoSummaryPrefix {
    pub player_name: FixedAscii<64>,
    pub player_uuid: FixedAscii<64>,
    /// Guild/team logo asset suffix formatted as `"logo_%s"` on the loading card
    /// (`[x19+0x80]`, `0x82998c`/`0x829b38` -> `[player+0x40]` -> `0xbeca10` -> `0xb2e89c`).
    pub logo_tag: FixedAscii<16>,
    /// Guild tag formatted as `"{guild_tag}_{name}"` (`[x19+0x90]`, `0x82991c` -> `[player+0x30]`
    /// -> `0xbec9a0` -> `0xb1266c`). Note `0x03EE` places guild before club (`0x0459` reverses them).
    pub guild_tag: FixedAscii<8>,
    /// Club tag formatted as `"{club_tag}-{name}"` (`[x19+0x98]`, `0x829908` -> `[player+0x20]`
    /// -> `0xbec930` -> `0xb12638`).
    pub club_tag: FixedAscii<8>,
    pub actor_id: u32,
    pub hero_template: u32,
    pub skin_hash: u32,
}

/// Common 216-byte prefix of `0x03EE` (`Opcode::PlayerInfo`).
///
/// CE 4.13.x `0x82bf08` copies a fixed `0xd8` (`216`) bytes; any 6-byte trailer in 222-byte
/// `Full` frames is unconsumed transport alignment padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct PlayerInfoPrefix {
    pub player_name: FixedAscii<64>,
    pub player_uuid: FixedAscii<64>,
    /// Guild/team logo asset suffix (`"logo_%s"`, `0x82998c` -> `0xb2e89c`).
    pub logo_tag: FixedAscii<16>,
    /// Guild tag formatted as `"{guild_tag}_{name}"` (`0x82991c` -> `0xb1266c`).
    pub guild_tag: FixedAscii<8>,
    /// Club tag formatted as `"{club_tag}-{name}"` (`0x829908` -> `0xb12638`).
    pub club_tag: FixedAscii<8>,
    pub actor_id: u32,
    pub hero_template: u32,
    pub skin_hash: u32,
    /// FNV-1a cosmetic hash for `SocialPingPackEquipped` (`0x829a40` -> slot 0, default `0x9241_f10e`).
    pub social_ping_pack_hash: u32,
    /// FNV-1a cosmetic hash for `HatEquipped` (`0x829a58` -> slot 1).
    pub hat_hash: u32,
    /// FNV-1a cosmetic hash for `PlayerTitleEquipped` (`0x829a70` -> slot 2).
    pub title_hash: u32,
    /// FNV-1a cosmetic hash for `PlayerAvatarEquipped` (`0x829a88` -> slot 3).
    pub avatar_hash: u32,
    /// FNV-1a cosmetic hash for `AnnouncerVOPackEquipped` (`0x829aa0` -> slot 4).
    pub announcer_vo_hash: u32,
    /// FNV-1a cosmetic hash for `CharmVOLineEquipped` (`0x829ab8` -> slot 7; wire order `0,1,2,3,4,7,6,5`).
    pub charm_vo_hash: u32,
    /// FNV-1a cosmetic hash for `CharmEmojiEquipped` (`0x829ad0` -> slot 6).
    pub charm_emoji_hash: u32,
    /// FNV-1a cosmetic hash for `CharmAnimationEquipped` (`0x829ae8` -> slot 5).
    pub charm_animation_hash: u32,
    /// Brawl rating (`[x19+0xcc]`, `0xbec198`/`0xbecf20` `sxth`; `-1` when unset, displayed next to
    /// `'brawl_trophy'` at `0x8fbff8..0xb2e9a0`).
    pub brawl_rating: i16,
    /// 3v3 skill tier (`-1` when unranked, `0..29` via `0xa1d77c`).
    pub skill_tier_3v3: i8,
    /// 5v5 skill tier (`-1` when unranked, shown on 5v5 loading card at `0x8fbfb8`).
    pub skill_tier_5v5: i8,
    /// Recall rank visual selector (`0xc43ae4` + table `0x271b798`).
    pub recall_rank: RecallRank,
    /// VOIP tier gate (`0x80ec54`: requires `mgr[0x174] > voip_tier_gate`; `2` in captures).
    pub voip_tier_gate: u8,
    pub team: u8,
    /// Non-zero when the player is in the local player's party (`0x8299b4` -> bit 53 `0xbed528` ->
    /// `LoadingCard + 0xcd` / HUD party list `0x8bca64` / nameplate tint `0x8d50b0`).
    pub in_party: u8,
    pub is_bot: u8,
    /// Secondary bot flag (`0x8299cc` -> bit 58 `0xbed608` / `0xbec260`).
    pub alt_bot_flag: u8,
    /// Controls `'inventory_hero_portrait_frame_glow'` on the loading card
    /// (`0x829a00` -> bit 59 `0xbedf84` -> `LoadingCard + 0xd0` -> `0xb2e888`).
    pub portrait_frame_glow: u8,
    pub is_human: u8,
}

impl PlayerInfoPrefix {
    pub const BODY_LEN: usize = 216;
    pub const DEFAULT_SOCIAL_PING_PACK_HASH: u32 = 0x9241_f10e;
    pub const EMPTY_FNV1A_HASH: u32 = 0x811c_9dc5;
    /// Retail `c65272bb` Solo bot cosmetic hashes in full `0x03EE` (`PlayerInfo`) frames.
    pub const BOT_DEFAULT_HAT_HASH: u32 = 0x0000_0000;
    pub const BOT_DEFAULT_TITLE_HASH: u32 = 0x4b04_ef75;
    pub const BOT_DEFAULT_AVATAR_HASH: u32 = 0x9a1d_a8dd;
    pub const BOT_DEFAULT_ANNOUNCER_VO_HASH: u32 = 0x81ed_fd68;
    pub const BOT_DEFAULT_CHARM_VO_HASH: u32 = 0xd66c_7717;
    pub const BOT_DEFAULT_CHARM_EMOJI_HASH: u32 = 0x0000_0000;
    pub const BOT_DEFAULT_CHARM_ANIMATION_HASH: u32 = 0xf1de_dae3;
    pub const DEFAULT_VOIP_TIER_GATE: u8 = 2;

    /// Builds a compact `PlayerInfoPrefix` (zeroed FNV hashes and UUID) matching `messages::info`.
    pub fn compact(
        player_name: &str,
        actor_id: u32,
        hero_template: u32,
        skin_hash: u32,
        team: u8,
        bot: bool,
    ) -> Self {
        Self {
            player_name: FixedAscii::from_str_trunc(player_name),
            player_uuid: FixedAscii::default(),
            logo_tag: FixedAscii::default(),
            guild_tag: FixedAscii::default(),
            club_tag: FixedAscii::default(),
            actor_id,
            hero_template,
            skin_hash,
            social_ping_pack_hash: Self::DEFAULT_SOCIAL_PING_PACK_HASH,
            hat_hash: 0,
            title_hash: 0,
            avatar_hash: 0,
            announcer_vo_hash: 0,
            charm_vo_hash: 0,
            charm_emoji_hash: 0,
            charm_animation_hash: 0,
            brawl_rating: 0,
            skill_tier_3v3: 0,
            skill_tier_5v5: 0,
            recall_rank: RecallRank::None0,
            voip_tier_gate: Self::DEFAULT_VOIP_TIER_GATE,
            team,
            in_party: 0,
            is_bot: u8::from(bot),
            alt_bot_flag: 0,
            portrait_frame_glow: 0,
            is_human: u8::from(!bot),
        }
    }

    /// Builds a full `PlayerInfoPrefix` matching `messages::info(..., true)`.
    pub fn full(
        player_name: &str,
        player_uuid: &str,
        actor_id: u32,
        hero_template: u32,
        skin_hash: u32,
        team: u8,
        bot: bool,
    ) -> Self {
        let mut prefix = Self::compact(player_name, actor_id, hero_template, skin_hash, team, bot);
        prefix.player_uuid = FixedAscii::from_str_trunc(player_uuid);
        if bot {
            prefix.hat_hash = Self::BOT_DEFAULT_HAT_HASH;
            prefix.title_hash = Self::BOT_DEFAULT_TITLE_HASH;
            prefix.avatar_hash = Self::BOT_DEFAULT_AVATAR_HASH;
            prefix.announcer_vo_hash = Self::BOT_DEFAULT_ANNOUNCER_VO_HASH;
            prefix.charm_vo_hash = Self::BOT_DEFAULT_CHARM_VO_HASH;
            prefix.charm_emoji_hash = Self::BOT_DEFAULT_CHARM_EMOJI_HASH;
            prefix.charm_animation_hash = Self::BOT_DEFAULT_CHARM_ANIMATION_HASH;
        } else {
            prefix.hat_hash = Self::EMPTY_FNV1A_HASH;
            prefix.title_hash = Self::EMPTY_FNV1A_HASH;
            prefix.avatar_hash = Self::EMPTY_FNV1A_HASH;
            prefix.announcer_vo_hash = Self::EMPTY_FNV1A_HASH;
            prefix.charm_vo_hash = Self::EMPTY_FNV1A_HASH;
            prefix.charm_emoji_hash = Self::EMPTY_FNV1A_HASH;
            prefix.charm_animation_hash = Self::EMPTY_FNV1A_HASH;
        }
        prefix.brawl_rating = -1;
        prefix.skill_tier_3v3 = if bot { -1 } else { 0 };
        prefix.skill_tier_5v5 = -1;
        prefix
    }
}

/// `0x03EE` (`Opcode::PlayerInfo`, 216B compact or 222B full/padded) player identity & loadout frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerInfoBody {
    Compact(PlayerInfoPrefix),
    Full {
        info: PlayerInfoPrefix,
        trailer: [u8; 6],
    },
}

impl BinRead for PlayerInfoBody {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        _args: Self::Args<'_>,
    ) -> binrw::BinResult<Self> {
        let info = PlayerInfoPrefix::read_options(reader, endian, ())?;
        let pos = reader.stream_position()?;
        let end = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(pos))?;
        match end - pos {
            0 => Ok(Self::Compact(info)),
            6 => {
                let trailer = <[u8; 6]>::read_options(reader, endian, ())?;
                Ok(Self::Full { info, trailer })
            }
            _ => Err(binrw::Error::AssertFail {
                pos,
                message: "invalid PlayerInfo length (expected 216 or 222 bytes)".into(),
            }),
        }
    }
}

impl BinWrite for PlayerInfoBody {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        endian: binrw::Endian,
        _args: Self::Args<'_>,
    ) -> binrw::BinResult<()> {
        match self {
            Self::Compact(info) => info.write_options(writer, endian, ()),
            Self::Full { info, trailer } => {
                info.write_options(writer, endian, ())?;
                trailer.write_options(writer, endian, ())
            }
        }
    }
}

impl PlayerInfoBody {
    pub const COMPACT_LEN: usize = PlayerInfoPrefix::BODY_LEN;
    pub const FULL_LEN: usize = 222;

    pub fn compact(info: PlayerInfoPrefix) -> Self {
        Self::Compact(info)
    }

    pub fn full(info: PlayerInfoPrefix) -> Self {
        Self::Full {
            info,
            trailer: [0; 6],
        }
    }

    pub const fn wire_len(&self) -> usize {
        match self {
            Self::Compact(_) => Self::COMPACT_LEN,
            Self::Full { .. } => Self::FULL_LEN,
        }
    }

    pub const fn prefix(&self) -> &PlayerInfoPrefix {
        match self {
            Self::Compact(info) | Self::Full { info, .. } => info,
        }
    }

    pub fn prefix_mut(&mut self) -> &mut PlayerInfoPrefix {
        match self {
            Self::Compact(info) | Self::Full { info, .. } => info,
        }
    }

    /// Clears private human handle and UUID fields while leaving bot records intact.
    pub fn redact(&mut self) {
        let info = self.prefix_mut();
        if info.is_bot == 0 {
            info.player_name = FixedAscii::default();
            info.player_uuid = FixedAscii::default();
        }
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin_variable(body, "invalid PlayerInfo body")
    }

    /// Reads the 172-byte identity & hero summary prefix from any `172+`-byte `PlayerInfo` body.
    pub fn read_summary_prefix(body: &[u8]) -> io::Result<PlayerInfoSummaryPrefix> {
        read_bin_variable(body, "truncated PlayerInfo summary")
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, self.wire_len())
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::PlayerInfo, self, self.wire_len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_info_compact_and_full_preserve_offsets_and_redact() {
        let human_full = PlayerInfoBody::full(PlayerInfoPrefix::full(
            "Guest",
            "11111111-2222-4333-8444-555555555555",
            1500,
            243,
            0xf240_ebfe,
            1,
            false,
        ));
        let msg = human_full.encode();
        assert_eq!(msg.opcode, Opcode::PlayerInfo.raw());
        assert_eq!(msg.body.len(), 222);
        assert_eq!(&msg.body[..6], b"Guest\0");
        assert_eq!(&msg.body[64..100], b"11111111-2222-4333-8444-555555555555");
        assert_eq!(&msg.body[160..164], &1500u32.to_be_bytes());
        assert_eq!(&msg.body[164..168], &243u32.to_be_bytes());
        assert_eq!(&msg.body[168..172], &0xf240_ebfeu32.to_be_bytes());
        assert_eq!(&msg.body[172..176], &0x9241_f10eu32.to_be_bytes());
        for chunk in msg.body[176..204].as_chunks::<4>().0 {
            assert_eq!(chunk, &0x811c_9dc5u32.to_be_bytes());
        }
        assert_eq!(&msg.body[204..208], &[0xff, 0xff, 0x00, 0xff]);
        assert_eq!(msg.body[209], 2);
        assert_eq!(msg.body[210], 1);
        assert_eq!(msg.body[212], 0);
        assert_eq!(msg.body[215], 1);
        assert_eq!(PlayerInfoBody::read_body(&msg.body).unwrap(), human_full);

        let mut redacted = human_full;
        redacted.redact();
        let redacted_msg = redacted.encode();
        assert_eq!(&redacted_msg.body[..128], &[0u8; 128]);
        assert_eq!(&redacted_msg.body[128..], &msg.body[128..]);

        let bot_compact = PlayerInfoBody::compact(PlayerInfoPrefix::compact(
            "Ringo",
            1501,
            243,
            0x1122_3344,
            2,
            true,
        ));
        let compact_msg = bot_compact.encode();
        assert_eq!(compact_msg.body.len(), 216);
        assert_eq!(&compact_msg.body[..6], b"Ringo\0");
        assert_eq!(&compact_msg.body[64..128], &[0u8; 64]);
        assert_eq!(&compact_msg.body[176..208], &[0u8; 32]);
        assert_eq!(compact_msg.body[212], 1);
        assert_eq!(compact_msg.body[215], 0);
        assert_eq!(
            PlayerInfoBody::read_body(&compact_msg.body).unwrap(),
            bot_compact
        );
        let mut bot_after_redact = bot_compact;
        bot_after_redact.redact();
        assert_eq!(bot_after_redact, bot_compact);

        let bot_full = PlayerInfoBody::full(PlayerInfoPrefix::full(
            "Bot",
            "00000000-0000-0000-0000-000000000000",
            1515,
            440,
            0xf9f3_18cc,
            1,
            true,
        ));
        let bot_full_msg = bot_full.encode();
        assert_eq!(bot_full_msg.body.len(), 222);
        assert_eq!(
            &bot_full_msg.body[172..204],
            &[
                0x92, 0x41, 0xf1, 0x0e, // social_ping_pack_hash
                0x00, 0x00, 0x00, 0x00, // hat_hash
                0x4b, 0x04, 0xef, 0x75, // title_hash
                0x9a, 0x1d, 0xa8, 0xdd, // avatar_hash
                0x81, 0xed, 0xfd, 0x68, // announcer_vo_hash
                0xd6, 0x6c, 0x77, 0x17, // charm_vo_hash
                0x00, 0x00, 0x00, 0x00, // charm_emoji_hash
                0xf1, 0xde, 0xda, 0xe3, // charm_animation_hash
            ]
        );
        assert_eq!(
            PlayerInfoBody::read_body(&bot_full_msg.body).unwrap(),
            bot_full
        );

        assert!(PlayerInfoBody::read_body(&vec![0u8; 218]).is_err());
    }

    #[test]
    fn admission_scene_loaded_and_confirm_owner_roundtrip() {
        let reg = RegisterPlayerUuidBody::from_str_trunc("11111111-2222-4333-8444-555555555555");
        let reg_msg = reg.encode();
        assert_eq!(reg_msg.opcode, Opcode::RegisterPlayerUuid.raw());
        assert_eq!(reg_msg.body.len(), 64);
        assert_eq!(
            RegisterPlayerUuidBody::read_body(&reg_msg.body).unwrap(),
            reg
        );

        let loaded = PlayerLoadedSceneBody::new("Guest", 2, 1502);
        let unpadded_msg = loaded.encode();
        assert_eq!(unpadded_msg.opcode, Opcode::PlayerLoadedScene.raw());
        assert_eq!(unpadded_msg.body.len(), 72);
        assert_eq!(
            PlayerLoadedSceneBody::read_body(&unpadded_msg.body).unwrap(),
            loaded
        );

        let mut loaded_msg = loaded.encode_padded();
        assert_eq!(loaded_msg.opcode, Opcode::PlayerLoadedScene.raw());
        assert_eq!(loaded_msg.body.len(), 78);
        assert_eq!(&loaded_msg.body[..6], b"Guest\0");
        assert_eq!(&loaded_msg.body[64..68], &2u32.to_be_bytes());
        assert_eq!(&loaded_msg.body[68..72], &1502u32.to_be_bytes());
        assert_eq!(&loaded_msg.body[72..78], &[0; 6]);
        assert!(PlayerLoadedSceneBody::read_body(&loaded_msg.body).is_err());
        loaded_msg.body[72..78].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(
            PlayerLoadedSceneBody::read_padded(&loaded_msg.body).unwrap(),
            (loaded, [1, 2, 3, 4, 5, 6])
        );

        let owner = ConfirmSceneOwnerBody {
            actor: 1500,
            flag: 1,
        };
        let owner_msg = owner.encode_padded();
        assert_eq!(owner_msg.opcode, Opcode::ConfirmSceneOwner.raw());
        assert_eq!(owner_msg.body, [0, 0, 5, 220, 1, 0]);
        assert_eq!(
            ConfirmSceneOwnerBody::read_padded(&owner_msg.body).unwrap(),
            (owner, 0)
        );
        assert_eq!(
            ConfirmSceneOwnerBody::read_body(&owner.encode().body).unwrap(),
            owner
        );
    }

    #[test]
    fn session_decoders_reject_short_and_oversized_slices() {
        super::super::assert_rejects(
            RegisterPlayerUuidBody::BODY_LEN,
            RegisterPlayerUuidBody::read_body,
        );
        super::super::assert_rejects(
            PlayerLoadedSceneBody::BODY_LEN,
            PlayerLoadedSceneBody::read_body,
        );
        super::super::assert_rejects(
            PlayerLoadedSceneBody::PADDED_LEN,
            PlayerLoadedSceneBody::read_padded,
        );
        super::super::assert_rejects(
            ConfirmSceneOwnerBody::BODY_LEN,
            ConfirmSceneOwnerBody::read_body,
        );
        super::super::assert_rejects(
            ConfirmSceneOwnerBody::PADDED_LEN,
            ConfirmSceneOwnerBody::read_padded,
        );
        for bad_len in [215, 217, 221, 223] {
            assert!(PlayerInfoBody::read_body(&vec![0u8; bad_len]).is_err());
        }
    }

    #[test]
    fn player_info_vgr_tail_cosmetics_social_tags_and_recall_rank_round_trip() {
        // Exact 128..216 bytes observed in `vgr_decoded.jsonl` chunk 0 for Guest (`actor=1500 / 0x05dc`).
        let vgr_tail: [u8; 88] = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, // 128..144 logo_tag
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 144..152 guild_tag
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // 152..160 club_tag
            0x00, 0x00, 0x05, 0xdc, // 160..164 actor_id
            0x00, 0x00, 0x03, 0x9d, // 164..168 hero_template
            0x42, 0x60, 0x12, 0x3e, // 168..172 skin_hash
            0x92, 0x41, 0xf1, 0x0e, // 172..176 social_ping_pack_hash
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, // 204..208 brawl_rating=0, tiers=0,0
            0x00, 0x02, 0x01, 0x00, 0x00, 0x00, 0x00, 0x01,
        ];
        let mut wire = [0u8; PlayerInfoBody::COMPACT_LEN];
        wire[..6].copy_from_slice(b"Guest\0");
        wire[128..].copy_from_slice(&vgr_tail);
        let decoded = PlayerInfoBody::read_body(&wire).unwrap();
        let prefix = decoded.prefix();
        assert_eq!(prefix.actor_id, 1500);
        assert_eq!(prefix.hero_template, 0x039d);
        assert_eq!(prefix.skin_hash, 0x4260_123e);
        assert_eq!(prefix.social_ping_pack_hash, 0x9241_f10e);
        assert_eq!(prefix.voip_tier_gate, 2);
        assert_eq!(prefix.team, 1);
        assert_eq!(prefix.recall_rank, RecallRank::None0);
        assert_eq!(prefix.is_human, 1);
        assert_eq!(decoded.encode().body.as_slice(), &wire);

        let mut full = *prefix;
        full.logo_tag = FixedAscii::from_str_trunc("semc_logo");
        full.guild_tag = FixedAscii::from_str_trunc("SEMC");
        full.club_tag = FixedAscii::from_str_trunc("VG");
        full.hat_hash = 1;
        full.title_hash = 2;
        full.avatar_hash = 3;
        full.announcer_vo_hash = 4;
        full.charm_vo_hash = 7;
        full.charm_emoji_hash = 6;
        full.charm_animation_hash = 5;
        full.brawl_rating = 2450;
        full.skill_tier_3v3 = 28;
        full.skill_tier_5v5 = -1;
        full.recall_rank = RecallRank::Vainglorious;
        full.in_party = 1;
        full.alt_bot_flag = 1;
        full.portrait_frame_glow = 1;
        let round = PlayerInfoBody::Full {
            info: full,
            trailer: [1, 2, 3, 4, 5, 6],
        };
        let encoded = round.encode();
        assert_eq!(&encoded.body[128..144], b"semc_logo\0\0\0\0\0\0\0");
        assert_eq!(&encoded.body[144..152], b"SEMC\0\0\0\0");
        assert_eq!(&encoded.body[152..160], b"VG\0\0\0\0\0\0");
        assert_eq!(&encoded.body[192..196], &7u32.to_be_bytes());
        assert_eq!(&encoded.body[196..200], &6u32.to_be_bytes());
        assert_eq!(&encoded.body[200..204], &5u32.to_be_bytes());
        assert_eq!(&encoded.body[204..206], &2450i16.to_be_bytes());
        assert_eq!(encoded.body[207], 0xff);
        assert_eq!(encoded.body[208], 6);
        assert_eq!(PlayerInfoBody::read_body(&encoded.body).unwrap(), round);

        assert_eq!(RecallRank::from_wire(99), RecallRank::Unknown(99));
        assert_eq!(RecallRank::Unknown(99).wire(), 99);
    }
}
