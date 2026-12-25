//! Full `0x03F3` (`HeroSpawn`, 750B) wire codec using `binrw`.
use super::entity_spawn::EntitySpawnBody;
use crate::codec::invalid;
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io::{self, Cursor, Read, Seek, Write};

/// Closed lossless enum for byte `16` (`flags16 >> 8`, draft lane/position role) in `0x03F3`
/// (`HeroSpawn`).
///
/// CE 4.13.4 (`libGameKindred.so`: decode `0x82c104` skips byte-swapping `+0x10..+0x12`; exec
/// `0x828d58` loads `[x19, #0x10]` into `ActionHeroSpawn+0x2c`; `ActionHeroSpawn::Execute`
/// `0xc039d4..0xc03a04` stores it via `0xbec6a8` into `PlayerInfo+0x94` only when `!= 0xff`;
/// HUD widget `0xb12090` dispatches `0..=5` through jump table `0x1abbb64` to the six
/// `role_*` icon keys, also present verbatim in Windows 4.13.0 `Vainglory.exe`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroDraftRole {
    /// Captain (`0`, `"role_captain"`).
    Captain,
    /// Jungler (`1`, `"role_jungler"`).
    Jungler,
    /// Top lane (`2`, `"role_top"`).
    Top,
    /// Middle lane (`3`, `"role_middle"`).
    Middle,
    /// Bottom lane (`4`, `"role_bottom"`).
    Bottom,
    /// Carry (`5`, `"role_carry"`).
    Carry,
    /// Unset sentinel (`0xff`): causes `ActionHeroSpawn::Execute` (`0xc039d8`) to skip updating
    /// both `PlayerInfo+0x94` (role) and `PlayerInfo+0x98` (build path).
    #[default]
    Unset,
    /// Unobserved byte value preserved losslessly.
    Unknown(u8),
}

impl HeroDraftRole {
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Captain,
            1 => Self::Jungler,
            2 => Self::Top,
            3 => Self::Middle,
            4 => Self::Bottom,
            5 => Self::Carry,
            0xff => Self::Unset,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Captain => 0,
            Self::Jungler => 1,
            Self::Top => 2,
            Self::Middle => 3,
            Self::Bottom => 4,
            Self::Carry => 5,
            Self::Unset => 0xff,
            Self::Unknown(other) => other,
        }
    }
}

/// Closed lossless enum for byte `17` (`flags16 & 0xff`, draft build path / role icon tint) in
/// `0x03F3` (`HeroSpawn`).
///
/// CE 4.13.4 (`libGameKindred.so`: `0x828d5c` loads `[x19, #0x11]` into `ActionHeroSpawn+0x30`;
/// `ActionHeroSpawn::Execute` `0xc039d4..0xc03a04` stores it via `0xbec704` into `PlayerInfo+0x98`
/// only when byte `16` != `0xff`; HUD widget `0xb12150..0xb12194` maps `0..=2` to RGBA8888
/// little-endian tint words `0xff5271eb` Red/Weapon, `0xfffae076` Cyan/Crystal, `0xff3ac8f6`
/// Gold/Utility, and all other values to neutral gray `0xffc8c8c8`).
///
/// In live ARAL matchmaking (`ff8a37e1`, `8033dd36`, `b98d3255`), byte `16` is always `0xff`
/// (no lane-role draft), while a human who sent `0x0462` (`SelectBuildPath`) in lobby may carry
/// `0xff00` (`Weapon`, e.g. `ff8a37e1 #635` -> Glaive `1501`), `0xff01` (`Crystal`), or `0xff02`
/// (`Utility`, e.g. `8033dd36 #583` -> Amael `1504`); the client's `0xc039d8` guard ignores byte
/// `17` whenever byte `16 == 0xff`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroDraftBuildPath {
    /// Weapon path (`0`, RGBA8888 `#eb7152ff` / `0xff5271eb`).
    Weapon,
    /// Crystal path (`1`, RGBA8888 `#76e0faff` / `0xfffae076`).
    Crystal,
    /// Utility path (`2`, RGBA8888 `#f6c83aff` / `0xff3ac8f6`).
    Utility,
    /// Unset sentinel (`0xff`, neutral gray `#c8c8c8ff` / `0xffc8c8c8`).
    #[default]
    Unset,
    /// Unobserved byte value preserved losslessly.
    Unknown(u8),
}

impl HeroDraftBuildPath {
    #[must_use]
    pub const fn from_wire(raw: u8) -> Self {
        match raw {
            0 => Self::Weapon,
            1 => Self::Crystal,
            2 => Self::Utility,
            0xff => Self::Unset,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn raw(self) -> u8 {
        match self {
            Self::Weapon => 0,
            Self::Crystal => 1,
            Self::Utility => 2,
            Self::Unset => 0xff,
            Self::Unknown(other) => other,
        }
    }
}

/// Closed lossless enum for bytes `330..334` (`death_state`) in `0x03F3` (`HeroSpawn`).
///
/// CE 4.13.x (`0x828bd0` -> `0xc55ac4` -> `0xc55dd4` -> `0xc5538c`, shared with `EntitySpawn`
/// byte `118`) maps `0 => Alive (state 1)` and `1 | 2 => Dead (state 3)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeroDeathState {
    /// Active living hero (`0`).
    #[default]
    Alive,
    /// Dead hero (`1`).
    Dead,
    /// Dead / pending-respawn sentinel (`2`, observed during death transitions).
    CorpseOrPending,
    /// Unobserved 32-bit wire state preserved losslessly.
    Unknown(u32),
}

impl HeroDeathState {
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::Alive,
            1 => Self::Dead,
            2 => Self::CorpseOrPending,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub const fn raw(self) -> u32 {
        match self {
            Self::Alive => 0,
            Self::Dead => 1,
            Self::CorpseOrPending => 2,
            Self::Unknown(other) => other,
        }
    }
}

impl BinRead for HeroDeathState {
    type Args<'a> = ();

    fn read_options<R: Read + Seek>(
        reader: &mut R,
        endian: binrw::Endian,
        args: Self::Args<'_>,
    ) -> binrw::BinResult<Self> {
        u32::read_options(reader, endian, args).map(Self::from_wire)
    }
}

impl BinWrite for HeroDeathState {
    type Args<'a> = ();

    fn write_options<W: Write + Seek>(
        &self,
        writer: &mut W,
        endian: binrw::Endian,
        args: Self::Args<'_>,
    ) -> binrw::BinResult<()> {
        self.raw().write_options(writer, endian, args)
    }
}

/// 50-byte core prefix of `0x03F3` (`Opcode::HeroSpawn`) up through `max_hp`.
#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct HeroSpawnPrefix {
    pub template: u32,
    pub skin: u32,
    pub actor: u32,
    pub team: u32,
    pub flags16: u16,
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub hp: f32,
    pub max_hp: f32,
}

/// Exact 750-byte `0x03F3` (`Opcode::HeroSpawn`) body (746-byte CE 4.13.x copy + 4-byte Blowfish tail).
///
/// Field `word226` retains its legacy field name for workspace source compatibility (`crates/game`);
/// it holds `StatBlock.stat[31]` layer `0` (`crit_damage_base`, default `0.5`) — use
/// [`Self::crit_damage_base`] / [`Self::set_crit_damage_base`].
#[derive(Clone, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
pub struct HeroSpawnBody {
    /// Entity template ID (`0..4`; `u16` `EntityTemplate` raw IDs occupy bytes `2..4`).
    pub template: u32,
    /// Skin hash (`4..8`, Jenkins `lookup2`).
    pub skin: u32,
    /// Authoritative wire actor ID (`8..12`; `u16` `wire_id` occupies bytes `10..12`).
    pub actor: u32,
    /// One-based wire team (`12..16`: `1` Blue, `2` Red, `0` Neutral).
    pub team: u32,
    /// Packed two-byte draft descriptor (`16..18`, never byte-swapped by CE 4.13.4 `0x82c104`):
    /// high byte (`body[16]`) is [`HeroDraftRole`] and low byte (`body[17]`) is
    /// [`HeroDraftBuildPath`]. Defaults to `0xffff` (`Unset`, `Unset`).
    pub flags16: u16,
    /// World `[x, y_or_height, z]` position (`18..30`).
    pub position: [f32; 3],
    /// Facing/forward vector `[fx, fy, fz]` (`30..42`; `34..38` carries `-0.0` on Solo opening).
    pub forward: [f32; 3],
    /// Current HP (`42..46`, `StatBlock.resources[0]`).
    pub hp: f32,
    /// Maximum HP base (`46..50`, `StatBlock.stat[0]` layer `0`).
    pub max_hp: f32,
    /// Maximum HP flat bonus (`50..54`, `StatBlock.stat[0]` layer `1`).
    pub max_hp_bonus: f32,
    /// Maximum HP percentage modifier (`54..58`, `StatBlock.stat[0]` layer `2`).
    pub max_hp_pct: f32,
    /// Alternate HP resource pool (`58..62`, `StatBlock.resources[1]`; e.g., Alpha Reboot HP).
    pub alt_hp: f32,
    /// Alternate HP maximum base (`62..66`, `StatBlock.stat[44]` layer `0`; `600.0` on Alpha).
    pub max_alt_hp: f32,
    /// Alternate HP maximum flat bonus (`66..70`, `StatBlock.stat[44]` layer `1`).
    pub max_alt_hp_bonus: f32,
    /// Alternate HP maximum percentage modifier (`70..74`, `StatBlock.stat[44]` layer `2`).
    pub max_alt_hp_pct: f32,
    /// Movement speed base (`74..78`, `StatBlock.stat[18]` layer `0`).
    pub move_speed: f32,
    /// Movement speed flat bonus (`78..82`, `StatBlock.stat[18]` layer `1`).
    pub move_speed_bonus: f32,
    /// Movement speed percentage modifier (`82..86`, `StatBlock.stat[18]` layer `2`).
    pub move_speed_pct: f32,
    /// Dead/unconsumed gap in CE 4.13.x (`86..98`): `0x828a10` never reads offsets `0x56..0x62`.
    pub reserved_86: [u8; 12],
    /// Attack speed base (`98..102`, `StatBlock.stat[15]` layer `0`).
    pub attack_speed: f32,
    /// Attack speed flat bonus (`102..106`, `StatBlock.stat[15]` layer `1`).
    pub attack_speed_bonus: f32,
    /// Attack speed percentage modifier (`106..110`, `StatBlock.stat[15]` layer `2`).
    pub attack_speed_pct: f32,
    /// Critical strike chance base (`110..114`, `StatBlock.stat[30]` layer `0`).
    pub crit_chance: f32,
    /// Critical strike chance flat bonus (`114..118`, `StatBlock.stat[30]` layer `1`).
    pub crit_chance_bonus: f32,
    /// Critical strike chance percentage modifier (`118..122`, `StatBlock.stat[30]` layer `2`).
    pub crit_chance_pct: f32,
    /// Current energy (`122..126`, `StatBlock.resources[2]`).
    pub energy: f32,
    /// Maximum energy base (`126..130`, `StatBlock.stat[2]` layer `0`).
    pub max_energy: f32,
    /// Maximum energy flat bonus (`130..134`, `StatBlock.stat[2]` layer `1`).
    pub max_energy_bonus: f32,
    /// Maximum energy percentage modifier (`134..138`, `StatBlock.stat[2]` layer `2`).
    pub max_energy_pct: f32,
    /// Current alternate energy / secondary hero bar (`138..142`, `StatBlock.resources[3]`; e.g.,
    /// Idris Stamina/Focus, Alpha Core Overload, Rage/Energy).
    pub alt_energy: f32,
    /// Alternate energy maximum base (`142..146`, `StatBlock.stat[43]` layer `0`).
    pub max_alt_energy: f32,
    /// Alternate energy maximum flat bonus (`146..150`, `StatBlock.stat[43]` layer `1`).
    pub max_alt_energy_bonus: f32,
    /// Alternate energy maximum percentage modifier (`150..154`, `StatBlock.stat[43]` layer `2`).
    pub max_alt_energy_pct: f32,
    /// Crystal power base (`154..158`, `StatBlock.stat[5]` layer `0`).
    pub crystal_power: f32,
    /// Crystal power flat bonus (`158..162`, `StatBlock.stat[5]` layer `1`).
    pub crystal_power_bonus: f32,
    /// Crystal power percentage modifier (`162..166`, `StatBlock.stat[5]` layer `2`).
    pub crystal_power_pct: f32,
    /// Stat 6 base (`166..170`, `StatBlock.stat[6]` layer `0`; note `0x82c318..0x82c330` omits byte
    /// swap on `+0xa6..+0xb2` even though `0x828b24` reads it).
    pub stat6_base: f32,
    /// Stat 6 flat bonus (`170..174`, `StatBlock.stat[6]` layer `1`).
    pub stat6_bonus: f32,
    /// Stat 6 percentage modifier (`174..178`, `StatBlock.stat[6]` layer `2`).
    pub stat6_pct: f32,
    /// Cooldown speed base (`178..182`, `StatBlock.stat[25]` layer `0`).
    pub cooldown_speed: f32,
    /// Cooldown speed flat bonus (`182..186`, `StatBlock.stat[25]` layer `1`).
    pub cooldown_speed_bonus: f32,
    /// Cooldown speed percentage modifier (`186..190`, `StatBlock.stat[25]` layer `2`).
    pub cooldown_speed_pct: f32,
    /// Armor base (`190..194`, `StatBlock.stat[7]` layer `0`).
    pub armor: f32,
    /// Armor flat bonus (`194..198`, `StatBlock.stat[7]` layer `1`).
    pub armor_bonus: f32,
    /// Armor percentage modifier (`198..202`, `StatBlock.stat[7]` layer `2`).
    pub armor_pct: f32,
    /// Shield base (`202..206`, `StatBlock.stat[8]` layer `0`).
    pub shield: f32,
    /// Shield flat bonus (`206..210`, `StatBlock.stat[8]` layer `1`).
    pub shield_bonus: f32,
    /// Shield percentage modifier (`210..214`, `StatBlock.stat[8]` layer `2`).
    pub shield_pct: f32,
    /// Weapon power base (`214..218`, `StatBlock.stat[4]` layer `0`).
    pub weapon_power: f32,
    /// Weapon power flat bonus (`218..222`, `StatBlock.stat[4]` layer `1`).
    pub weapon_power_bonus: f32,
    /// Weapon power percentage modifier (`222..226`, `StatBlock.stat[4]` layer `2`).
    pub weapon_power_pct: f32,
    /// Crit damage base (`226..230`, `StatBlock.stat[31]` layer `0`; `0.5` default = +50% crit damage,
    /// `STAT_TABLE_CRIT_D_SMALL`). Retained as `word226` for external compatibility; use
    /// [`Self::crit_damage_base`] / [`Self::set_crit_damage_base`].
    pub word226: f32,
    /// Crit damage flat bonus (`230..234`, `StatBlock.stat[31]` layer `1`).
    pub crit_damage_bonus: f32,
    /// Crit damage percentage modifier (`234..238`, `StatBlock.stat[31]` layer `2`).
    pub crit_damage_pct: f32,
    /// Armor pierce base (`238..242`, `StatBlock.stat[9]` layer `0`).
    pub armor_pierce: f32,
    /// Armor pierce flat bonus (`242..246`, `StatBlock.stat[9]` layer `1`).
    pub armor_pierce_bonus: f32,
    /// Armor pierce percentage modifier (`246..250`, `StatBlock.stat[9]` layer `2`).
    pub armor_pierce_pct: f32,
    /// Stat 10 base (`250..254`, `StatBlock.stat[10]` layer `0`).
    pub stat10_base: f32,
    /// Stat 10 flat bonus (`254..258`, `StatBlock.stat[10]` layer `1`).
    pub stat10_bonus: f32,
    /// Stat 10 percentage modifier (`258..262`, `StatBlock.stat[10]` layer `2`).
    pub stat10_pct: f32,
    /// Shield pierce base (`262..266`, `StatBlock.stat[11]` layer `0`).
    pub shield_pierce: f32,
    /// Shield pierce flat bonus (`266..270`, `StatBlock.stat[11]` layer `1`).
    pub shield_pierce_bonus: f32,
    /// Shield pierce percentage modifier (`270..274`, `StatBlock.stat[11]` layer `2`).
    pub shield_pierce_pct: f32,
    /// Stat 12 base (`274..278`, `StatBlock.stat[12]` layer `0`).
    pub stat12_base: f32,
    /// Stat 12 flat bonus (`278..282`, `StatBlock.stat[12]` layer `1`).
    pub stat12_bonus: f32,
    /// Stat 12 percentage modifier (`282..286`, `StatBlock.stat[12]` layer `2`).
    pub stat12_pct: f32,
    /// Spendable gold baseline, `StatBlock.resources[6]` (`286..290`).
    pub gold: f32,
    /// Cumulative earned gold baseline, `StatBlock.resources[7]` (`290..294`).
    pub cumulative_gold: f32,
    /// Hero level, `StatBlock.stat[40]` (`294..298`, `0x126`).
    pub level: f32,
    /// Hero kills count, `StatBlock.stat[41]` (`298..302`, `0x12a`, scoreboard/kill feed).
    pub kills: f32,
    /// Hero deaths count, `StatBlock.stat[42]` (`302..306`, `0x12e`).
    pub deaths: f32,
    /// Hero assists count, `StatBlock.resources[11]` (`306..310`, `0x132`).
    pub assists: f32,
    /// Hero creep score, `StatBlock.resources[14]` (`310..314`, `0x136`).
    pub creep_score: f32,
    /// Unspent ability upgrade points, `StatBlock.stat[29]` (`314..318`, `0x13a`).
    pub skill_points: f32,
    /// Current XP, `StatBlock.resources[8]` (`318..322`, `0x13e`).
    pub xp: f32,
    /// XP required for next level, `StatBlock.stat[39]` (`322..326`, `0x142`).
    pub xp_required: f32,
    /// Alternate stat table selector mask (`326..330`, `0x146`); must stay `0` for standard stats.
    pub alt_stat_mask: u32,
    /// Initial life/death state (`330..334`, `0x14a`, `0x828bd0` -> `0xc55ac4`: `0` Alive, `1 | 2` Dead).
    pub death_state: HeroDeathState,
    /// Remaining respawn timer in seconds (`334..338`, `0x14e`, `-1.0` when alive, `0xc79b54`).
    pub respawn_seconds: f32,
    /// Current barrier shield, `StatBlock.resources[4]` (`338..342`, `0x152`, `0x94058c`).
    pub barrier: f32,
    /// Maximum barrier shield, `StatBlock.stat[32]` layer `0` (`342..346`, `0x156`).
    pub max_barrier: f32,
    /// Current fortified health, `StatBlock.resources[5]` (`346..350`, `0x15a`, `0x94050c`).
    pub fortified_health: f32,
    /// Populated inventory slot count (`350..354`, `0x15e`, big-endian `0..=10`).
    pub item_count: u32,
    /// Equipped item template IDs (`354..394`, `0x162..0x18a`, 10 entries).
    pub item_ids: [u32; 10],
    /// Equipped item instance handles (`394..434`, `0x18a..0x1b2`, 10 entries).
    pub item_handles: [u32; 10],
    /// Equipped item stack counts (`434..474`, `0x1b2..0x1da`, 10 entries).
    pub item_stacks: [u32; 10],
    /// Equipped item remaining cooldown seconds (`474..514`, `0x1da..0x202`, 10 entries).
    pub item_cooldowns: [f32; 10],
    /// Equipped item remaining charges (`514..554`, `0x202..0x22a`, 10 entries).
    pub item_charges: [u32; 10],
    /// Hero-specific ability indices (`554..566`, `0x22a..0x236`, e.g. Baron's `[1, 2, 3]`).
    pub ability_slots: [u32; 3],
    /// Ability upgrade ranks (`566..578`, `0x236..0x242`, A/B/C ranks).
    pub ability_levels: [u32; 3],
    /// Seconds to the next charge or regular cooldown expiry (`578..590`, `0x242..0x24e`).
    pub ability_cooldowns: [f32; 3],
    /// Available charges (`590..593`, `0x24e..0x251`). A multi-charge skill can still
    /// have charges while its timer runs. The field name is kept for source compatibility.
    pub ability_cooldown_flags: [u8; 3],
    /// Populated ability count (`593..597`, `0x251..0x255`, big-endian `0..=3`).
    pub ability_count: u32,
    /// Number of populated talent slots (`597..601`, `0x255`, little-endian on wire).
    #[brw(little)]
    pub talent_count: u32,
    /// `lookup2(0x12345678)` hashes of `"*<TalentId>*"` (`601..633`, `0x259`).
    pub talent_hashes: [u32; 8],
    /// Per-slot talent levels (`633..665`, `0x279`).
    pub talent_levels: [u32; 8],
    /// Per-slot unlock flags (`665..697`, `0x299`, `1` when unlocked).
    pub talent_unlocked: [u32; 8],
    /// Currently equipped talent `"*<TalentId>*"` hash, or `0` (`697..701`, `0x2b9`).
    pub equipped_talent_hash: u32,
    /// Currently equipped talent level, or `0` (`701..705`, `0x2bd`).
    pub equipped_talent_level: u32,
    /// Active declaration flag (`705..709`, `0x2c1`, `1` on initialized hero spawns).
    pub active_flag: u32,
    /// Controller selector (`709..713`, `0x2c5`): human in ARAL and Solo, team for a Solo bot.
    pub selector: u32,
    /// Per-viewer initial visibility required flags (`713..721`, `0x2c9..0x2d1`).
    pub visibility_required: [u8; 8],
    /// Per-viewer initial visibility mask (`721..729`, `0x2d1..0x2d9`).
    pub visibility_mask: [u8; 8],
    /// Per-viewer auxiliary visibility flags (`729..737`, `0x2d9..0x2e1`).
    pub visibility_aux: [u8; 8],
    /// Navigation/terrain layer index (`737..741`, `0x2e1..0x2e5`, `0..7` passed to `0xdf0108`/`0xc5fe08`).
    pub nav_layer: u32,
    /// Owner/parent actor reference or `u32::MAX` when unowned (`741..745`, `0x2e5..0x2e9`, `0xc5daec`).
    pub owner_actor: u32,
    /// Scene actor registration slot (`745`).
    pub slot: u8,
    /// Trailing 4-byte Blowfish alignment tail (`746..750`, outside CE 4.13.x `0x2ea = 746B` copy).
    pub reserved_746: [u8; 4],
}

impl Default for HeroSpawnBody {
    fn default() -> Self {
        Self {
            template: 0,
            skin: 0,
            actor: 0,
            team: 0,
            flags16: 0,
            position: [0.0; 3],
            forward: [0.0; 3],
            hp: 0.0,
            max_hp: 0.0,
            max_hp_bonus: 0.0,
            max_hp_pct: 0.0,
            alt_hp: 0.0,
            max_alt_hp: 0.0,
            max_alt_hp_bonus: 0.0,
            max_alt_hp_pct: 0.0,
            move_speed: 0.0,
            move_speed_bonus: 0.0,
            move_speed_pct: 0.0,
            reserved_86: [0; 12],
            attack_speed: 0.0,
            attack_speed_bonus: 0.0,
            attack_speed_pct: 0.0,
            crit_chance: 0.0,
            crit_chance_bonus: 0.0,
            crit_chance_pct: 0.0,
            energy: 0.0,
            max_energy: 0.0,
            max_energy_bonus: 0.0,
            max_energy_pct: 0.0,
            alt_energy: 0.0,
            max_alt_energy: 0.0,
            max_alt_energy_bonus: 0.0,
            max_alt_energy_pct: 0.0,
            crystal_power: 0.0,
            crystal_power_bonus: 0.0,
            crystal_power_pct: 0.0,
            stat6_base: 0.0,
            stat6_bonus: 0.0,
            stat6_pct: 0.0,
            cooldown_speed: 0.0,
            cooldown_speed_bonus: 0.0,
            cooldown_speed_pct: 0.0,
            armor: 0.0,
            armor_bonus: 0.0,
            armor_pct: 0.0,
            shield: 0.0,
            shield_bonus: 0.0,
            shield_pct: 0.0,
            weapon_power: 0.0,
            weapon_power_bonus: 0.0,
            weapon_power_pct: 0.0,
            word226: 0.0,
            crit_damage_bonus: 0.0,
            crit_damage_pct: 0.0,
            armor_pierce: 0.0,
            armor_pierce_bonus: 0.0,
            armor_pierce_pct: 0.0,
            stat10_base: 0.0,
            stat10_bonus: 0.0,
            stat10_pct: 0.0,
            shield_pierce: 0.0,
            shield_pierce_bonus: 0.0,
            shield_pierce_pct: 0.0,
            stat12_base: 0.0,
            stat12_bonus: 0.0,
            stat12_pct: 0.0,
            gold: 0.0,
            cumulative_gold: 0.0,
            level: 0.0,
            kills: 0.0,
            deaths: 0.0,
            assists: 0.0,
            creep_score: 0.0,
            skill_points: 0.0,
            xp: 0.0,
            xp_required: 0.0,
            alt_stat_mask: 0,
            death_state: HeroDeathState::Alive,
            respawn_seconds: 0.0,
            barrier: 0.0,
            max_barrier: 0.0,
            fortified_health: 0.0,
            item_count: 0,
            item_ids: [0; 10],
            item_handles: [0; 10],
            item_stacks: [0; 10],
            item_cooldowns: [0.0; 10],
            item_charges: [0; 10],
            ability_slots: [0; 3],
            ability_levels: [0; 3],
            ability_cooldowns: [0.0; 3],
            ability_cooldown_flags: [0; 3],
            ability_count: 0,
            talent_count: 0,
            talent_hashes: [0; 8],
            talent_levels: [0; 8],
            talent_unlocked: [0; 8],
            equipped_talent_hash: 0,
            equipped_talent_level: 0,
            active_flag: 0,
            selector: 0,
            visibility_required: [0; 8],
            visibility_mask: [0; 8],
            visibility_aux: [0; 8],
            nav_layer: 0,
            owner_actor: 0,
            slot: 0,
            reserved_746: [0; 4],
        }
    }
}

impl HeroSpawnBody {
    /// Exact Blowfish-aligned `0x03F3` body length in bytes.
    pub const BODY_LEN: usize = 750;
    /// Unpadded Android `0x03F3` struct size in bytes before the 4-byte alignment tail.
    pub const UNPADDED_LEN: usize = 746;
    /// Default descriptor halfword at bytes `16..18` (`HeroDraftRole::Unset`, `HeroDraftBuildPath::Unset`).
    pub const DEFAULT_FLAGS16: u16 =
        Self::pack_draft_descriptor(HeroDraftRole::Unset, HeroDraftBuildPath::Unset);
    /// Measured Solo opening ground Y coordinate bits (`0x3d75_be29`).
    pub const GROUND_HEIGHT_BITS: u32 = EntitySpawnBody::GROUND_HEIGHT_BITS;
    /// Active hero declaration marker written at bytes `705..709`.
    pub const ACTIVE_FLAG: u32 = 1;
    /// Human controller in the ARAL and Solo hero declarations.
    pub const HUMAN_SELECTOR: u32 = u32::MAX;

    /// Constructs a standard baseline `HeroSpawnBody` (`flags16 = 0xffff`, `forward = [1.0, 0.0, 0.0]`).
    pub fn new(template: u32, skin: u32, actor: u32, team: u32, slot: u8) -> Self {
        Self {
            template,
            skin,
            actor,
            team,
            flags16: Self::DEFAULT_FLAGS16,
            forward: [1.0, 0.0, 0.0],
            slot,
            ..Default::default()
        }
    }

    /// Reads an exact 750-byte `0x03F3` body in big-endian order.
    pub fn read_body(body: &[u8]) -> io::Result<Self> {
        if body.len() != Self::BODY_LEN {
            return Err(invalid("invalid HeroSpawn body length"));
        }
        let mut cursor = Cursor::new(body);
        Self::read_be(&mut cursor).map_err(|_| invalid("invalid HeroSpawn body"))
    }

    /// Reads the 50-byte core `HeroSpawn` prefix (`template..=max_hp`) from any `50+`-byte body.
    pub fn read_summary_prefix(body: &[u8]) -> io::Result<HeroSpawnPrefix> {
        HeroSpawnPrefix::read_be(&mut Cursor::new(body))
            .map_err(|_| invalid("truncated HeroSpawn prefix"))
    }

    /// Reads either an unpadded 746-byte replay body or a 750-byte aligned body.
    pub fn read_unpadded_or_padded(body: &[u8]) -> io::Result<Self> {
        match body.len() {
            Self::BODY_LEN => Self::read_body(body),
            Self::UNPADDED_LEN => {
                let mut padded = [0u8; Self::BODY_LEN];
                padded[..Self::UNPADDED_LEN].copy_from_slice(body);
                Self::read_body(&padded)
            }
            _ => Err(invalid("invalid HeroSpawn body length")),
        }
    }

    /// Writes the 750-byte big-endian body into `dst[..750]` without modifying trailing bytes.
    pub fn write_body(&self, dst: &mut [u8]) -> io::Result<()> {
        let out = dst
            .get_mut(..Self::BODY_LEN)
            .ok_or_else(|| invalid("HeroSpawn output buffer too small"))?;
        let mut cursor = Cursor::new(out);
        self.write_be(&mut cursor)
            .map_err(|_| invalid("failed to write HeroSpawn body"))?;
        debug_assert_eq!(cursor.position(), Self::BODY_LEN as u64);
        Ok(())
    }

    /// Serializes the body into an exact 750-byte vector.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = vec![0u8; Self::BODY_LEN];
        self.write_body(&mut out)
            .expect("HeroSpawnBody fits BODY_LEN");
        out
    }

    /// Encodes as an `Opcode::HeroSpawn` (`0x03F3`) [`Message`].
    pub fn encode(&self) -> Message {
        Message::known(Opcode::HeroSpawn, self.to_vec())
    }

    /// Packs a `(HeroDraftRole, HeroDraftBuildPath)` pair into big-endian `flags16` (`body[16..18]`).
    #[must_use]
    pub const fn pack_draft_descriptor(role: HeroDraftRole, path: HeroDraftBuildPath) -> u16 {
        u16::from_be_bytes([role.raw(), path.raw()])
    }

    /// Decodes the draft lane/position role byte at `body[16]` (`flags16 >> 8`).
    #[must_use]
    pub const fn draft_role(&self) -> HeroDraftRole {
        HeroDraftRole::from_wire(self.flags16.to_be_bytes()[0])
    }

    /// Decodes the draft build path byte at `body[17]` (`flags16 & 0xff`).
    #[must_use]
    pub const fn draft_build_path(&self) -> HeroDraftBuildPath {
        HeroDraftBuildPath::from_wire(self.flags16.to_be_bytes()[1])
    }

    /// Updates `flags16` (`body[16..18]`) from typed draft role and build path enums.
    pub fn set_draft_descriptor(&mut self, role: HeroDraftRole, path: HeroDraftBuildPath) {
        self.flags16 = Self::pack_draft_descriptor(role, path);
    }

    /// Compares two bodies byte-for-byte on the wire, distinguishing `-0.0` and NaN payloads.
    pub fn bit_eq(&self, other: &Self) -> bool {
        self.to_vec() == other.to_vec()
    }

    /// Returns `(gold, cumulative_gold)` when the standard stat table is active (`alt_stat_mask == 0`).
    pub fn gold_baseline(&self) -> Option<(f32, f32)> {
        (self.alt_stat_mask == 0).then_some((self.gold, self.cumulative_gold))
    }

    /// Validates `alt_stat_mask == 0` and finite non-negative gold baselines before updating.
    pub fn set_gold(&mut self, gold: f32, cumulative: f32) -> io::Result<()> {
        if self.alt_stat_mask != 0
            || !gold.is_finite()
            || !cumulative.is_finite()
            || gold < 0.0
            || cumulative < 0.0
        {
            return Err(invalid("invalid spawn gold baseline"));
        }
        self.gold = gold;
        self.cumulative_gold = cumulative;
        Ok(())
    }

    /// Critical damage base modifier (`StatBlock.stat[31]` layer `0`, stored in `self.word226`).
    #[must_use]
    pub const fn crit_damage_base(&self) -> f32 {
        self.word226
    }

    /// Sets critical damage base modifier (`self.word226`).
    pub fn set_crit_damage_base(&mut self, value: f32) {
        self.word226 = value;
    }

    /// Optional owner/summoner actor ID (`None` when `owner_actor == u32::MAX`).
    #[must_use]
    pub const fn owner(&self) -> Option<u32> {
        if self.owner_actor == u32::MAX {
            None
        } else {
            Some(self.owner_actor)
        }
    }

    /// Sets [`Self::owner_actor`] (`u32::MAX` when `None`).
    pub fn set_owner(&mut self, owner: Option<u32>) {
        self.owner_actor = owner.unwrap_or(u32::MAX);
    }

    /// Register the actor for all viewers, with sight initially restricted to its own team.
    /// The team on a hero declaration is already the one-based wire index.
    pub fn set_team_visibility(&mut self) {
        self.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
        self.visibility_mask = [0; 8];
        self.visibility_aux = [0; 8];
        if let Some(entry) = self.visibility_mask.get_mut(self.team as usize) {
            *entry = EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
        }
    }

    /// Applies Android Solo full-declaration selectors and opening visibility flags.
    pub fn apply_solo_profile(&mut self, bot: bool, sim_team: u8, tick: u64) {
        self.selector = if bot {
            u32::from(sim_team)
        } else {
            Self::HUMAN_SELECTOR
        };
        self.owner_actor = u32::MAX;
        self.respawn_seconds = -1.0;
        if tick == 0 {
            self.position[1] = f32::from_bits(Self::GROUND_HEIGHT_BITS);
            self.forward[1] = -0.0_f32;
            self.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
            if let Some(entry) = self.visibility_mask.get_mut(usize::from(sim_team) + 1) {
                *entry = EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
            }
        }
    }
}

impl HeroSpawnBody {
    /// Populate the hero's `TalentComponent` declaration arrays (`597..705`).
    pub fn set_talents(&mut self, slots: &[(u32, u32, bool)], equipped: Option<(u32, u32)>) {
        self.talent_hashes = [0; 8];
        self.talent_levels = [0; 8];
        self.talent_unlocked = [0; 8];
        let count = slots.len().min(8);
        self.talent_count = count as u32;
        for (idx, &(hash, level, unlocked)) in slots.iter().take(count).enumerate() {
            self.talent_hashes[idx] = hash;
            self.talent_levels[idx] = level;
            self.talent_unlocked[idx] = u32::from(unlocked);
        }
        if let Some((hash, level)) = equipped {
            self.equipped_talent_hash = hash;
            self.equipped_talent_level = level;
        } else {
            self.equipped_talent_hash = 0;
            self.equipped_talent_level = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baron_ability_snapshot_preserves_two_charges_and_partial_recharge() {
        // Solo c65272bb, chunks 2, 4 and 8. The A charge count in 03F3
        // agrees with byte 16 of the following 048A for key 0x865ec0c2.
        const ABILITIES: std::ops::Range<usize> = 554..597;
        const BARON_A_KEY: u32 = 0x865e_c0c2;
        for (seconds_bits, charges, cast_wait_bits, abilities, init) in [
            (
                0u32,
                2,
                0u32,
                [
                    0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 3,
                ],
                [
                    0, 0, 5, 0xf3, 0x86, 0x5e, 0xc0, 0xc2, 0, 0, 0, 0, 0x40, 0xa0, 0, 0, 2, 2, 1,
                    0, 1, 0,
                ],
            ),
            (
                0x408d_0e01,
                1,
                0,
                [
                    0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x40,
                    0x8d, 0x0e, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 3,
                ],
                [
                    0, 0, 5, 0xf3, 0x86, 0x5e, 0xc0, 0xc2, 0, 0, 0, 0, 0x40, 0xa0, 0, 0, 1, 2, 1,
                    0, 1, 0,
                ],
            ),
            (
                0x3eea_f165,
                0,
                0x3eea_f165,
                [
                    0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x3e,
                    0xea, 0xf1, 0x65, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3,
                ],
                [
                    0, 0, 5, 0xf3, 0x86, 0x5e, 0xc0, 0xc2, 0x3e, 0xea, 0xf1, 0x65, 0x40, 0xa0, 0,
                    0, 0, 2, 1, 0, 1, 0,
                ],
            ),
        ] {
            let mut raw = [0; HeroSpawnBody::UNPADDED_LEN];
            raw[ABILITIES].copy_from_slice(&abilities);
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&raw).unwrap();
            let cooldown = crate::InitCooldownBody::read_exact(&init).unwrap();
            assert_eq!(spawn.ability_slots, [1, 2, 3]);
            assert_eq!(spawn.ability_levels, [1, 0, 0]);
            assert_eq!(spawn.ability_cooldowns[0].to_bits(), seconds_bits);
            assert_eq!(spawn.ability_cooldown_flags, [charges, 0, 0]);
            assert_eq!(spawn.ability_count, 3);
            assert_eq!(cooldown.key, BARON_A_KEY);
            assert_eq!(cooldown.flags[0], spawn.ability_cooldown_flags[0]);
            assert_eq!(cooldown.value.to_bits(), cast_wait_bits);
            assert_eq!(&spawn.to_vec()[ABILITIES], &raw[ABILITIES]);
        }
    }

    #[test]
    fn roundtrips_observed_hero_spawn_and_arbitrary_reserved_bytes_losslessly() {
        let mut raw = [0u8; HeroSpawnBody::BODY_LEN];
        raw[0..4].copy_from_slice(&261u32.to_be_bytes());
        raw[4..8].copy_from_slice(&0x5b65_dad4u32.to_be_bytes());
        raw[8..12].copy_from_slice(&1523u32.to_be_bytes());
        raw[12..16].copy_from_slice(&2u32.to_be_bytes());
        raw[16..18].copy_from_slice(&HeroSpawnBody::DEFAULT_FLAGS16.to_be_bytes());
        raw[18..22].copy_from_slice(&94.0f32.to_be_bytes());
        raw[22..26].copy_from_slice(&HeroSpawnBody::GROUND_HEIGHT_BITS.to_be_bytes());
        raw[26..30].copy_from_slice(&6.0f32.to_be_bytes());
        raw[30..34].copy_from_slice(&1.0f32.to_be_bytes());
        raw[34..38].copy_from_slice(&(-0.0f32).to_be_bytes());
        raw[42..46].copy_from_slice(&679.0f32.to_be_bytes());
        raw[46..50].copy_from_slice(&679.0f32.to_be_bytes());
        raw[74..78].copy_from_slice(&3.6f32.to_be_bytes());
        raw[98..102].copy_from_slice(&1.0f32.to_be_bytes());
        raw[122..126].copy_from_slice(&320.0f32.to_be_bytes());
        raw[126..130].copy_from_slice(&320.0f32.to_be_bytes());
        raw[190..194].copy_from_slice(&26.0f32.to_be_bytes());
        raw[202..206].copy_from_slice(&21.0f32.to_be_bytes());
        raw[214..218].copy_from_slice(&71.0f32.to_be_bytes());
        raw[226..230].copy_from_slice(&0.5f32.to_be_bytes());
        raw[286..290].copy_from_slice(&600.0f32.to_be_bytes());
        raw[290..294].copy_from_slice(&600.0f32.to_be_bytes());
        raw[294..298].copy_from_slice(&1.0f32.to_be_bytes());
        raw[314..318].copy_from_slice(&1.0f32.to_be_bytes());
        raw[322..326].copy_from_slice(&68.0f32.to_be_bytes());
        raw[705..709].copy_from_slice(&1u32.to_be_bytes());
        raw[709..713].copy_from_slice(&1u32.to_be_bytes());
        raw[713..721].copy_from_slice(&[1; 8]);
        raw[721..729].copy_from_slice(&[0, 0, 15, 0, 0, 0, 0, 0]);
        raw[741..745].copy_from_slice(&u32::MAX.to_be_bytes());
        raw[745] = 23;

        let parsed = HeroSpawnBody::read_body(&raw).unwrap();
        assert_eq!(parsed.template, 261);
        assert_eq!(parsed.skin, 0x5b65_dad4);
        assert_eq!(parsed.actor, 1523);
        assert_eq!(parsed.team, 2);
        assert_eq!(parsed.flags16, 0xffff);
        assert_eq!(parsed.position[0], 94.0);
        assert_eq!(
            parsed.position[1].to_bits(),
            HeroSpawnBody::GROUND_HEIGHT_BITS
        );
        assert_eq!(parsed.position[2], 6.0);
        assert_eq!(parsed.forward[0], 1.0);
        assert_eq!(parsed.forward[1].to_bits(), 0x8000_0000);
        assert_eq!(parsed.hp, 679.0);
        assert_eq!(parsed.max_hp, 679.0);
        assert_eq!(parsed.move_speed, 3.6);
        assert_eq!(parsed.attack_speed, 1.0);
        assert_eq!(parsed.energy, 320.0);
        assert_eq!(parsed.max_energy, 320.0);
        assert_eq!(parsed.armor, 26.0);
        assert_eq!(parsed.shield, 21.0);
        assert_eq!(parsed.weapon_power, 71.0);
        assert_eq!(parsed.word226, 0.5);
        assert_eq!(parsed.crit_damage_base(), 0.5);
        assert_eq!(parsed.gold_baseline(), Some((600.0, 600.0)));
        assert_eq!(parsed.level, 1.0);
        assert_eq!(parsed.skill_points, 1.0);
        assert_eq!(parsed.xp, 0.0);
        assert_eq!(parsed.xp_required, 68.0);
        assert_eq!(parsed.alt_stat_mask, 0);
        assert_eq!(parsed.active_flag, 1);
        assert_eq!(parsed.selector, 1);
        assert_eq!(parsed.owner_actor, u32::MAX);
        assert_eq!(parsed.owner(), None);
        assert_eq!(parsed.slot, 23);
        assert_eq!(parsed.encode().body, raw);

        // Mutate every byte across all reserved intervals + sNaN + -0.0 and verify 100% round-trip.
        let mut noisy: [u8; HeroSpawnBody::BODY_LEN] =
            std::array::from_fn(|i| (i as u8).wrapping_mul(53).wrapping_add(7));
        noisy[42..46].copy_from_slice(&0x7f80_0001u32.to_be_bytes());
        noisy[34..38].copy_from_slice(&0x8000_0000u32.to_be_bytes());
        let parsed_noisy = HeroSpawnBody::read_body(&noisy).unwrap();
        assert_eq!(parsed_noisy.encode().body, noisy);
    }

    #[test]
    fn rejects_wrong_lengths_and_validates_gold_and_short_output() {
        for bad_len in [0, 1, 745, 746, 749, 751] {
            assert!(HeroSpawnBody::read_body(&vec![0u8; bad_len]).is_err());
        }
        let unpadded = [0x33u8; HeroSpawnBody::UNPADDED_LEN];
        let decoded_unpadded = HeroSpawnBody::read_unpadded_or_padded(&unpadded).unwrap();
        assert_eq!(&decoded_unpadded.to_vec()[..746], &unpadded[..]);
        assert_eq!(&decoded_unpadded.to_vec()[746..], &[0; 4]);
        assert!(HeroSpawnBody::read_unpadded_or_padded(&[0u8; 747]).is_err());

        let mut body = HeroSpawnBody::default();
        assert!(body.set_gold(250.0, 2000.0).is_ok());
        assert_eq!(body.gold_baseline(), Some((250.0, 2000.0)));
        assert!(body.set_gold(-1.0, 2000.0).is_err());
        assert!(body.set_gold(f32::NAN, 2000.0).is_err());
        body.alt_stat_mask = 1;
        assert_eq!(body.gold_baseline(), None);
        assert!(body.set_gold(250.0, 2000.0).is_err());

        let mut short = [0x5au8; 749];
        assert!(body.write_body(&mut short).is_err());
        assert_eq!(short, [0x5au8; 749]);

        let mut longer = [0x77u8; 754];
        body.write_body(&mut longer).unwrap();
        assert_eq!(&longer[..750], &body.to_vec()[..]);
        assert_eq!(&longer[750..], &[0x77; 4]);
    }

    #[test]
    fn solo_profile_populates_opening_and_late_selectors_faithfully() {
        let mut opening_human = HeroSpawnBody::new(261, 0x5b65_dad4, 1500, 1, 14);
        opening_human.apply_solo_profile(false, 0, 0);
        assert_eq!(opening_human.selector, u32::MAX);
        assert_eq!(opening_human.owner_actor, u32::MAX);
        assert_eq!(opening_human.respawn_seconds, -1.0);
        assert_eq!(
            opening_human.position[1].to_bits(),
            HeroSpawnBody::GROUND_HEIGHT_BITS
        );
        assert_eq!(opening_human.forward[1].to_bits(), (-0.0_f32).to_bits());
        assert_eq!(
            opening_human.visibility_required,
            EntitySpawnBody::VISIBILITY_ALL_REQUIRED
        );
        assert_eq!(opening_human.visibility_mask, [0, 15, 0, 0, 0, 0, 0, 0]);

        let mut late_bot = HeroSpawnBody::new(261, 0x5b65_dad4, 1501, 2, 19);
        late_bot.apply_solo_profile(true, 1, 90);
        assert_eq!(late_bot.selector, 1);
        assert_eq!(late_bot.owner_actor, u32::MAX);
        assert_eq!(late_bot.visibility_required, [0; 8]);
        assert_eq!(late_bot.visibility_required, [0; 8]);
        assert_eq!(late_bot.visibility_mask, [0; 8]);
    }

    #[test]
    fn talent_component_matches_official_0x03f3_captures() {
        let mut amael = HeroSpawnBody::new(925, 0x4260_123e, 0x039d, 1, 0);
        amael.set_talents(
            &[
                (0x1e33_04fc, 10, true),
                (0x9486_85f5, 10, true),
                (0x6c37_1076, 5, true),
            ],
            None,
        );
        let amael_wire = amael.to_vec();
        let expected_amael_597_705 = [
            0x03, 0x00, 0x00, 0x00, // talent_count = 3 (LE)
            0x1e, 0x33, 0x04, 0xfc, // *Talent_Amael_TalentA*
            0x94, 0x86, 0x85, 0xf5, // *Talent_Amael_TalentB*
            0x6c, 0x37, 0x10, 0x76, // *Talent_Amael_TalentC*
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // slots 3..7
            0x00, 0x00, 0x00, 0x0a, // lvl 10
            0x00, 0x00, 0x00, 0x0a, // lvl 10
            0x00, 0x00, 0x00, 0x05, // lvl 5
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // slots 3..7
            0x00, 0x00, 0x00, 0x01, // unlocked 1
            0x00, 0x00, 0x00, 0x01, // unlocked 1
            0x00, 0x00, 0x00, 0x01, // unlocked 1
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // slots 3..7
            0, 0, 0, 0, // equipped_talent_hash
            0, 0, 0, 0, // equipped_talent_level
        ];
        assert_eq!(&amael_wire[597..705], &expected_amael_597_705);

        let mut idris = HeroSpawnBody::new(273, 0x3869_d74a, 0x0100, 2, 1);
        idris.set_talents(
            &[
                (0xd652_0ef8, 1, true),
                (0xed98_45f9, 1, true),
                (0x2c76_5a5e, 1, true),
            ],
            Some((0xd652_0ef8, 5)),
        );
        let idris_wire = idris.to_vec();
        let decoded = HeroSpawnBody::read_body(&idris_wire).unwrap();
        assert_eq!(decoded.talent_count, 3);
        assert_eq!(
            decoded.talent_hashes[..3],
            [0xd652_0ef8, 0xed98_45f9, 0x2c76_5a5e]
        );
        assert_eq!(decoded.talent_levels[..3], [1, 1, 1]);
        assert_eq!(decoded.talent_unlocked[..3], [1, 1, 1]);
        assert_eq!(decoded.equipped_talent_hash, 0xd652_0ef8);
        assert_eq!(decoded.equipped_talent_level, 5);
    }

    #[test]
    fn vgr_chunk10_stats_items_abilities_resources_and_death_state_round_trip() {
        // Reconstruct the exact observed fields from `vgr_decoded.jsonl` chunk 10 Amael (`tmpl=925`,
        // `actor=1500`) plus Alpha/Idris/Skye/Ringo stat, KDA/CS, barrier, and death_state slots.
        let mut raw = [0u8; HeroSpawnBody::UNPADDED_LEN];
        raw[0..4].copy_from_slice(&925u32.to_be_bytes());
        raw[4..8].copy_from_slice(&0x4260_123eu32.to_be_bytes());
        raw[8..12].copy_from_slice(&1500u32.to_be_bytes());
        raw[12..16].copy_from_slice(&1u32.to_be_bytes());
        raw[16..18].copy_from_slice(&0xffffu16.to_be_bytes());
        raw[18..22].copy_from_slice(&(-90.0f32).to_be_bytes());
        raw[22..26].copy_from_slice(&HeroSpawnBody::GROUND_HEIGHT_BITS.to_be_bytes());
        raw[30..34].copy_from_slice(&1.0f32.to_be_bytes());
        raw[42..46].copy_from_slice(&830.0f32.to_be_bytes());
        raw[46..50].copy_from_slice(&830.0f32.to_be_bytes());
        raw[58..62].copy_from_slice(&781.8182f32.to_be_bytes()); // alt_hp
        raw[62..66].copy_from_slice(&600.0f32.to_be_bytes()); // max_alt_hp
        raw[74..78].copy_from_slice(&3.9f32.to_be_bytes());
        raw[98..102].copy_from_slice(&1.0f32.to_be_bytes());
        raw[110..114].copy_from_slice(&0.2f32.to_be_bytes()); // crit_chance
        raw[122..126].copy_from_slice(&275.0f32.to_be_bytes());
        raw[126..130].copy_from_slice(&275.0f32.to_be_bytes());
        raw[138..142].copy_from_slice(&62.887_367_f32.to_be_bytes()); // alt_energy
        raw[142..146].copy_from_slice(&100.0f32.to_be_bytes()); // max_alt_energy
        raw[154..158].copy_from_slice(&30.0f32.to_be_bytes()); // crystal_power
        raw[178..182].copy_from_slice(&0.15f32.to_be_bytes()); // cooldown_speed
        raw[190..194].copy_from_slice(&30.0f32.to_be_bytes());
        raw[202..206].copy_from_slice(&20.0f32.to_be_bytes());
        raw[214..218].copy_from_slice(&86.0f32.to_be_bytes());
        raw[222..226].copy_from_slice(&0.1f32.to_be_bytes()); // weapon_power_pct
        raw[226..230].copy_from_slice(&0.5f32.to_be_bytes()); // word226 / crit_damage_base
        raw[238..242].copy_from_slice(&0.12f32.to_be_bytes()); // armor_pierce
        raw[262..266].copy_from_slice(&0.08f32.to_be_bytes()); // shield_pierce
        raw[286..290].copy_from_slice(&765.0f32.to_be_bytes());
        raw[290..294].copy_from_slice(&765.0f32.to_be_bytes());
        raw[294..298].copy_from_slice(&1.0f32.to_be_bytes());
        raw[298..302].copy_from_slice(&2.0f32.to_be_bytes()); // kills
        raw[302..306].copy_from_slice(&1.0f32.to_be_bytes()); // deaths
        raw[306..310].copy_from_slice(&3.0f32.to_be_bytes()); // assists
        raw[310..314].copy_from_slice(&9.0f32.to_be_bytes()); // creep_score
        raw[314..318].copy_from_slice(&1.0f32.to_be_bytes());
        raw[318..322].copy_from_slice(&33.0f32.to_be_bytes());
        raw[322..326].copy_from_slice(&68.0f32.to_be_bytes());
        raw[330..334].copy_from_slice(&2u32.to_be_bytes()); // death_state = CorpseOrPending
        raw[334..338].copy_from_slice(&1.61f32.to_be_bytes()); // respawn_seconds
        raw[338..342].copy_from_slice(&107.836_73_f32.to_be_bytes()); // barrier
        raw[342..346].copy_from_slice(&107.836_73_f32.to_be_bytes()); // max_barrier
        raw[346..350].copy_from_slice(&50.0f32.to_be_bytes()); // fortified_health
        raw[350..354].copy_from_slice(&2u32.to_be_bytes());
        raw[354..358].copy_from_slice(&457u32.to_be_bytes());
        raw[358..362].copy_from_slice(&526u32.to_be_bytes());
        raw[394..398].copy_from_slice(&2000u32.to_be_bytes());
        raw[398..402].copy_from_slice(&2001u32.to_be_bytes());
        raw[434..438].copy_from_slice(&1u32.to_be_bytes());
        raw[438..442].copy_from_slice(&1u32.to_be_bytes());
        raw[514..518].copy_from_slice(&1u32.to_be_bytes());
        raw[518..522].copy_from_slice(&2u32.to_be_bytes());
        raw[554..558].copy_from_slice(&0u32.to_be_bytes());
        raw[558..562].copy_from_slice(&1u32.to_be_bytes());
        raw[562..566].copy_from_slice(&2u32.to_be_bytes());
        raw[566..570].copy_from_slice(&2u32.to_be_bytes());
        raw[578..582].copy_from_slice(&4.44f32.to_be_bytes());
        raw[590..593].copy_from_slice(&[0, 1, 0]);
        raw[593..597].copy_from_slice(&3u32.to_be_bytes());
        raw[705..709].copy_from_slice(&1u32.to_be_bytes());
        raw[709..713].copy_from_slice(&u32::MAX.to_be_bytes());
        raw[737..741].copy_from_slice(&3u32.to_be_bytes()); // nav_layer
        raw[741..745].copy_from_slice(&1499u32.to_be_bytes()); // owner_actor
        raw[745] = 14;

        let parsed = HeroSpawnBody::read_unpadded_or_padded(&raw).unwrap();
        assert_eq!(parsed.alt_hp, 781.8182);
        assert_eq!(parsed.max_alt_hp, 600.0);
        assert_eq!(parsed.crit_chance, 0.2);
        assert_eq!(parsed.alt_energy, 62.887_367);
        assert_eq!(parsed.max_alt_energy, 100.0);
        assert_eq!(parsed.crystal_power, 30.0);
        assert_eq!(parsed.cooldown_speed, 0.15);
        assert_eq!(parsed.weapon_power_pct, 0.1);
        assert_eq!(parsed.crit_damage_base(), 0.5);
        assert_eq!(parsed.armor_pierce, 0.12);
        assert_eq!(parsed.shield_pierce, 0.08);
        assert_eq!(
            (
                parsed.kills,
                parsed.deaths,
                parsed.assists,
                parsed.creep_score
            ),
            (2.0, 1.0, 3.0, 9.0)
        );
        assert_eq!(parsed.death_state, HeroDeathState::CorpseOrPending);
        assert_eq!(parsed.respawn_seconds, 1.61);
        assert_eq!(parsed.barrier, 107.836_73);
        assert_eq!(parsed.max_barrier, 107.836_73);
        assert_eq!(parsed.fortified_health, 50.0);
        assert_eq!(parsed.item_count, 2);
        assert_eq!(&parsed.item_ids[..2], &[457, 526]);
        assert_eq!(&parsed.item_handles[..2], &[2000, 2001]);
        assert_eq!(&parsed.item_stacks[..2], &[1, 1]);
        assert_eq!(&parsed.item_charges[..2], &[1, 2]);
        assert_eq!(parsed.ability_slots, [0, 1, 2]);
        assert_eq!(parsed.ability_levels, [2, 0, 0]);
        assert_eq!(parsed.ability_cooldowns[0], 4.44);
        assert_eq!(parsed.ability_cooldown_flags, [0, 1, 0]);
        assert_eq!(parsed.ability_count, 3);
        assert_eq!(parsed.nav_layer, 3);
        assert_eq!(parsed.owner(), Some(1499));
        assert_eq!(&parsed.to_vec()[..746], &raw[..]);

        assert_eq!(HeroDeathState::from_wire(77), HeroDeathState::Unknown(77));
        assert_eq!(HeroDeathState::Unknown(77).raw(), 77);
    }

    #[test]
    fn draft_descriptor_bytes_match_ce_role_and_build_path_tables() {
        // Observed retail ARAL values (ff8a37e1/b98d3255 0xff00, match 6 0xff01, 8033dd36 0xff02,
        // and standard unset 0xffff) plus all six CE 4.13.4 lane roles.
        for (raw, role, path) in [
            (0xffff, HeroDraftRole::Unset, HeroDraftBuildPath::Unset),
            (0xff00, HeroDraftRole::Unset, HeroDraftBuildPath::Weapon),
            (0xff01, HeroDraftRole::Unset, HeroDraftBuildPath::Crystal),
            (0xff02, HeroDraftRole::Unset, HeroDraftBuildPath::Utility),
            (0x0002, HeroDraftRole::Captain, HeroDraftBuildPath::Utility),
            (0x0100, HeroDraftRole::Jungler, HeroDraftBuildPath::Weapon),
            (0x0201, HeroDraftRole::Top, HeroDraftBuildPath::Crystal),
            (0x0301, HeroDraftRole::Middle, HeroDraftBuildPath::Crystal),
            (0x0400, HeroDraftRole::Bottom, HeroDraftBuildPath::Weapon),
            (0x0500, HeroDraftRole::Carry, HeroDraftBuildPath::Weapon),
            (
                0x2a55,
                HeroDraftRole::Unknown(0x2a),
                HeroDraftBuildPath::Unknown(0x55),
            ),
        ] {
            assert_eq!(HeroSpawnBody::pack_draft_descriptor(role, path), raw);
            let mut body = HeroSpawnBody::new(261, 0, 1500, 1, 16);
            body.set_draft_descriptor(role, path);
            assert_eq!(body.flags16, raw);
            assert_eq!(body.draft_role(), role);
            assert_eq!(body.draft_build_path(), path);
            let wire = body.to_vec();
            assert_eq!(&wire[16..18], &[role.raw(), path.raw()]);
            let decoded = HeroSpawnBody::read_body(&wire).unwrap();
            assert_eq!(decoded.draft_role(), role);
            assert_eq!(decoded.draft_build_path(), path);
        }
    }
}
