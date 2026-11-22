//! Scene settings, match settings, draft mode announcements, and catalog entry packets.

use super::{encode_bin, read_bin, read_bin_variable, write_bin};
use crate::codec::invalid;
use crate::{FixedAscii, Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io;

/// `0x046F` (`Opcode::SceneSettings`, 69B) scene mode asset declaration.
#[derive(Clone, Copy, Debug, Default, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct SceneSettingsBody {
    pub mode: FixedAscii<64>,
    /// Scene elapsed time in seconds read by CE 4.13.x (`0x046F` RX `0x82d824` ->
    /// `0x82b4c8` -> `0x8bd430` stores at `[SceneManager+0x2bc]`, accumulated per frame at `0x8bc64c`).
    pub elapsed_seconds: f32,
    pub flag: u8,
}

impl SceneSettingsBody {
    pub const BODY_LEN: usize = 69;

    pub fn new(mode: &str, flag: u8) -> Self {
        Self {
            mode: FixedAscii::from_str_trunc(mode),
            elapsed_seconds: 0.0,
            flag,
        }
    }

    /// Returns a copy with [`Self::elapsed_seconds`] set.
    #[must_use]
    pub const fn with_elapsed_seconds(mut self, elapsed_seconds: f32) -> Self {
        self.elapsed_seconds = elapsed_seconds;
        self
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid SceneSettings body")
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::SceneSettings, self, Self::BODY_LEN)
    }
}

/// 100-byte prefix of `0x03E9` (`Opcode::MatchSettings`) preceding the trailing `team` byte.
#[derive(Clone, Copy, Debug, Default, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct MatchSettingsPrefix {
    pub local_actor: u32,
    pub state_input: u32,
    pub hero_template: u32,
    pub skin_hash: u32,
    /// Legacy team sizes (`[3, 3]` / `[5, 5]`); unconsumed by CE 4.13.x (`0x82b8d8` / `0x8292e4`).
    pub team_sizes: [u8; 2],
    /// Dead/unconsumed legacy bytes in CE 4.13.x: `0x82b8d8` byte-swaps only `+0x00`, `+0x04`,
    /// `+0x08`, `+0x0c`, and `+0x60`, and `0x8292e4` never reads `[x19+0x10..0x20]` (`16..32`).
    pub reserved_18: [u8; 14],
    pub mode: FixedAscii<64>,
    /// Bot difficulty scalar passed to Lua `"botDifficulty"` (`0x8292e4`: `ldr s0, [x19, #0x60]` ->
    /// `0xbeadb0`; `-1.0` when unset, checked `>= 0.0` at `0x8bd750`).
    pub bot_difficulty: f32,
}

/// `0x03E9` (`Opcode::MatchSettings`, 101B) local seat, mode, and loading/draft configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct MatchSettingsBody {
    pub local_actor: u32,
    pub state_input: u32,
    pub hero_template: u32,
    pub skin_hash: u32,
    /// Legacy team sizes (`[3, 3]` / `[5, 5]`); unconsumed by CE 4.13.x (`0x82b8d8` / `0x8292e4`).
    pub team_sizes: [u8; 2],
    /// Dead/unconsumed legacy bytes in CE 4.13.x: `0x82b8d8` byte-swaps only `+0x00`, `+0x04`,
    /// `+0x08`, `+0x0c`, and `+0x60`, and `0x8292e4` never reads `[x19+0x10..0x20]` (`16..32`).
    pub reserved_18: [u8; 14],
    pub mode: FixedAscii<64>,
    /// Bot difficulty scalar passed to Lua `"botDifficulty"` (`0x8292e4`: `ldr s0, [x19, #0x60]` ->
    /// `0xbeadb0`; `-1.0` when unset, checked `>= 0.0` at `0x8bd750`).
    pub bot_difficulty: f32,
    pub team: u8,
}

impl MatchSettingsBody {
    pub const BODY_LEN: usize = 101;
    pub const PADDED_LEN: usize = 102;
    pub const PREFIX_LEN: usize = 100;
    pub const UNSET_HERO_TEMPLATE: u32 = u16::MAX as u32;

    /// Reads a 101-byte `MatchSettings` body or a 102-byte Blowfish-aligned wire body.
    pub fn read_padded(body: &[u8]) -> io::Result<(Self, &[u8])> {
        if !matches!(body.len(), Self::BODY_LEN | Self::PADDED_LEN) {
            return Err(invalid("invalid padded MatchSettings body"));
        }
        let parsed = Self::read_body(&body[..Self::BODY_LEN])?;
        Ok((parsed, &body[Self::BODY_LEN..]))
    }

    /// Reads the 100-byte prefix from any `MatchSettings` body with optional trailing bytes.
    pub fn read_prefix(body: &[u8]) -> io::Result<MatchSettingsPrefix> {
        read_bin_variable(body, "truncated game setup")
    }

    /// Builds a draft-phase `MatchSettings` (`state_input = 1`, `hero_template = 0xffff`).
    pub fn draft(
        local_actor: u32,
        team_size: u8,
        mode: &str,
        bot_difficulty: f32,
        team: u8,
    ) -> Self {
        Self {
            local_actor,
            state_input: 1,
            hero_template: Self::UNSET_HERO_TEMPLATE,
            skin_hash: 0,
            team_sizes: [team_size, team_size],
            reserved_18: [0; 14],
            mode: FixedAscii::from_str_trunc(mode),
            bot_difficulty,
            team,
        }
    }

    /// Builds a 3-per-side (Halcyon Fold / Blitz / ARAL) draft `MatchSettings`.
    pub fn draft_three(local_actor: u32, mode: &str, team: u8) -> Self {
        Self::draft(local_actor, 3, mode, 5.0, team)
    }

    /// Builds a 5v5 draft `MatchSettings`.
    pub fn draft_five(local_actor: u32, mode: &str) -> Self {
        Self::draft(local_actor, 5, mode, 1.0, 1)
    }

    /// Builds a world/loading `MatchSettings` (`state_input = 0`, `team = 1`).
    pub fn world(local_actor: u32, mode: &str) -> Self {
        Self {
            local_actor,
            state_input: 0,
            hero_template: 0,
            skin_hash: 0,
            team_sizes: [0, 0],
            reserved_18: [0; 14],
            mode: FixedAscii::from_str_trunc(mode),
            bot_difficulty: 0.0,
            team: 1,
        }
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid MatchSettings body")
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::MatchSettings, self, Self::BODY_LEN)
    }
}

/// `0x0454` (`Opcode::DraftModeAnnouncement`, 68B) draft mode & team size banner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct DraftModeAnnouncementBody {
    pub team_size: u32,
    pub mode: FixedAscii<64>,
}

impl DraftModeAnnouncementBody {
    pub const BODY_LEN: usize = 68;

    pub fn new(team_size: u32, mode: &str) -> Self {
        Self {
            team_size,
            mode: FixedAscii::from_str_trunc(mode),
        }
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid DraftModeAnnouncement body")
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::DraftModeAnnouncement, self, Self::BODY_LEN)
    }
}

/// `0x0453` (`Opcode::DraftCatalogEntry`, 32B) hero or skin asset name entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct DraftCatalogEntryBody {
    pub name: FixedAscii<32>,
}

impl DraftCatalogEntryBody {
    pub const BODY_LEN: usize = 32;

    pub fn new(name: &str) -> Self {
        Self {
            name: FixedAscii::from_str_trunc(name),
        }
    }

    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        read_bin(body, Self::BODY_LEN, "invalid DraftCatalogEntry body")
    }

    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<usize> {
        write_bin(self, dst, Self::BODY_LEN)
    }

    pub fn encode(&self) -> Message {
        encode_bin(Opcode::DraftCatalogEntry, self, Self::BODY_LEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fields;

    #[test]
    fn scene_settings_and_announcements_match_golden_bytes() {
        let scene = SceneSettingsBody::new("*GameMode_5v5_SoloBots*", 1);
        let msg = scene.encode();
        assert_eq!(msg.opcode, Opcode::SceneSettings.raw());
        assert_eq!(msg.body.len(), 69);
        assert_eq!(&msg.body[..24], b"*GameMode_5v5_SoloBots*\0");
        assert_eq!(&msg.body[64..68], &[0; 4]);
        assert_eq!(msg.body[68], 1);
        assert_eq!(SceneSettingsBody::read_body(&msg.body).unwrap(), scene);
        let Fields::NameField {
            kind,
            text,
            remaining,
        } = msg.fields().unwrap()
        else {
            panic!("expected NameField")
        };
        assert_eq!(kind, Opcode::SceneSettings);
        assert_eq!(text, b"*GameMode_5v5_SoloBots*");
        assert_eq!(remaining, &[0, 0, 0, 0, 1]);

        let mode = DraftModeAnnouncementBody::new(3, "*GameMode_Aral_Casual*");
        let mode_msg = mode.encode();
        assert_eq!(mode_msg.opcode, Opcode::DraftModeAnnouncement.raw());
        assert_eq!(mode_msg.body.len(), 68);
        assert_eq!(&mode_msg.body[..4], &3u32.to_be_bytes());
        assert_eq!(&mode_msg.body[4..26], b"*GameMode_Aral_Casual*");
        assert_eq!(
            DraftModeAnnouncementBody::read_body(&mode_msg.body).unwrap(),
            mode
        );

        let entry = DraftCatalogEntryBody::new("*Ringo*");
        let entry_msg = entry.encode();
        assert_eq!(entry_msg.opcode, Opcode::DraftCatalogEntry.raw());
        assert_eq!(entry_msg.body.len(), 32);
        assert_eq!(&entry_msg.body[..8], b"*Ringo*\0");
        assert_eq!(
            DraftCatalogEntryBody::read_body(&entry_msg.body).unwrap(),
            entry
        );
    }

    #[test]
    fn match_settings_matches_draft_and_world_offsets() {
        let three = MatchSettingsBody::draft_three(1502, "*GameMode_Aral_Casual*", 2);
        let msg = three.encode();
        assert_eq!(msg.opcode, Opcode::MatchSettings.raw());
        assert_eq!(msg.body.len(), 101);
        assert_eq!(&msg.body[..4], &1502u32.to_be_bytes());
        assert_eq!(&msg.body[4..8], &[0, 0, 0, 1]);
        assert_eq!(&msg.body[8..12], &[0, 0, 0xff, 0xff]);
        assert_eq!(&msg.body[12..16], &[0; 4]);
        assert_eq!(&msg.body[16..18], &[3, 3]);
        assert_eq!(&msg.body[32..55], b"*GameMode_Aral_Casual*\0");
        assert_eq!(&msg.body[96..100], &5.0f32.to_be_bytes());
        assert_eq!(msg.body[100], 2);
        assert_eq!(MatchSettingsBody::read_body(&msg.body).unwrap(), three);

        let mut world = MatchSettingsBody::world(1500, "*GameMode_5v5_SoloBots*");
        world.hero_template = 243;
        world.skin_hash = 0xf240_ebfe;
        world.team = 1;
        let world_msg = world.encode();
        let Fields::GameSetup {
            first_word,
            state_input,
            word8,
            word12,
            bot_difficulty,
            mode,
            remaining,
        } = world_msg.fields().unwrap()
        else {
            panic!("expected GameSetup")
        };
        assert_eq!(
            (first_word, state_input, word8, word12, bot_difficulty),
            (1500, 0, 243, 0xf240_ebfe, 0.0)
        );
        assert_eq!(mode, b"*GameMode_5v5_SoloBots*");
        assert_eq!(remaining, &[1]);

        let five = MatchSettingsBody::draft_five(1500, "*GameMode_5v5_Casual*");
        assert_eq!(five.team_sizes, [5, 5]);
        assert_eq!(five.bot_difficulty, 1.0);
    }

    #[test]
    fn vgr_scene_and_match_settings_round_trip() {
        // Observed in `vgr_decoded.jsonl` chunk 1 (`op=1135 / 0x046F`, `len=71`).
        let mut scene_wire = [0u8; 71];
        scene_wire[0..2].copy_from_slice(&Opcode::SceneSettings.raw().to_be_bytes());
        let mode = b"*GameMode_5v5_SoloBots*";
        scene_wire[2..2 + mode.len()].copy_from_slice(mode);
        scene_wire[66..70].copy_from_slice(&0x40a1_1120u32.to_be_bytes());
        scene_wire[70] = 1;
        let scene_msg = Message::from_plain(&scene_wire).unwrap();
        let scene = SceneSettingsBody::read_body(&scene_msg.body).unwrap();
        assert_eq!(scene.mode.trimmed_str(), Some("*GameMode_5v5_SoloBots*"));
        assert_eq!(scene.elapsed_seconds.to_bits(), 0x40a1_1120);
        assert_eq!(scene.flag, 1);
        assert_eq!(scene.encode(), scene_msg);

        // Observed in `match_decoded.jsonl` (`opcode=1001 / 0x03E9`, 102B = 101B body + 1B pad).
        let mut match_body = [0u8; 102];
        match_body[0..4].copy_from_slice(&1500u32.to_be_bytes());
        match_body[4..8].copy_from_slice(&1u32.to_be_bytes());
        match_body[8..12].copy_from_slice(&0xffffu32.to_be_bytes());
        match_body[16..18].copy_from_slice(&[5, 5]);
        match_body[32..32 + mode.len()].copy_from_slice(mode);
        match_body[96..100].copy_from_slice(&0x3f80_0000u32.to_be_bytes());
        match_body[100] = 1;
        let (parsed, tail) = MatchSettingsBody::read_padded(&match_body).unwrap();
        assert_eq!(tail, &[0]);
        assert_eq!(parsed.local_actor, 1500);
        assert_eq!(parsed.state_input, 1);
        assert_eq!(parsed.hero_template, MatchSettingsBody::UNSET_HERO_TEMPLATE);
        assert_eq!(parsed.team_sizes, [5, 5]);
        assert_eq!(parsed.mode.trimmed_str(), Some("*GameMode_5v5_SoloBots*"));
        assert_eq!(parsed.bot_difficulty, 1.0);
        assert_eq!(parsed.team, 1);
        assert_eq!(parsed.encode().body.as_slice(), &match_body[..101]);
    }

    #[test]
    fn settings_decoders_reject_short_and_oversized_slices() {
        super::super::assert_rejects(SceneSettingsBody::BODY_LEN, SceneSettingsBody::read_body);
        super::super::assert_rejects(MatchSettingsBody::BODY_LEN, MatchSettingsBody::read_body);
        super::super::assert_rejects(
            DraftModeAnnouncementBody::BODY_LEN,
            DraftModeAnnouncementBody::read_body,
        );
        super::super::assert_rejects(
            DraftCatalogEntryBody::BODY_LEN,
            DraftCatalogEntryBody::read_body,
        );
    }
}
