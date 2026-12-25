//! Effect identity and contact visibility shared by simulation and projection.
use crate::{DamageSchool, Room, TICK_HZ};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ImpactEffect {
    #[default]
    Standard,
    TurretExplosion,
    ChillWinds,
    WinterSpire,
    Valkyrie,
    ReimFrost,
    RingoAchillesShot,
    RingoTwirlingSilver,
    RingoHellfireImpact,
    SpikedBrewSplash,
    RingoHellfireBurn,
    AmaelKick,
    AmaelSuperKick {
        reveal: u32,
    },
    AmaelDash {
        reveal: Option<u32>,
    },
    ArdanStrikeWeapon,
    ArdanStrikeCrystal,
    ArdanVanguard,
    GwenWeapon,
    GwenCrystal,
    LyraSigilPulse {
        field: u64,
    },
    LyraSigilBurst,
    LyraBulwark,
    YlvaCrimsonFang,
    YlvaCrimsonFangFollowup,
    YlvaBindingMine,
    /// Crystal bonus carried by a Charge Shot basic.
    YlvaChargeShot {
        fully_charged: bool,
    },
    BaronRocketSplash,
    VaryaChainPrimary,
    VoxBolt,
    VoxPerk,
    VoxZoomCrystal,
    VoxZoomWeapon,
    VoxWave,
    /// The talent affects the current contact, even if several spells
    /// strike the same target in a single tick.
    Magnus {
        trigger: super::MagnusTrigger,
        cooldowns: Option<[f32; 3]>,
    },
    KarasWind {
        gust_ticks: u64,
        movement_instance: Option<u32>,
    },
    VaryaChainSecondary,
    VaryaSpear,
    VaryaSpearHop {
        previous: u32,
    },
    VaryaArc,
    VaryaStrike,
    BaronMortar,
    InaraDanceOfLeaves,
    InaraBanishingKick,
    RonaIntoTheFray,
    RonaRupturedGround,
    RonaRedMist,
    FoesplitterWeapon,
    FoesplitterCrystal,
    FoesplitterFollowup,
    GlaiveCleave,
    GlaiveTwistedStroke,
    GlaiveTwistedBonus,
    GlaiveTwistedCleave,
    GlaiveTwistedBonusCleave,
    GlaiveAfterburn,
    LanceImpale,
    LanceWall,
    LanceStrike {
        secondary: bool,
        empowered: bool,
    },
    LanceRollBonus {
        follows_weapon: bool,
    },
    /// The path hit of Rollout. It leaves the roll's empowered strike intact.
    LanceRollout,
    LorelaiFishFood {
        snap: bool,
        reveal: Option<u32>,
    },
    IdrisChakram,
    IdrisCrystalAttack,
    IdrisLatch,
    IdrisPulse,
    IdrisSweep,
    SkaarfBurn,
    SpellfireBurn,
    AlternatingCurrent,
    Aftershock,
    PulseweaveBurst,
    StormguardHit,
    AlphaCoreStrike,
    AlphaCoreBlast,
    AlphaCoreSplash,
    AlphaDirectiveWeapon,
    AlphaDirectiveCrystal,
    TonyFinalPunch,
    CaineBullet,
    ScoutTrap,
    SkyeMissile,
    SkyeVolley,
    SkyeBarrage {
        lock_refresh: Option<u32>,
        piercing: Option<u32>,
        hit: u32,
        jump_jets: Option<u32>,
    },
    BaptisteShade,
    BaptisteBadMojo {
        reveal: u32,
    },
    CelesteSolarStorm {
        reveal: u32,
    },
    CelesteField {
        reveal: u32,
    },
    CelesteYoungStar,
}

/// A skill contact and a basic attack have different visibility lifetimes.
/// This is the simulation's fog change. A viewer still needs permission to see
/// either actor before the corresponding animation can be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpactSight {
    Attack,
    Unchanged,
    Caster,
    Victim,
    Mutual,
}

impl ImpactSight {
    pub const SHORT_TICKS: u64 = 3 * TICK_HZ / 2;

    pub fn is_short(self) -> bool {
        matches!(self, Self::Caster | Self::Victim | Self::Mutual)
    }
}

/// A scoped spell can run even when a barrier stops every point of damage.
/// Keep its timing independent of which actors actually gain sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImpactTrigger {
    Contact(ImpactSight),
    /// A marker supplies its own sight window even on absorption. Any
    /// reciprocal animation still depends on a later damage event.
    Marker {
        sight: ImpactSight,
        ticks: u64,
    },
    Health(ImpactSight),
}

impl Room<'_> {
    /// ARAL 00 #9287..93 and #9300..03. Even a zero-power Gythian
    /// Wall opens its crystal contact before the weapon component.
    pub(crate) fn empty_spell_contact(&self, effect: ImpactEffect, school: DamageSchool) -> bool {
        effect == ImpactEffect::LanceWall && school == DamageSchool::Crystal && self.is_aral_lane()
    }

    /// Decide once which side of a hero contact can change sight. A structure
    /// can carry an animation but never grants this short sight to its owner.
    pub fn impact_sight(&self, effect: ImpactEffect) -> ImpactSight {
        match self.impact_trigger(effect) {
            ImpactTrigger::Contact(sight)
            | ImpactTrigger::Health(sight)
            | ImpactTrigger::Marker { sight, .. } => sight,
        }
    }

    pub(crate) fn impact_trigger(&self, effect: ImpactEffect) -> ImpactTrigger {
        use ImpactEffect::*;
        use ImpactSight::*;
        let sight = match effect {
            // ARAL 04 #14711, #25425..30. The moving burn grants no new sight.
            // ARAL 00 #14719..20/#16445..46 (Idris CP) and ARAL 01 #12290..92
            // (Celeste Young Star) likewise emit no extra sight grant.
            RingoHellfireBurn | RingoTwirlingSilver | IdrisCrystalAttack | CelesteYoungStar => {
                Unchanged
            }
            // ARAL 08 #8863, #8872. The mine's owner stays hidden.
            YlvaBindingMine => Victim,
            // 00 #65446..78 and #65931..66420. A two-second 987..989
            // marks the victim through fog. Varya stays hidden (#65180).
            VaryaStrike if self.is_aral_lane() => {
                return ImpactTrigger::Marker {
                    sight: Victim,
                    ticks: 2 * TICK_HZ,
                };
            }
            // ARAL 04 #51419..20. A punch can push the target out of
            // ordinary vision before the same frame is mirrored.
            ArdanStrikeWeapon | RingoHellfireImpact => Mutual,
            // 04 #93434..37, #98957..64, #84624..29. A, the opening
            // weapon of B and C grant sight even when Shroud absorbs them.
            RonaIntoTheFray | RonaRupturedGround | RonaRedMist | FoesplitterWeapon
                if self.is_aral_lane() =>
            {
                return ImpactTrigger::Contact(Mutual);
            }
            // #6948..53. The second strike only reveals on the crystal bonus.
            FoesplitterWeapon | FoesplitterFollowup => Mutual,
            FoesplitterCrystal | AlphaDirectiveCrystal | GwenCrystal => Unchanged,
            AlphaDirectiveWeapon | GwenWeapon => Mutual,
            // ARAL 04 #65614..16, #65640..41. A late entrant to Fish
            // Food changes both opposing sight rows from 01 to 03.
            LorelaiFishFood { .. } if self.is_aral_lane() => Mutual,
            // ARAL 00 #35921..29 (Spear), #6145..48, #13171..73 and
            // #87868..71 (Sigil). There are two reveals even when the
            // victim dies in this frame and the pulse has no health impact.
            // Bright Bulwark follows the same rule in #53397..53402.
            // Both components of Gythian Wall do this (#71576..86).
            VaryaSpear
            | VaryaSpearHop { .. }
            | LyraSigilPulse { .. }
            | LyraSigilBurst
            | LyraBulwark
            | LanceWall
                if self.is_aral_lane() =>
            {
                return ImpactTrigger::Contact(Mutual);
            }
            // 8033dd36: all 44 hero and 35 turret hits of Caine's bullet.
            // ff8a37e1 and b98d3255: all 18 Impale hits. Solo Rise c65272bb
            // has the same grant for Dance of Leaves.
            CaineBullet | LanceImpale | RingoAchillesShot | IdrisChakram | InaraBanishingKick
            | InaraDanceOfLeaves | LanceRollout | LanceWall => {
                if self.is_aral_lane() || self.is_5v5_enabled() {
                    Mutual
                } else {
                    Attack
                }
            }
            ChillWinds if self.is_aral_lane() => Caster,
            CelesteField { .. }
            | LorelaiFishFood { .. }
            | WinterSpire
            | Valkyrie
            | VaryaArc
            | VaryaSpear
            | VaryaSpearHop { .. }
            | VaryaStrike
            | CelesteSolarStorm { .. }
            | VoxWave
            | Magnus { .. }
            | KarasWind { .. }
            | VoxZoomWeapon
            | VoxZoomCrystal
            | SpikedBrewSplash
            | ArdanStrikeCrystal
            | ArdanVanguard
            | YlvaCrimsonFang
            | YlvaCrimsonFangFollowup
            | AmaelDash { .. }
            | AmaelSuperKick { .. } => Caster,
            Standard
            | YlvaChargeShot { .. }
            | LyraSigilPulse { .. }
            | LyraSigilBurst
            | LyraBulwark
            | TurretExplosion
            | ChillWinds
            | ReimFrost
            | AmaelKick
            | BaronRocketSplash
            | VaryaChainPrimary
            | VoxBolt
            | VoxPerk
            | VaryaChainSecondary
            | BaronMortar
            | RonaIntoTheFray
            | RonaRupturedGround
            | RonaRedMist
            | GlaiveCleave
            | GlaiveTwistedStroke
            | GlaiveTwistedBonus
            | GlaiveTwistedCleave
            | GlaiveTwistedBonusCleave
            | GlaiveAfterburn
            | LanceStrike { .. }
            | LanceRollBonus { .. }
            | IdrisLatch
            | IdrisPulse
            | IdrisSweep
            | SkaarfBurn
            | SpellfireBurn
            | AlternatingCurrent
            | Aftershock
            | PulseweaveBurst
            | StormguardHit
            | AlphaCoreStrike
            | AlphaCoreBlast
            | AlphaCoreSplash
            | TonyFinalPunch
            | ScoutTrap
            | SkyeMissile
            | SkyeVolley
            | SkyeBarrage { .. }
            | BaptisteShade
            | BaptisteBadMojo { .. } => Attack,
        };
        ImpactTrigger::Health(sight)
    }
}
