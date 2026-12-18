//! Match announcements (`0x0435`) and player kick/disconnect notices (`0x0479`).

use crate::Opcode;
use crate::codec::fixed_body::fixed_packet;
use binrw::{BinRead, BinWrite};

// Both CE clients use the same KindredAnnouncements names. The Android lookup at
// 0x8b47e4 hashes the bare, case-sensitive name with lookup2(seed 0x12345678).
// A defined key identifies a presentation, not necessarily a server-side trigger.
macro_rules! announcement_keys {
    ($($variant:ident = $key:literal, $name:literal;)+) => {
        /// Native MakeAnnouncement selector, including unrecognized extensions.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, BinRead, BinWrite)]
        #[br(map = Self::from_wire)]
        #[bw(map = |key: &Self| key.to_wire())]
        pub enum AnnouncementKey {
            $($variant,)+
            Unknown(u32),
        }

        impl AnnouncementKey {
            #[must_use]
            pub const fn from_wire(raw: u32) -> Self {
                match raw {
                    $($key => Self::$variant,)+
                    other => Self::Unknown(other),
                }
            }

            #[must_use]
            pub const fn to_wire(self) -> u32 {
                match self {
                    $(Self::$variant => $key,)+
                    Self::Unknown(other) => other,
                }
            }

            #[cfg(test)]
            const DEFINITIONS: &[(Self, &str)] = &[$((Self::$variant, $name),)+];
        }
    }
}

announcement_keys! {
    Welcome = 0x140b_e4b6u32, "Welcome";
    HeroKilled = 0xb7c9_338bu32, "HeroKilled";
    YourKill = 0xeed6_c34au32, "YourKill";
    TurretDestroyed = 0x969d_a345u32, "TurretDestroyed";
    GoldMinePayoutSmall = 0x5001_4dedu32, "GoldMinePayoutSmall";
    GoldMinePayoutLarge = 0x5e7a_405du32, "GoldMinePayoutLarge";
    GoldMinePayoutExtraLarge = 0xcd99_5ab9u32, "GoldMinePayoutExtraLarge";
    GoldMineAlmostFullNeutral = 0xe393_7965u32, "GoldMineAlmostFullNeutral";
    GoldMineAlmostFull = 0xc1fd_b761u32, "GoldMineAlmostFull";
    FirstCrystalMineCaptured = 0xee80_0c25u32, "1stCrystalMineCaptured";
    OneCrystalMineCaptured = 0xfd1f_720cu32, "OneCrystalMineCaptured";
    SecondCrystalMineCaptured = 0x88cb_e3f7u32, "2ndCrystalMineCaptured";
    CrystalMinerDeath = 0x6f2b_d78bu32, "CrystalMinerDeath";
    KrakenAwakened = 0x0459_4d43u32, "KrakenAwakened";
    RiseWelcome = 0x7998_9d4du32, "5v5Welcome";
    MinionsSpawned = 0xea71_0eddu32, "MinionsSpawned";
    RiverShopsAvailable = 0x5866_5f9fu32, "RiverShopsAvailable";
    BuffCampsAvailable = 0xdd13_4c04u32, "BuffCampsAvailable";
    GhostwingAvailable = 0x844d_1adcu32, "GhostwingAvailable";
    GhostwingCaptured = 0x47fc_1110u32, "GhostwingCaptured";
    BlackclawAvailable = 0x4f97_fd6du32, "BlackclawAvailable";
    BlackclawCaptured = 0xfc5b_2b5cu32, "BlackclawCaptured";
    BlackclawDescending = 0x37fd_2807u32, "BlackclawDescending";
    TopTurretUnderAttack = 0x4b4a_8f2du32, "TopTurretUnderAttack";
    MidTurretUnderAttack = 0x8ae3_d908u32, "MidTurretUnderAttack";
    BottomTurretUnderAttack = 0x1668_0a24u32, "BottomTurretUnderAttack";
    ArmoryUnderAttack = 0xec87_412au32, "ArmoryUnderAttack";
    VainCrystalUnderAttack = 0xd711_17f7u32, "VainCrystalUnderAttack";
    TopTurretDestroyed = 0x7981_840bu32, "TopTurretDestroyed";
    MidTurretDestroyed = 0x5164_9429u32, "MidTurretDestroyed";
    BotTurretDestroyed = 0xcbab_ed4eu32, "BotTurretDestroyed";
    ArmoryDestroyed = 0x720d_415cu32, "ArmoryDestroyed";
    ArmoryRespawned = 0xd7ea_634fu32, "ArmoryRespawned";
    RiseAce = 0x76aa_aec0u32, "5v5_Ace";
    KrakenCaptured = 0x956b_6fd8u32, "KrakenCaptured";
    Ace = 0x7eaa_116fu32, "Ace";
    CrystalAndGoldMineSpawn = 0xd32b_2f24u32, "CrystalAndGoldMineSpawn";
    GameOver = 0x11ff_2afcu32, "GameOver";
    HeroAfkLeftMatch = 0xec21_f0c2u32, "Hero_AFK_LeftMatch";
    HeroAfkDesertedMatch = 0x47fa_81eau32, "Hero_AFK_DesertedMatch";
    HeroAfkRejoinedMatch = 0x4172_da18u32, "Hero_AFK_RejoinedMatch";
    HeroKillsImpressive = 0x2837_5d05u32, "HeroKills_Impressive";
    HeroKillsUnkillable = 0xa5a7_acf6u32, "HeroKills_Unkillable";
    HeroKillsGettingRidiculous = 0xb15a_4d40u32, "HeroKills_GettingRediculous";
    HeroKillsKindOfABigDeal = 0x8254_f1a4u32, "HeroKills_KindOfABigDeal";
    HeroKillsNightmare = 0xed27_3fe9u32, "HeroKills_Nightmare";
    HeroKillsShutdown = 0x1f4b_cfb8u32, "HeroKills_Shutdown";
    HeroKillsDoubleKill = 0xc388_d5aeu32, "HeroKills_Double_Kill";
    HeroKillsTripleKill = 0x34ea_fab6u32, "HeroKills_Triple_Kill";
    HeroKillsQuadraKill = 0x1767_fb96u32, "HeroKills_Quadra_Kill";
    HeroKillsPentaKill = 0x504b_9f30u32, "HeroKills_Penta_Kill";
    HordeWave = 0x48ee_6805u32, "Horde_Wave";
    HordeWaveCleared = 0xc27d_7c7du32, "Horde_WaveCleared";
    HordeTimeTilNextWave = 0x05c8_fc1cu32, "Horde_TimeTilNextWave";
    FirstBlood = 0x4648_2c5du32, "FirstBlood";
    CrystalSentryDeath = 0x6a85_39dcu32, "CrystalSentryDeath";
    CrystalSentryEliminated = 0x6c88_d410u32, "CrystalSentryEliminated";
    JungleObjectivesSpawned = 0x50db_cf70u32, "JungleObjectivesSpawned";
    Rekt = 0xd71c_45d4u32, "Rekt";
    BlitzMatchStart = 0xc109_1f9bu32, "BlitzWelcome";
    BlitzFinalPoint = 0xc9a4_52cbu32, "BlitzFinalPoint";
    BlitzTurretDestroyed = 0x94af_7f61u32, "Blitz_TurretDestroyed";
    BlitzCrystalSentryDeath = 0xb4e8_883bu32, "Blitz_CrystalSentryDeath";
    BlitzOvertime = 0xc543_727cu32, "Blitz_Overtime";
    BlitzTimesUp = 0x4346_a566u32, "Blitz_TimesUp";
    BlitzOneMinuteRemaining = 0x4671_4d42u32, "Blitz_1_Minute_Remaining";
    BlitzThirtySecondsRemaining = 0x75d5_938fu32, "Blitz_30_Seconds_Remaining";
    BlitzTenSecondsRemaining = 0xe35d_ef2cu32, "Blitz_10_Seconds_Remaining";
    BlitzMiddleSentryDefeated = 0x9d64_c92bu32, "Blitz_Middle_Sentry_Defeated";
    BlitzRoundsMatchStart = 0x04ca_3c77u32, "BlitzRoundsMatchStart";
    PreBattleCountdown = 0xe768_4d38u32, "PreBattleCountdown";
    PreBattleCountdown3 = 0xd285_bcdcu32, "PreBattleCountdown_3";
    PreBattleCountdown2 = 0xe1bb_07eau32, "PreBattleCountdown_2";
    PreBattleCountdown1 = 0x390a_f0e3u32, "PreBattleCountdown_1";
    PreBattleCountdownFight = 0x7d25_7db2u32, "PreBattleCountdown_Fight";
    PreBattleCountdownGo = 0x58ff_3a73u32, "PreBattleCountdown_Go";
    SuddenDeath = 0x358e_4e11u32, "SuddenDeath";
    FirstRoundShoppingPhase = 0x0854_317eu32, "FirstRoundShoppingPhase";
    SecondRoundShoppingPhase = 0x61d9_f501u32, "SecondRoundShoppingPhase";
    ThirdRoundShoppingPhase = 0x21eb_906eu32, "ThirdRoundShoppingPhase";
    FourthRoundShoppingPhase = 0xc968_641fu32, "FourthRoundShoppingPhase";
    FifthRoundShoppingPhase = 0x0dee_489du32, "FifthRoundShoppingPhase";
    RoundVictory = 0x2f58_5d61u32, "RoundVictory";
    RoundPerfectVictory = 0x5c7a_8ad9u32, "RoundPerfectVictory";
    GameVictory = 0x3b52_c016u32, "GameVictory";
    GamePerfectVictory = 0xce03_c124u32, "GamePerfectVictory";
    RoundDraw = 0x76bd_ba00u32, "RoundDraw";
    LaneTurretDestroyed = 0x4a36_83dcu32, "LaneTurretDestroyed";
    CrystalSentryDefeated = 0x6666_ebbbu32, "CrystalSentryDefeated";
}

impl AnnouncementKey {
    /// Original public spelling. ARAL plays Welcome on its first wave.
    #[allow(non_upper_case_globals)]
    pub const FirstWave: Self = Self::Welcome;
    pub const FIRST_WAVE_WIRE: u32 = Self::Welcome.to_wire();
    pub const FIRST_BLOOD_WIRE: u32 = Self::FirstBlood.to_wire();
    pub const BLITZ_MATCH_START_WIRE: u32 = Self::BlitzMatchStart.to_wire();
}

/// `0x0435 MakeAnnouncement`: 24-byte match announcement frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct AnnouncementBody {
    /// Target recipient wire actor ID or [`Self::NONE`] (`0xffff_ffff`).
    pub recipient: u32,
    /// Subject wire actor ID or [`Self::NONE`].
    pub subject: u32,
    /// Announcement event key.
    pub key: AnnouncementKey,
    /// Primary numeric argument (or [`Self::NONE`]).
    pub arg: u32,
    /// Secondary parameter word (or [`Self::NONE`]).
    pub param1: u32,
    /// Tertiary parameter word (or [`Self::NONE`]).
    pub param2: u32,
}

impl AnnouncementBody {
    /// Sentinel value (`0xffff_ffff`) denoting an absent actor or optional argument.
    pub const NONE: u32 = u32::MAX;
}

fixed_packet!(AnnouncementBody, Opcode::MakeAnnouncement, 24);

/// `0x0479 KickPlayer`: 66-byte player disconnect notification frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct KickPlayerBody {
    /// Zero-padded ASCII UUID buffer of the kicked player.
    pub player_uuid: [u8; 64],
    /// Wire disconnect reason code.
    pub disconnect_code: u16,
}

fixed_packet!(KickPlayerBody, Opcode::KickPlayer, 66);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ce_announcement_catalogs_use_the_client_name_hash() {
        assert_eq!(AnnouncementKey::DEFINITIONS.len(), 89);
        for &(key, name) in AnnouncementKey::DEFINITIONS {
            let hash = halcyon_types::client_name_hash(name);
            assert_eq!(key.to_wire(), hash, "{name}");
            assert_eq!(AnnouncementKey::from_wire(hash), key);
        }
    }

    #[test]
    fn announcements_and_kick_roundtrips() {
        let ann = AnnouncementBody {
            recipient: AnnouncementBody::NONE,
            subject: 1501,
            key: AnnouncementKey::FirstBlood,
            arg: 125,
            param1: AnnouncementBody::NONE,
            param2: AnnouncementBody::NONE,
        };
        let ann_msg = ann.encode();
        assert_eq!(ann_msg.body.len(), 24);
        assert_eq!(
            &ann_msg.body[8..12],
            &AnnouncementKey::FIRST_BLOOD_WIRE.to_be_bytes()
        );
        assert_eq!(AnnouncementBody::read_exact(&ann_msg.body).ok(), Some(ann));

        let blitz_ann = AnnouncementBody {
            key: AnnouncementKey::BlitzMatchStart,
            ..ann
        };
        let blitz_msg = blitz_ann.encode();
        assert_eq!(
            &blitz_msg.body[8..12],
            &AnnouncementKey::BLITZ_MATCH_START_WIRE.to_be_bytes()
        );
        assert_eq!(
            AnnouncementKey::from_wire(0xc109_1f9b),
            AnnouncementKey::BlitzMatchStart
        );
        assert_eq!(AnnouncementKey::BlitzMatchStart.to_wire(), 0xc109_1f9b);
        assert_eq!(
            AnnouncementBody::read_exact(&blitz_msg.body).ok(),
            Some(blitz_ann)
        );

        let unknown_ann = AnnouncementBody {
            key: AnnouncementKey::Unknown(0xdead_beef),
            ..ann
        };
        assert_eq!(
            AnnouncementBody::read_exact(&unknown_ann.encode().body).ok(),
            Some(unknown_ann)
        );

        let mut player_uuid = [0u8; 64];
        player_uuid[..4].copy_from_slice(b"uuid");
        let kick = KickPlayerBody {
            player_uuid,
            disconnect_code: 4,
        };
        let kick_msg = kick.encode();
        assert_eq!(kick_msg.body.len(), 66);
        assert_eq!(KickPlayerBody::read_exact(&kick_msg.body).ok(), Some(kick));
    }
}
