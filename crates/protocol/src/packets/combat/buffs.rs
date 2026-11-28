//! Buff application, duration/cancel/timeout mutation, and stack wire codecs.

use crate::codec::fixed_body::{self, fixed_packet};
use crate::codec::invalid;
use crate::{Message, Opcode};
use binrw::{BinRead, BinWrite};
use std::io::{self, Cursor};

const COMPACT_PREFIX_LEN: usize = 16;
const EXTENDED_PREFIX_LEN: usize = 34;
const MUTATION_DURATION_PREFIX_LEN: usize = 12;
const MUTATION_TERMINAL_PREFIX_LEN: usize = 8;
const STACK_PREFIX_LEN: usize = 12;

/// Native ActionApplyBuff prefix. Actor references and the definition index
/// are scoped to the recording/build; the duration retains its binary16 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct BuffPrefix {
    pub target: u32,
    pub source: u32,
    pub duration_bits: u16,
    pub instance: u32,
    pub definition: u16,
}

/// Highest valid `*KindredBuffs*` table index (`1,381` entries: `0..=1380`).
/// Android `ActionApplyBuff` (`0xbfec54`) indexes `[table + definition * 8]` without bounds checks.
pub const MAX_KINDRED_BUFF_DEF_ID: u16 = 1380;

/// Build 147219 effect definitions verified against `*KindredBuffs*`.
///
/// ARM64 binary proof (`libGameKindred.so` `0xbeab48` `IsServer`, `0xc3f384`, `0xc40d0c`,
/// `0xc71104`, `0xd40938`): zero (`0 / 1,381`) buffs locally mutate `StatBlock.stat[18]`
/// (`MoveSpeed`) on multiplayer clients (`IsServer() == 0`). All speed-changing buffs only
/// drive client VFX/UI/CC state and never double-stack with `0x041C(attr=18)`; the server
/// must authoritatively synchronize `stat[18]` via `0x041C`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum BuffDefinition {
    FlatSpeedBoost = 21,
    Stunned = 22,
    DelayedStun = 23,
    Stealth = 24,
    Invulnerable = 27,
    Untargetable = 28,
    MortalWound = 29,
    ItemSilence = 31,
    Silence = 32,
    DisplacementLock = 34,
    Slow = 35,
    Fear = 36,
    Stasis = 43,
    Taunt = 46,
    SelfProjectile = 52,
    SlowUsingBuffVar = 53,
    SlowDecayingUsingBuffVar = 54,
    Cleanse = 56,
    Revealed = 61,
    RevealToBestowersTeam = 62,
    RevealedThroughBrushAndWalls = 65,
    GloballyVisible = 66,
    GloballyVisibleTrueSight = 67,
    GloballyVisibleTrueSight5v5Boss = 68,
    ShowGloballyVisible = 69,
    BlitzGloballyVisible = 70,
    Rooted = 97,
    BlitzRevampSpawnSpeedBoost = 133,
    ShopCanShopIcon = 173,
    ShopAllowStorePurchase = 174,
    TurretShredsMinions = 194,
    TurretBackdoorBarrier = 198,
    TurretBackdoorBarrier5v5 = 199,
    TurretDamageReduction5v5 = 200,
    TurretHitReactKraken = 204,
    TurretInvulnerable = 205,
    SpawnStageRecharge = 251,
    SpawnStageMurder = 252,
    SpawnStageMidMatchSpeedBoost = 253,
    SpawnStageMatchStartSpeedBoost = 254,
    SpawnStageMatchStartShoppingDelay = 255,
    SpawnStageRechargeAndAlwaysSpeedBoost = 256,
    ItemSprintBoots = 274,
    ItemTravelBoots = 275,
    ItemJourneyBoots = 276,
    ItemHalcyonChargers = 277,
    ItemSprintBootsSprint = 278,
    ItemTravelBootsSprint = 279,
    ItemJourneyBootsSprint = 280,
    ItemHalcyonChargersSprint = 281,
    ItemWarTreadsSpeed = 282,
    WeaponInfusion = 283,
    CrystalInfusion = 284,
    ItemTeleportBootsControl = 291,
    ItemTeleportBootsChanneling = 292,
    ItemTeleportBootsEndPoint = 293,
    ItemTeleportBootsStructureBarrier = 294,
    RingoAchillesShotSlow = 380,
    // Glaive (*KindredBuffs* 406..=414)
    GlaiveCritPfx = 406,
    GlaiveAfterburnPostStun = 407,
    GlaiveAfterburnKnockbackWindUp = 408,
    GlaiveAbilityPerkGrantTwistedStroke = 409,
    GlaiveAbilityPerkGrantBloodsong = 410,
    GlaiveAbilityPerkBloodsong = 411,
    GlaiveLifetimePfx = 412,
    GlaiveViolentAfterburnTargetProjectile = 413,
    GlaiveWithdraw = 414,
    // Sayoc / Taka (*KindredBuffs* 501..=508)
    TakaWithdraw = 501,
    TakaHeroicPerkKi = 502,
    TakaHeroicPerkShowMaxKiStacks = 503,
    TakaHeroicPerkKiControl = 504,
    TakaSpeedBoost = 505,
    TakaMortalWound = 506,
    TakaSmokeBombInvisibility = 507,
    TakaAssassinsAcceleration = 508,
    RonaWhirlwind = 579,
    RonaWhirlwindFortification = 580,
    // Baron (*KindredBuffs* 585..=596)
    BaronPerkRangeBonusControl = 585,
    BaronPerkAAlternateTubes = 586,
    BaronAWarning = 587,
    BaronAWarningTalent = 588,
    BaronASlow = 589,
    BaronBCharging = 590,
    BaronBQuickAttackAvailable = 591,
    BaronBBonusRangeAvailable = 592,
    BaronBOverdriveBlock = 593,
    BaronCWarningAlliesOnly = 594,
    BaronCWarningEverybody = 595,
    BaronPlaySpawnOrRespawnAnimation = 596,
    // Phinn (*KindredBuffs* 627..=634)
    PhinnPerkResistCc = 627,
    PhinnResistCcSlowedInstead = 628,
    PhinnGroundSlamSlow = 629,
    PhinnPerkDefenseBonusBase = 630,
    PhinnPerkDefenseBonusPerLevel = 631,
    PhinnPoliteCompanyFortifiedHealth = 632,
    PhinnBeingPulled = 633,
    PhinnWhiffedWithPull = 634,
    // Kestrel (*KindredBuffs* 663..=678)
    KestrelPerkShowHalcyonArrowCharges = 663,
    KestrelPerkAdrenalineControl = 664,
    KestrelAdrenaline = 665,
    KestrelPlayHalcyonArrowImpactSound = 666,
    KestrelReloading = 667,
    KestrelPerkTrapCooldownRefundOnAttack = 668,
    KestrelPerkStealthDisableControl = 669,
    KestrelTrapPerkStealth = 670,
    KestrelTrapPerkArming = 671,
    KestrelTrapReady = 672,
    KestrelTrapExploding = 673,
    KestrelTrapDamage = 674,
    KestrelCanTriggerTrap = 675,
    KestrelStealth = 676,
    KestrelCClientImpact = 677,
    KestrelCClientImpactTarget = 678,
    Rebooting = 683,
    RebootCooldown = 684,
    FlickerBrushStealth = 793,
    FlickerCStealth = 800,
    GwenPerkTimer = 808,
    // Sanfeng (*KindredBuffs* 1180..=1186)
    SanfengPerkDamageReduction = 1180,
    SanfengAbilityOverdriveDebuffBlock = 1181,
    SanfengAInCounterStance = 1182,
    SanfengASuccessfulCounter = 1183,
    SanfengAPostStanceAttack = 1184,
    SanfengBCharging = 1185,
    SanfengCCharging = 1186,
    Sleep = 1332,
}

impl BuffDefinition {
    /// Returns the raw `*KindredBuffs*` table index for wire serialization.
    pub const fn as_raw(self) -> u16 {
        self as u16
    }

    /// Resolves a raw `*KindredBuffs*` wire index into a known [`BuffDefinition`].
    /// Unknown table indices remain losslessly preserved on [`BuffPrefix::definition`].
    pub const fn from_raw(raw: u16) -> Option<Self> {
        Some(match raw {
            21 => Self::FlatSpeedBoost,
            22 => Self::Stunned,
            23 => Self::DelayedStun,
            24 => Self::Stealth,
            27 => Self::Invulnerable,
            28 => Self::Untargetable,
            29 => Self::MortalWound,
            31 => Self::ItemSilence,
            32 => Self::Silence,
            34 => Self::DisplacementLock,
            35 => Self::Slow,
            36 => Self::Fear,
            43 => Self::Stasis,
            46 => Self::Taunt,
            52 => Self::SelfProjectile,
            53 => Self::SlowUsingBuffVar,
            54 => Self::SlowDecayingUsingBuffVar,
            56 => Self::Cleanse,
            61 => Self::Revealed,
            62 => Self::RevealToBestowersTeam,
            65 => Self::RevealedThroughBrushAndWalls,
            66 => Self::GloballyVisible,
            67 => Self::GloballyVisibleTrueSight,
            68 => Self::GloballyVisibleTrueSight5v5Boss,
            69 => Self::ShowGloballyVisible,
            70 => Self::BlitzGloballyVisible,
            97 => Self::Rooted,
            133 => Self::BlitzRevampSpawnSpeedBoost,
            173 => Self::ShopCanShopIcon,
            174 => Self::ShopAllowStorePurchase,
            194 => Self::TurretShredsMinions,
            198 => Self::TurretBackdoorBarrier,
            199 => Self::TurretBackdoorBarrier5v5,
            200 => Self::TurretDamageReduction5v5,
            204 => Self::TurretHitReactKraken,
            205 => Self::TurretInvulnerable,
            251 => Self::SpawnStageRecharge,
            252 => Self::SpawnStageMurder,
            253 => Self::SpawnStageMidMatchSpeedBoost,
            254 => Self::SpawnStageMatchStartSpeedBoost,
            255 => Self::SpawnStageMatchStartShoppingDelay,
            256 => Self::SpawnStageRechargeAndAlwaysSpeedBoost,
            274 => Self::ItemSprintBoots,
            275 => Self::ItemTravelBoots,
            276 => Self::ItemJourneyBoots,
            277 => Self::ItemHalcyonChargers,
            278 => Self::ItemSprintBootsSprint,
            279 => Self::ItemTravelBootsSprint,
            280 => Self::ItemJourneyBootsSprint,
            281 => Self::ItemHalcyonChargersSprint,
            282 => Self::ItemWarTreadsSpeed,
            283 => Self::WeaponInfusion,
            284 => Self::CrystalInfusion,
            291 => Self::ItemTeleportBootsControl,
            292 => Self::ItemTeleportBootsChanneling,
            293 => Self::ItemTeleportBootsEndPoint,
            294 => Self::ItemTeleportBootsStructureBarrier,
            380 => Self::RingoAchillesShotSlow,
            406 => Self::GlaiveCritPfx,
            407 => Self::GlaiveAfterburnPostStun,
            408 => Self::GlaiveAfterburnKnockbackWindUp,
            409 => Self::GlaiveAbilityPerkGrantTwistedStroke,
            410 => Self::GlaiveAbilityPerkGrantBloodsong,
            411 => Self::GlaiveAbilityPerkBloodsong,
            412 => Self::GlaiveLifetimePfx,
            413 => Self::GlaiveViolentAfterburnTargetProjectile,
            414 => Self::GlaiveWithdraw,
            501 => Self::TakaWithdraw,
            502 => Self::TakaHeroicPerkKi,
            503 => Self::TakaHeroicPerkShowMaxKiStacks,
            504 => Self::TakaHeroicPerkKiControl,
            505 => Self::TakaSpeedBoost,
            506 => Self::TakaMortalWound,
            507 => Self::TakaSmokeBombInvisibility,
            508 => Self::TakaAssassinsAcceleration,
            579 => Self::RonaWhirlwind,
            580 => Self::RonaWhirlwindFortification,
            585 => Self::BaronPerkRangeBonusControl,
            586 => Self::BaronPerkAAlternateTubes,
            587 => Self::BaronAWarning,
            588 => Self::BaronAWarningTalent,
            589 => Self::BaronASlow,
            590 => Self::BaronBCharging,
            591 => Self::BaronBQuickAttackAvailable,
            592 => Self::BaronBBonusRangeAvailable,
            593 => Self::BaronBOverdriveBlock,
            594 => Self::BaronCWarningAlliesOnly,
            595 => Self::BaronCWarningEverybody,
            596 => Self::BaronPlaySpawnOrRespawnAnimation,
            627 => Self::PhinnPerkResistCc,
            628 => Self::PhinnResistCcSlowedInstead,
            629 => Self::PhinnGroundSlamSlow,
            630 => Self::PhinnPerkDefenseBonusBase,
            631 => Self::PhinnPerkDefenseBonusPerLevel,
            632 => Self::PhinnPoliteCompanyFortifiedHealth,
            633 => Self::PhinnBeingPulled,
            634 => Self::PhinnWhiffedWithPull,
            663 => Self::KestrelPerkShowHalcyonArrowCharges,
            664 => Self::KestrelPerkAdrenalineControl,
            665 => Self::KestrelAdrenaline,
            666 => Self::KestrelPlayHalcyonArrowImpactSound,
            667 => Self::KestrelReloading,
            668 => Self::KestrelPerkTrapCooldownRefundOnAttack,
            669 => Self::KestrelPerkStealthDisableControl,
            670 => Self::KestrelTrapPerkStealth,
            671 => Self::KestrelTrapPerkArming,
            672 => Self::KestrelTrapReady,
            673 => Self::KestrelTrapExploding,
            674 => Self::KestrelTrapDamage,
            675 => Self::KestrelCanTriggerTrap,
            676 => Self::KestrelStealth,
            677 => Self::KestrelCClientImpact,
            678 => Self::KestrelCClientImpactTarget,
            683 => Self::Rebooting,
            684 => Self::RebootCooldown,
            793 => Self::FlickerBrushStealth,
            800 => Self::FlickerCStealth,
            808 => Self::GwenPerkTimer,
            1180 => Self::SanfengPerkDamageReduction,
            1181 => Self::SanfengAbilityOverdriveDebuffBlock,
            1182 => Self::SanfengAInCounterStance,
            1183 => Self::SanfengASuccessfulCounter,
            1184 => Self::SanfengAPostStanceAttack,
            1185 => Self::SanfengBCharging,
            1186 => Self::SanfengCCharging,
            1332 => Self::Sleep,
            _ => return None,
        })
    }

    /// Returns whether the multiplayer client locally mutates `StatBlock.stat[18]` (`MoveSpeed`)
    /// when applying this buff. Verified by exhaustive ARM64 disassembly to be `false` for all
    /// `1,381` `*KindredBuffs*` entries when `IsServer() == 0`.
    pub const fn client_mutates_stat18(self) -> bool {
        let _ = self;
        false
    }

    /// Returns `true` when this buff corresponds to a speed-modifying gameplay effect whose
    /// authoritative move-speed change must be paired with `0x041C(attr=18)` from the server.
    pub const fn requires_server_move_speed_sync(self) -> bool {
        matches!(
            self,
            Self::FlatSpeedBoost
                | Self::Stealth
                | Self::Slow
                | Self::SlowUsingBuffVar
                | Self::SlowDecayingUsingBuffVar
                | Self::BlitzRevampSpawnSpeedBoost
                | Self::SpawnStageMidMatchSpeedBoost
                | Self::SpawnStageMatchStartSpeedBoost
                | Self::SpawnStageRechargeAndAlwaysSpeedBoost
                | Self::ItemSprintBoots
                | Self::ItemTravelBoots
                | Self::ItemJourneyBoots
                | Self::ItemHalcyonChargers
                | Self::ItemSprintBootsSprint
                | Self::ItemTravelBootsSprint
                | Self::ItemJourneyBootsSprint
                | Self::ItemHalcyonChargersSprint
                | Self::ItemWarTreadsSpeed
                | Self::ItemTeleportBootsControl
                | Self::ItemTeleportBootsChanneling
                | Self::ItemTeleportBootsEndPoint
                | Self::ItemTeleportBootsStructureBarrier
                | Self::RingoAchillesShotSlow
                | Self::TakaSpeedBoost
                | Self::TakaSmokeBombInvisibility
                | Self::BaronASlow
                | Self::PhinnResistCcSlowedInstead
                | Self::PhinnGroundSlamSlow
                | Self::KestrelPerkStealthDisableControl
                | Self::KestrelTrapPerkStealth
                | Self::KestrelStealth
        )
    }
}

impl BuffPrefix {
    pub fn timed_self(actor: u32, instance: u32, definition: BuffDefinition, seconds: f32) -> Self {
        Self {
            target: actor,
            source: actor,
            duration_bits: half::f16::from_f32(seconds).to_bits(),
            instance,
            definition: definition as u16,
        }
    }

    pub fn set_duration(&mut self, seconds: f32) {
        self.duration_bits = half::f16::from_f32(seconds).to_bits();
    }

    pub fn duration(self) -> f32 {
        half::f16::from_bits(self.duration_bits).to_f32()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct BuffExtras {
    pub stacks: u16,
    /// Two formatter float operands and two further words. Their gameplay
    /// meanings are unresolved; preserve all four original bit patterns.
    pub words: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct BuffExtendedWire {
    prefix: BuffPrefix,
    extras: BuffExtras,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuffApplication<'a> {
    pub prefix: BuffPrefix,
    pub extras: Option<BuffExtras>,
    /// Longer archive variants carry bytes beyond the native formatter.
    pub suffix: &'a [u8],
}

impl<'a> BuffApplication<'a> {
    /// IEEE-754 binary16 `-1.0` (`0xBC00`), representing an infinite/untimed buff duration.
    pub const INFINITE_DURATION_BITS: u16 = 0xbc00;

    /// Constructs an extended `0x043F` talent buff application carrying the `*KindredBuffs*`
    /// definition index (`0..=1380`) and the authoritative `level` in `words[2]`.
    pub const fn talent_extended(actor: u32, instance: u32, definition: u16, level: u8) -> Self {
        Self {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits: Self::INFINITE_DURATION_BITS,
                instance,
                definition,
            },
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0, 0, level as u32, 0],
            }),
            suffix: &[],
        }
    }

    /// Constructs an extended `0x043F` `Buff_SpawnStage_MatchStart_ShoppingDelay` (`def=255`)
    /// application that locks the hero in SpawnStage until match clock reaches `delay_seconds`.
    pub const fn shopping_delay(actor: u32, instance: u32, delay_seconds: f32) -> Self {
        Self {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits: Self::INFINITE_DURATION_BITS,
                instance,
                definition: BuffDefinition::SpawnStageMatchStartShoppingDelay.as_raw(),
            },
            extras: Some(BuffExtras {
                stacks: 1,
                words: [delay_seconds.to_bits(), 0, 0, 0],
            }),
            suffix: &[],
        }
    }

    pub(crate) fn decode(opcode: u16, body: &'a [u8]) -> Option<Self> {
        let mut cursor = Cursor::new(body);
        match (Opcode::try_from(opcode).ok()?, body.len()) {
            (Opcode::ApplyBuffCompact, COMPACT_PREFIX_LEN | 22) => {
                let prefix = BuffPrefix::read_be(&mut cursor).ok()?;
                Some(Self {
                    prefix,
                    extras: None,
                    suffix: &body[COMPACT_PREFIX_LEN..],
                })
            }
            (Opcode::ApplyBuffExtended, EXTENDED_PREFIX_LEN | 38) => {
                let wire = BuffExtendedWire::read_be(&mut cursor).ok()?;
                Some(Self {
                    prefix: wire.prefix,
                    extras: Some(wire.extras),
                    suffix: &body[EXTENDED_PREFIX_LEN..],
                })
            }
            _ => None,
        }
    }

    pub fn to_message(self) -> io::Result<Message> {
        match self.extras {
            Some(extras) => fixed_body::message_with_padding(
                Opcode::ApplyBuffExtended,
                &BuffExtendedWire {
                    prefix: self.prefix,
                    extras,
                },
                EXTENDED_PREFIX_LEN,
                self.suffix,
            ),
            None => fixed_body::message_with_padding(
                Opcode::ApplyBuffCompact,
                &self.prefix,
                COMPACT_PREFIX_LEN,
                self.suffix,
            ),
        }
        .map_err(|_| invalid("unsupported buff application suffix length"))
    }
}

/// Recorded mutations address the active application by its target and instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BuffChange {
    Duration(f32),
    Cancel,
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuffMutation<'a> {
    pub target: u32,
    pub instance: u32,
    pub change: BuffChange,
    pub padding: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, BinRead, BinWrite)]
#[brw(big)]
struct BuffMutationDurationWire {
    target: u32,
    instance: u32,
    duration: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct BuffMutationTerminalWire {
    target: u32,
    instance: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
struct BuffStackWire {
    target: u32,
    instance: u32,
    count: u32,
}

/// Native ActionModifyBuffStack. `instance` identifies a buff on this actor.
/// Preserve the full unsigned count and any capture-format suffix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BuffStack<'a> {
    pub target: u32,
    pub instance: u32,
    pub count: u32,
    pub suffix: &'a [u8],
}

impl BuffStack<'_> {
    pub fn to_message(self) -> io::Result<Message> {
        fixed_body::message_with_padding(
            Opcode::ModifyBuffStack,
            &BuffStackWire {
                target: self.target,
                instance: self.instance,
                count: self.count,
            },
            STACK_PREFIX_LEN,
            self.suffix,
        )
        .map_err(|_| invalid("unsupported buff stack suffix length"))
    }
}

/// `0x0447 DecrementBuffStack`: 12-byte buff stack decrement frame (often padded to 14 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, BinRead, BinWrite)]
#[brw(big)]
pub struct DecrementBuffStackBody {
    /// Target wire actor identifier.
    pub target: u32,
    /// Active buff instance identifier.
    pub instance: u32,
    /// Number of stacks to remove.
    pub count: u32,
}
fixed_packet!(DecrementBuffStackBody, Opcode::DecrementBuffStack, 12);

impl Message {
    /// Reads the Android native prefix and the observed extended capture form.
    pub fn buff_stack(&self) -> Option<BuffStack<'_>> {
        if !self.is(Opcode::ModifyBuffStack) {
            return None;
        }
        let (wire, suffix): (BuffStackWire, _) =
            fixed_body::read_with_padding(&self.body, STACK_PREFIX_LEN).ok()?;
        Some(BuffStack {
            target: wire.target,
            instance: wire.instance,
            count: wire.count,
            suffix,
        })
    }

    /// Distinguishes a duration update, explicit cancellation and timeout.
    pub fn buff_mutation(&self) -> Option<BuffMutation<'_>> {
        BuffMutation::decode(self.opcode, &self.body)
    }
}

impl<'a> BuffMutation<'a> {
    fn decode(op: u16, body: &'a [u8]) -> Option<Self> {
        match Opcode::try_from(op).ok()? {
            Opcode::ModifyBuffDuration => {
                let (wire, padding): (BuffMutationDurationWire, _) =
                    fixed_body::read_with_padding(body, MUTATION_DURATION_PREFIX_LEN).ok()?;
                Some(Self {
                    target: wire.target,
                    instance: wire.instance,
                    change: BuffChange::Duration(wire.duration),
                    padding,
                })
            }
            opcode @ (Opcode::CancelBuff | Opcode::TimeoutBuff) => {
                let (wire, padding): (BuffMutationTerminalWire, _) =
                    fixed_body::read_with_padding(body, MUTATION_TERMINAL_PREFIX_LEN).ok()?;
                Some(Self {
                    target: wire.target,
                    instance: wire.instance,
                    change: if opcode == Opcode::CancelBuff {
                        BuffChange::Cancel
                    } else {
                        BuffChange::Timeout
                    },
                    padding,
                })
            }
            _ => None,
        }
    }

    pub fn to_message(self) -> io::Result<Message> {
        match self.change {
            BuffChange::Duration(duration) => fixed_body::message_with_padding(
                Opcode::ModifyBuffDuration,
                &BuffMutationDurationWire {
                    target: self.target,
                    instance: self.instance,
                    duration,
                },
                MUTATION_DURATION_PREFIX_LEN,
                self.padding,
            ),
            BuffChange::Cancel => fixed_body::message_with_padding(
                Opcode::CancelBuff,
                &BuffMutationTerminalWire {
                    target: self.target,
                    instance: self.instance,
                },
                MUTATION_TERMINAL_PREFIX_LEN,
                self.padding,
            ),
            BuffChange::Timeout => fixed_body::message_with_padding(
                Opcode::TimeoutBuff,
                &BuffMutationTerminalWire {
                    target: self.target,
                    instance: self.instance,
                },
                MUTATION_TERMINAL_PREFIX_LEN,
                self.padding,
            ),
        }
        .map_err(|_| invalid("unsupported buff mutation padding length"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fields;

    #[test]
    fn buff_stack_preserves_both_native_shapes_and_the_existing_word_view() {
        let bytes = [
            0, 0, 5, 220, 0x12, 0x34, 0x56, 0x78, 0, 0, 3, 32, 0xAB, 0xCD,
        ];
        for len in [12, 14] {
            let msg = Message::known(Opcode::ModifyBuffStack, &bytes[..len]);
            let change = msg.buff_stack().unwrap();
            assert_eq!(
                change,
                BuffStack {
                    target: 1500,
                    instance: 0x12345678,
                    count: 800,
                    suffix: &bytes[12..len]
                }
            );
            assert_eq!(change.to_message().unwrap(), msg);
            assert!(matches!(msg.fields(), Ok(Fields::ActionWords(_))));
            let zero = BuffStack { count: 0, ..change }.to_message().unwrap();
            assert_eq!(zero.buff_stack().unwrap().count, 0);
            assert!(
                BuffStack {
                    suffix: &[0],
                    ..change
                }
                .to_message()
                .is_err()
            );
        }
        for n in [11, 13, 15] {
            assert!(
                Message::known(Opcode::ModifyBuffStack, vec![0; n])
                    .buff_stack()
                    .is_none()
            );
        }
        assert!(
            Message::known(Opcode::ModifyItemStack, bytes)
                .buff_stack()
                .is_none()
        );
    }

    #[test]
    fn all_four_lengths_preserve_references_half_bits_and_unknown_words() {
        let prefix = BuffPrefix {
            target: 0x10203040,
            source: 0x802030ff,
            duration_bits: 0x7e51,
            instance: 0xfe123456,
            definition: 0x8492,
        };
        let extras = BuffExtras {
            stacks: 0xfedc,
            words: [0x80000000, 0x7fc04201, 0x01020304, 0xffffffff],
        };
        for (ext, suffix) in [
            (None, &[][..]),
            (None, &[1, 2, 3, 4, 5, 6]),
            (Some(extras), &[]),
            (Some(extras), &[9, 8, 7, 6]),
        ] {
            let original = BuffApplication {
                prefix,
                extras: ext,
                suffix,
            };
            let message = original.to_message().unwrap();
            assert_eq!(
                &message.body[8..16],
                &[0x7e, 0x51, 0xfe, 0x12, 0x34, 0x56, 0x84, 0x92]
            );
            if ext.is_some() {
                assert_eq!(&message.body[16..22], &[0xfe, 0xdc, 0x80, 0, 0, 0]);
            }
            let Fields::BuffApplication(decoded) = message.fields().unwrap() else {
                panic!()
            };
            assert_eq!(decoded, original);
            assert_eq!(decoded.to_message().unwrap(), message);
            for suffix in [&[0][..], &[0; 7]] {
                assert!(BuffApplication { suffix, ..original }.to_message().is_err());
            }
            assert!(
                BuffApplication::decode(message.opcode, &message.body[..message.body.len() - 1])
                    .is_none()
            );
        }
        for (bits, value) in [
            (0xbc00, -1.),
            (0x3e00, 1.5),
            (0x8000, -0.),
            (1, 2f32.powi(-24)),
            (0x7c00, f32::INFINITY),
        ] {
            assert_eq!(
                BuffPrefix {
                    duration_bits: bits,
                    ..prefix
                }
                .duration()
                .to_bits(),
                value.to_bits()
            );
        }
        assert!(prefix.duration().is_nan());
    }

    #[test]
    fn duration_cancel_and_timeout_keep_the_actor_instance_key() {
        for (opcode, prefix) in [
            (crate::wire_opcode::ModifyBuffDuration, 12),
            (crate::wire_opcode::CancelBuff, 8),
            (crate::wire_opcode::TimeoutBuff, 8),
        ] {
            let mut body = Vec::from(1500u32.to_be_bytes());
            body.extend(0x12345678u32.to_be_bytes());
            if prefix == 12 {
                body.extend(8f32.to_be_bytes());
            }
            for size in [prefix, 14] {
                body.resize(size, 0xab);
                let message = Message::new(opcode, body.clone());
                let action = message.buff_mutation().unwrap();
                assert_eq!((action.target, action.instance), (1500, 0x12345678));
                let expected = match opcode {
                    crate::wire_opcode::ModifyBuffDuration => BuffChange::Duration(8.),
                    crate::wire_opcode::CancelBuff => BuffChange::Cancel,
                    _ => BuffChange::Timeout,
                };
                assert_eq!(action.change, expected);
                assert_eq!(action.padding, &body[prefix..]);
                assert_eq!(action.to_message().unwrap(), message);
                assert!(
                    BuffMutation {
                        padding: &[7],
                        ..action
                    }
                    .to_message()
                    .is_err()
                );
            }
        }
    }

    #[test]
    fn decrement_buff_stack_roundtrips() {
        let dec = DecrementBuffStackBody {
            target: 2000,
            instance: 44,
            count: 1,
        };
        let dec_padded = dec.encode_padded();
        assert_eq!(dec_padded.body.len(), 14);
        assert_eq!(
            DecrementBuffStackBody::read_padded_zero(&dec_padded.body).ok(),
            Some(dec)
        );
        assert!(DecrementBuffStackBody::read_padded_zero(&dec.encode().body).is_err());
        assert_eq!(
            DecrementBuffStackBody::read_exact_or_padded(&dec.encode().body).ok(),
            Some(dec)
        );
    }

    #[test]
    fn shopping_delay_matches_official_c65272bb_wire_bytes() {
        // Verified `c65272bb.0.vgr` t=2.00s `0x043F` body (38B Blowfish-aligned):
        // tgt=1523 (0x05F3), src=1523, dur=0xBC00 (-1.0), inst=2170 (0x087A),
        // def=255 (0x00FF), stacks=1, words=[10.0f32 (0x4120_0000), 0, 0, 0], pad=[0; 4].
        let expected_padded: [u8; 38] = [
            0x00, 0x00, 0x05, 0xf3, // target = 1523
            0x00, 0x00, 0x05, 0xf3, // source = 1523
            0xbc, 0x00, // duration_bits = f16(-1.0)
            0x00, 0x00, 0x08, 0x7a, // instance = 2170
            0x00, 0xff, // definition = SpawnStageMatchStartShoppingDelay (255)
            0x00, 0x01, // stacks = 1
            0x41, 0x20, 0x00, 0x00, // words[0] = 10.0f32
            0x00, 0x00, 0x00, 0x00, // words[1] = 0
            0x00, 0x00, 0x00, 0x00, // words[2] = 0
            0x00, 0x00, 0x00, 0x00, // words[3] = 0
            0x00, 0x00, 0x00, 0x00, // 4B zero alignment suffix
        ];

        let app = BuffApplication::shopping_delay(1523, 2170, 10.0);
        let msg = app.to_message().unwrap();
        assert_eq!(msg.opcode, Opcode::ApplyBuffExtended.raw());
        assert_eq!(msg.body, expected_padded[..34]);

        let cipher = crate::MatchCipher::new("c65272bb-shopping-delay");
        let wire = cipher.encode(&msg).unwrap();
        let decrypted = cipher.decode(&wire[2..]).unwrap();
        assert_eq!(decrypted.opcode, Opcode::ApplyBuffExtended.raw());
        assert_eq!(decrypted.body, expected_padded);

        let Fields::BuffApplication(decoded) = decrypted.fields().unwrap() else {
            panic!("expected BuffApplication fields");
        };
        assert_eq!(decoded.prefix, app.prefix);
        assert_eq!(decoded.extras, app.extras);
        assert_eq!(decoded.suffix, &[0u8; 4]);
        assert_eq!(decoded.prefix.duration(), -1.0);
        assert_eq!(decoded.to_message().unwrap().body, expected_padded);
    }

    #[test]
    fn named_buff_definitions_match_kindred_buffs_indices() {
        for (def, expected) in [
            (BuffDefinition::FlatSpeedBoost, 21),
            (BuffDefinition::Stunned, 22),
            (BuffDefinition::DisplacementLock, 34),
            (BuffDefinition::Slow, 35),
            (BuffDefinition::SelfProjectile, 52),
            (BuffDefinition::Revealed, 61),
            (BuffDefinition::RevealToBestowersTeam, 62),
            (BuffDefinition::GloballyVisible, 66),
            (BuffDefinition::BlitzRevampSpawnSpeedBoost, 133),
            (BuffDefinition::ShopCanShopIcon, 173),
            (BuffDefinition::ShopAllowStorePurchase, 174),
            (BuffDefinition::TurretShredsMinions, 194),
            (BuffDefinition::TurretBackdoorBarrier, 198),
            (BuffDefinition::TurretBackdoorBarrier5v5, 199),
            (BuffDefinition::TurretDamageReduction5v5, 200),
            (BuffDefinition::TurretHitReactKraken, 204),
            (BuffDefinition::TurretInvulnerable, 205),
            (BuffDefinition::SpawnStageRecharge, 251),
            (BuffDefinition::SpawnStageMurder, 252),
            (BuffDefinition::SpawnStageMidMatchSpeedBoost, 253),
            (BuffDefinition::SpawnStageMatchStartSpeedBoost, 254),
            (BuffDefinition::SpawnStageMatchStartShoppingDelay, 255),
            (BuffDefinition::SpawnStageRechargeAndAlwaysSpeedBoost, 256),
            (BuffDefinition::GlaiveCritPfx, 406),
            (BuffDefinition::GlaiveAfterburnKnockbackWindUp, 408),
            (BuffDefinition::GlaiveAbilityPerkBloodsong, 411),
            (BuffDefinition::TakaHeroicPerkKi, 502),
            (BuffDefinition::TakaSpeedBoost, 505),
            (BuffDefinition::TakaMortalWound, 506),
            (BuffDefinition::TakaSmokeBombInvisibility, 507),
            (BuffDefinition::BaronPerkAAlternateTubes, 586),
            (BuffDefinition::BaronAWarning, 587),
            (BuffDefinition::BaronASlow, 589),
            (BuffDefinition::BaronBCharging, 590),
            (BuffDefinition::BaronCWarningAlliesOnly, 594),
            (BuffDefinition::PhinnPerkResistCc, 627),
            (BuffDefinition::PhinnGroundSlamSlow, 629),
            (BuffDefinition::PhinnPoliteCompanyFortifiedHealth, 632),
            (BuffDefinition::PhinnBeingPulled, 633),
            (BuffDefinition::KestrelAdrenaline, 665),
            (BuffDefinition::KestrelReloading, 667),
            (BuffDefinition::KestrelTrapPerkStealth, 670),
            (BuffDefinition::KestrelTrapPerkArming, 671),
            (BuffDefinition::KestrelStealth, 676),
            (BuffDefinition::FlickerBrushStealth, 793),
            (BuffDefinition::FlickerCStealth, 800),
            (BuffDefinition::SanfengPerkDamageReduction, 1180),
            (BuffDefinition::SanfengAInCounterStance, 1182),
            (BuffDefinition::SanfengBCharging, 1185),
            (BuffDefinition::SanfengCCharging, 1186),
        ] {
            assert_eq!(def.as_raw(), expected);
            assert_eq!(BuffDefinition::from_raw(expected), Some(def));
            assert!(def.as_raw() <= MAX_KINDRED_BUFF_DEF_ID);
            assert!(!def.client_mutates_stat18());
        }
        assert_eq!(BuffDefinition::from_raw(9999), None);
        assert!(BuffDefinition::SpawnStageMatchStartSpeedBoost.requires_server_move_speed_sync());
        assert!(BuffDefinition::TakaSmokeBombInvisibility.requires_server_move_speed_sync());
        assert!(!BuffDefinition::Stunned.requires_server_move_speed_sync());
    }
}
