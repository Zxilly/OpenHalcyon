//! Operator equipment definitions and ordered native store catalogs.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use halcyon_types::ce::{KnownQueue, NativeMode};

/// CFF0 stat IDs used by equipment. Native 041C attribute selectors use
/// a separate namespace; notably, 18 here means attack range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CffItemStat {
    Health = 0,
    HealthRegen = 1,
    Energy = 2,
    EnergyRegen = 3,
    WeaponPower = 4,
    CrystalPower = 5,
    Armor = 7,
    Shield = 8,
    ArmorPierce = 9,
    ShieldPierce = 11,
    MoveSpeed = 13,
    AttackSpeed = 14,
    AttackSpeedDisplay = 15,
    AttackRange = 18,
    WeaponVamp = 23,
    CrystalVamp = 24,
    CooldownSpeed = 25,
    CritChance = 30,
    CritDamage = 31,
}

impl CffItemStat {
    /// Layer-zero flat rows from the equipment table. Non-flat channels have
    /// separate field and unit contracts in the supplemental bonus index.
    fn flat_key(self) -> Option<&'static str> {
        Some(match self {
            Self::Health => "HEALTH",
            Self::Energy => "ENERGY",
            Self::WeaponPower => "WEAPON_POWER",
            Self::CrystalPower => "CRYSTAL_POWER",
            Self::Armor => "ARMOR",
            Self::Shield => "SHIELD",
            _ => return None,
        })
    }
}
/// Gameplay settings records with direct store references used by native queues.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub enum StoreSettings {
    #[serde(rename = "Standard_HF")]
    HalcyonFold,
    #[serde(rename = "Standard_5v5")]
    Five,
    #[serde(rename = "Practice_5v5")]
    Practice,
    #[serde(rename = "Blitz_3v3")]
    BlitzStandard,
    #[serde(rename = "Blitz_3v3_Revamp")]
    BlitzRevamp,
}
impl StoreSettings {
    pub const fn key(self) -> &'static str {
        match self {
            Self::HalcyonFold => "Standard_HF",
            Self::Five => "Standard_5v5",
            Self::Practice => "Practice_5v5",
            Self::BlitzStandard => "Blitz_3v3",
            Self::BlitzRevamp => "Blitz_3v3_Revamp",
        }
    }
    pub const fn for_queue(queue: KnownQueue) -> Option<Self> {
        match queue {
            KnownQueue::BlitzBotsSolo | KnownQueue::BlitzPvpPure => Some(Self::BlitzStandard),
            _ => Self::for_mode(queue.mode()),
        }
    }
    pub const fn for_mode(mode: NativeMode) -> Option<Self> {
        match mode {
            NativeMode::Aral => None,
            NativeMode::CasualFold
            | NativeMode::RankedFold
            | NativeMode::Onslaught
            | NativeMode::Rumble => Some(Self::HalcyonFold),
            NativeMode::Blitz => Some(Self::BlitzRevamp),
            NativeMode::Practice => Some(Self::Practice),
            NativeMode::CasualFive
            | NativeMode::RankedFive
            | NativeMode::SoloBots
            | NativeMode::CoopBots
            | NativeMode::Private
            | NativeMode::PrivateDraft
            | NativeMode::PrivateBots
            | NativeMode::Tutorial
            | NativeMode::OneForAll
            | NativeMode::Aram
            | NativeMode::Bravery => Some(Self::Five),
        }
    }
}

#[cfg(test)]
mod queue_store_tests {
    use super::{KnownQueue, StoreSettings};

    #[test]
    fn blitz_queue_selects_standard_or_revamp_store() {
        assert_eq!(
            StoreSettings::for_queue(KnownQueue::BlitzBotsSolo),
            Some(StoreSettings::BlitzStandard)
        );
        assert_eq!(
            StoreSettings::for_queue(KnownQueue::BlitzPvpPure),
            Some(StoreSettings::BlitzStandard)
        );
        assert_eq!(
            StoreSettings::for_queue(KnownQueue::BlitzPvpRevamp),
            Some(StoreSettings::BlitzRevamp)
        );
    }
}

#[derive(Clone, Copy)]
pub enum ItemTuning {
    BarrierMin,
    BarrierMax,
    Lifespan,
    InvisibleDelay,
    TrapArmTime,
    TriggerRadius,
    DetonateRadius,
    DetonateDelay,
    RevealDuration,
    VisionRadius,

    Ratio,
    ProcTime,
    Damage,
    BonusWeaponRatio,
    Vamp,
    OmniVamp,
    HealRanged,
    HealMelee,

    WeaponMin,
    WeaponMax,
    AttackSpeedMin,
    AttackSpeedMax,
    CrystalMin,
    CrystalMax,
    CooldownMin,
    CooldownMax,
    ArmorMin,
    ArmorMax,
    ShieldMin,
    ShieldMax,

    ArmorPen,
    ShieldPierce,
    BonusBaseMoveSpeed,
    Move,
    Sprint,
    SprintDuration,
    Duration,
    Barrier,
    HealAmount,
    EnergyPercent,

    TankHealRange,
    Heal,
    Recharge,
    DurationBoss,
    BonusPctWeapon,
    BonusArmor,
    BonusShield,
    BonusSpeedBoost,
    EmpDuration,
    EmpCountdown,
    SliceLow,
    SliceHigh,
    Max,
}
impl ItemTuning {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Lifespan => "LIFESPAN",
            Self::InvisibleDelay => "INVIS_CHARGEUP_TIME",
            Self::TrapArmTime => "CHARGEUP_TIME",
            Self::TriggerRadius => "TRIGGER_RADIUS",
            Self::DetonateRadius => "DETONATE_RADIUS",
            Self::DetonateDelay => "DETONATE_DELAY",
            Self::RevealDuration => "REVEAL_DURATION",
            Self::VisionRadius => "VISION_RADIUS",
            Self::Ratio => "RATIO",
            Self::BarrierMin => "BARRIER_MIN",
            Self::BarrierMax => "BARRIER_MAX",
            Self::ProcTime => "TIME",
            Self::Damage => "DAMAGE",
            Self::BonusWeaponRatio => "BONUS_WEAPON_RATIO",
            Self::Vamp => "VAMP",
            Self::OmniVamp => "OMNI_VAMP",
            Self::HealRanged => "HEAL_RANGED",
            Self::HealMelee => "HEAL_MELEE",
            Self::WeaponMin => "WEAPON_MIN",
            Self::WeaponMax => "WEAPON_MAX",
            Self::AttackSpeedMin => "ATTACKSPEED_MIN",
            Self::AttackSpeedMax => "ATTACKSPEED_MAX",
            Self::CrystalMin => "CRYSTAL_MIN",
            Self::CrystalMax => "CRYSTAL_MAX",
            Self::CooldownMin => "CDA_MIN",
            Self::CooldownMax => "CDA_MAX",
            Self::ArmorMin => "ARMOR_MIN",
            Self::ArmorMax => "ARMOR_MAX",
            Self::ShieldMin => "SHIELD_MIN",
            Self::ShieldMax => "SHIELD_MAX",
            Self::ArmorPen => "ARMOR_PEN",
            Self::ShieldPierce => "SHIELD_PIERCE",
            Self::BonusBaseMoveSpeed => "BONUS_BASE_MSPD",
            Self::Move => "MOVE",
            Self::Sprint => "SPRINT",
            Self::SprintDuration => "SPRINT_DURATION",
            Self::Duration => "DURATION",
            Self::Barrier => "BARRIER",
            Self::HealAmount => "HEAL_AMOUNT",
            Self::EnergyPercent => "ENERGY_PERCENT",
            Self::TankHealRange => "TANK_HEAL_RANGE",
            Self::Heal => "HEAL",
            Self::Recharge => "RECHARGE",
            Self::DurationBoss => "DURATION_BOSS",
            Self::BonusPctWeapon => "BONUS_PCT_WEAPON",
            Self::BonusArmor => "BONUS_ARMOR",
            Self::BonusShield => "BONUS_SHIELD",
            Self::BonusSpeedBoost => "BONUS_SPEEDBOOST",
            Self::EmpDuration => "EMP_Duration",
            Self::EmpCountdown => "EMP_Countdown",
            Self::SliceLow => "SLICE_LOW",
            Self::SliceHigh => "SLICE_HIGH",
            Self::Max => "MAX",
        }
    }
}

#[derive(Clone, Copy)]
pub enum ItemActiveParameter {
    Range,
    Charges,
    Cooldown,
}
impl ItemActiveParameter {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Range => "Range",
            Self::Charges => "Charges",
            Self::Cooldown => "Cooldown",
        }
    }
}
#[derive(Clone, Copy)]
enum ItemParameterUnit {
    Seconds,
    Decimal,
    FlatInt,
}
impl ItemParameterUnit {
    fn key(self) -> &'static str {
        match self {
            Self::Seconds => "seconds",
            Self::Decimal => "decimal",
            Self::FlatInt => "flat_int",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ItemStore {
    Blitz3v3,
    Standard3v3,
    Standard5v5,
    Tutorial2,
    Tutorial3,
}
impl ItemStore {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Blitz3v3 => "ItemStore_Blitz_3v3_Revamp",
            Self::Standard3v3 => "ItemStore_Standard_3v3",
            Self::Standard5v5 => "ItemStore_Standard_5v5",
            Self::Tutorial2 => "ItemStore_Tutorial2",
            Self::Tutorial3 => "ItemStore_Tutorial3",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FullItem {
    pub id: String,
    pub name_en: String,
    pub name_zh: String,
    pub name_key: String,
    pub desc_en: String,
    pub desc_zh: String,
    pub icon: String,
    pub short_desc_en: Option<String>,
    pub tier: u8,
    pub cost_a: Option<u32>,
    pub cost_b: Option<u32>,
    pub bonuses: Vec<ItemBonus>,
    pub active_variables: Vec<ItemActiveVariable>,
    pub passive_variables: Vec<ItemPassiveVariable>,
    pub components: Vec<String>,
    pub buyable_in_stores: Vec<String>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ItemBonus {
    pub stat_id: u8,
    pub layer: u8,
    pub field: u8,
    pub stat: Option<String>,
    pub value: f32,
    pub field_name: String,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ItemActiveVariable {
    pub name: String,
    pub unit_type: String,
    pub stat_label: Option<String>,
    pub base: f32,
    pub per_rank: f32,
    pub overdrive: f32,
    pub cp_ratio: f32,
    pub wp_ratio: f32,
    pub alt_ratio: f32,
    pub bonus_as_ratio: f32,
    pub clamp: f32,
    pub stat_label_id: u32,
    pub off: u32,
    pub meta_raw: [u32; 4],
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct ItemPassiveVariable {
    pub label: String,
    pub value: f32,
    pub extra_floats: Vec<f32>,
    pub off: u32,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

#[derive(Debug)]
pub struct ItemCatalog {
    items: BTreeMap<String, FullItem>,
    stores: BTreeMap<String, Vec<String>>,
    standard_five: BTreeSet<String>,
}
impl ItemCatalog {
    pub(crate) fn load_builtin() -> io::Result<Self> {
        Self::from_bytes(crate::assets::ITEMS_FULL, crate::assets::ITEM_STORES)
    }

    pub(crate) fn from_bytes(items_bytes: &[u8], stores_bytes: &[u8]) -> io::Result<Self> {
        let rows: Vec<FullItem> = crate::parse_json(items_bytes, "extra/items_full.json")?;
        let mut stores: BTreeMap<String, Vec<String>> =
            crate::parse_json(stores_bytes, "extra/item_stores.json")?;
        let mut items = BTreeMap::new();
        for row in rows {
            if items.insert(row.id.clone(), row).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate item ID",
                ));
            }
        }
        supplement_real_store_items(&mut items, &mut stores);
        let standard_five = stores
            .get(ItemStore::Standard5v5.key())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing standard 5v5 store")
            })?
            .iter()
            .cloned()
            .collect();
        Ok(Self {
            items,
            stores,
            standard_five,
        })
    }
    pub fn items(&self) -> &BTreeMap<String, FullItem> {
        &self.items
    }
    pub fn item(&self, id: &str) -> Option<&FullItem> {
        self.items.get(id)
    }
    pub fn stores(&self) -> &BTreeMap<String, Vec<String>> {
        &self.stores
    }
    pub fn store(&self, store: ItemStore) -> Option<&[String]> {
        self.stores.get(store.key()).map(Vec::as_slice)
    }
    pub(crate) fn standard_five(&self) -> &BTreeSet<String> {
        &self.standard_five
    }
}

impl super::GameData {
    /// Resolve the store reference in an original gameplay settings record.
    /// Ambiguous references yield no selection.
    pub fn store_for_settings(&self, settings: &str) -> Option<&[String]> {
        let catalog = self.item_catalog()?;
        let settings = self.native_maps()?.modes_and_camps.get(settings)?;
        let mut matches = settings
            .entity_refs
            .iter()
            .filter_map(|name| catalog.stores.get(name));
        let first = matches.next()?;
        matches.next().is_none().then_some(first.as_slice())
    }
}
impl FullItem {
    pub fn flat_equipment_stat(&self, column: CffItemStat) -> Option<f32> {
        let key = column.flat_key()?;
        let mut rows = self.bonuses.iter().filter(|b| {
            b.stat_id == column as u8
                && b.stat.as_deref() == Some(key)
                && b.layer == 0
                && b.field == 1
        });
        let row = rows.next()?;
        (rows.next().is_none() && row.value.is_finite() && row.value > 0.).then_some(row.value)
    }
    /// An unambiguous scalar from the passive/tuning list.
    pub fn passive_value(&self, label: &str) -> Option<f32> {
        let mut rows = self.passive_variables.iter().filter(|v| v.label == label);
        let first = rows.next()?;
        (rows.next().is_none() && first.value.is_finite()).then_some(first.value)
    }
    pub fn fixed_active(&self, parameter: ItemActiveParameter) -> Option<f32> {
        let unit = match parameter {
            ItemActiveParameter::Cooldown => ItemParameterUnit::Seconds,
            ItemActiveParameter::Range => ItemParameterUnit::Decimal,
            ItemActiveParameter::Charges => ItemParameterUnit::FlatInt,
        };
        self.fixed_active_value(parameter.key(), unit)
    }
    pub fn fixed_active_seconds(&self, name: &str) -> Option<f32> {
        self.fixed_active_value(name, ItemParameterUnit::Seconds)
    }
    fn fixed_active_value(&self, name: &str, unit: ItemParameterUnit) -> Option<f32> {
        let mut rows = self.active_variables.iter().filter(|row| row.name == name);
        let v = rows.next()?;
        (rows.next().is_none()
            && v.unit_type == unit.key()
            && [
                v.per_rank,
                v.overdrive,
                v.cp_ratio,
                v.wp_ratio,
                v.alt_ratio,
                v.bonus_as_ratio,
                v.clamp,
            ]
            .iter()
            .all(|x| *x == 0.)
            && v.base.is_finite()
            && v.base > 0.)
            .then_some(v.base)
    }
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|existing| existing == value) {
        list.push(value.to_owned());
    }
}

fn passive_var(label: &str, value: f32) -> ItemPassiveVariable {
    ItemPassiveVariable {
        label: label.to_owned(),
        value,
        extra_floats: Vec::new(),
        off: 0,
        other: BTreeMap::new(),
    }
}

/// Ensures real catalog items omitted from 4.13 client default store tables
/// (`HalcyonPotion`, `IronguardContract`, `MinionCandy`, `NullwaveGauntlet`)
/// remain purchasable and configured across standard 5v5/3v3 item stores.
fn supplement_real_store_items(
    items: &mut BTreeMap<String, FullItem>,
    stores: &mut BTreeMap<String, Vec<String>>,
) {
    let std5 = ItemStore::Standard5v5.key();
    let std3 = ItemStore::Standard3v3.key();
    let blitz = ItemStore::Blitz3v3.key();

    items
        .entry("Item_HalcyonPotion".to_owned())
        .or_insert_with(|| FullItem {
            id: "Item_HalcyonPotion".to_owned(),
            name_en: "Halcyon Potion".to_owned(),
            name_zh: "海希安药水".to_owned(),
            name_key: "STORE_ITEM_HALCYON_POTION_NAME".to_owned(),
            desc_en: "Consume: Restores health and energy immediately and over 8 seconds."
                .to_owned(),
            desc_zh: "消耗：立即及在8秒内持续恢复生命值与法力值。".to_owned(),
            icon: "icon_item_halcyon_potion".to_owned(),
            short_desc_en: None,
            tier: 1,
            cost_a: Some(50),
            cost_b: Some(25),
            bonuses: Vec::new(),
            active_variables: vec![ItemActiveVariable {
                name: ItemActiveParameter::Cooldown.key().to_owned(),
                unit_type: ItemParameterUnit::Seconds.key().to_owned(),
                stat_label: None,
                base: 1.0,
                per_rank: 0.0,
                overdrive: 0.0,
                cp_ratio: 0.0,
                wp_ratio: 0.0,
                alt_ratio: 0.0,
                bonus_as_ratio: 0.0,
                clamp: 0.0,
                stat_label_id: 201,
                off: 0,
                meta_raw: [201, 4, 3, 0],
                other: BTreeMap::new(),
            }],
            passive_variables: vec![
                passive_var(ItemTuning::HealAmount.key(), 240.0),
                passive_var(ItemTuning::Duration.key(), 8.0),
                passive_var(ItemTuning::EnergyPercent.key(), 0.25),
            ],
            components: Vec::new(),
            buyable_in_stores: vec![
                std5.to_owned(),
                std3.to_owned(),
                blitz.to_owned(),
                ItemStore::Tutorial2.key().to_owned(),
                ItemStore::Tutorial3.key().to_owned(),
            ],
            other: BTreeMap::new(),
        });

    for id in [
        "Item_IronguardContract",
        "Item_MinionCandy",
        "Item_NullwaveGauntlet",
    ] {
        if let Some(entry) = items.get_mut(id) {
            push_unique(&mut entry.buyable_in_stores, std5);
            push_unique(&mut entry.buyable_in_stores, std3);
        }
        for store_key in [std5, std3] {
            if let Some(store) = stores.get_mut(store_key) {
                push_unique(store, id);
            }
        }
    }

    for store_key in [std5, std3, blitz] {
        if let Some(store) = stores.get_mut(store_key) {
            push_unique(store, "Item_HalcyonPotion");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supplemental_catalog_includes_halcyon_potion_and_restored_store_items() {
        let data = crate::GameData::builtin();
        let catalog = data.item_catalog().unwrap();
        let potion = catalog.item("Item_HalcyonPotion").unwrap();
        assert_eq!(
            (potion.tier, potion.cost_a, potion.cost_b),
            (1, Some(50), Some(25))
        );
        for id in [
            "Item_HalcyonPotion",
            "Item_IronguardContract",
            "Item_MinionCandy",
            "Item_NullwaveGauntlet",
        ] {
            assert!(
                catalog.standard_five().contains(id),
                "{id} missing from standard 5v5 store"
            );
            assert!(
                catalog
                    .store(ItemStore::Standard3v3)
                    .unwrap()
                    .iter()
                    .any(|s| s == id),
                "{id} missing from standard 3v3 store"
            );
        }
    }
}
