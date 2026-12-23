//! Verified CE 4.13.4 hero basic-attack `AbilitySet` selectors and `0x040D` projectile profiles.
//!
//! Each selector index is derived from `libGameKindred.so` (`0xc529bc..0xc52b48` `AbilityController::init`)
//! over each hero's decrypted v7 `ActorDef` CFF0:
//! 1. `ActorDef + 0xb8` (`abilities[]`, deduplicated by FNV-1a ability ID hash),
//! 2. 4 hero system abilities (`Withdraw`, `Die`, `Emote_Dance`, `Emote_Taunt`),
//! 3. `ActorDef + 0xc8` (`BasicAttackSet` entries `[+0x38 normal_attacks, +0x40 crit_attacks]`).
//!
//! For ranged heroes, [`BasicProjectileProfile`] encodes the 32-bit FNV-1a hash of the hero's
//! authentic CFF0 muzzle locator string alongside the verified `0..=237` client projectile factory
//! operand (`libGameKindred.so` `[0x2aed728 + operand * 8]`).

use crate::EntityTemplate;

/// 32-bit FNV-1a hash evaluated at compile time for CFF0 locator/muzzle bone strings.
#[must_use]
pub const fn fnv1a_32_const(s: &str) -> u32 {
    let bytes = s.as_bytes();
    let mut h: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u32;
        h = h.wrapping_mul(0x0100_0193);
        i += 1;
    }
    h
}

/// Wire `0x040D` (`FireTracked`) projectile parameters for a ranged basic attack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BasicProjectileProfile {
    /// 32-bit FNV-1a hash of the primary attack muzzle locator bone on the actor rig.
    pub muzzle_primary: u32,
    /// 32-bit FNV-1a hash of the alternating attack muzzle locator bone on the actor rig.
    pub muzzle_alt: u32,
    /// Authentic `0..=237` factory table index in `libGameKindred.so` `[0x2aed728 + operand * 8]`.
    pub operand: u16,
}

impl BasicProjectileProfile {
    /// Selects the primary or alternating muzzle bone locator hash by swing parity.
    #[must_use]
    pub const fn muzzle_for_swing(self, alt: bool) -> u32 {
        if alt {
            self.muzzle_alt
        } else {
            self.muzzle_primary
        }
    }
}

/// ARAL 06. The first four hits play 10/11. Empowered swings play 7/8
/// directly and return to 10/11 without an ability override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BaptisteBasicAttack {
    Empowered = 7,
    EmpoweredAlternate = 8,
    EmpoweredCritical = 9,
    Normal = 10,
    Alternate = 11,
    Critical = 12,
}

impl BaptisteBasicAttack {
    pub const fn empowered(alternate: bool) -> Self {
        if alternate {
            Self::EmpoweredAlternate
        } else {
            Self::Empowered
        }
    }
}

/// Peacemaker uses NoAmmo for all three attacks on an empty clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CaineBasicAttack {
    NoAmmo = 3,
    Normal = 8,
    Alternate = 9,
    Critical = 10,
}

/// ARAL 01 (ff8a37e1), Idris 1500. These are direct 0415 plays, not
/// replacements of his melee selectors. Both normal hands use CenterBody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IdrisBasicAttack {
    EmpoweredRanged = 10,
    Ranged = 11,
    AlternateRanged = 12,
    EmpoweredMelee = 13,
    Melee = 14,
    AlternateMelee = 15,
}

impl IdrisBasicAttack {
    #[must_use]
    pub const fn select(ranged: bool, empowered: bool, alternate: bool) -> Self {
        match (ranged, empowered, alternate) {
            (true, true, _) => Self::EmpoweredRanged,
            (true, false, false) => Self::Ranged,
            (true, false, true) => Self::AlternateRanged,
            (false, true, _) => Self::EmpoweredMelee,
            (false, false, false) => Self::Melee,
            (false, false, true) => Self::AlternateMelee,
        }
    }
}

/// All 108 ordinary ranged releases with tracked fire used this profile.
pub const IDRIS_RANGED_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
    muzzle_primary: crate::DEFAULT_MUZZLE_LOCATOR_HASH,
    muzzle_alt: crate::DEFAULT_MUZZLE_LOCATOR_HASH,
    operand: 122,
};

/// ARAL 01 records 72211 and 76640, both following selector 10.
pub const IDRIS_EMPOWERED_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
    operand: 123,
    ..IDRIS_RANGED_PROJECTILE
};

/// Stock Gwen Boomstick tracked fire, paired with its special basic selector.
pub const GWEN_BOOMSTICK_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
    muzzle_primary: 0xa489_ef8e,
    muzzle_alt: 0xa489_ef8e,
    operand: 27,
};

/// ARAL ff8a37e1 7762 and 7925: both missiles leave the same locator.
pub const LYRA_HEAVY_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
    muzzle_primary: fnv1a_32_const("Proj"),
    muzzle_alt: fnv1a_32_const("Proj"),
    operand: 64,
};

/// Verified basic-attack `AbilitySet` selectors and optional ranged projectile profile for one hero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeroBasicAttackProfile {
    pub template: EntityTemplate,
    /// `0x0415` `PlayTargetAbility` selector for `DefaultAttack`.
    pub default_selector: u8,
    /// `0x0415` `PlayTargetAbility` selector for `AltAttack` (equals `default_selector` if absent).
    pub alt_selector: u8,
    /// `0x0415` `PlayTargetAbility` selector for `CritAttack`.
    pub crit_selector: u8,
    /// Ranged `0x040D` homing projectile definition when the hero's base attack fires a projectile.
    pub projectile: Option<BasicProjectileProfile>,
}

impl HeroBasicAttackProfile {
    /// Returns the alternating basic-attack selector (`default_selector` / `alt_selector`).
    #[must_use]
    pub const fn selector_for_swing(&self, alt: bool) -> u8 {
        if alt {
            self.alt_selector
        } else {
            self.default_selector
        }
    }
}

const fn melee(
    template: EntityTemplate,
    default_selector: u8,
    alt_selector: u8,
    crit_selector: u8,
) -> HeroBasicAttackProfile {
    HeroBasicAttackProfile {
        template,
        default_selector,
        alt_selector,
        crit_selector,
        projectile: None,
    }
}

const fn ranged(
    template: EntityTemplate,
    default_selector: u8,
    alt_selector: u8,
    crit_selector: u8,
    muzzle_primary: &str,
    muzzle_alt: &str,
    operand: u16,
) -> HeroBasicAttackProfile {
    HeroBasicAttackProfile {
        template,
        default_selector,
        alt_selector,
        crit_selector,
        projectile: Some(BasicProjectileProfile {
            muzzle_primary: fnv1a_32_const(muzzle_primary),
            muzzle_alt: fnv1a_32_const(muzzle_alt),
            operand,
        }),
    }
}

/// 8033dd36, actor 1502, skin 0xc860f103. All 35 tracked shots use
/// Mouth. No other Celeste skin occurs in the recording.
pub const CELESTE_QUEEN_T3_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
    muzzle_primary: fnv1a_32_const("Mouth"),
    muzzle_alt: fnv1a_32_const("Mouth"),
    operand: 16,
};

/// ARAL 06. #5093 and #5644 select the mark proc. Ordinary alternating
/// swings (#6620/6665 and #6765/6784) change the projectile, not its muzzle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MagnusAttack {
    Marked = 7,
    Default = 8,
    Alternate = 9,
    Critical = 10,
}

impl MagnusAttack {
    pub const ALTERNATE_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
        muzzle_primary: fnv1a_32_const("A_Projectile"),
        muzzle_alt: fnv1a_32_const("A_Projectile"),
        operand: 136,
    };
}

/// ARAL 04. #5812 and the other 67 right-hand shots use 223.
/// The 57 shots from the ordinary blade use 222.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KarasAttack {
    Default = 8,
    Alternate = 9,
    Critical = 10,
}

impl KarasAttack {
    pub const ALTERNATE_PROJECTILE: BasicProjectileProfile = BasicProjectileProfile {
        muzzle_primary: fnv1a_32_const("AltAttack_RightShot"),
        muzzle_alt: fnv1a_32_const("AltAttack_RightShot"),
        operand: 223,
    };
}

/// ARAL b98d3255, actor 1505. Double Down uses the critical muzzle even
/// when its target is a structure. Twirling Silver switches both profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RingoAttack {
    DoubleDown = 3,
    Default = 8,
    Alternate = 9,
    Critical = 10,
}

impl RingoAttack {
    /// b98d3255, 33 secondary shots immediately before the main 91/92.
    pub const SPLIT: BasicProjectileProfile = BasicProjectileProfile {
        muzzle_primary: crate::DEFAULT_MUZZLE_LOCATOR_HASH,
        muzzle_alt: crate::DEFAULT_MUZZLE_LOCATOR_HASH,
        operand: 89,
    };

    #[must_use]
    pub const fn projectile(self, twirling: bool) -> BasicProjectileProfile {
        let (muzzle, operand) = match (self, twirling) {
            (Self::Default | Self::Alternate, false) => return Self::ORDINARY,
            (Self::Critical | Self::DoubleDown, false) => {
                (fnv1a_32_const("GunMuzzleTip_CritAttack"), 90)
            }
            (Self::Default | Self::Alternate, true) => return Self::TWIRLING,
            (Self::Critical | Self::DoubleDown, true) => (0x4f80_3393, 92),
        };
        BasicProjectileProfile {
            muzzle_primary: muzzle,
            muzzle_alt: muzzle,
            operand,
        }
    }

    const ORDINARY: BasicProjectileProfile = BasicProjectileProfile {
        muzzle_primary: fnv1a_32_const("GunMuzzleTip_Attack"),
        muzzle_alt: fnv1a_32_const("GunMuzzleTip_AltAttack"),
        operand: 89,
    };

    const TWIRLING: BasicProjectileProfile = BasicProjectileProfile {
        muzzle_primary: 0x0ba9_5d6b,
        muzzle_alt: 0xe5b8_daaa,
        operand: 91,
    };
}

/// ARAL 8033dd36, actor 1503. All 41 tracked shots pair one target play
/// with a distinct muzzle and operand, including the alternating basic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum YlvaAttack {
    Charged = 9,
    Charging = 10,
    Default = 11,
    Alternate = 12,
}

impl YlvaAttack {
    #[must_use]
    pub const fn projectile(self) -> BasicProjectileProfile {
        let (muzzle, operand) = match self {
            Self::Charged => ("ChargedAttack_Spawn", 192),
            Self::Charging => ("ChargingAttack_Spawn", 191),
            Self::Default => ("DefaultAttack_Spawn", 188),
            Self::Alternate => ("AltAttack_Spawn", 189),
        };
        let hash = fnv1a_32_const(muzzle);
        BasicProjectileProfile {
            muzzle_primary: hash,
            muzzle_alt: hash,
            operand,
        }
    }
}

/// Complete verified basic-attack table across all 61 `HeroManifest` hero templates.
pub const HERO_BASIC_ATTACKS: [HeroBasicAttackProfile; 61] = [
    ranged(
        EntityTemplate::Adagio,
        7,
        8,
        9,
        "DefaultAttack_Projectile",
        "DefaultAttack_Projectile",
        0,
    ),
    melee(EntityTemplate::Alpha, 9, 10, 11),
    melee(EntityTemplate::Amael, 8, 9, 10),
    melee(EntityTemplate::Ardan, 7, 8, 9),
    melee(
        EntityTemplate::Baptiste,
        BaptisteBasicAttack::Normal as u8,
        BaptisteBasicAttack::Alternate as u8,
        BaptisteBasicAttack::Critical as u8,
    ),
    melee(EntityTemplate::Blackfeather, 7, 8, 9),
    ranged(
        EntityTemplate::Caine,
        CaineBasicAttack::Normal as u8,
        CaineBasicAttack::Alternate as u8,
        CaineBasicAttack::Critical as u8,
        "AutoAttack",
        "AutoAttack",
        193,
    ),
    ranged(
        EntityTemplate::Celeste,
        7,
        8,
        9,
        "Bone_Staff",
        "Bone_Staff",
        16,
    ),
    melee(EntityTemplate::Churnwalker, 8, 9, 10),
    melee(EntityTemplate::Flicker, 7, 8, 9),
    melee(EntityTemplate::Fortress, 7, 8, 9),
    melee(EntityTemplate::Grace, 7, 8, 9),
    melee(EntityTemplate::Hero009, 7, 8, 9),
    ranged(
        EntityTemplate::Skaarf,
        10,
        11,
        12,
        "Mouth",
        "Mouth_Alt",
        104,
    ),
    melee(EntityTemplate::Rona, 10, 11, 12),
    ranged(
        EntityTemplate::Hero062,
        7,
        8,
        9,
        "Bone_RightHand",
        "Bone_RightHand",
        89,
    ),
    ranged(
        EntityTemplate::Hero999,
        7,
        8,
        9,
        "Bone_RightHand",
        "Bone_RightHand",
        89,
    ),
    melee(EntityTemplate::Inara, 9, 10, 11),
    ranged(
        EntityTemplate::Ishtar,
        7,
        8,
        9,
        "Right_Hand",
        "Left_Hand",
        202,
    ),
    melee(EntityTemplate::Joule, 7, 8, 9),
    ranged(
        EntityTemplate::Karas,
        KarasAttack::Default as u8,
        KarasAttack::Alternate as u8,
        KarasAttack::Critical as u8,
        "BladeShot",
        "AltAttack_RightShot",
        222,
    ),
    melee(EntityTemplate::Kensei, 7, 8, 9),
    ranged(
        EntityTemplate::Kestrel,
        7,
        8,
        9,
        "DefaultAttack_Spawn",
        "AltAttack_Spawn",
        50,
    ),
    ranged(
        EntityTemplate::Kinetic,
        7,
        8,
        9,
        "AutoAttack",
        "AutoAttack_Alt",
        142,
    ),
    melee(EntityTemplate::Koshka, 9, 10, 11),
    melee(EntityTemplate::Lance, 8, 9, 10),
    melee(EntityTemplate::LanceBallLance, 8, 8, 8),
    melee(EntityTemplate::Leo, 8, 9, 10),
    ranged(
        EntityTemplate::Lorelai,
        7,
        8,
        9,
        "Bone_RightHand",
        "Bone_RightHand",
        127,
    ),
    ranged(
        EntityTemplate::Magnus,
        MagnusAttack::Default as u8,
        MagnusAttack::Alternate as u8,
        MagnusAttack::Critical as u8,
        "A_Projectile",
        "A_Projectile",
        135,
    ),
    melee(EntityTemplate::Miho, 9, 10, 11),
    ranged(EntityTemplate::Petal, 7, 8, 9, "GunMuzzle", "GunMuzzle", 83),
    melee(EntityTemplate::Phinn, 7, 8, 9),
    melee(EntityTemplate::Reim, 7, 8, 9),
    melee(EntityTemplate::Reza, 8, 9, 10),
    HeroBasicAttackProfile {
        template: EntityTemplate::Ringo,
        default_selector: RingoAttack::Default as u8,
        alt_selector: RingoAttack::Alternate as u8,
        crit_selector: RingoAttack::Critical as u8,
        projectile: Some(RingoAttack::ORDINARY),
    },
    melee(EntityTemplate::Sanfeng, 8, 9, 10),
    melee(EntityTemplate::Sayoc, 11, 12, 13),
    melee(EntityTemplate::Shin, 11, 12, 13),
    ranged(
        EntityTemplate::Vox,
        10,
        11,
        12,
        "BasicAttack_RightHand",
        "AltAttack_LeftHand",
        115,
    ),
    ranged(EntityTemplate::Warhawk, 11, 12, 13, "Gun", "Gun", 196),
    melee(EntityTemplate::Anka, 9, 10, 11),
    ranged(
        EntityTemplate::Baron,
        8,
        9,
        10,
        "RocketLauncher_Attack",
        "RocketLauncher_Attack",
        10,
    ),
    melee(EntityTemplate::Catherine, 9, 10, 11),
    melee(EntityTemplate::Glaive, 9, 10, 11),
    melee(EntityTemplate::Grumpjaw, 10, 11, 12),
    ranged(EntityTemplate::Gwen, 8, 9, 10, "AA_1", "AA_1", 25),
    melee(EntityTemplate::Hero057, 8, 9, 10),
    melee(
        EntityTemplate::Idris,
        IdrisBasicAttack::Melee as u8,
        IdrisBasicAttack::AlternateMelee as u8,
        16,
    ),
    ranged(EntityTemplate::Lyra, 8, 9, 10, "Proj", "Proj", 63),
    ranged(EntityTemplate::Malene, 15, 16, 17, "AA", "AA", 68),
    // C_Finisher occupies slot 9. The four system abilities end at 13.
    melee(EntityTemplate::Ozo, 14, 15, 16),
    ranged(
        EntityTemplate::Samuel,
        9,
        10,
        11,
        "DefaultAttackShot",
        "AltAttackShot",
        95,
    ),
    ranged(
        EntityTemplate::Saw,
        9,
        10,
        11,
        "GunMuzzleTip_Attack",
        "GunMuzzleTip_AltAttack",
        101,
    ),
    ranged(
        EntityTemplate::Silvernail,
        9,
        10,
        11,
        "BasicAttack_RightHand",
        "BasicAttack_LeftHand",
        178,
    ),
    ranged(EntityTemplate::Skye, 13, 14, 15, "LeftGun", "RightGun", 108),
    melee(EntityTemplate::Tony, 10, 11, 12),
    // c65272bb: 34 releases by slot 18 (16 default, 18 alternate).
    // The beam uses buffs 961/962 and no FireTracked. SpearThrow is A's muzzle.
    HeroBasicAttackProfile {
        template: EntityTemplate::Varya,
        default_selector: 13,
        alt_selector: 14,
        crit_selector: 15,
        projectile: None,
    },
    ranged(
        EntityTemplate::Viola,
        11,
        12,
        13,
        "AutoAttack",
        "AutoAttack",
        207,
    ),
    melee(EntityTemplate::Yates, 12, 12, 13),
    HeroBasicAttackProfile {
        template: EntityTemplate::Ylva,
        default_selector: YlvaAttack::Default as u8,
        alt_selector: YlvaAttack::Alternate as u8,
        crit_selector: 13,
        projectile: Some(YlvaAttack::Default.projectile()),
    },
];

/// Looks up the verified [`HeroBasicAttackProfile`] for a typed [`EntityTemplate`].
#[must_use]
pub const fn hero_basic_attack_profile(
    template: EntityTemplate,
) -> Option<&'static HeroBasicAttackProfile> {
    let raw = template.as_raw();
    let mut i = 0;
    while i < HERO_BASIC_ATTACKS.len() {
        if HERO_BASIC_ATTACKS[i].template.as_raw() == raw {
            return Some(&HERO_BASIC_ATTACKS[i]);
        }
        i += 1;
    }
    None
}

/// Looks up the verified [`HeroBasicAttackProfile`] by numeric `Entity::type_id`.
#[must_use]
pub fn hero_basic_attack_profile_by_raw(type_id: u16) -> Option<&'static HeroBasicAttackProfile> {
    EntityTemplate::from_raw(type_id).and_then(hero_basic_attack_profile)
}

/// Returns `true` when `selector` matches a verified CE 4.13.4 hero basic-attack `AbilitySet` index.
#[must_use]
pub fn is_valid_hero_basic_selector(selector: u8) -> bool {
    HERO_BASIC_ATTACKS.iter().any(|p| {
        p.default_selector == selector || p.alt_selector == selector || p.crit_selector == selector
    })
}

/// Returns `true` when `(profile_word, operand)` matches a verified hero ranged basic projectile.
#[must_use]
pub fn is_valid_hero_basic_projectile(profile_word: u32, operand: u16) -> bool {
    let matches_proj = |proj: BasicProjectileProfile| {
        proj.operand == operand
            && (proj.muzzle_primary == profile_word || proj.muzzle_alt == profile_word)
    };
    matches_proj(IDRIS_RANGED_PROJECTILE)
        || matches_proj(IDRIS_EMPOWERED_PROJECTILE)
        || matches_proj(GWEN_BOOMSTICK_PROJECTILE)
        || matches_proj(LYRA_HEAVY_PROJECTILE)
        || matches_proj(CELESTE_QUEEN_T3_PROJECTILE)
        || matches_proj(MagnusAttack::ALTERNATE_PROJECTILE)
        || matches_proj(KarasAttack::ALTERNATE_PROJECTILE)
        || matches_proj(RingoAttack::Critical.projectile(false))
        || matches_proj(RingoAttack::TWIRLING)
        || matches_proj(RingoAttack::SPLIT)
        || matches_proj(RingoAttack::Critical.projectile(true))
        || matches_proj(YlvaAttack::Alternate.projectile())
        || matches_proj(YlvaAttack::Charging.projectile())
        || matches_proj(YlvaAttack::Charged.projectile())
        || HERO_BASIC_ATTACKS
            .iter()
            .filter_map(|p| p.projectile)
            .any(matches_proj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameData, all_hero_ability_slots};
    use std::collections::BTreeSet;

    #[test]
    fn covers_all_61_heroes_with_verified_selectors_and_projectiles() {
        let mut seen = BTreeSet::new();
        for profile in &HERO_BASIC_ATTACKS {
            assert!(
                seen.insert(profile.template.as_raw()),
                "duplicate template {:?}",
                profile.template
            );
            assert!(profile.default_selector > 0);
            assert!(profile.alt_selector >= profile.default_selector);
            assert!(profile.crit_selector >= profile.alt_selector);
            if let Some(proj) = profile.projectile {
                assert_ne!(proj.muzzle_primary, 0);
                assert_ne!(proj.muzzle_alt, 0);
                assert!(proj.operand <= 237, "invalid factory operand {:?}", profile);
            }
        }
        for slots in all_hero_ability_slots() {
            assert!(
                hero_basic_attack_profile(slots.template).is_some(),
                "missing basic attack profile for {:?}",
                slots.template
            );
        }
        assert_eq!(seen.len(), 61);
    }

    #[test]
    fn matches_observed_ground_truth_and_ranged_units() {
        let baron = hero_basic_attack_profile(EntityTemplate::Baron).unwrap();
        assert_eq!(
            (
                baron.default_selector,
                baron.alt_selector,
                baron.crit_selector
            ),
            (8, 9, 10)
        );
        let bp = baron.projectile.unwrap();
        assert_eq!(bp.muzzle_primary, 0x36e8_3e16);
        assert_eq!(bp.operand, 10);

        let ringo = hero_basic_attack_profile(EntityTemplate::Ringo).unwrap();
        assert_eq!(
            (
                ringo.default_selector,
                ringo.alt_selector,
                ringo.crit_selector
            ),
            (8, 9, 10)
        );

        let alpha = hero_basic_attack_profile(EntityTemplate::Alpha).unwrap();
        assert_eq!(
            (
                alpha.default_selector,
                alpha.alt_selector,
                alpha.crit_selector
            ),
            (9, 10, 11)
        );

        let skye = hero_basic_attack_profile(EntityTemplate::Skye).unwrap();
        assert_eq!(
            (skye.default_selector, skye.alt_selector, skye.crit_selector),
            (13, 14, 15)
        );
        let sp = skye.projectile.unwrap();
        assert_eq!(sp.muzzle_primary, 0x77b4_b72a);
        assert_eq!(sp.muzzle_alt, 0xb1ab_2985);
        assert_eq!(sp.operand, 108);

        let idris = hero_basic_attack_profile(EntityTemplate::Idris).unwrap();
        assert_eq!(
            (
                idris.default_selector,
                idris.alt_selector,
                idris.crit_selector
            ),
            (14, 15, 16)
        );

        let data = GameData::builtin();
        for slots in all_hero_ability_slots() {
            if matches!(
                slots.template,
                EntityTemplate::Lance | EntityTemplate::LanceBallLance
            ) {
                continue;
            }
            if let Some(unit) = data.unit(slots.hero_id)
                && unit.range >= 4.0
            {
                let ba = hero_basic_attack_profile(slots.template).unwrap();
                assert_eq!(
                    ba.projectile.is_some(),
                    slots.template != EntityTemplate::Varya,
                    "unexpected tracked projectile profile for {} (range {})",
                    slots.hero_id,
                    unit.range
                );
            }
        }
    }
}
