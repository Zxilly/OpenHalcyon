//! Compact `0x03F2` (`EntitySpawn`, 122B) wire codec using `binrw`.
use crate::codec::invalid;
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io::{self, Cursor};

/// Closed lossless enum for byte `117` (`flag117` / stat mask) in `0x03F2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityStatMask {
    /// Full health and stat fields are populated (`0`).
    Full,
    /// Pristine template-default birth (`1`), omitting health/stat fields.
    Pristine,
    /// Any other wire selector byte preserved losslessly.
    Unknown(u8),
}

impl EntityStatMask {
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Full,
            1 => Self::Pristine,
            other => Self::Unknown(other),
        }
    }

    pub const fn raw(self) -> u8 {
        match self {
            Self::Full => 0,
            Self::Pristine => 1,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for EntityStatMask {
    fn from(raw: u8) -> Self {
        Self::from_wire(raw)
    }
}

impl From<EntityStatMask> for u8 {
    fn from(mask: EntityStatMask) -> Self {
        mask.raw()
    }
}

/// One-based wire team index at byte `121` of `0x03F2` (`EntitySpawn`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireTeam {
    /// Neutral / jungle actor (`0`).
    Neutral,
    /// Blue / left team (`1`, simulation team `0`).
    Blue,
    /// Red / right team (`2`, simulation team `1`).
    Red,
    /// Unobserved team byte preserved losslessly.
    Unknown(u8),
}

impl WireTeam {
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Neutral,
            1 => Self::Blue,
            2 => Self::Red,
            other => Self::Unknown(other),
        }
    }

    pub const fn from_sim_team(team: u8) -> Self {
        match team {
            0 => Self::Blue,
            1 => Self::Red,
            _ => Self::Neutral,
        }
    }

    pub const fn raw(self) -> u8 {
        match self {
            Self::Neutral => 0,
            Self::Blue => 1,
            Self::Red => 2,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for WireTeam {
    fn from(raw: u8) -> Self {
        Self::from_wire(raw)
    }
}

impl From<WireTeam> for u8 {
    fn from(team: WireTeam) -> Self {
        team.raw()
    }
}

/// Closed lossless enum for byte `118` (`flag118` / initial life state) in `0x03F2`.
///
/// CE 4.13.x (`0x8289b8` -> `0xc55ac4` -> `0xc55dd4` -> `0xc5538c`) maps `0 => state 1`
/// (`Alive`) and `1 | 2 => state 3` (`Dead`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityLifeState {
    /// Active living actor (`0`, initialized to internal state `1`).
    Alive,
    /// Dead actor (`1`, initialized to internal state `3`).
    Dead,
    /// Corpse / pending-despawn dead actor (`2`, also mapped to internal state `3`).
    CorpseOrPending,
    /// Unobserved wire life-state byte preserved losslessly.
    Unknown(u8),
}

impl EntityLifeState {
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Alive,
            1 => Self::Dead,
            2 => Self::CorpseOrPending,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Alive => 0,
            Self::Dead => 1,
            Self::CorpseOrPending => 2,
            Self::Unknown(other) => other,
        }
    }
}

impl From<u8> for EntityLifeState {
    fn from(raw: u8) -> Self {
        Self::from_wire(raw)
    }
}

impl From<EntityLifeState> for u8 {
    fn from(state: EntityLifeState) -> Self {
        state.raw()
    }
}

#[inline]
const fn read_be_f32(bytes: &[u8], offset: usize) -> f32 {
    f32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[inline]
fn write_be_f32(dst: &mut [u8], offset: usize, value: f32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

/// Exact 122-byte `0x03F2` (`Opcode::EntitySpawn`) body preserving all reserved bytes.
///
/// Field names `reserved_44`, `radius`, `reserved_56`, `word64`, `reserved_68`, `word84`,
/// `word112`, and `flag118` are retained verbatim for workspace source compatibility; use the
/// typed semantic accessors/mutators (such as [`Self::max_hp_bonus`], [`Self::move_speed`],
/// [`Self::attack_speed`], [`Self::barrier`], [`Self::stat_level`], [`Self::owner_actor`], and
/// [`Self::life_state`]) for CE 4.13.x meanings.
#[derive(Clone, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct EntitySpawnBody {
    /// Entity template ID (`0..4`; `u16` `EntityTemplate` raw IDs occupy bytes `2..4`).
    pub template: u32,
    /// Skin hash (`4..8`, Jenkins `lookup2`).
    pub skin: u32,
    /// Authoritative wire actor ID (`8..12`).
    pub actor: u32,
    /// World `[x, y_or_height, z]` position (`12..24`).
    pub position: [f32; 3],
    /// Facing/forward vector `[fx, fy, fz]` (`24..36`).
    pub forward: [f32; 3],
    /// Current HP (`36..40`, `StatBlock.resources[0]`).
    pub hp: f32,
    /// Maximum HP base (`40..44`, `StatBlock.stat[0]` layer `0`).
    pub max_hp: f32,
    /// `max_hp` modifier layers `[max_hp_bonus: f32, max_hp_pct: f32]` (`44..52`, `StatBlock.stat[0]`
    /// layers `1..2`, read at `0x82896c` / `0xc021b0`). Retained as raw bytes for compatibility; use
    /// [`Self::max_hp_bonus`] / [`Self::max_hp_pct`].
    pub reserved_44: [u8; 8],
    /// Movement speed base (`52..56`, `StatBlock.stat[18]` layer `0`, read at `0x828980` /
    /// `0xc021dc`; historically named `radius`). Use [`Self::move_speed`].
    pub radius: f32,
    /// `move_speed` modifier layers `[move_speed_bonus: f32, move_speed_pct: f32]` (`56..64`,
    /// `StatBlock.stat[18]` layers `1..2`, `0xc021dc`). Use [`Self::move_speed_bonus`] /
    /// [`Self::move_speed_pct`].
    pub reserved_56: [u8; 8],
    /// Attack speed base (`64..68`, `StatBlock.stat[15]` layer `0`, `0xc0220c`, `1.0` default).
    /// Use [`Self::attack_speed`].
    pub word64: f32,
    /// `[attack_speed_bonus: f32 (68..72), attack_speed_pct: f32 (72..76), barrier: f32 (76..80),
    /// max_barrier: f32 (80..84)]` (`StatBlock.stat[15]` layers `1..2`, `resources[4]`, `stat[32]`
    /// layer `0`; `0xc0220c..0xc02290`). Use the typed barrier / attack-speed accessors.
    pub reserved_68: [u8; 16],
    /// Float stat level (`84..88`, `StatBlock.stat[40]` layer `0`, `0xc02294`, distinct from byte
    /// [`Self::level`] at `119`). Use [`Self::stat_level`].
    pub word84: f32,
    /// Per-viewer initial visibility required flags (`88..96`).
    pub visibility_required: [u8; 8],
    /// Per-viewer initial visibility masks (`96..104`).
    pub visibility_mask: [u8; 8],
    /// Per-viewer auxiliary visibility flags (`104..112`).
    pub visibility_aux: [u8; 8],
    /// Owner/parent actor reference or `u32::MAX` sentinel (`112..116`, `0x8289ac` -> `0xc5daec`).
    /// Use [`Self::owner_actor`].
    pub word112: u32,
    /// Scene actor registration slot (`116`).
    pub slot: u8,
    /// Stat presence selector (`117`: `0` full stats, `1` pristine template-default birth).
    pub flag117: u8,
    /// Initial life/death state (`118`, `0x8289b8` -> `0xc55ac4`: `0` Alive, `1 | 2` Dead).
    /// Use [`Self::life_state`].
    pub flag118: u8,
    /// Entity level (`119`, upgrade loop `0xc02580`).
    pub level: u8,
    /// Lane/route index (`120`, `255` when unassigned).
    pub lane_index: u8,
    /// One-based wire team index (`121`: `0` neutral, `1` blue, `2` red).
    pub team_index: u8,
}

impl Default for EntitySpawnBody {
    fn default() -> Self {
        Self {
            template: 0,
            skin: 0,
            actor: 0,
            position: [0.0; 3],
            forward: [0.0; 3],
            hp: 0.0,
            max_hp: 0.0,
            reserved_44: [0; 8],
            radius: 0.0,
            reserved_56: [0; 8],
            word64: 0.0,
            reserved_68: [0; 16],
            word84: 0.0,
            visibility_required: [0; 8],
            visibility_mask: [0; 8],
            visibility_aux: [0; 8],
            word112: 0,
            slot: 0,
            flag117: 0,
            flag118: 0,
            level: 0,
            lane_index: 0,
            team_index: 0,
        }
    }
}

impl EntitySpawnBody {
    /// Exact unpadded `0x03F2` body size in bytes.
    pub const BODY_LEN: usize = 122;
    /// Blowfish 8-byte aligned `0x03F2` body size in bytes (4 trailing padding bytes).
    pub const PADDED_LEN: usize = 126;

    /// Structure_DefaultSkin for crystals, turrets, beacons and river shops.
    pub const STRUCTURE_SKIN: u32 = 0xc10b_41da;
    /// All 29 archived ARAL ScoutTrap declarations use ScoutTrap_DefaultSkin.
    pub const SCOUT_TRAP_SKIN: u32 = 0x5012_b22b;
    /// All 18 archived ARAL flare landings use the same FlareGun skin.
    pub const FLARE_GUN_SKIN: u32 = 0x743d_24f8;
    /// Verified skin hash for 5v5 Solo armories (`VainNode`).
    pub const ARMORY_SKIN: u32 = 0x4a2e_ed42;
    /// Verified skin hash for lane minions.
    pub const MINION_SKIN: u32 = 0xeb39_ce55;
    /// Verified skin hash for jungle creeps, sentries, miners, and jungle shops.
    pub const JUNGLE_MINION_SKIN: u32 = 0x4dd5_b7d0;
    /// Base shopkeeper (`329`, `5v5BaseShop`).
    pub const SHOPKEEPER_SKIN: u32 = 0xb535_88b5;
    /// Verified empty skin hash (`jhash2("")`, used by `MinimapIconActor_*`).
    pub const EMPTY_SKIN: u32 = 0x3df6_41a9;
    /// Measured ground terrain Y coordinate bits (`0x3d75_be29`).
    pub const GROUND_HEIGHT_BITS: u32 = 0x3d75_be29;
    /// ARAL field plane used by volleys, pools and sigils, including slope edges.
    pub const ARAL_FIELD_HEIGHT_BITS: u32 = 0x3d19_2e1f;
    /// ARAL 00. These eight bytes repeat on all 17 moving 272 actors.
    pub const BULWARK_VISIBILITY_REQUIRED: [u8; 8] =
        [0x59, 0x37, 0xc9, 0xff, 0x65, 0x37, 0xc9, 0xff];
    /// ARAL 06. All ten Pulse locators (template 343), starting at #4471.
    pub const VOX_PULSE_VISIBILITY_REQUIRED: [u8; 8] =
        [0x29, 0xe7, 0x91, 0xff, 0x35, 0xe7, 0x91, 0xff];
    /// Wait for It! uses the same template, with a distinct prefix (#17797).
    pub const VOX_WAIT_VISIBILITY_REQUIRED: [u8; 8] =
        [0xe1, 0x2f, 0xe3, 0x09, 0x05, 0x01, 0x01, 0x01];
    /// All eight viewer indices marked required (`[1; 8]`).
    pub const VISIBILITY_ALL_REQUIRED: [u8; 8] = [1; 8];
    /// Standard active visibility mask (`15`).
    pub const VISIBILITY_ACTIVE_MASK: u8 = 15;
    /// Pristine wave birth visibility mask (`1`).
    pub const VISIBILITY_PRISTINE_MASK: u8 = 1;
    /// Sentinel lane index when no lane route applies (`255`).
    pub const NO_LANE_INDEX: u8 = u8::MAX;

    /// Constructs a baseline `EntitySpawnBody` with `word112 = u32::MAX`, `level = 1`,
    /// `lane_index = NO_LANE_INDEX`, and zeroed numeric/reserved fields.
    pub fn new(template: u32, skin: u32, actor: u32, slot: u8, team_index: u8) -> Self {
        Self {
            template,
            skin,
            actor,
            word112: u32::MAX,
            slot,
            level: 1,
            lane_index: Self::NO_LANE_INDEX,
            team_index,
            ..Default::default()
        }
    }

    /// Sets `visibility_required = [1; 8]`, fills `visibility_mask` with `fill`, and writes
    /// `team_mask` at `visibility_mask[team_index]` when `team_index < 8`.
    pub fn set_team_visibility(&mut self, fill: u8, team_mask: u8) {
        self.visibility_required = Self::VISIBILITY_ALL_REQUIRED;
        self.visibility_mask = [fill; 8];
        if let Some(entry) = self.visibility_mask.get_mut(usize::from(self.team_index)) {
            *entry = team_mask;
        }
    }

    /// Builder variant of [`Self::set_team_visibility`].
    pub fn with_team_visibility(mut self, fill: u8, team_mask: u8) -> Self {
        self.set_team_visibility(fill, team_mask);
        self
    }

    /// Returns the typed representation of `flag117`.
    pub const fn stat_mask(&self) -> EntityStatMask {
        EntityStatMask::from_wire(self.flag117)
    }

    /// Sets `flag117` from [`EntityStatMask`].
    pub fn set_stat_mask(&mut self, mask: EntityStatMask) {
        self.flag117 = mask.raw();
    }

    /// Returns the typed representation of `team_index`.
    pub const fn wire_team(&self) -> WireTeam {
        WireTeam::from_wire(self.team_index)
    }

    /// Sets `team_index` from [`WireTeam`].
    pub fn set_wire_team(&mut self, team: WireTeam) {
        self.team_index = team.raw();
    }

    /// Flat maximum HP bonus (`reserved_44[0..4]`, `StatBlock.stat[0]` layer `1`).
    #[must_use]
    pub const fn max_hp_bonus(&self) -> f32 {
        read_be_f32(&self.reserved_44, 0)
    }

    /// Sets `max_hp` flat bonus (`reserved_44[0..4]`).
    pub fn set_max_hp_bonus(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_44, 0, value);
    }

    /// Percentage maximum HP multiplier (`reserved_44[4..8]`, `StatBlock.stat[0]` layer `2`).
    #[must_use]
    pub const fn max_hp_pct(&self) -> f32 {
        read_be_f32(&self.reserved_44, 4)
    }

    /// Sets `max_hp` percentage modifier (`reserved_44[4..8]`).
    pub fn set_max_hp_pct(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_44, 4, value);
    }

    /// Movement speed base (`StatBlock.stat[18]` layer `0`, stored in `self.radius`).
    #[must_use]
    pub const fn move_speed(&self) -> f32 {
        self.radius
    }

    /// Sets movement speed base (`self.radius`).
    pub fn set_move_speed(&mut self, value: f32) {
        self.radius = value;
    }

    /// Flat movement speed bonus (`reserved_56[0..4]`, `StatBlock.stat[18]` layer `1`).
    #[must_use]
    pub const fn move_speed_bonus(&self) -> f32 {
        read_be_f32(&self.reserved_56, 0)
    }

    /// Sets movement speed flat bonus (`reserved_56[0..4]`).
    pub fn set_move_speed_bonus(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_56, 0, value);
    }

    /// Percentage movement speed modifier (`reserved_56[4..8]`, `StatBlock.stat[18]` layer `2`).
    #[must_use]
    pub const fn move_speed_pct(&self) -> f32 {
        read_be_f32(&self.reserved_56, 4)
    }

    /// Sets movement speed percentage modifier (`reserved_56[4..8]`).
    pub fn set_move_speed_pct(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_56, 4, value);
    }

    /// Attack speed base (`StatBlock.stat[15]` layer `0`, stored in `self.word64`).
    #[must_use]
    pub const fn attack_speed(&self) -> f32 {
        self.word64
    }

    /// Sets attack speed base (`self.word64`).
    pub fn set_attack_speed(&mut self, value: f32) {
        self.word64 = value;
    }

    /// Flat attack speed bonus (`reserved_68[0..4]`, `StatBlock.stat[15]` layer `1`).
    #[must_use]
    pub const fn attack_speed_bonus(&self) -> f32 {
        read_be_f32(&self.reserved_68, 0)
    }

    /// Sets attack speed flat bonus (`reserved_68[0..4]`).
    pub fn set_attack_speed_bonus(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_68, 0, value);
    }

    /// Percentage attack speed modifier (`reserved_68[4..8]`, `StatBlock.stat[15]` layer `2`).
    #[must_use]
    pub const fn attack_speed_pct(&self) -> f32 {
        read_be_f32(&self.reserved_68, 4)
    }

    /// Sets attack speed percentage modifier (`reserved_68[4..8]`).
    pub fn set_attack_speed_pct(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_68, 4, value);
    }

    /// Current barrier shield resource (`reserved_68[8..12]`, `StatBlock.resources[4]`).
    #[must_use]
    pub const fn barrier(&self) -> f32 {
        read_be_f32(&self.reserved_68, 8)
    }

    /// Sets current barrier shield (`reserved_68[8..12]`).
    pub fn set_barrier(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_68, 8, value);
    }

    /// Maximum barrier shield (`reserved_68[12..16]`, `StatBlock.stat[32]` layer `0`).
    #[must_use]
    pub const fn max_barrier(&self) -> f32 {
        read_be_f32(&self.reserved_68, 12)
    }

    /// Sets maximum barrier shield (`reserved_68[12..16]`).
    pub fn set_max_barrier(&mut self, value: f32) {
        write_be_f32(&mut self.reserved_68, 12, value);
    }

    /// Floating-point stat level (`StatBlock.stat[40]` layer `0`, stored in `self.word84`).
    #[must_use]
    pub const fn stat_level(&self) -> f32 {
        self.word84
    }

    /// Sets floating-point stat level (`self.word84`).
    pub fn set_stat_level(&mut self, value: f32) {
        self.word84 = value;
    }

    /// Optional owner/summoner actor ID (`None` when `word112 == u32::MAX`).
    #[must_use]
    pub const fn owner_actor(&self) -> Option<u32> {
        if self.word112 == u32::MAX {
            None
        } else {
            Some(self.word112)
        }
    }

    /// Sets [`Self::word112`] (`u32::MAX` when `None`).
    pub fn set_owner_actor(&mut self, owner: Option<u32>) {
        self.word112 = owner.unwrap_or(u32::MAX);
    }

    /// Typed representation of [`Self::flag118`].
    #[must_use]
    pub const fn life_state(&self) -> EntityLifeState {
        EntityLifeState::from_wire(self.flag118)
    }

    /// Sets [`Self::flag118`] from [`EntityLifeState`].
    pub fn set_life_state(&mut self, state: EntityLifeState) {
        self.flag118 = state.raw();
    }

    /// Reads an exact 122-byte `0x03F2` body in big-endian order.
    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        if body.len() != Self::BODY_LEN {
            return Err(invalid("invalid EntitySpawn body length"));
        }
        let mut cursor = Cursor::new(body);
        Self::read_be(&mut cursor).map_err(|_| invalid("invalid EntitySpawn body"))
    }

    /// Reads either a 122-byte native body or a 126-byte Blowfish-padded body,
    /// returning the parsed body and any trailing padding slice.
    pub fn read_padded(body: &[u8]) -> io::Result<(Self, &[u8])> {
        if !matches!(body.len(), Self::BODY_LEN | Self::PADDED_LEN) {
            return Err(invalid("invalid padded EntitySpawn body length"));
        }
        let parsed = Self::read_body(&body[..Self::BODY_LEN])?;
        Ok((parsed, &body[Self::BODY_LEN..]))
    }

    /// Writes the 122-byte big-endian body into `dst[..122]` without touching trailing bytes.
    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<()> {
        let out = dst
            .get_mut(..Self::BODY_LEN)
            .ok_or_else(|| invalid("EntitySpawn output buffer too small"))?;
        let mut cursor = Cursor::new(out);
        self.write_be(&mut cursor)
            .map_err(|_| invalid("failed to write EntitySpawn body"))?;
        debug_assert_eq!(cursor.position(), Self::BODY_LEN as u64);
        Ok(())
    }

    /// Serializes the body into an exact 122-byte array.
    pub fn to_bytes(&self) -> [u8; Self::BODY_LEN] {
        let mut out = [0u8; Self::BODY_LEN];
        self.write_body(&mut out)
            .expect("EntitySpawnBody fits BODY_LEN");
        out
    }

    /// Encodes as an `Opcode::EntitySpawn` (`0x03F2`) [`Message`].
    pub fn encode(&self) -> Message {
        Message::known(Opcode::EntitySpawn, self.to_bytes())
    }

    /// Compares two bodies byte-for-byte on the wire, distinguishing `-0.0` and NaN payloads.
    pub fn bit_eq(&self, other: &Self) -> bool {
        self.to_bytes() == other.to_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_real_vgr_turret_and_arbitrary_reserved_bytes_losslessly() {
        // Real 0x03F2 ArmoryTurret5v5 (341, actor 2121, slot 35, team 2) capture body.
        let mut raw = [0u8; EntitySpawnBody::BODY_LEN];
        raw[0..4].copy_from_slice(&341u32.to_be_bytes());
        raw[4..8].copy_from_slice(&EntitySpawnBody::STRUCTURE_SKIN.to_be_bytes());
        raw[8..12].copy_from_slice(&2121u32.to_be_bytes());
        raw[12..16].copy_from_slice(&0x427c_0000u32.to_be_bytes()); // 63.0
        raw[16..20].copy_from_slice(&EntitySpawnBody::GROUND_HEIGHT_BITS.to_be_bytes());
        raw[20..24].copy_from_slice(&0x41b3_47aeu32.to_be_bytes()); // 22.41
        raw[24..28].copy_from_slice(&0xbf35_04f4u32.to_be_bytes());
        raw[28..32].copy_from_slice(&0x8000_0000u32.to_be_bytes()); // -0.0 preserved
        raw[32..36].copy_from_slice(&0x3f35_04f2u32.to_be_bytes());
        raw[36..40].copy_from_slice(&5000.0f32.to_be_bytes());
        raw[40..44].copy_from_slice(&5000.0f32.to_be_bytes());
        raw[64..68].copy_from_slice(&1.0f32.to_be_bytes());
        raw[84..88].copy_from_slice(&1.0f32.to_be_bytes());
        raw[88..96].copy_from_slice(&[1; 8]);
        raw[96..104].copy_from_slice(&[1, 1, 15, 1, 1, 1, 1, 1]);
        raw[112..116].copy_from_slice(&u32::MAX.to_be_bytes());
        raw[116..122].copy_from_slice(&[35, 0, 0, 1, 255, 2]);

        let parsed = EntitySpawnBody::read_body(&raw).unwrap();
        assert_eq!(parsed.template, 341);
        assert_eq!(parsed.skin, EntitySpawnBody::STRUCTURE_SKIN);
        assert_eq!(parsed.actor, 2121);
        assert_eq!(parsed.position[0], 63.0);
        assert_eq!(
            parsed.position[1].to_bits(),
            EntitySpawnBody::GROUND_HEIGHT_BITS
        );
        assert_eq!(parsed.forward[1].to_bits(), 0x8000_0000);
        assert_eq!(parsed.hp, 5000.0);
        assert_eq!(parsed.max_hp, 5000.0);
        assert_eq!(parsed.word64, 1.0);
        assert_eq!(parsed.word84, 1.0);
        assert_eq!(parsed.slot, 35);
        assert_eq!(parsed.stat_mask(), EntityStatMask::Full);
        assert_eq!(parsed.wire_team(), WireTeam::Red);
        assert_eq!(parsed.encode().body, raw);

        // Mutate every reserved/float payload bit (including signaling NaN) and check lossless round-trip.
        let mut noisy: [u8; EntitySpawnBody::BODY_LEN] =
            std::array::from_fn(|i| (i as u8).wrapping_mul(37).wrapping_add(11));
        noisy[52..56].copy_from_slice(&0x7f80_0001u32.to_be_bytes());
        noisy[28..32].copy_from_slice(&0x8000_0000u32.to_be_bytes());
        let parsed_noisy = EntitySpawnBody::read_body(&noisy).unwrap();
        assert_eq!(parsed_noisy.encode().body, noisy);

        let mut padded = vec![0u8; EntitySpawnBody::PADDED_LEN];
        padded[..EntitySpawnBody::BODY_LEN].copy_from_slice(&noisy);
        padded[EntitySpawnBody::BODY_LEN..].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        let (parsed_padded, pad) = EntitySpawnBody::read_padded(&padded).unwrap();
        assert!(parsed_padded.bit_eq(&parsed_noisy));
        assert_eq!(pad, &[0xaa, 0xbb, 0xcc, 0xdd]);
    }

    #[test]
    fn rejects_wrong_lengths_and_leaves_short_output_untouched() {
        let valid = [0x42u8; EntitySpawnBody::BODY_LEN];
        let body = EntitySpawnBody::read_body(&valid).unwrap();
        for bad_len in [0, 1, 121, 123, 126] {
            assert!(EntitySpawnBody::read_body(&vec![0u8; bad_len]).is_err());
        }
        assert!(EntitySpawnBody::read_padded(&[0u8; 125]).is_err());
        let mut short = [0x5au8; 121];
        assert!(body.write_body(&mut short).is_err());
        assert_eq!(short, [0x5au8; 121]);

        let mut longer = [0x99u8; 126];
        body.write_body(&mut longer).unwrap();
        assert_eq!(&longer[..122], &valid);
        assert_eq!(&longer[122..], &[0x99; 4]);
    }

    #[test]
    fn enum_vocabularies_preserve_unknown_bytes() {
        assert_eq!(EntityStatMask::from_wire(0), EntityStatMask::Full);
        assert_eq!(EntityStatMask::from_wire(1), EntityStatMask::Pristine);
        assert_eq!(EntityStatMask::from_wire(7), EntityStatMask::Unknown(7));
        assert_eq!(EntityStatMask::Unknown(7).raw(), 7);

        assert_eq!(WireTeam::from_wire(0), WireTeam::Neutral);
        assert_eq!(WireTeam::from_wire(1), WireTeam::Blue);
        assert_eq!(WireTeam::from_wire(2), WireTeam::Red);
        assert_eq!(WireTeam::from_wire(9), WireTeam::Unknown(9));
        assert_eq!(WireTeam::from_sim_team(0), WireTeam::Blue);
        assert_eq!(WireTeam::from_sim_team(1), WireTeam::Red);
        assert_eq!(WireTeam::from_sim_team(2), WireTeam::Neutral);

        assert_eq!(EntityLifeState::from_wire(0), EntityLifeState::Alive);
        assert_eq!(EntityLifeState::from_wire(1), EntityLifeState::Dead);
        assert_eq!(
            EntityLifeState::from_wire(2),
            EntityLifeState::CorpseOrPending
        );
        assert_eq!(EntityLifeState::from_wire(9), EntityLifeState::Unknown(9));
        assert_eq!(EntityLifeState::Unknown(9).raw(), 9);
    }

    #[test]
    fn vgr_chunk0_turret_and_semantic_stat_accessors_round_trip() {
        // Exact 126-byte body observed in `vgr_decoded.jsonl` chunk 0 (`op=1010 / 0x03F2`, `len=128`).
        let mut wire = [0u8; EntitySpawnBody::PADDED_LEN];
        wire[0..4].copy_from_slice(&0x0000_0155u32.to_be_bytes());
        wire[4..8].copy_from_slice(&0xc10b_41dau32.to_be_bytes());
        wire[8..12].copy_from_slice(&0x0000_0849u32.to_be_bytes());
        wire[12..16].copy_from_slice(&0x427c_0000u32.to_be_bytes());
        wire[16..20].copy_from_slice(&0x3d75_be29u32.to_be_bytes());
        wire[20..24].copy_from_slice(&0x41b3_47aeu32.to_be_bytes());
        wire[24..28].copy_from_slice(&0xbf35_04f4u32.to_be_bytes());
        wire[32..36].copy_from_slice(&0x3f35_04f2u32.to_be_bytes());
        wire[36..40].copy_from_slice(&0x459c_4000u32.to_be_bytes());
        wire[40..44].copy_from_slice(&0x459c_4000u32.to_be_bytes());
        wire[64..68].copy_from_slice(&0x3f80_0000u32.to_be_bytes());
        wire[84..88].copy_from_slice(&0x3f80_0000u32.to_be_bytes());
        wire[88..96].copy_from_slice(&[1; 8]);
        wire[96..104].copy_from_slice(&[1, 1, 15, 1, 1, 1, 1, 1]);
        wire[112..116].copy_from_slice(&u32::MAX.to_be_bytes());
        wire[116..122].copy_from_slice(&[0x23, 0x00, 0x00, 0x01, 0xff, 0x02]);

        let (mut parsed, tail) = EntitySpawnBody::read_padded(&wire).unwrap();
        assert_eq!(tail, &[0, 0, 0, 0]);
        assert_eq!(parsed.attack_speed(), 1.0);
        assert_eq!(parsed.stat_level(), 1.0);
        assert_eq!(parsed.owner_actor(), None);
        assert_eq!(parsed.life_state(), EntityLifeState::Alive);

        parsed.set_max_hp_bonus(250.0);
        parsed.set_max_hp_pct(0.15);
        parsed.set_move_speed(3.3);
        parsed.set_move_speed_bonus(0.4);
        parsed.set_move_speed_pct(0.1);
        parsed.set_attack_speed(1.05);
        parsed.set_attack_speed_bonus(0.25);
        parsed.set_attack_speed_pct(0.12);
        parsed.set_barrier(150.0);
        parsed.set_max_barrier(300.0);
        parsed.set_stat_level(6.0);
        parsed.set_owner_actor(Some(1500));
        parsed.set_life_state(EntityLifeState::Dead);

        let rt = EntitySpawnBody::read_body(&parsed.to_bytes()).unwrap();
        assert_eq!(rt.max_hp_bonus(), 250.0);
        assert_eq!(rt.max_hp_pct(), 0.15);
        assert_eq!(rt.move_speed(), 3.3);
        assert_eq!(rt.move_speed_bonus(), 0.4);
        assert_eq!(rt.move_speed_pct(), 0.1);
        assert_eq!(rt.attack_speed(), 1.05);
        assert_eq!(rt.attack_speed_bonus(), 0.25);
        assert_eq!(rt.attack_speed_pct(), 0.12);
        assert_eq!(rt.barrier(), 150.0);
        assert_eq!(rt.max_barrier(), 300.0);
        assert_eq!(rt.stat_level(), 6.0);
        assert_eq!(rt.owner_actor(), Some(1500));
        assert_eq!(rt.life_state(), EntityLifeState::Dead);
    }

    #[test]
    fn empty_skin_matches_empty_string_jhash2() {
        assert_eq!(EntitySpawnBody::EMPTY_SKIN, 0x3df6_41a9);
        assert_eq!(EntitySpawnBody::EMPTY_SKIN, crate::skin_hash(""));
    }
}
