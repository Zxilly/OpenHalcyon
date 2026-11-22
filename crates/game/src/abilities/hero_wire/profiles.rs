//! Thin `halcyon-game` wire adapter over `halcyon_data::ability_profiles`.
//!
//! All 61 hero slot profiles, cooldown tables, and projectile/zone/motion/buff/hit/recast
//! descriptors live once in `halcyon_data::ability_profiles`.

use halcyon_data::ability_profiles::{FlyoutKind, StatModKind};
use halcyon_protocol::FlyoutText;
use halcyon_sim::NativeItemStat;

pub(super) use halcyon_data::ability_profiles::{
    BuffKind, BuffTarget, BuffWireSpec, CcKind, HitEffectSpec, MotionKind, MotionWireSpec,
    ProjectileKind, ProjectileWireSpec, SlotWireSpec, ZoneKind, ZoneWireSpec,
    hero_ability_profile as hero_wire_profile,
};
#[cfg(test)]
pub(super) use halcyon_data::ability_profiles::{
    all_hero_ability_profiles as all_wire_profiles,
    playable_hero_ability_profiles as playable_wire_profiles,
};

/// Convert a shared `halcyon-data` flyout token into the typed protocol `FlyoutText`.
pub(super) const fn to_flyout(kind: FlyoutKind) -> FlyoutText {
    match kind {
        FlyoutKind::Slowed => FlyoutText::Slowed,
        FlyoutKind::Rooted => FlyoutText::Rooted,
        FlyoutKind::Blocked => FlyoutText::Blocked,
        FlyoutKind::Cleansed => FlyoutText::Cleansed,
        FlyoutKind::Invulnerable => FlyoutText::Invulnerable,
        FlyoutKind::Stasis => FlyoutText::Stasis,
        FlyoutKind::Executed => FlyoutText::Executed,
        FlyoutKind::Feared => FlyoutText::Feared,
        FlyoutKind::Taunted => FlyoutText::Taunted,
        FlyoutKind::Eaten => FlyoutText::Eaten,
    }
}

/// Convert a shared `halcyon-data` stat token into `halcyon_sim::NativeItemStat`.
pub(super) const fn to_native_stat(kind: StatModKind) -> NativeItemStat {
    match kind {
        StatModKind::MoveSpeedAmplifier => NativeItemStat::MoveSpeedAmplifier,
        StatModKind::AttackSpeed => NativeItemStat::AttackSpeed,
        StatModKind::WeaponPower => NativeItemStat::WeaponPower,
        StatModKind::CrystalPower => NativeItemStat::CrystalPower,
        StatModKind::CritChance => NativeItemStat::CritChance,
    }
}
