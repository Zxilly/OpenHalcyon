//! Typed native attribute selectors, catalog sources, and authoritative deltas.
use crate::BasicItem;
use halcyon_data::items::{CffItemStat, ItemCatalog, ItemTuning};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum NativeItemStat {
    Health = 0,
    Energy = 2,
    EnergyRegen = 3,
    WeaponPower = 4,
    CrystalPower = 5,
    Armor = 7,
    Shield = 8,
    ArmorPierce = 9,
    ShieldPierce = 11,
    AttackSpeed = 15,
    AttackRange = 16,
    MoveSpeedAmplifier = 18,
    WeaponVamp = 23,
    CrystalVamp = 24,
    CooldownSpeed = 25,
    CritChance = 30,
    CritDamage = 31,
    /// Solo Rise base weapon power modifier (wire attribute 4, layer 2).
    WeaponPowerAmplifier = 254,
    /// Flat movement speed (wire attribute index `18`, layer `1`).
    ///
    /// Use [`Self::wire_index`] or `u8::from(stat)` when encoding on the wire; the enum
    /// discriminant is kept distinct from [`Self::MoveSpeedAmplifier`] so existing variants
    /// preserve their numeric discriminants.
    MoveSpeedFlat = 255,
}
impl From<NativeItemStat> for u8 {
    fn from(s: NativeItemStat) -> Self {
        s.wire_index()
    }
}
impl TryFrom<u8> for NativeItemStat {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Health),
            2 => Ok(Self::Energy),
            3 => Ok(Self::EnergyRegen),
            4 => Ok(Self::WeaponPower),
            5 => Ok(Self::CrystalPower),
            7 => Ok(Self::Armor),
            8 => Ok(Self::Shield),
            9 => Ok(Self::ArmorPierce),
            11 => Ok(Self::ShieldPierce),
            15 => Ok(Self::AttackSpeed),
            16 => Ok(Self::AttackRange),
            18 => Ok(Self::MoveSpeedAmplifier),
            23 => Ok(Self::WeaponVamp),
            24 => Ok(Self::CrystalVamp),
            25 => Ok(Self::CooldownSpeed),
            30 => Ok(Self::CritChance),
            31 => Ok(Self::CritDamage),
            254 => Ok(Self::WeaponPowerAmplifier),
            255 => Ok(Self::MoveSpeedFlat),
            _ => Err("unknown NativeItemStat wire index"),
        }
    }
}
impl NativeItemStat {
    pub const fn wire_index(self) -> u8 {
        match self {
            Self::Health => 0,
            Self::Energy => 2,
            Self::EnergyRegen => 3,
            Self::WeaponPower | Self::WeaponPowerAmplifier => 4,
            Self::CrystalPower => 5,
            Self::Armor => 7,
            Self::Shield => 8,
            Self::ArmorPierce => 9,
            Self::ShieldPierce => 11,
            Self::AttackSpeed => 15,
            Self::AttackRange => 16,
            Self::MoveSpeedFlat | Self::MoveSpeedAmplifier => 18,
            Self::WeaponVamp => 23,
            Self::CrystalVamp => 24,
            Self::CooldownSpeed => 25,
            Self::CritChance => 30,
            Self::CritDamage => 31,
        }
    }
    pub const fn layer(self) -> u8 {
        match self {
            Self::MoveSpeedAmplifier | Self::WeaponPowerAmplifier => 2,
            Self::MoveSpeedFlat => 1,
            _ => 1,
        }
    }
    pub const fn restore_after_spawn(self) -> bool {
        !matches!(
            self,
            Self::Health
                | Self::Energy
                | Self::WeaponPower
                | Self::WeaponPowerAmplifier
                | Self::Armor
                | Self::Shield
        )
    }
    pub(crate) const fn catalog_column(self) -> Option<CffItemStat> {
        Some(match self {
            Self::Health => CffItemStat::Health,
            Self::Energy => CffItemStat::Energy,
            Self::EnergyRegen => CffItemStat::EnergyRegen,
            Self::WeaponPower => CffItemStat::WeaponPower,
            Self::CrystalPower => CffItemStat::CrystalPower,
            Self::Armor => CffItemStat::Armor,
            Self::Shield => CffItemStat::Shield,
            Self::AttackSpeed => CffItemStat::AttackSpeedDisplay,
            Self::CooldownSpeed => CffItemStat::CooldownSpeed,
            Self::WeaponVamp => CffItemStat::WeaponVamp,
            Self::CrystalVamp => CffItemStat::CrystalVamp,
            Self::CritChance => CffItemStat::CritChance,
            Self::CritDamage => CffItemStat::CritDamage,
            Self::AttackRange
            | Self::ArmorPierce
            | Self::ShieldPierce
            | Self::WeaponPowerAmplifier
            | Self::MoveSpeedFlat
            | Self::MoveSpeedAmplifier => return None,
        })
    }
}

pub(crate) fn passive_operand(
    catalog: &ItemCatalog,
    item: BasicItem,
    stat: NativeItemStat,
    second: bool,
) -> Result<Option<f32>, String> {
    use BasicItem::*;
    let (key, component) = match (item, stat) {
        (Pulseweave, NativeItemStat::MoveSpeedAmplifier) => (ItemTuning::BonusBaseMoveSpeed, None),
        (PiercingSpear, NativeItemStat::ArmorPierce) => (ItemTuning::ArmorPen, None),
        (PiercingShard, NativeItemStat::ShieldPierce) => (ItemTuning::ShieldPierce, None),
        (Bonesaw, NativeItemStat::ArmorPierce) => (ItemTuning::ArmorPen, Some(PiercingSpear)),
        (BrokenMyth, NativeItemStat::ShieldPierce) => {
            (ItemTuning::ShieldPierce, Some(PiercingShard))
        }
        _ => return Ok(None),
    };
    let value = |kind: BasicItem| {
        catalog
            .item(kind.definition().name)?
            .passive_value(key.key())
            .filter(|v| (0.0..=1.0).contains(v))
    };
    let Some(total) = value(item) else {
        return Ok(None);
    };
    let Some(part) = component else {
        return Ok(Some(total));
    };
    let Some(base) = value(part) else {
        return Ok(None);
    };
    if base > total {
        return Err(format!(
            "{} passive exceeds its completed item's total",
            part.definition().name
        ));
    }
    Ok(Some(if second { total - base } else { base }))
}

#[derive(Default)]
pub(crate) struct EffectDelta {
    pub(crate) health: f32,
    pub(crate) energy: f32,
    pub(crate) energy_regen: f32,
    pub(crate) weapon_power: f32,
    pub(crate) crystal_power: f32,
    pub(crate) armor: f32,
    pub(crate) shield: f32,
    pub(crate) shield_pierce: f32,
    pub(crate) attack_speed: f32,
    pub(crate) move_speed_flat: f32,
    pub(crate) move_speed_amplifier: f32,
    pub(crate) cooldown_speed: f32,
    pub(crate) crit_chance: f32,
    pub(crate) crit_damage: f32,
}
impl EffectDelta {
    pub(crate) fn add(&mut self, stat: NativeItemStat, value: f32) {
        match stat {
            NativeItemStat::Health => self.health += value,
            NativeItemStat::Energy => self.energy += value,
            NativeItemStat::EnergyRegen => self.energy_regen += value,
            NativeItemStat::WeaponPower => self.weapon_power += value,
            // Map, talent and ability modifiers. Gear vamp is an on-hit passive.
            NativeItemStat::WeaponPowerAmplifier
            | NativeItemStat::AttackRange
            | NativeItemStat::WeaponVamp
            | NativeItemStat::CrystalVamp => {}
            NativeItemStat::CrystalPower => self.crystal_power += value,
            NativeItemStat::Armor => self.armor += value,
            NativeItemStat::Shield => self.shield += value,
            NativeItemStat::ArmorPierce => {} // Recomputed from the strongest held Armorbreaker.
            NativeItemStat::ShieldPierce => self.shield_pierce += value,
            NativeItemStat::AttackSpeed => self.attack_speed += value,
            NativeItemStat::MoveSpeedFlat => self.move_speed_flat += value,
            NativeItemStat::MoveSpeedAmplifier => self.move_speed_amplifier += value,
            NativeItemStat::CooldownSpeed => self.cooldown_speed += value,
            NativeItemStat::CritChance => self.crit_chance += value,
            NativeItemStat::CritDamage => self.crit_damage += value,
        }
    }
}
