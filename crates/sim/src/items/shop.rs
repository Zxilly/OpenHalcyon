mod flask;

use crate::ItemEvent;
use crate::ecs::rules::Layout;
use crate::items::modifiers::EffectDelta;
pub use crate::items::modifiers::NativeItemStat;
use crate::{AralStarter, Kind, Room, TICK_HZ};
use halcyon_data::items::{ItemActiveParameter, ItemTuning};
use halcyon_data::{EntityTemplate, GameData};
use serde::{Deserialize, Serialize};
/// Base-shop purchases backed by named stats and observed component semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BasicItem {
    WeaponBlade,
    LightArmor,
    LightShield,
    Oakheart,
    EnergyBattery,
    HeavySteel,
    SixSins,
    CrystalBit,
    SwiftShooter,
    BlazingSalvo,
    Hourglass,
    Chronograph,
    SprintBoots,
    TravelBoots,
    AlternatingCurrent,
    StormguardBanner,
    EclipsePrism,
    Sorrowblade,
    Shatterglass,
    CoatOfPlates,
    MetalJacket,
    VoidBattery,
    Clockwork,
    SerpentMask,
    ReflexBlock,
    Frostburn,
    FountainOfRenewal,
    Crucible,
    JourneyBoots,
    HalcyonChargers,
    Aftershock,
    WarTreads,
    AtlasPauldron,
    BookOfEulogies,
    BarbedNeedle,
    KineticShield,
    Lifespring,
    BreakingPoint,
    EveOfHarvest,
    HeavyPrism,
    Contraption,
    Flaregun,
    Stormcrown,
    PoisonedShiv,
    Spellfire,
    DragonsEye,
    Spellsword,
    SlumberingHusk,
    Warmail,
    SeraphicShell,
    Dragonheart,
    PiercingSpear,
    PiercingShard,
    Bonesaw,
    BrokenMyth,
    Pulseweave,
    MinionsFoot,
    LuckyStrike,
    TyrantsMonocle,
    Aegis,
    CapacitorPlate,
    CrystalInfusion,
    DragonbloodContract,
    Flare,
    FlareLoader,
    ProtectorContract,
    RooksDecree,
    ScoutPak,
    ScoutTrap,
    ScoutTuff,
    Shiversteel,
    SuperScout2000,
    TeleportBoots,
    TensionBow,
    TornadoTrigger,
    WeaponInfusion,
    IronguardContract,
    MinionCandy,
    NullwaveGauntlet,
    HalcyonPotion,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldItem {
    pub kind: BasicItem,
    pub instance: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PurchaseDelivery {
    #[default]
    Equip,
    Stack,
    UseImmediately,
}

impl PurchaseDelivery {
    fn equipped(&self) -> bool {
        *self == Self::Equip
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purchase {
    pub actor: u32,
    pub paid: u32,
    pub granted: HeldItem,
    #[serde(default, skip_serializing_if = "PurchaseDelivery::equipped")]
    pub delivery: PurchaseDelivery,
    pub consumed: Vec<HeldItem>,
    /// Travel is removed with the component, before the replacement boots
    /// reapply it. Preserve the old count even if another tick has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_travel_stacks: Option<std::num::NonZeroU8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_vamp_capacity: Option<u16>,
    /// Equipment still held after taking components but before the grant.
    /// Later transactions in this tick may have changed the live inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained: Option<RemainingEquipment>,
}

/// State at removal time, independent of later same-tick transactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemainingEquipment {
    kinds: [Option<BasicItem>; crate::ARAL_ITEM_CAPACITY],
    pub removed_minions_foot: bool,
}

impl RemainingEquipment {
    fn after_removal(inventory: &[HeldItem], removed_minions_foot: bool) -> Option<Self> {
        (!inventory.is_empty() || removed_minions_foot).then(|| Self {
            kinds: std::array::from_fn(|i| inventory.get(i).map(|item| item.kind)),
            removed_minions_foot,
        })
    }

    pub fn kinds(&self) -> impl Iterator<Item = BasicItem> + '_ {
        self.kinds.iter().flatten().copied()
    }
}

use BasicItem::*;

pub(super) struct Definition {
    kind: BasicItem,
    template: u32,
    pub(super) name: &'static str,
    combine: u32,
    components: &'static [BasicItem],
    bonuses: &'static [(NativeItemStat, f32)],
}

const fn def(
    kind: BasicItem,
    template: u32,
    name: &'static str,
    combine: u32,
    components: &'static [BasicItem],
    bonuses: &'static [(NativeItemStat, f32)],
) -> Definition {
    Definition {
        kind,
        template,
        name,
        combine,
        components,
        bonuses,
    }
}

use NativeItemStat::*;
const OFFERS: [Definition; 80] = [
    def(
        WeaponBlade,
        458,
        "Item_WeaponBlade",
        300,
        &[],
        &[(WeaponPower, 10.)],
    ),
    def(
        LightArmor,
        469,
        "Item_LightArmor",
        300,
        &[],
        &[(Armor, 25.)],
    ),
    def(
        LightShield,
        501,
        "Item_LightShield",
        300,
        &[],
        &[(Shield, 25.)],
    ),
    def(Oakheart, 467, "Item_Oakheart", 300, &[], &[(Health, 150.)]),
    def(
        EnergyBattery,
        472,
        "Item_EnergyBattery",
        300,
        &[],
        &[(Energy, 100.), (EnergyRegen, 1.5)],
    ),
    def(
        HeavySteel,
        505,
        "Item_HeavySteel",
        850,
        &[WeaponBlade],
        &[(WeaponPower, 45.)],
    ),
    def(
        SixSins,
        461,
        "Item_SixSins",
        350,
        &[WeaponBlade],
        &[(WeaponPower, 25.)],
    ),
    def(
        CrystalBit,
        459,
        "Item_CrystalBit",
        300,
        &[],
        &[(CrystalPower, 15.)],
    ),
    def(
        SwiftShooter,
        460,
        "Item_SwiftShooter",
        300,
        &[],
        &[(AttackSpeed, 0.1)],
    ),
    def(
        BlazingSalvo,
        463,
        "Item_BlazingSalvo",
        400,
        &[SwiftShooter],
        &[(AttackSpeed, 0.2)],
    ),
    def(
        Hourglass,
        473,
        "Item_Hourglass",
        250,
        &[],
        &[(CooldownSpeed, 0.075), (EnergyRegen, 0.25)],
    ),
    def(
        Chronograph,
        475,
        "Item_Chronograph",
        550,
        &[Hourglass],
        &[(CooldownSpeed, 0.15), (EnergyRegen, 0.75)],
    ),
    def(SprintBoots, 477, "Item_SprintBoots", 300, &[], &[]),
    def(
        TravelBoots,
        478,
        "Item_TravelBoots",
        350,
        &[SprintBoots],
        &[(Health, 100.)],
    ),
    def(
        AlternatingCurrent,
        509,
        "Item_AlternatingCurrent",
        1050,
        &[BlazingSalvo, HeavyPrism],
        &[(CrystalPower, 45.), (AttackSpeed, 0.4)],
    ),
    def(
        StormguardBanner,
        513,
        "Item_StormguardBanner",
        300,
        &[Oakheart],
        &[(Health, 150.)],
    ),
    def(
        EclipsePrism,
        462,
        "Item_EclipsePrism",
        350,
        &[CrystalBit],
        &[(CrystalPower, 30.0)],
    ),
    def(
        Sorrowblade,
        464,
        "Item_Sorrowblade",
        1300,
        &[SixSins, HeavySteel],
        &[(WeaponPower, 120.0)],
    ),
    def(
        Shatterglass,
        465,
        "Item_Shatterglass",
        1300,
        &[EclipsePrism, HeavyPrism],
        &[(CrystalPower, 130.0)],
    ),
    def(
        CoatOfPlates,
        470,
        "Item_CoatOfPlates",
        450,
        &[LightArmor],
        &[(Armor, 55.0)],
    ),
    def(
        MetalJacket,
        471,
        "Item_MetalJacket",
        1150,
        &[CoatOfPlates],
        &[(Armor, 95.0)],
    ),
    def(
        VoidBattery,
        474,
        "Item_VoidBattery",
        400,
        &[EnergyBattery],
        &[(Energy, 250.0), (EnergyRegen, 3.0)],
    ),
    def(
        Clockwork,
        476,
        "Item_Clockwork",
        900,
        &[Chronograph, VoidBattery],
        &[
            (CrystalPower, 30.0),
            (Energy, 400.0),
            (EnergyRegen, 5.0),
            (CooldownSpeed, 0.2),
        ],
    ),
    def(
        SerpentMask,
        479,
        "Item_SerpentMask",
        850,
        &[HeavySteel, BarbedNeedle],
        &[(WeaponPower, 70.0)],
    ),
    def(
        ReflexBlock,
        485,
        "Item_ReflexBlock",
        400,
        &[Oakheart],
        &[(Health, 150.0)],
    ),
    def(
        Frostburn,
        486,
        "Item_Frostburn",
        1000,
        &[HeavyPrism, EclipsePrism],
        &[(CrystalPower, 90.0)],
    ),
    def(
        FountainOfRenewal,
        487,
        "Item_FountainOfRenewal",
        500,
        &[Warmail, Lifespring],
        &[(Health, 400.0), (Armor, 40.0), (Shield, 40.0)],
    ),
    def(
        Crucible,
        488,
        "Item_Crucible",
        650,
        &[ReflexBlock, Dragonheart],
        &[(Health, 550.0)],
    ),
    def(
        JourneyBoots,
        489,
        "Item_JourneyBoots",
        750,
        &[TravelBoots],
        &[(Health, 150.0)],
    ),
    def(
        HalcyonChargers,
        490,
        "Item_HalcyonChargers",
        50,
        &[TravelBoots, VoidBattery],
        &[
            (Health, 150.0),
            (CooldownSpeed, 0.1),
            (Energy, 250.0),
            (EnergyRegen, 3.5),
        ],
    ),
    def(
        Aftershock,
        492,
        "Item_Aftershock",
        1150,
        &[Chronograph, EclipsePrism],
        &[
            (CrystalPower, 30.0),
            (EnergyRegen, 1.0),
            (CooldownSpeed, 0.15),
        ],
    ),
    def(
        WarTreads,
        497,
        "Item_WarTreads",
        300,
        &[Dragonheart, TravelBoots],
        &[(Health, 400.0)],
    ),
    def(
        AtlasPauldron,
        498,
        "Item_AtlasPauldron",
        950,
        &[CoatOfPlates],
        &[(Armor, 65.0)],
    ),
    def(
        BookOfEulogies,
        499,
        "Item_BookOfEulogies",
        300,
        &[],
        &[(WeaponPower, 5.0)],
    ),
    def(
        BarbedNeedle,
        500,
        "Item_BarbedNeedle",
        500,
        &[BookOfEulogies],
        &[(WeaponPower, 10.0)],
    ),
    def(
        KineticShield,
        502,
        "Item_KineticShield",
        450,
        &[LightShield],
        &[(Shield, 55.0)],
    ),
    def(
        Lifespring,
        504,
        "Item_Lifespring",
        500,
        &[Oakheart],
        &[(Health, 200.0)],
    ),
    def(
        BreakingPoint,
        507,
        "Item_BreakingPoint",
        850,
        &[HeavySteel, BlazingSalvo],
        &[(WeaponPower, 50.0), (AttackSpeed, 0.2)],
    ),
    def(
        EveOfHarvest,
        511,
        "Item_EveOfHarvest",
        850,
        &[VoidBattery, HeavyPrism],
        &[(CrystalPower, 60.0), (Energy, 300.0), (EnergyRegen, 4.0)],
    ),
    def(
        HeavyPrism,
        512,
        "Item_HeavyPrism",
        750,
        &[CrystalBit],
        &[(CrystalPower, 45.0)],
    ),
    def(
        Contraption,
        516,
        "Item_Contraption",
        700,
        &[Chronograph, Flaregun],
        &[(Health, 450.0), (EnergyRegen, 2.0), (CooldownSpeed, 0.2)],
    ),
    def(
        Flaregun,
        518,
        "Item_Flaregun",
        300,
        &[Oakheart],
        &[(Health, 300.0)],
    ),
    def(
        Stormcrown,
        519,
        "Item_Stormcrown",
        1000,
        &[StormguardBanner, Chronograph],
        &[(Health, 300.0), (EnergyRegen, 2.0), (CooldownSpeed, 0.2)],
    ),
    def(
        PoisonedShiv,
        520,
        "Item_PoisonedShiv",
        1250,
        &[BlazingSalvo, BarbedNeedle],
        &[(WeaponPower, 35.0), (AttackSpeed, 0.35)],
    ),
    def(
        Spellfire,
        522,
        "Item_Spellfire",
        1000,
        &[HeavyPrism, EclipsePrism],
        &[(CrystalPower, 80.0)],
    ),
    def(
        DragonsEye,
        523,
        "Item_DragonsEye",
        1300,
        &[EclipsePrism, HeavyPrism],
        &[(CrystalPower, 75.0)],
    ),
    def(
        Spellsword,
        524,
        "Item_Spellsword",
        200,
        &[HeavySteel, SixSins, Chronograph],
        &[
            (WeaponPower, 85.0),
            (CooldownSpeed, 0.2),
            (EnergyRegen, 2.0),
        ],
    ),
    def(
        SlumberingHusk,
        525,
        "Item_SlumberingHusk",
        600,
        &[KineticShield, CoatOfPlates],
        &[(Armor, 55.0), (Shield, 55.0)],
    ),
    def(
        Warmail,
        538,
        "Item_Warmail",
        200,
        &[LightArmor, LightShield],
        &[(Armor, 30.0), (Shield, 30.0)],
    ),
    def(
        SeraphicShell,
        539,
        "Item_SeraphicShell",
        450,
        &[KineticShield, ReflexBlock],
        &[(Shield, 95.0), (Health, 300.0)],
    ),
    def(
        Dragonheart,
        468,
        "Item_Dragonheart",
        350,
        &[Oakheart],
        &[(Health, 350.0)],
    ),
    def(
        PiercingSpear,
        506,
        "Item_PiercingSpear",
        600,
        &[WeaponBlade],
        &[(WeaponPower, 15.), (ArmorPierce, 0.1)],
    ),
    def(
        PiercingShard,
        510,
        "Item_PiercingShard",
        600,
        &[CrystalBit],
        &[(CrystalPower, 20.), (ShieldPierce, 0.1)],
    ),
    def(
        Bonesaw,
        482,
        "Item_Bonesaw",
        1300,
        &[BlazingSalvo, PiercingSpear],
        &[
            (WeaponPower, 30.),
            (AttackSpeed, 0.3),
            (ArmorPierce, 0.1),
            (ArmorPierce, 0.1),
        ],
    ),
    def(
        BrokenMyth,
        496,
        "Item_BrokenMyth",
        1350,
        &[PiercingShard, EclipsePrism],
        &[
            (CrystalPower, 50.),
            (ShieldPierce, 0.1),
            (ShieldPierce, 0.35),
        ],
    ),
    def(
        Pulseweave,
        533,
        "Item_Pulseweave",
        550,
        &[Dragonheart, Lifespring],
        &[(Health, 600.), (MoveSpeedAmplifier, 0.08)],
    ),
    def(
        MinionsFoot,
        517,
        "Item_MinionsFoot",
        300,
        &[],
        &[(CritChance, 0.10), (CritDamage, 0.05)],
    ),
    def(
        LuckyStrike,
        508,
        "Item_LuckyStrike",
        600,
        &[MinionsFoot],
        &[(CritChance, 0.20), (CritDamage, 0.05)],
    ),
    def(
        TyrantsMonocle,
        491,
        "Item_TyrantsMonocle",
        1350,
        &[SixSins, LuckyStrike],
        &[(WeaponPower, 60.), (CritChance, 0.35), (CritDamage, 0.15)],
    ),
    def(
        Aegis,
        503,
        "Item_Aegis",
        900,
        &[Warmail, ReflexBlock],
        &[(Health, 200.0), (Armor, 45.0), (Shield, 45.0)],
    ),
    def(
        CapacitorPlate,
        534,
        "Item_CapacitorPlate",
        550,
        &[Dragonheart, Warmail],
        &[
            (Health, 450.0),
            (Armor, 30.0),
            (Shield, 30.0),
            (CooldownSpeed, 0.15),
        ],
    ),
    def(CrystalInfusion, 494, "Item_CrystalInfusion", 500, &[], &[]),
    def(
        DragonbloodContract,
        536,
        "Item_DragonbloodContract",
        300,
        &[Oakheart],
        &[(Health, 250.0)],
    ),
    def(Flare, 481, "Item_Flare", 25, &[], &[]),
    def(
        FlareLoader,
        532,
        "Item_FlareLoader",
        300,
        &[],
        &[(Health, 150.0)],
    ),
    def(
        ProtectorContract,
        535,
        "Item_ProtectorContract",
        300,
        &[Oakheart],
        &[(Health, 300.0)],
    ),
    def(
        RooksDecree,
        531,
        "Item_RooksDecree",
        600,
        &[ProtectorContract, Warmail],
        &[
            (Health, 550.0),
            (Armor, 30.0),
            (Shield, 30.0),
            (CooldownSpeed, 0.05),
        ],
    ),
    def(
        ScoutPak,
        529,
        "Item_ScoutPak",
        250,
        &[Hourglass],
        &[(CooldownSpeed, 0.1), (EnergyRegen, 2.0)],
    ),
    def(ScoutTrap, 495, "Item_ScoutTrap", 50, &[], &[]),
    def(
        ScoutTuff,
        528,
        "Item_ScoutTuff",
        200,
        &[FlareLoader],
        &[(Health, 250.0)],
    ),
    def(
        Shiversteel,
        484,
        "Item_Shiversteel",
        1100,
        &[DragonbloodContract, BlazingSalvo],
        &[(Health, 600.0), (AttackSpeed, 0.2)],
    ),
    def(
        SuperScout2000,
        527,
        "Item_SuperScout2000",
        1000,
        &[ScoutTuff, ScoutPak],
        &[(Health, 450.0), (EnergyRegen, 4.5), (CooldownSpeed, 0.2)],
    ),
    def(
        TeleportBoots,
        530,
        "Item_TeleportBoots",
        750,
        &[TravelBoots],
        &[(Health, 150.0), (Shield, 15.0), (Armor, 15.0)],
    ),
    def(
        TensionBow,
        480,
        "Item_TensionBow",
        1350,
        &[SixSins, PiercingSpear],
        &[(WeaponPower, 40.0)],
    ),
    def(
        TornadoTrigger,
        466,
        "Item_TornadoTrigger",
        1200,
        &[BlazingSalvo, LuckyStrike],
        &[(AttackSpeed, 0.4), (CritChance, 0.35), (CritDamage, 0.05)],
    ),
    def(WeaponInfusion, 493, "Item_WeaponInfusion", 500, &[], &[]),
    def(
        IronguardContract,
        537,
        "Item_IronguardContract",
        250,
        &[],
        &[],
    ),
    def(MinionCandy, 483, "Item_MinionCandy", 75, &[], &[]),
    def(
        NullwaveGauntlet,
        521,
        "Item_NullwaveGauntlet",
        750,
        &[Dragonheart, Chronograph],
        &[(Health, 400.0), (EnergyRegen, 1.0), (CooldownSpeed, 0.15)],
    ),
    def(HalcyonPotion, 950, "Item_HalcyonPotion", 50, &[], &[]),
];

impl BasicItem {
    // The legacy/custom store has positive ARAL transaction evidence for these additions.
    fn catalog_store_allows(
        self,
        settings: Option<halcyon_data::items::StoreSettings>,
    ) -> Option<bool> {
        use halcyon_data::items::StoreSettings::*;
        let allow = match self {
            Flare | ScoutTrap | Flaregun | Contraption => {
                matches!(settings, None | Some(HalcyonFold | BlitzStandard))
            }
            StormguardBanner | Stormcrown => !matches!(settings, Some(BlitzRevamp)),
            IronguardContract | MinionCandy | NullwaveGauntlet => {
                !matches!(settings, Some(BlitzRevamp))
            }
            HalcyonPotion => true,
            CrystalInfusion | WeaponInfusion => !matches!(settings, Some(BlitzRevamp)),
            FlareLoader | ScoutPak | ScoutTuff | SuperScout2000 | TeleportBoots => {
                matches!(settings, Some(Five | Practice))
            }
            CapacitorPlate => true,
            Aegis | DragonbloodContract | ProtectorContract | RooksDecree | Shiversteel
            | TensionBow | TornadoTrigger => settings.is_some(),
            _ if settings.is_some() => true,
            _ => return None,
        };
        Some(allow)
    }
    const fn default_refund(self) -> u32 {
        match self {
            WeaponBlade => 150,
            LightArmor => 150,
            LightShield => 150,
            Oakheart => 150,
            EnergyBattery => 150,
            HeavySteel => 575,
            SixSins => 325,
            CrystalBit => 150,
            SwiftShooter => 150,
            BlazingSalvo => 350,
            Hourglass => 125,
            Chronograph => 400,
            SprintBoots => 150,
            TravelBoots => 325,
            AlternatingCurrent => 1400,
            StormguardBanner => 300,
            EclipsePrism => 325,
            Sorrowblade => 1550,
            Shatterglass => 1500,
            CoatOfPlates => 375,
            MetalJacket => 950,
            VoidBattery => 350,
            Clockwork => 1200,
            SerpentMask => 1400,
            ReflexBlock => 350,
            Frostburn => 1350,
            FountainOfRenewal => 1050,
            Crucible => 1000,
            JourneyBoots => 700,
            HalcyonChargers => 700,
            Aftershock => 1300,
            WarTreads => 800,
            AtlasPauldron => 850,
            BookOfEulogies => 150,
            BarbedNeedle => 400,
            KineticShield => 375,
            Lifespring => 400,
            BreakingPoint => 1350,
            EveOfHarvest => 1300,
            HeavyPrism => 525,
            Contraption => 1050,
            Flaregun => 300,
            Stormcrown => 1200,
            PoisonedShiv => 1375,
            Spellfire => 1500,
            DragonsEye => 1500,
            Spellsword => 1400,
            SlumberingHusk => 1050,
            Warmail => 400,
            SeraphicShell => 950,
            Dragonheart => 325,
            PiercingSpear => 450,
            PiercingShard => 450,
            Bonesaw => 1450,
            BrokenMyth => 1450,
            Pulseweave => 1000,
            MinionsFoot => 150,
            LuckyStrike => 450,
            TyrantsMonocle => 1450,
            Aegis => 1200,
            CapacitorPlate => 1000,
            CrystalInfusion => 250,
            DragonbloodContract => 300,
            Flare => 15,
            FlareLoader => 150,
            ProtectorContract => 300,
            RooksDecree => 1000,
            ScoutPak => 250,
            ScoutTrap => 25,
            ScoutTuff => 250,
            Shiversteel => 1200,
            SuperScout2000 => 1000,
            TeleportBoots => 700,
            TensionBow => 1450,
            TornadoTrigger => 1400,
            WeaponInfusion => 250,
            IronguardContract => 125,
            MinionCandy => 37,
            NullwaveGauntlet => 1100,
            HalcyonPotion => 25,
        }
    }
    pub(super) fn definition(self) -> &'static Definition {
        &OFFERS[self as usize]
    }
    pub fn template(self) -> u32 {
        self.definition().template
    }
    /// Android and Windows Item_*.def +0x38. 90 of 93 definitions hold one.
    pub const fn stack_capacity(self) -> u8 {
        match self {
            Self::Flare | Self::ScoutTrap | Self::MinionCandy => 5,
            _ => 1,
        }
    }
    pub fn from_template(id: u32) -> Option<Self> {
        OFFERS.iter().find(|d| d.template == id).map(|d| d.kind)
    }
}

#[derive(Clone, Serialize)]
pub(super) struct Offer {
    boot_move: f32,
    components: Vec<BasicItem>,
    refund: Option<u32>,
    standard_5v5: bool,
    combine: u32,
    pub(super) bonuses: Vec<(NativeItemStat, f32)>,
}
#[derive(Clone)]
pub(crate) struct Shop {
    pub(crate) vision: crate::items::vision_devices::Rules,
    pub(super) attacks: crate::items::attack_items::Rules,
    pub(super) infusions: [Option<crate::items::infusions::Rule>; 2],
    pub(crate) flask: Option<FlaskRule>,
    pub(crate) sprint: Option<SprintRule>,
    pub(crate) reflex: Option<crate::heroes::native::reflex::Rule>,
    pub(crate) effect_rules: std::sync::Arc<crate::items::actives::ItemEffectRules>,
    catalog_loaded: bool,
    extended_digest_active: bool,
    pub(super) offers: std::sync::Arc<[Offer]>,
    pub(crate) permitted: Vec<bool>,
}
impl serde::Serialize for Shop {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;
        let skip_reflex = crate::heroes::native::reflex::Rule::is_native(&self.reflex);
        let len = if skip_reflex { 7 } else { 8 };
        let mut s = serializer.serialize_struct("Shop", len)?;
        s.serialize_field("vision", &self.vision)?;
        s.serialize_field("attacks", &self.attacks)?;
        s.serialize_field("infusions", &self.infusions)?;
        s.serialize_field("flask", &self.flask)?;
        s.serialize_field("sprint", &self.sprint)?;
        if !skip_reflex {
            s.serialize_field("reflex", &self.reflex)?;
        }
        let prefix = 76;
        if self.extended_digest_active {
            s.serialize_field("offers", &*self.offers)?;
            s.serialize_field("permitted", &self.permitted)?;
        } else {
            s.serialize_field("offers", &&self.offers[..prefix])?;
            s.serialize_field("permitted", &&self.permitted[..prefix])?;
        }
        s.end()
    }
}
impl Default for Shop {
    fn default() -> Self {
        Self {
            vision: Default::default(),
            attacks: crate::items::attack_items::Rules::default(),
            infusions: crate::items::infusions::Rule::DEFAULTS,
            flask: Some(FlaskRule::ARAL_STARTER),
            sprint: None,
            reflex: Some(crate::heroes::native::reflex::Rule::NATIVE),
            effect_rules: std::sync::Arc::new(crate::items::actives::ItemEffectRules::default()),
            catalog_loaded: false,
            extended_digest_active: false,
            permitted: OFFERS
                .iter()
                .map(|d| d.kind.catalog_store_allows(None).unwrap_or(true))
                .collect(),
            offers: OFFERS
                .iter()
                .map(|d| Offer {
                    boot_move: 0.,
                    components: d.components.to_vec(),
                    refund: match d.kind {
                        Hourglass => Some(125),
                        BlazingSalvo => Some(350),
                        Stormcrown => Some(1200),
                        Aegis => Some(1200),
                        CapacitorPlate => Some(1000),
                        CrystalInfusion => Some(250),
                        DragonbloodContract => Some(300),
                        Flare => Some(15),
                        FlareLoader => Some(150),
                        ProtectorContract => Some(300),
                        RooksDecree => Some(1000),
                        ScoutPak => Some(250),
                        ScoutTrap => Some(25),
                        ScoutTuff => Some(250),
                        Shiversteel => Some(1200),
                        SuperScout2000 => Some(1000),
                        TeleportBoots => Some(700),
                        TensionBow => Some(1450),
                        TornadoTrigger => Some(1400),
                        WeaponInfusion => Some(250),
                        IronguardContract => Some(125),
                        MinionCandy => Some(37),
                        NullwaveGauntlet => Some(1100),
                        HalcyonPotion => Some(25),
                        _ => None,
                    },
                    standard_5v5: !matches!(d.kind, Flare | ScoutTrap),
                    combine: d.combine,
                    bonuses: d.bonuses.to_vec(),
                })
                .collect(),
        }
    }
}
#[derive(Clone, Copy, Serialize)]
pub(crate) struct FlaskRule {
    duration: u64,
    cooldown: u64,
    barrier: f32,
    heal: f32,
    energy_fraction: f32,
    #[serde(skip)]
    barrier_per_level: f32,
    #[serde(skip)]
    heal_per_level: f32,
}
impl FlaskRule {
    const ARAL_STARTER: Self = Self {
        duration: 5 * TICK_HZ,
        cooldown: 120 * TICK_HZ,
        barrier: 115.,
        heal: 200.,
        energy_fraction: 0.3,
        barrier_per_level: 35.,
        heal_per_level: 25.,
    };
    fn load(item: &halcyon_data::items::FullItem) -> Option<Self> {
        let positive = |key| item.passive_value(key).filter(|&v| v > 0.);
        let extra = |key| {
            item.passive_variables
                .iter()
                .find(|v| v.label == key)
                .and_then(|v| v.extra_floats.first().copied())
                .filter(|v| v.is_finite() && *v >= 0.)
        };
        let energy_fraction = positive(ItemTuning::EnergyPercent.key()).filter(|&v| v <= 1.)?;
        Some(Self {
            duration: seconds_to_ticks(positive(ItemTuning::Duration.key())?)?,
            cooldown: seconds_to_ticks(
                item.fixed_active_seconds(ItemActiveParameter::Cooldown.key())?,
            )?,
            barrier: positive(ItemTuning::Barrier.key())?,
            heal: positive(ItemTuning::HealAmount.key())?,
            energy_fraction,
            barrier_per_level: extra(ItemTuning::Barrier.key()).unwrap_or(35.),
            heal_per_level: extra(ItemTuning::HealAmount.key()).unwrap_or(25.),
        })
    }
}
pub(super) fn seconds_to_ticks(seconds: f32) -> Option<u64> {
    (seconds > 0. && seconds <= 86400.).then(|| (seconds * TICK_HZ as f32).ceil() as u64)
}
#[derive(Serialize, Clone, Copy)]
pub(crate) struct SprintRule {
    pub(crate) speed: f32,
    pub(crate) duration: u64,
    pub(crate) cooldown: u64,
}
impl SprintRule {
    fn load(item: &halcyon_data::items::FullItem) -> Option<Self> {
        Some(Self {
            speed: item
                .passive_value(ItemTuning::Sprint.key())
                .filter(|&v| v > 0.)?,
            duration: seconds_to_ticks(item.passive_value(ItemTuning::SprintDuration.key())?)?,
            cooldown: seconds_to_ticks(
                item.fixed_active_seconds(ItemActiveParameter::Cooldown.key())?,
            )?,
        })
    }
}
impl Shop {
    #[cfg(test)]
    pub(crate) fn shares_offers_with(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.offers, &other.offers)
    }
    #[cfg(test)]
    pub(crate) fn all_kinds() -> impl Iterator<Item = BasicItem> {
        OFFERS.iter().map(|d| d.kind)
    }
    #[cfg(test)]
    pub(crate) fn enable_all_store_for_test(&mut self) {
        self.extended_digest_active = true;
        self.permitted.fill(true);
        for offer in std::sync::Arc::make_mut(&mut self.offers).iter_mut() {
            if offer.refund.is_none() {
                offer.refund = Some(offer.combine / 2 + 100);
            }
        }
    }

    pub(crate) fn bot_item(
        &self,
        inventory_size: usize,
        gold: u32,
        solo: bool,
    ) -> Option<BasicItem> {
        let preferred = match inventory_size {
            1 if self.sprint.is_some() => SprintBoots,
            2 => LightArmor,
            _ => WeaponBlade,
        };
        [preferred, WeaponBlade, LightArmor, LightShield, Oakheart]
            .into_iter()
            .find(|&item| {
                let offer = &self.offers[item as usize];
                self.permitted[item as usize]
                    && (!solo || offer.standard_5v5)
                    && offer.combine > 0
                    && offer.combine <= gold
            })
    }

    fn offers_item(&self, item: BasicItem, solo: bool) -> bool {
        let offer = &self.offers[item as usize];
        self.permitted[item as usize]
            && offer.combine > 0
            && (!solo
                || (offer.standard_5v5
                    && (self.catalog_loaded
                        || !matches!(item, Flare | ScoutTrap | Flaregun | Contraption))))
    }

    fn purchase_quote(&self, item: BasicItem, held: &[HeldItem]) -> (u64, Vec<HeldItem>) {
        let mut consumed = Vec::new();
        for &part in &self.offers[item as usize].components {
            self.consume_branch(part, held, &mut consumed);
        }
        let price = self.cost(item) - consumed.iter().map(|h| self.cost(h.kind)).sum::<u64>();
        (price, consumed)
    }

    fn affordable_build_part(
        &self,
        item: BasicItem,
        held: &[HeldItem],
        covered: &mut Vec<HeldItem>,
        gold: u32,
        solo: bool,
    ) -> Option<BasicItem> {
        if let Some(&owned) = held.iter().find(|h| h.kind == item && !covered.contains(h)) {
            covered.push(owned);
            return None;
        }
        if self.offers_item(item, solo) {
            let (price, consumed) = self.purchase_quote(item, held);
            if price <= u64::from(gold)
                && held.len() - consumed.len() < 6
                && consumed.iter().all(|h| !covered.contains(h))
            {
                return Some(item);
            }
        }
        self.offers[item as usize]
            .components
            .iter()
            .find_map(|&part| self.affordable_build_part(part, held, covered, gold, solo))
    }

    pub(crate) fn item_boot_move(&self, item: BasicItem) -> f32 {
        let loaded = self.offers[item as usize].boot_move;
        if loaded > 0. {
            loaded
        } else {
            match item {
                TravelBoots => 0.3,
                JourneyBoots | HalcyonChargers | WarTreads | TeleportBoots => 0.5,
                _ => 0.,
            }
        }
    }

    fn boot_speed(&self, inventory: &[HeldItem]) -> f32 {
        inventory
            .iter()
            .map(|i| self.item_boot_move(i.kind))
            .fold(0., f32::max)
    }
    pub fn load(data: &GameData) -> Result<Self, String> {
        let effect_rules = std::sync::Arc::new(crate::items::actives::ItemEffectRules::load(
            data.item_catalog(),
        )?);
        let mut shop = Self {
            vision: crate::items::vision_devices::Rules::load(data.item_catalog())?,
            attacks: crate::items::attack_items::Rules::load(data.item_catalog()),
            infusions: data.item_catalog().map_or(
                crate::items::infusions::Rule::DEFAULTS,
                |catalog| {
                    [WeaponInfusion, CrystalInfusion].map(|kind| {
                        crate::items::infusions::Rule::load(
                            catalog.item(kind.definition().name)?,
                            kind,
                        )
                    })
                },
            ),
            flask: data
                .item_catalog()
                .and_then(|c| c.item("Item_HealingFlask"))
                .and_then(FlaskRule::load)
                .or_else(|| {
                    if data.item_catalog().is_none() {
                        Some(FlaskRule::ARAL_STARTER)
                    } else {
                        None
                    }
                }),
            effect_rules,
            catalog_loaded: data.item_catalog().is_some(),
            ..Self::default()
        };
        if let Some(names) = data.standard_5v5_items() {
            shop.set_standard_5v5(names);
        }
        for d in &OFFERS {
            let offer = &mut std::sync::Arc::make_mut(&mut shop.offers)[d.kind as usize];
            let Some(row) = data.items.iter().find(|row| row.id == d.name) else {
                if (d.kind as usize) < 5 {
                    return Err(format!("missing item {}", d.name));
                }
                if let Some(full) = data.item_catalog().and_then(|c| c.item(d.name)) {
                    offer.combine = full.cost_a.unwrap_or(d.combine);
                    offer.refund = full.cost_b.or_else(|| Some(d.kind.default_refund()));
                } else if d.kind == HalcyonPotion {
                    offer.combine = d.combine;
                    offer.refund = Some(d.kind.default_refund());
                } else {
                    offer.combine = 0;
                }
                continue;
            };
            offer.combine = row
                .cost_a
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("invalid cost {}", d.name))?;
            if let Some(catalog) = data.item_catalog() {
                let Some(full) = catalog.item(d.name) else {
                    offer.combine = 0;
                    continue;
                };
                if matches!(
                    d.kind,
                    SprintBoots
                        | TravelBoots
                        | JourneyBoots
                        | HalcyonChargers
                        | WarTreads
                        | TeleportBoots
                ) {
                    offer.boot_move = full
                        .passive_value(ItemTuning::Move.key())
                        .filter(|&v| v > 0.)
                        .unwrap_or_default();
                }
                if d.kind == ReflexBlock {
                    shop.reflex = crate::heroes::native::reflex::Rule::load(full);
                }
                if d.kind == SprintBoots {
                    shop.sprint = SprintRule::load(full);
                }
                offer.combine = full.cost_a.unwrap_or_default();
                offer.refund = full.cost_b;
                let mut recipe = Vec::with_capacity(full.components.len());
                if full.components.len() > 8 || !(1..=3).contains(&full.tier) {
                    return Err(format!("invalid recipe shape for {}", d.name));
                }
                for name in &full.components {
                    let Some(component) = OFFERS.iter().find(|c| c.name == name) else {
                        offer.combine = 0;
                        break;
                    };
                    if catalog
                        .item(name)
                        .is_none_or(|row| row.tier >= full.tier || row.tier == 0)
                    {
                        return Err(format!("invalid recipe tier for {}", d.name));
                    }
                    recipe.push(component.kind);
                }
                if offer.combine != 0 {
                    offer.components = recipe;
                }
            }
            let mut split_component = false;
            for (stat, value) in &mut offer.bonuses {
                let Some(column) = stat.catalog_column() else {
                    if let Some(catalog) = data.item_catalog()
                        && let Some(v) = crate::items::modifiers::passive_operand(
                            catalog,
                            d.kind,
                            *stat,
                            split_component,
                        )?
                    {
                        *value = v;
                    }
                    split_component = true;
                    continue;
                };
                if let Some(full) =
                    data.supplemental_item_bonus(d.name, column as u8)
                        .or_else(|| {
                            data.item_catalog()?
                                .item(d.name)?
                                .flat_equipment_stat(column)
                        })
                {
                    *value = full;
                    continue;
                }
                if let Some(b) = row
                    .other
                    .get("bonuses")
                    .and_then(|v| v.as_array())
                    .and_then(|rows| {
                        rows.iter()
                            .find(|b| b["stat_id"].as_u64() == Some(u64::from(column as u8)))
                    })
                {
                    *value = b["value"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v > 0.)
                        .ok_or_else(|| format!("invalid bonus {}", d.name))?
                        as f32;
                } else if (d.kind as usize) < 7 && d.bonuses[0].0 == *stat {
                    return Err(format!("missing bonus {}", d.name));
                }
            }
        }
        // Validate the merged operator and fallback graph before recursive pricing.
        fn valid_recipe(shop: &Shop, item: BasicItem, remaining: u8) -> bool {
            let parts = &shop.offers[item as usize].components;
            parts.is_empty()
                || (remaining > 0
                    && parts
                        .iter()
                        .all(|&part| valid_recipe(shop, part, remaining - 1)))
        }
        if OFFERS.iter().any(|d| !valid_recipe(&shop, d.kind, 2)) {
            return Err("item recipes exceed three tiers".into());
        }
        Ok(shop)
    }

    fn set_standard_5v5(&mut self, names: &std::collections::BTreeSet<String>) {
        for (offer, definition) in std::sync::Arc::make_mut(&mut self.offers)
            .iter_mut()
            .zip(&OFFERS)
        {
            offer.standard_5v5 = names.contains(definition.name);
        }
    }

    fn cost(&self, item: BasicItem) -> u64 {
        let loaded = self.offers[item as usize].combine;
        // A partial operator catalog may omit an intermediate. Its verified
        // default recipe value still contributes when the final item is sold.
        let combine = if loaded == 0 {
            item.definition().combine
        } else {
            loaded
        };
        u64::from(combine)
            + self.offers[item as usize]
                .components
                .iter()
                .map(|&part| self.cost(part))
                .sum::<u64>()
    }

    fn consume_branch(&self, kind: BasicItem, held: &[HeldItem], consumed: &mut Vec<HeldItem>) {
        if let Some(&owned) = held
            .iter()
            .find(|h| h.kind == kind && !consumed.contains(h))
        {
            consumed.push(owned);
        } else {
            for &part in &self.offers[kind as usize].components {
                self.consume_branch(part, held, consumed);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BotBuild {
    Weapon,
    Crystal,
    Captain,
}

impl BotBuild {
    fn for_template(template: u16) -> Self {
        use EntityTemplate as Hero;
        match EntityTemplate::from_raw(template) {
            Some(
                Hero::Catherine
                | Hero::Phinn
                | Hero::Ardan
                | Hero::Fortress
                | Hero::Lance
                | Hero::Grace
                | Hero::Lorelai
                | Hero::Lyra
                | Hero::Yates
                | Hero::Churnwalker
                | Hero::Adagio
                | Hero::Sanfeng
                | Hero::Viola,
            ) => Self::Captain,
            Some(
                Hero::Celeste
                | Hero::Ishtar
                | Hero::Varya
                | Hero::Karas
                | Hero::Malene
                | Hero::Skaarf
                | Hero::Petal
                | Hero::Magnus
                | Hero::Reim
                | Hero::Skye,
            ) => Self::Crystal,
            _ => Self::Weapon,
        }
    }
}

impl Room<'_> {
    fn bot_build_goals(&self, i: usize) -> [BasicItem; 6] {
        let actor = &self.entities[i];
        let mut draft = [0; 3];
        let mut visible = [0; 3];
        for (index, enemy) in self.entities.iter().enumerate() {
            if enemy.kind == Kind::Hero && enemy.team != actor.team {
                let role = BotBuild::for_template(enemy.type_id) as usize;
                draft[role] += 1;
                if self.visible_index(actor.team, index) {
                    visible[role] += 1;
                }
            }
        }
        let (weapon, crystal) = (BotBuild::Weapon as usize, BotBuild::Crystal as usize);
        let observed = if visible[weapon] + visible[crystal] > 0 {
            visible
        } else {
            draft
        };
        let [defense, other_defense] = if observed[crystal] > observed[weapon] {
            [Aegis, MetalJacket]
        } else {
            [MetalJacket, Aegis]
        };
        let frontline = draft[BotBuild::Captain as usize] >= 2;
        let mut goals = match BotBuild::for_template(actor.type_id) {
            BotBuild::Captain => [
                FountainOfRenewal,
                WarTreads,
                Crucible,
                CapacitorPlate,
                defense,
                other_defense,
            ],
            BotBuild::Crystal => [
                Shatterglass,
                HalcyonChargers,
                BrokenMyth,
                if frontline { Spellfire } else { EveOfHarvest },
                defense,
                other_defense,
            ],
            BotBuild::Weapon => [
                Sorrowblade,
                JourneyBoots,
                BreakingPoint,
                if frontline { Bonesaw } else { SerpentMask },
                defense,
                other_defense,
            ],
        };
        // Keep both boots and a damage item. Stormcrown's first component
        // is the 600-gold Banner seen on both allied junglers in c65272bb.
        if self.is_5v5_jungler(i)
            && self.shop.offers_item(Stormcrown, true)
            && self.shop.offers_item(StormguardBanner, true)
        {
            goals.copy_within(0..3, 1);
            goals[0] = Stormcrown;
        } else if actor.type_id == EntityTemplate::Varya.as_raw()
            && self.is_5v5_enabled()
            && !self.is_5v5_jungler(i)
            && self.has_rise_side_lanes()
            && [
                SprintBoots,
                HalcyonChargers,
                SwiftShooter,
                BlazingSalvo,
                AlternatingCurrent,
            ]
            .iter()
            .all(|&item| self.shop.offers_item(item, true))
            && (actor
                .inventory
                .iter()
                .filter(|item| item.kind == CrystalBit)
                .count()
                == 2
                || actor.inventory.iter().any(|item| {
                    matches!(item.kind, SwiftShooter | BlazingSalvo | AlternatingCurrent)
                }))
        {
            // Varya's chain attacks use attack speed. Allocate the flexible
            // damage slot to a recipe that consumes the opening Salvo.
            goals[3] = AlternatingCurrent;
        }
        goals
    }

    pub(crate) fn bot_shop_purchase(&self, i: usize) -> Option<BasicItem> {
        let actor = &self.entities[i];
        let gold = self.entities.gold(i);
        let solo = matches!(self.layout, Layout::SoloMid { .. });
        if !self.at_item_shop(i) {
            return None;
        }
        if !self.uses_modern_ai() || !self.shop.catalog_loaded {
            return (actor.inventory.len() < 6)
                .then(|| self.shop.bot_item(actor.inventory.len(), gold, solo))
                .flatten();
        }
        let goals = self.bot_build_goals(i);
        // Solo Rise c65272bb, slot 18: two Crystal Bits, then 477 and 460
        // on returning to base, followed by the 460 -> 463 upgrade.
        if goals[3] == AlternatingCurrent
            && actor
                .inventory
                .iter()
                .filter(|item| item.kind == CrystalBit)
                .count()
                == 2
            && actor
                .inventory
                .iter()
                .all(|item| matches!(item.kind, CrystalBit | SprintBoots | SwiftShooter))
            && let Some(next) = [SprintBoots, SwiftShooter, BlazingSalvo]
                .into_iter()
                .find(|&item| !actor.has_item(item))
        {
            return self.shop.affordable_build_part(
                next,
                &actor.inventory,
                &mut Vec::new(),
                gold,
                solo,
            );
        }
        if self.is_5v5_enabled()
            && goals[0] == FountainOfRenewal
            && actor.inventory.len() < 2
            && actor
                .inventory
                .iter()
                .all(|item| matches!(item.kind, Oakheart | SprintBoots))
        {
            // Open with the health component of Fountain and the base boots
            // of War Treads. Both upgrade through the normal recipe planner.
            for item in [Oakheart, SprintBoots] {
                if !actor.has_item(item)
                    && self.shop.offers_item(item, solo)
                    && self.shop.cost(item) <= u64::from(gold)
                {
                    return Some(item);
                }
            }
        }
        if let Some(goal) = goals.into_iter().find(|&item| {
            self.shop.offers_item(item, solo) && !actor.inventory.iter().any(|h| h.kind == item)
        }) && let Some(part) =
            self.shop
                .affordable_build_part(goal, &actor.inventory, &mut Vec::new(), gold, solo)
        {
            return Some(part);
        }
        // Mid/late-game Bot AI: buy Weapon/Crystal Infusion when gold is abundant and no infusion is active.
        let min_infusion_tick = if matches!(self.layout, Layout::Blitz { .. }) {
            60 * TICK_HZ
        } else {
            180 * TICK_HZ
        };
        if self.tick >= min_infusion_tick
            && actor.inventory.len() < 6
            && actor.item_stats.infusion.is_none()
            && !actor
                .inventory
                .iter()
                .any(|h| matches!(h.kind, WeaponInfusion | CrystalInfusion))
            && (actor.inventory.len() >= 4 || gold >= 2_500)
        {
            let infusion = match BotBuild::for_template(actor.type_id) {
                BotBuild::Weapon => WeaponInfusion,
                BotBuild::Crystal | BotBuild::Captain => CrystalInfusion,
            };
            if self.shop.offers_item(infusion, solo) && u64::from(gold) >= self.shop.cost(infusion)
            {
                return Some(infusion);
            }
        }
        None
    }

    pub(crate) fn acquisition_value(&self, item: BasicItem) -> u64 {
        self.shop.cost(item)
    }
    pub fn item_modifiers(
        &self,
        item: BasicItem,
    ) -> impl Iterator<Item = (NativeItemStat, f32)> + '_ {
        let boot_move = self.shop.item_boot_move(item);
        let boot_bonus = (boot_move > 0.).then_some((NativeItemStat::MoveSpeedFlat, boot_move));
        self.shop.offers[item as usize]
            .bonuses
            .iter()
            .copied()
            .chain(boot_bonus)
    }
    pub fn item_bonuses(&self, item: BasicItem) -> impl Iterator<Item = (u8, f32)> + '_ {
        self.item_modifiers(item)
            .map(|(stat, value)| (stat.wire_index(), value))
    }
    pub fn item_stamina_change(&self, actor: u32, energy: f32) -> Option<f32> {
        let index = self.entities.gameplay_index(actor)?;
        let spec = crate::heroes::kits::kit_spec(self.entities[index].type_id)?;
        let ratio = spec.resource_energy_conversion.0;
        (ratio != 0.).then_some(energy * ratio)
    }
    pub fn purchase(&mut self, actor: u32, item: BasicItem) -> Result<Purchase, &'static str> {
        let i = self.index(actor).ok_or("unknown actor")?;
        let purchase = self.buy(i, item)?;
        self.record_interaction(i);
        Ok(purchase)
    }
    /// A valid shop order can be declined for insufficient gold or inventory space.
    /// A decline leaves both the inventory and the next item instance untouched.
    pub fn try_purchase(
        &mut self,
        actor: u32,
        item: BasicItem,
    ) -> Result<Option<Purchase>, &'static str> {
        let i = self.index(actor).ok_or("unknown actor")?;
        let purchase = self.try_buy_at(i, item)?;
        if purchase.is_some() {
            self.record_interaction(i);
        }
        Ok(purchase)
    }
    pub(crate) fn buy(&mut self, i: usize, item: BasicItem) -> Result<Purchase, &'static str> {
        self.try_buy_at(i, item)?.ok_or("cannot purchase")
    }
    fn try_buy_at(&mut self, i: usize, item: BasicItem) -> Result<Option<Purchase>, &'static str> {
        let h = &self.entities[i];
        if self.winner.is_some() {
            return Err("shop closed");
        }
        let alive = self.entities.hp(i) > 0.;
        if h.kind != Kind::Hero || (alive && !self.at_item_shop(i)) {
            return Err("outside base shop");
        }
        if !self
            .shop
            .offers_item(item, matches!(self.layout, Layout::SoloMid { .. }))
        {
            return Err("item unavailable");
        }
        let (price, consumed) = self.shop.purchase_quote(item, &h.inventory);
        let gold = self.entities.gold(i);
        let slots = h.aral_inventory.as_deref();
        let existing = slots.and_then(|inv| inv.partial_stack(item));
        if u64::from(gold) < price {
            return Ok(None);
        }
        let full = existing.is_none() && h.inventory.len() - consumed.len() >= 6;
        let granted = HeldItem {
            kind: item,
            instance: existing
                .unwrap_or_else(|| slots.map_or(self.state.next_item, |inv| inv.next_instance())),
        };
        if full {
            // Nine ARAL grants on a full bar immediately target the buyer
            // with 044C. They reserve an instance without displacing equipment.
            let Some(slots) = slots.filter(|_| {
                matches!(self.layout, Layout::Aral { .. })
                    && matches!(item, WeaponInfusion | CrystalInfusion)
                    && consumed.is_empty()
            }) else {
                return Ok(None);
            };
            let advanced = slots.with_transient_grant().ok_or("item instance limit")?;
            let actor = h.id;
            self.apply_infusion(i, granted, None)?;
            self.entities.set_gold_accounted(
                i,
                gold - price as u32,
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
            *self.entities[i]
                .aral_inventory
                .as_deref_mut()
                .expect("validated inventory") = advanced;
            return Ok(Some(Purchase {
                actor,
                paid: price as u32,
                granted,
                delivery: PurchaseDelivery::UseImmediately,
                consumed,
                removed_travel_stacks: None,
                initial_vamp_capacity: None,
                retained: None,
            }));
        }
        let aral_inventory = if let Some(slots) = slots {
            let Some(next) = slots.with_purchase(&consumed, granted) else {
                return Ok(None);
            };
            Some(next)
        } else {
            self.state.next_item = self
                .state
                .next_item
                .checked_add(1)
                .ok_or("item instance limit")?;
            None
        };
        if (item as usize) >= 76 {
            self.state.shop.extended_digest_active = true;
        }
        let track_components = self.is_aral_lane() && !consumed.is_empty();
        let foot = track_components
            && consumed.iter().any(|h| h.kind == MinionsFoot)
            && self.minions_foot_active(self.entities[i].id);
        let h = &mut self.entities[i];
        h.inventory.retain(|owned| !consumed.contains(owned));
        let retained = if track_components {
            RemainingEquipment::after_removal(&h.inventory, foot)
        } else {
            None
        };
        if let Some(prepared) = aral_inventory {
            *h.aral_inventory
                .as_deref_mut()
                .expect("prepared ARAL inventory") = prepared;
        }
        if existing.is_none() {
            self.entities[i].inventory.push(granted);
        }
        // Apply each consumed component's negative delta before the purchased
        // item's positive delta so HP/Energy matches sequential client 0x041C
        // evaluation (clamp-only on negative delta, proportional scaling on
        // positive delta).
        for used in &consumed {
            let mut removed = EffectDelta::default();
            for &(stat, value) in &self.state.shop.offers[used.kind as usize].bonuses {
                removed.add(stat, -value);
            }
            apply_item_delta(self, i, removed);
        }
        let mut added = EffectDelta::default();
        for &(stat, value) in &self.state.shop.offers[item as usize].bonuses {
            added.add(stat, value);
        }
        apply_item_delta(self, i, added);
        let new_gold = self.entities.gold(i) - price as u32;
        self.entities.set_gold_accounted(
            i,
            new_gold,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        let h = &mut self.entities[i];
        crate::items::attack_items::refresh(h, &self.state.shop);
        h.item_stats.boot_speed = self.state.shop.boot_speed(&h.inventory);
        let actor_id = h.id;
        // In the CE shop only tier-three equipment has a crafted component.
        // Infusions and consumables do not enter the 048D purchase history.
        if self.state.shop.offers[item as usize]
            .components
            .iter()
            .any(|part| !self.state.shop.offers[*part as usize].components.is_empty())
        {
            self.state.scores[i].record_completed_item(item);
        }
        crate::items::passives::sync_after_inventory_change(self, i, Some(item));
        let removed_travel_stacks = match &mut self.state.layout {
            Layout::Aral { stage, .. } if consumed.iter().any(|h| h.kind == TravelBoots) => {
                stage.travel.take_for_upgrade(i)
            }
            _ => None,
        };
        Ok(Some(Purchase {
            actor: actor_id,
            paid: price as u32,
            granted,
            delivery: if existing.is_some() {
                PurchaseDelivery::Stack
            } else {
                PurchaseDelivery::Equip
            },
            consumed,
            removed_travel_stacks,
            initial_vamp_capacity: self.vamp_capacity(actor_id, item),
            retained,
        }))
    }
}

/// The client applies `0x041C` itself. A larger maximum keeps the filled share
/// of the pool, and a smaller one only clamps the current value.
fn resize_pool(current: f32, maximum: f32, delta: f32) -> f32 {
    if delta <= 0. {
        current.min(maximum + delta).max(0.)
    } else if current > 0. && maximum > 0. {
        current + current * (delta / maximum)
    } else {
        current
    }
}

fn apply_item_delta(room: &mut Room<'_>, index: usize, delta: EffectDelta) {
    let aral = room.uses_aral_regen();
    let v_before = room.entities.vitals(index);
    let alive = v_before.hp > 0.;
    let full_energy = v_before.energy > 0. && v_before.energy == v_before.max_energy;
    let energy_resized = alive || (aral && full_energy);
    let mut v = v_before;
    if alive {
        v.hp = resize_pool(v.hp, v.max_hp, delta.health);
    }
    v.max_hp += delta.health;
    // 00 #40709..14 and #62265..71. A full energy pool remains full
    // across a dead hero's upgrade. A newly granted pool starts empty
    // during respawn (Idris #57725, Lance in 02 #19962).
    if energy_resized {
        v.energy = resize_pool(v.energy, v.max_energy, delta.energy);
    }
    v.max_energy += delta.energy;
    *room.entities.bonus_hp_mut(index) += delta.health;
    room.entities.set_vitals_accounted(
        index,
        v,
        crate::ecs::actors::SilentVitalsReason::ItemStatDelta,
    );
    room.adjust_pending_regen_for_pool_resize(
        index,
        v_before,
        v,
        delta.health,
        delta.energy,
        resize_pool,
    );
    let actors = &mut room.entities;
    let h = &mut actors[index];
    h.item_stats.energy_regen += delta.energy_regen;
    h.item_stats.bonus_weapon += delta.weapon_power;
    h.stats.weapon += delta.weapon_power;
    h.item_stats.crystal += delta.crystal_power;
    if h.type_id == EntityTemplate::Ardan.as_raw() {
        h.item_stats.crystal += delta.energy * 0.05 + delta.energy_regen * 0.5;
    }
    h.stats.armor += delta.armor;
    if !aral {
        h.stats.shield += delta.shield;
    }
    h.item_stats.shield_pierce += delta.shield_pierce;
    h.item_stats.move_speed_amp += delta.move_speed_amplifier;
    h.item_stats.attack_speed += delta.attack_speed;
    h.item_stats.cooldown += delta.cooldown_speed;
    h.item_stats.crit_chance += delta.crit_chance;
    h.item_stats.crit_damage += delta.crit_damage;
    if delta.energy < 0.
        && crate::heroes::kits::kit_spec(h.type_id)
            .is_some_and(|spec| spec.resource_energy_conversion.0 != 0.)
    {
        let max = room.kit_resource_max(index);
        if let Some(kit) = room.entities.hero_kit_mut(index) {
            kit.resource = kit.resource.min(max);
        }
    }
    if aral && delta.shield != 0. {
        room.refresh_aral_shield(index);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSale {
    pub actor: u32,
    pub sold: HeldItem,
    pub refund: u32,
    pub balance: u32,
    /// The absolute spendable balance includes any fractional income
    /// already earned at sale time, even if more is earned before delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_remainder_96ths: Option<std::num::NonZeroU8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_power_stacks: Option<std::num::NonZeroU8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained: Option<RemainingEquipment>,
}

impl ItemSale {
    pub fn spendable_balance(self) -> f32 {
        let parts = self.balance_remainder_96ths.map_or(0, |v| v.get());
        self.balance as f32
            + f32::from(parts) / crate::ecs::score::GoldIncome::PARTS_PER_COIN as f32
    }
}

impl Room<'_> {
    pub fn item_power_stacks(&self, actor: u32, kind: BasicItem) -> u8 {
        let Some(rt) = self
            .index(actor)
            .and_then(|index| self.entities.item_runtime(index))
        else {
            return 0;
        };
        match kind {
            BasicItem::BreakingPoint => rt.bp_stacks,
            BasicItem::DragonsEye => rt.de_stacks,
            _ => 0,
        }
    }

    pub fn item_stack_power(&self, kind: BasicItem, count: u8) -> f32 {
        let rules = self.shop.effect_rules.passive;
        f32::from(count)
            * match kind {
                BasicItem::BreakingPoint => rules.bp_wp_per_stack,
                BasicItem::DragonsEye => rules.de_cp_per_stack,
                _ => 0.,
            }
    }

    pub(crate) fn flask_available(&self, index: usize) -> bool {
        self.shop.flask.is_some() && self.tick >= self.entities[index].item_stats.flask_ready
    }

    pub fn flask_cooldown_ticks(&self) -> Option<u64> {
        self.shop.flask.map(|rule| rule.cooldown)
    }

    pub fn sprint_boots_cooldown_ticks(&self) -> Option<u64> {
        self.shop.sprint.map(|rule| rule.cooldown)
    }
    pub(crate) fn flask_instance(&self, index: usize) -> Option<u32> {
        self.entities[index]
            .aral_inventory
            .as_ref()?
            .slots()
            .iter()
            .flatten()
            .find(|item| item.template == AralStarter::HealingFlask.grant().template)
            .map(|item| item.instance)
    }
    /// Activate the starter instance in this actor's own native slots.
    pub fn activate_healing_flask(
        &mut self,
        actor: u32,
        instance: u32,
    ) -> Result<(), &'static str> {
        let rule = self.shop.flask.ok_or("flask definition unavailable")?;
        let index = self.index(actor).ok_or("unknown actor")?;
        if self.flask_instance(index) != Some(instance) {
            return Err("flask not held");
        }
        let tick = self.state.tick;
        let is_silenced =
            crate::items::actives::is_item_silenced(self.entities.item_runtime(index), tick);
        let hp = self.entities.hp(index);
        let h = &self.entities[index];
        if self.state.winner.is_some()
            || h.kind != Kind::Hero
            || hp <= 0.
            || is_silenced
            || tick < h.item_stats.flask_ready
        {
            return Err("cannot activate flask");
        }
        let effect = if self.is_aral_lane() {
            // ActiveSimBuff stores the wire handle. Every 259 in a match
            // has a fresh one, even when the same hero reuses slot 2000.
            const WIRE_OFFSET: u32 = 1499;
            let id = self
                .state
                .next_id
                .checked_add(WIRE_OFFSET)
                .ok_or("effect instance limit")?;
            self.state.next_id += 1;
            id
        } else {
            crate::ecs::world::sim_buff_instance(actor, crate::SimBuffKind::HealingFlask)
        };
        self.entities[index].item_stats.flask_ready = tick.saturating_add(rule.cooldown);
        self.start_flask(index, rule);
        self.pending_item_events
            .push(ItemEvent::FlaskActivated { actor, instance }.into());
        // Activation can precede the next world step. Publish the full duration
        // now and let the status timer drive reconciliation and reconnects.
        self.record_pending_sim_buff(crate::ActiveSimBuff {
            instance: effect,
            target: actor,
            source: actor,
            kind: crate::SimBuffKind::HealingFlask,
            remaining_seconds: rule.duration as f32 / TICK_HZ as f32,
            stacks: 1,
        });
        if self.uses_flask_pulses() {
            self.state.pending_item_events.push(
                ItemEvent::FlaskPulse {
                    actor,
                    energy: 0.,
                    heal: 0.,
                    shields: Some(self.entities.shield_state(index)),
                }
                .into(),
            );
        }
        self.pending_item_events.push(
            ItemEvent::ItemCooldownUpdated {
                actor,
                key: crate::items::actives::HEALING_FLASK_COOLDOWN_KEY,
                remaining_seconds: rule.cooldown as f32 / TICK_HZ as f32,
            }
            .into(),
        );
        Ok(())
    }
    pub fn activate_sprint_boots(&mut self, actor: u32, instance: u32) -> Result<(), &'static str> {
        let rule = self.shop.sprint.ok_or("sprint definition unavailable")?;
        let index = self.index(actor).ok_or("unknown actor")?;
        let tick = self.state.tick;
        let is_silenced =
            crate::items::actives::is_item_silenced(self.entities.item_runtime(index), tick);
        let hp = self.entities.hp(index);
        let h = &mut self.entities[index];
        if self.state.winner.is_some()
            || h.kind != Kind::Hero
            || hp <= 0.
            || is_silenced
            || tick < h.item_stats.sprint_ready
            || !h
                .inventory
                .iter()
                .any(|i| i.instance == instance && i.kind == SprintBoots)
        {
            return Err("cannot activate sprint");
        }
        h.item_stats.sprint_ready = tick.saturating_add(rule.cooldown);
        let buff = self.apply_item_sprint(
            index,
            actor,
            crate::SimBuffKind::SprintBootsSprint,
            rule.speed,
            rule.duration,
        );
        self.pending_item_events.push(
            ItemEvent::ItemActivated {
                actor,
                instance,
                kind: SprintBoots,
                target: crate::ItemTarget::SelfCast,
                cooldown_ticks: rule.cooldown,
            }
            .into(),
        );
        self.record_pending_sim_buff(buff);
        Ok(())
    }

    pub fn use_catalog_store(&mut self, settings: halcyon_data::items::StoreSettings) {
        self.shop.extended_digest_active = true;
        for (permitted, definition) in self.shop.permitted.iter_mut().zip(&OFFERS) {
            if let Some(allowed) = definition.kind.catalog_store_allows(Some(settings)) {
                *permitted = allowed;
            }
        }
    }
    pub fn use_item_store(&mut self, entries: &[String]) {
        self.shop.extended_digest_active = true;
        for (permitted, definition) in self.shop.permitted.iter_mut().zip(&OFFERS) {
            *permitted = entries.iter().any(|entry| entry == definition.name);
        }
    }

    /// Sell a held instance at base. Captures establish the completed sale.
    pub fn sell_item(&mut self, actor: u32, instance: u32) -> Result<ItemSale, &'static str> {
        let index = self.index(actor).ok_or("unknown actor")?;
        let h = &self.entities[index];
        let alive = self.entities.hp(index) > 0.;
        if self.winner.is_some() || h.kind != Kind::Hero || (alive && !self.at_item_shop(index)) {
            return Err("outside base shop");
        }
        let offset = h
            .inventory
            .iter()
            .position(|i| i.instance == instance)
            .ok_or("item not held")?;
        let sold = h.inventory[offset];
        let before = self.item_power_stacks(actor, sold.kind);
        let foot = sold.kind == MinionsFoot && self.minions_foot_active(actor);
        let offer = &self.shop.offers[sold.kind as usize];
        let refund = offer
            .refund
            .or_else(|| (!self.shop.catalog_loaded).then(|| sold.kind.default_refund()))
            .ok_or("sale price unavailable")?;
        let balance = self
            .entities
            .gold(index)
            .checked_add(refund)
            .ok_or("gold limit")?;
        let mut delta = EffectDelta::default();
        for &(stat, value) in &offer.bonuses {
            delta.add(stat, -value);
        }
        let h = &mut self.entities[index];
        h.consume_inventory_unit(offset)?;
        crate::items::attack_items::refresh(h, &self.state.shop);
        h.item_stats.boot_speed = self.state.shop.boot_speed(&h.inventory);
        self.entities.set_gold_accounted(
            index,
            balance,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        crate::items::passives::sync_after_inventory_change(self, index, None);
        apply_item_delta(self, index, delta);
        self.record_interaction(index);
        let sale = ItemSale {
            actor,
            sold,
            refund,
            balance,
            balance_remainder_96ths: self.player_score(actor).and_then(|score| {
                let half = self.ambient_gold(actor).is_some_and(|v| v.half_coin);
                std::num::NonZeroU8::new(score.gold_income.wallet_parts(half) as u8)
            }),
            removed_power_stacks: std::num::NonZeroU8::new(
                before.saturating_sub(self.item_power_stacks(actor, sold.kind)),
            ),
            retained: if self.is_aral_lane() {
                RemainingEquipment::after_removal(&self.entities[index].inventory, foot)
            } else {
                None
            },
        };
        self.pending_item_events
            .push(ItemEvent::ItemSold(sale).into());
        Ok(sale)
    }
}
#[derive(Clone, Copy, Default, Debug, Serialize)]
pub struct ItemStats {
    pub(super) attack_passives: crate::items::attack_items::Equipped,
    pub(crate) bonus_weapon: f32,
    pub(crate) infusion: Option<crate::items::infusions::Active>,
    pub(crate) flask_ready: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reflex_ready: Option<u64>,
    pub(crate) boot_speed: f32,
    pub(crate) sprint_speed: f32,
    pub(crate) sprint_until: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sprint_fallback: Option<(f32, u64)>,
    pub(crate) sprint_ready: u64,
    pub crit_chance: f32,
    pub crit_damage: f32,
    pub armor_pierce: f32,
    pub shield_pierce: f32,
    pub move_speed_amp: f32,
    pub crystal: f32,
    pub attack_speed: f32,
    pub energy_regen: f32,
    pub cooldown: f32,
}

impl ItemStats {
    /// Registers a timed sprint speed boost without letting a weaker/later boost
    /// extend the expiry of a stronger earlier boost (`max(speed) x max(until)` bug).
    pub(crate) fn push_sprint(&mut self, speed: f32, until: u64, tick: u64) {
        if speed <= 0.0 || until <= tick {
            return;
        }
        let mut candidates = [(0.0_f32, 0_u64); 3];
        let mut len = 0usize;
        if self.sprint_until > tick && self.sprint_speed > 0.0 {
            candidates[len] = (self.sprint_speed, self.sprint_until);
            len += 1;
        }
        if let Some((fb_spd, fb_until)) = self.sprint_fallback
            && fb_until > tick
            && fb_spd > 0.0
        {
            candidates[len] = (fb_spd, fb_until);
            len += 1;
        }
        candidates[len] = (speed, until);
        len += 1;

        // Keep only the non-dominated Pareto frontier sorted by speed descending.
        let mut frontier = [(0.0_f32, 0_u64); 3];
        let mut flen = 0usize;
        for i in 0..len {
            let (s_i, u_i) = candidates[i];
            let dominated = (0..len).any(|j| {
                if i == j {
                    return false;
                }
                let (s_j, u_j) = candidates[j];
                if s_j == s_i && u_j == u_i {
                    j < i
                } else {
                    s_j >= s_i && u_j >= u_i
                }
            });
            if !dominated {
                frontier[flen] = (s_i, u_i);
                flen += 1;
            }
        }
        frontier[..flen].sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        if flen >= 1 {
            self.sprint_speed = frontier[0].0;
            self.sprint_until = frontier[0].1;
        } else {
            self.sprint_speed = 0.0;
            self.sprint_until = 0;
        }
        self.sprint_fallback = (flen >= 2).then_some(frontier[1]);
    }

    #[inline]
    pub(crate) fn active_sprint_speed(&self, tick: u64) -> f32 {
        let mut best = if tick < self.sprint_until {
            self.sprint_speed
        } else {
            0.0
        };
        if let Some((fb_spd, fb_until)) = self.sprint_fallback
            && tick < fb_until
        {
            best = best.max(fb_spd);
        }
        best
    }
}
/// One SplitMix64 draw per eligible released weapon attack. The top 24 bits
/// map uniformly onto the f32 grid in [0, 1). This is the host's RNG policy.
pub(crate) fn weapon_multiplier(state: &mut u64, stats: ItemStats) -> f32 {
    if stats.crit_chance <= 0. {
        return 1.;
    }
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut bits = *state;
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    let roll = ((bits ^ (bits >> 31)) >> 40) as f32 / 16_777_216.;
    if roll < stats.crit_chance.min(1.) {
        1.5 + stats.crit_damage
    } else {
        1.
    }
}

/// The delivered damage rules attribute this formula to contemporary guides.
/// Penetration bypasses a fraction of mitigation for this attacker's damage.
pub(crate) fn mitigated(raw: f32, defense: f32, pierce: f32) -> f32 {
    raw * (100. + pierce.clamp(0., 1.) * defense) / (100. + defense)
}

#[cfg(test)]
mod tests {
    #[test]
    fn fold_ai_buys_distinct_role_items_and_consumes_paid_components_at_its_shop() {
        use crate::{Command, Event, Position, World};

        let data = GameData::builtin();
        let mut world = World::from_data(27, 6, data).unwrap();
        let store = halcyon_data::items::StoreSettings::HalcyonFold;
        world.use_catalog_store(store);
        world.use_item_store(data.store_for_settings(store.key()).unwrap());
        world.use_six_human_roster().unwrap();
        world.use_halcyon_fold().unwrap();
        world.install_map_data(data).unwrap();
        for (seat, hero, part) in [(0, "Ringo", WeaponBlade), (1, "Celeste", CrystalBit)] {
            world.select_hero(seat, hero, data).unwrap();
            world.entities.set_gold(seat, 7000);
            let id = world.entities[seat].id;
            world.command(id, Command::Buy(part)).unwrap();
            world.entities[seat].bot = true;
        }
        let blade = world.entities[0].inventory[0];
        let bit = world.entities[1].inventory[0];
        let weapon_price = world.shop.cost(Sorrowblade) - world.shop.cost(WeaponBlade);
        let crystal_price = world.shop.cost(Shatterglass) - world.shop.cost(CrystalBit);
        let shop = world.entities.position(1);
        world.entities.set_position(1, Position { x: 0.0, y: 0.0 });
        assert!(!world.at_item_shop(1));

        let mut receipts = Vec::new();
        for _ in 0..5 {
            receipts.extend(world.step().into_iter().filter_map(|event| match event {
                Event::Item(ItemEvent::Purchase(receipt)) => Some(receipt),
                _ => None,
            }));
        }
        assert!(receipts.iter().any(|receipt| {
            receipt.actor == 1
                && receipt.paid == u32::try_from(weapon_price).unwrap()
                && receipt.granted.kind == Sorrowblade
                && receipt.consumed == [blade]
        }));
        assert_eq!(world.entities[1].inventory, [bit]);
        assert!(receipts.iter().all(|receipt| receipt.actor != 2));

        world.entities.set_position(1, shop);
        assert!(world.at_item_shop(1));
        assert!((0..5).flat_map(|_| world.step()).any(|event| {
            matches!(event, Event::Item(ItemEvent::Purchase(receipt))
                if receipt.actor == 2 && receipt.paid == u32::try_from(crystal_price).unwrap()
                    && receipt.granted.kind == Shatterglass && receipt.consumed == [bit])
        }));
    }

    #[test]
    fn bot_build_fills_final_slots_and_orders_defense_by_opposing_roster() {
        use crate::{Command, World};

        let data = GameData::builtin();
        let mut world = World::from_data(33, 6, data).unwrap();
        let store = halcyon_data::items::StoreSettings::HalcyonFold;
        world.use_catalog_store(store);
        world.use_item_store(data.store_for_settings(store.key()).unwrap());
        world.use_six_human_roster().unwrap();
        world.use_halcyon_fold().unwrap();
        world.install_map_data(data).unwrap();
        for (seat, hero) in [(0, "Viola"), (1, "Celeste"), (3, "Varya"), (5, "Ishtar")] {
            world.select_hero(seat, hero, data).unwrap();
        }
        world.entities.set_gold(0, 50_000);
        let goals = world.bot_build_goals(0);
        assert_eq!(goals[0], FountainOfRenewal);
        assert_eq!(goals[4..], [Aegis, MetalJacket]);
        for goal in goals {
            assert_eq!(world.bot_shop_purchase(0), Some(goal));
            world.command(1, Command::Buy(goal)).unwrap();
        }
        assert_eq!(world.entities[0].inventory.len(), 6);
        assert_eq!(world.bot_shop_purchase(0), None);
        for (seat, hero) in [(1, "Ringo"), (3, "Gwen"), (5, "Kestrel")] {
            world.select_hero(seat, hero, data).unwrap();
        }
        assert_eq!(world.bot_build_goals(0)[4..], [MetalJacket, Aegis]);
    }

    #[test]
    fn affordable_bot_recipe_buys_missing_parts_and_upgrades_a_full_inventory() {
        let shop = Shop::load(GameData::builtin()).unwrap();
        let mut held = vec![HeldItem {
            kind: WeaponBlade,
            instance: 1,
        }];
        let gold = u32::try_from(shop.cost(HeavySteel)).unwrap();
        let choice = shop.affordable_build_part(Sorrowblade, &held, &mut Vec::new(), gold, false);
        assert!(matches!(choice, Some(SixSins | HeavySteel)));
        held.extend((2..=6).map(|instance| HeldItem {
            kind: LightArmor,
            instance,
        }));
        let (price, _) = shop.purchase_quote(Sorrowblade, &held);
        let gold = u32::try_from(price).unwrap();
        assert_eq!(
            shop.affordable_build_part(Sorrowblade, &held, &mut Vec::new(), gold, false),
            Some(Sorrowblade)
        );
    }

    use crate::Event;
    use crate::{CombatEvent, ItemEvent, ProgressionEvent};

    use super::*;
    use crate::Command;
    use crate::Position;
    use crate::World;
    use crate::ecs::score::DamageSchool;
    use crate::ecs::world::base;
    #[test]
    fn rise_opening_shop_uses_catalog_roles_and_explicit_draft_lanes() {
        let data = GameData::builtin();
        let mut world = World::from_data(17, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        for (idx, name) in ["Tony", "Inara", "Ardan", "Varya"].into_iter().enumerate() {
            world.select_hero(idx, name, data).unwrap();
            world.entities[idx].bot = true;
        }
        world.tick = crate::SOVEREIGNS_5V5_PREP_TICKS - 1;
        assert_eq!(world.virtual_player_progression(1).0, None);
        world.tick += 1;
        for (id, expected) in [
            (1, StormguardBanner),
            (2, StormguardBanner),
            (3, Oakheart),
            (4, CrystalBit),
        ] {
            assert_eq!(world.virtual_player_progression(id).0, Some(expected));
        }
        world.set_5v5_jungle_assignment(0, false);
        world.set_5v5_jungle_assignment(3, true);
        assert_ne!(
            world.virtual_player_progression(1).0,
            Some(StormguardBanner)
        );
        assert_eq!(
            world.virtual_player_progression(4).0,
            Some(StormguardBanner)
        );
        world.purchase(3, Oakheart).unwrap();
        world.tick += 1;
        assert_eq!(world.virtual_player_progression(3).0, None);
        world.tick += 3;
        assert_eq!(world.virtual_player_progression(3).0, Some(SprintBoots));
        world.configure_aram_mid_only(2000, 3).unwrap();
        assert!(!world.is_5v5_jungler(1));
    }

    #[test]
    fn rise_lane_varya_buys_boots_then_upgrades_attack_speed_and_finishes_six_items() {
        let data = GameData::builtin();
        let mut world = World::from_data(17, 10, data).unwrap();
        let store = halcyon_data::items::StoreSettings::Five;
        world.use_catalog_store(store);
        world.use_item_store(data.store_for_settings(store.key()).unwrap());
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.select_hero(0, "Varya", data).unwrap();
        world.set_5v5_jungle_assignment(0, false);
        world.entities[0].bot = true;
        for _ in 0..2 {
            assert_eq!(world.bot_shop_purchase(0), Some(CrystalBit));
            world.purchase(1, CrystalBit).unwrap();
        }
        world.entities.set_gold(0, 299);
        assert_eq!(world.bot_shop_purchase(0), None);
        world.entities.set_gold(0, 1000);
        assert_eq!(world.bot_shop_purchase(0), Some(SprintBoots));
        let boots = world.purchase(1, SprintBoots).unwrap();
        assert_eq!(boots.paid, 300);
        assert!(world.active_actor_buffs(1).iter().any(|buff| {
            buff.kind == crate::SimBuffKind::SprintBootsEquipped
                && (buff.target, buff.source, buff.remaining_seconds) == (1, 1, -1.)
        }));
        assert_eq!(world.bot_shop_purchase(0), Some(SwiftShooter));
        let shooter = world.purchase(1, SwiftShooter).unwrap();
        assert_eq!(shooter.paid, 300);
        assert_eq!(world.bot_shop_purchase(0), Some(BlazingSalvo));
        let salvo = world.purchase(1, BlazingSalvo).unwrap();
        assert_eq!(salvo.paid, 400);
        assert_eq!(salvo.consumed, [shooter.granted]);
        assert_eq!(world.entities.gold(0), 0);

        let goals = world.bot_build_goals(0);
        assert!(goals.contains(&AlternatingCurrent));
        world.entities.set_gold(0, 50_000);
        for goal in goals {
            assert_eq!(world.bot_shop_purchase(0), Some(goal));
            let paid = world.purchase(1, goal).unwrap();
            if goal == HalcyonChargers {
                assert!(paid.consumed.contains(&boots.granted));
            }
            if goal == AlternatingCurrent {
                assert!(paid.consumed.contains(&salvo.granted));
            }
        }
        assert_eq!(world.entities[0].inventory.len(), 6);
        assert!(goals.iter().all(|&item| world.entities[0].has_item(item)));
        assert!(
            !world
                .active_actor_buffs(1)
                .iter()
                .any(|buff| { buff.kind == crate::SimBuffKind::SprintBootsEquipped })
        );
    }

    #[test]
    fn rise_lane_varya_build_does_not_override_jungle_aram_or_other_crystal_carries() {
        let data = GameData::builtin();
        let mut world = World::from_data(17, 10, data).unwrap();
        let store = halcyon_data::items::StoreSettings::Five;
        world.use_catalog_store(store);
        world.use_item_store(data.store_for_settings(store.key()).unwrap());
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        for (seat, name) in ["Varya", "Celeste"].into_iter().enumerate() {
            world.select_hero(seat, name, data).unwrap();
            world.set_5v5_jungle_assignment(seat, false);
            for _ in 0..2 {
                world.purchase(seat as u32 + 1, CrystalBit).unwrap();
            }
            world.entities.set_gold(seat, 5000);
        }
        assert_eq!(world.bot_shop_purchase(0), Some(SprintBoots));
        assert_eq!(world.bot_shop_purchase(1), Some(Shatterglass));
        world.set_5v5_jungle_assignment(0, true);
        assert_eq!(world.bot_shop_purchase(0), Some(Stormcrown));
        world.configure_aram_mid_only(5000, 3).unwrap();
        assert_eq!(world.bot_shop_purchase(0), Some(Shatterglass));
    }

    #[test]
    fn rise_items_reconcile_equipment_on_upgrade_and_emit_one_proc_per_cooldown() {
        use crate::{CombatEvent, SimBuffKind};
        let data = GameData::builtin();
        let mut world = World::from_data(28, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        let banner = world.purchase(1, StormguardBanner).unwrap();
        assert_eq!(banner.paid, 600);
        let mut events = Vec::new();
        world.reconcile_sim_buffs(&mut events);
        let equipped = events
            .iter()
            .find_map(|ev| match ev {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.kind == SimBuffKind::StormguardBannerEquipped =>
                {
                    Some(*buff)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (equipped.target, equipped.source, equipped.remaining_seconds),
            (1, 1, -1.)
        );
        let neutral = world.spawn_with_stats(
            2,
            Kind::Neutral,
            world.stats[5],
            world.entities.position(0),
            false,
        );
        let target = world.index(neutral).unwrap();
        world.entities.set_hp(target, 1000.);
        for _ in 0..2 {
            world.basic_hit(
                1,
                0,
                target,
                0.,
                crate::ecs::score::DamageSchool::Weapon,
                &mut events,
            );
        }
        let procs = events.iter().filter(|ev| matches!(ev, Event::Combat(CombatEvent::Damage {
            source:1, target, effect:crate::ImpactEffect::StormguardHit, presentation:Some(p), ..
        }) if *target == neutral && p.origin == crate::DamageOrigin::ItemProc && p.school == crate::ecs::score::DamageSchool::True));
        assert_eq!(procs.count(), 1);
        assert_eq!(world.hero_item_wire_slots(0)[2].cooldown_remaining, 6.);
        world.entities.set_gold(0, 5000);
        world.purchase(1, Stormcrown).unwrap();
        events.clear();
        world.reconcile_sim_buffs(&mut events);
        assert!(events.iter().any(|ev| matches!(ev, Event::Combat(CombatEvent::BuffRemoved{instance,timed_out:false,..}) if *instance == equipped.instance)));
        assert!(
            world
                .active_actor_buffs(1)
                .iter()
                .any(|buff| buff.kind == SimBuffKind::StormcrownEquipped)
        );
        assert_eq!(world.hero_item_wire_slots(0)[2].cooldown_remaining, 6.);
    }

    #[test]
    fn rise_starters_and_shop_handles_are_scoped_to_the_buyer() {
        let data = GameData::builtin();
        let mut world = World::from_data(17, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.set_external_bot_driver(true);
        for id in [1, 2] {
            assert_eq!(world.purchase(id, Oakheart).unwrap().granted.instance, 2002);
        }
        world.sell_item(1, 2002).unwrap();
        assert_eq!(
            world.purchase(1, SprintBoots).unwrap().granted.instance,
            2003
        );
        assert_eq!(world.entities[1].inventory[0].instance, 2002);
        assert!(world.activate_healing_flask(1, 2001).is_err());
        world.activate_healing_flask(1, 2000).unwrap();
        assert!(world.activate_healing_flask(1, 2000).is_err());
        assert!(world.hero_item_wire_slots(0)[0].cooldown_remaining > 0.);
        assert_eq!(world.hero_item_wire_slots(1)[0].cooldown_remaining, 0.);
        let events = world.step();
        let applied = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(crate::CombatEvent::BuffApplied { buff, .. })
                    if buff.kind == crate::SimBuffKind::HealingFlask =>
                {
                    Some(*buff)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(applied.len(), 1);
        assert_eq!(
            (
                applied[0].source,
                applied[0].target,
                applied[0].remaining_seconds
            ),
            (1, 1, 5.)
        );
        let rejoin = world
            .active_actor_buffs(1)
            .into_iter()
            .find(|b| b.kind == crate::SimBuffKind::HealingFlask)
            .unwrap();
        assert_eq!(rejoin.instance, applied[0].instance);
        assert_eq!(rejoin.remaining_seconds, 4.95);
    }

    #[test]
    fn injured_bot_activates_its_own_aral_starter_once() {
        let mut w = World::new(17, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.tick = w.match_prep_ticks().unwrap();
        w.entities.truncate(1);
        w.entities[0].bot = true;
        let tenth = 0.1 * w.entities.max_hp(0);
        w.entities.set_hp(0, tenth);
        let events = (0..100).flat_map(|_| w.step()).collect::<Vec<_>>();
        assert_eq!(
            events
                .iter()
                .filter(|ev| matches!(
                    ev,
                    Event::Item(ItemEvent::FlaskActivated {
                        actor: 1,
                        instance: 2000
                    })
                ))
                .count(),
            1
        );
        let activated = events
            .iter()
            .position(|event| matches!(event, Event::Item(ItemEvent::FlaskActivated { .. })))
            .unwrap();
        let healed = events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Heal {
                        source: 1,
                        target: 1,
                        ..
                    })
                )
            })
            .unwrap();
        assert!(activated < healed);
    }
    #[test]
    fn flask_uses_current_actor_slot_absorbs_actual_damage_and_finishes_with_a_full_pulse() {
        let mut w = World::new(9, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.shop.flask = Some(FlaskRule {
            duration: 100,
            cooldown: 2400,
            barrier: 115.,
            heal: 200.,
            energy_fraction: 0.3,
            barrier_per_level: 0.,
            heal_per_level: 0.,
        });
        w.entities.truncate(1);
        w.entities.set_position(0, Position { x: 60., y: 20. });
        {
            let mut v = w.entities.vitals(0);
            v.max_hp = 1000.;
            v.hp = 50.;
            v.energy = 0.;
            w.entities.set_vitals(0, v);
        }
        assert!(
            w.command(1, Command::ActivateHealingFlask { instance: 2001 })
                .is_err()
        );
        w.command(1, Command::ActivateHealingFlask { instance: 2000 })
            .unwrap();
        assert!(
            w.command(1, Command::ActivateHealingFlask { instance: 2000 })
                .is_err()
        );
        let mut events = Vec::new();
        w.hurt(2, 1, 0, 125., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(0), 40.);
        let restored: f32 = (0..101)
            .flat_map(|_| w.step())
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Heal {
                    source: 1,
                    target: 1,
                    amount,
                    ..
                }) => Some(amount),
                _ => None,
            })
            .sum();
        assert_eq!(restored, 17. * 12.);
        assert!(w.entities.energy(0) >= 0.3 * w.entities.max_energy(0));
        assert!(w.entities[0].item_stats.flask_ready > w.tick);
    }

    #[test]
    fn sprint_checks_held_instance_and_uses_server_cooldown_across_resale() {
        let mut w = World::new(5, 1);
        w.entities.set_gold(0, 2000);
        w.shop.sprint = Some(SprintRule {
            speed: 2.,
            duration: 40,
            cooldown: 3000,
        });
        std::sync::Arc::make_mut(&mut w.shop.offers)[SprintBoots as usize].boot_move = 0.3;
        std::sync::Arc::make_mut(&mut w.shop.offers)[SprintBoots as usize].refund = Some(150);
        let first = w.purchase(1, SprintBoots).unwrap().granted;
        let second = w.purchase(1, SprintBoots).unwrap().granted;
        assert_eq!(w.entities[0].item_stats.boot_speed, 0.3);
        assert!(w.activate_sprint_boots(2, first.instance).is_err());
        w.command(
            1,
            Command::ActivateSprintBoots {
                instance: first.instance,
            },
        )
        .unwrap();
        assert_eq!(w.entities[0].item_stats.sprint_until, 40);
        w.command(
            1,
            Command::Sell {
                instance: first.instance,
            },
        )
        .unwrap();
        assert_eq!(w.entities[0].item_stats.boot_speed, 0.3);
        assert!(w.activate_sprint_boots(1, second.instance).is_err());
        w.tick = 3000;
        assert!(w.activate_sprint_boots(1, first.instance).is_err());
        w.activate_sprint_boots(1, second.instance).unwrap();
        w.sell_item(1, second.instance).unwrap();
        assert_eq!(w.entities[0].item_stats.boot_speed, 0.);
    }

    #[test]
    fn hourglass_sale_snapshots_earned_fractional_coins_before_further_income() {
        // ARAL 00 #82978..82. The pre-sale balance is 1661.25, including
        // nine half-coin lane awards and a net three-quarter bounty.
        let mut world = World::new(5, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let held = world.purchase(3, Hourglass).unwrap().granted;
        world.scores[2].gold_income.assist_quarter_coins = 3;
        world.award_ambient_gold(2, 105);
        world.entities.set_gold(2, 1661);
        let sale = world.sell_item(3, held.instance).unwrap();
        assert_eq!((sale.refund, world.entities.gold(2)), (125, 1786));
        world.award_ambient_gold(2, 105);
        assert_eq!(sale.spendable_balance(), 1786.25);
    }

    #[test]
    fn sales_require_ownership_and_remove_the_instance_and_its_stats_once() {
        let mut w = World::new(5, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        std::sync::Arc::make_mut(&mut w.shop.offers)[Hourglass as usize].refund = Some(125);
        let receipt = w.purchase(1, Hourglass).unwrap();
        let held = receipt.granted;
        assert!(w.sell_item(2, held.instance).is_err());
        let balance = w.entities.gold(0);
        let sale = w.sell_item(1, held.instance).unwrap();
        assert_eq!(
            (sale.balance, sale.sold, sale.refund),
            (balance + 125, held, 125)
        );
        assert_eq!(w.entities[0].item_stats.cooldown, 0.);
        assert!(
            w.entities[0]
                .aral_inventory
                .as_ref()
                .unwrap()
                .slots()
                .iter()
                .flatten()
                .all(|s| s.instance != held.instance)
        );
        assert!(w.sell_item(1, held.instance).is_err());
        assert_eq!(w.entities.gold(0), balance + 125);
    }

    #[test]
    fn original_supplement_supplies_verified_nonflat_item_bonuses() {
        let data = GameData::builtin();
        // A legacy operator extension may supply the CFF0 attack-range column.
        // Neither the wire selector 18 nor Pulseweave's movement may read it.
        let mut mutated = GameData::default();
        mutated.items = data.items.clone();
        let pulse_row = mutated
            .items
            .iter_mut()
            .find(|r| r.id == Pulseweave.definition().name)
            .unwrap();
        pulse_row
            .other
            .get_mut("bonuses")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(serde_json::from_str(r#"{"stat_id":18,"value":123.0}"#).unwrap());
        let mutated_shop = Shop::load(&mutated).unwrap();
        assert_eq!(
            mutated_shop.offers[Pulseweave as usize].bonuses,
            vec![(Health, 600.), (MoveSpeedAmplifier, 0.08)]
        );
        let shop = Shop::load(data).unwrap();
        assert_eq!(shop.attacks, crate::items::attack_items::Rules::default());
        assert_eq!(shop.vision, crate::items::vision_devices::Rules::default());
        let catalog = data.item_catalog().unwrap();
        assert_eq!((catalog.items().len(), catalog.stores().len()), (94, 5));
        assert_eq!(
            catalog
                .item("Item_SprintBoots")
                .unwrap()
                .fixed_active_seconds(ItemActiveParameter::Cooldown.key()),
            Some(150.)
        );
        for (item, modifiers) in [
            (Pulseweave, vec![(Health, 600.), (MoveSpeedAmplifier, 0.08)]),
            (PiercingSpear, vec![(WeaponPower, 15.), (ArmorPierce, 0.1)]),
            (
                PiercingShard,
                vec![(CrystalPower, 20.), (ShieldPierce, 0.1)],
            ),
            (
                Bonesaw,
                vec![
                    (WeaponPower, 30.),
                    (AttackSpeed, 0.3),
                    (ArmorPierce, 0.1),
                    (ArmorPierce, 0.1),
                ],
            ),
            (
                BrokenMyth,
                vec![
                    (CrystalPower, 50.),
                    (ShieldPierce, 0.1),
                    (ShieldPierce, 0.35),
                ],
            ),
        ] {
            assert_eq!(shop.offers[item as usize].bonuses, modifiers);
        }
        assert_eq!(shop.sprint.unwrap().duration, 40);
        assert_eq!(shop.offers[Hourglass as usize].refund, Some(125));
        for (kind, refund) in [(BlazingSalvo, 350), (Stormcrown, 1200)] {
            assert_eq!(shop.offers[kind as usize].refund, Some(refund));
        }
        use halcyon_data::items::ItemStore;
        assert_eq!(OFFERS.len(), 80);
        for item in &OFFERS {
            let row = catalog.item(item.name).unwrap();
            assert!(row.cost_a.is_some_and(|cost| cost > 0));
            assert!(!row.buyable_in_stores.is_empty());
            assert_eq!(
                Some(item.kind.default_refund()),
                row.cost_b,
                "{}",
                item.name
            );
            assert_eq!(shop.offers[item.kind as usize].refund, row.cost_b);
            for (settings, store) in [
                (StoreSettings::Five, ItemStore::Standard5v5),
                (StoreSettings::Practice, ItemStore::Standard5v5),
                (StoreSettings::HalcyonFold, ItemStore::Standard3v3),
                (StoreSettings::BlitzStandard, ItemStore::Standard3v3),
                (StoreSettings::BlitzRevamp, ItemStore::Blitz3v3),
            ] {
                let allowed = item
                    .kind
                    .catalog_store_allows(Some(settings))
                    .expect("explicit store coverage for all 80 items");
                assert_eq!(
                    allowed,
                    row.buyable_in_stores.iter().any(|s| s == store.key()),
                    "{}",
                    item.name
                );
            }
        }
        assert_eq!(catalog.item("Item_ScoutTrap").unwrap().cost_b, Some(25));
        use halcyon_data::items::StoreSettings;
        for settings in [
            StoreSettings::Five,
            StoreSettings::Practice,
            StoreSettings::HalcyonFold,
            StoreSettings::BlitzStandard,
            StoreSettings::BlitzRevamp,
        ] {
            assert!(
                data.store_for_settings(settings.key())
                    .is_some_and(|items| !items.is_empty())
            );
        }

        for (kind, stat, value) in [
            (SwiftShooter, 15, 0.1),
            (Hourglass, 25, 0.075),
            (EnergyBattery, 3, 1.5),
            (MinionsFoot, 30, 0.1),
            (MinionsFoot, 31, 0.05),
        ] {
            assert_eq!(
                data.supplemental_item_bonus(kind.definition().name, stat),
                Some(value)
            );
            assert!(
                shop.offers[kind as usize]
                    .bonuses
                    .iter()
                    .any(|&(id, v)| id as u8 == stat && v == value)
            );
        }
    }

    #[test]
    fn upgraded_components_remove_their_loaded_attack_speed_exactly_once() {
        let mut world = World::new(37, 1);
        let actor = world.entities[0].id;
        world.entities.set_gold(0, 10_000);
        std::sync::Arc::make_mut(&mut world.shop.offers)[SwiftShooter as usize].bonuses =
            vec![(AttackSpeed, 0.125)];
        std::sync::Arc::make_mut(&mut world.shop.offers)[BlazingSalvo as usize].bonuses =
            vec![(AttackSpeed, 0.375)];
        let before = world.entities[0].item_stats.attack_speed;
        let component = world.purchase(actor, SwiftShooter).unwrap();
        assert_eq!(world.entities[0].item_stats.attack_speed, before + 0.125);
        let upgrade = world.purchase(actor, BlazingSalvo).unwrap();
        assert_eq!(upgrade.consumed, [component.granted]);
        assert_eq!(world.entities[0].item_stats.attack_speed, before + 0.375);
        assert_eq!(
            world.item_bonuses(BlazingSalvo).collect::<Vec<_>>(),
            [(15, 0.375)]
        );
    }

    #[test]
    fn blitz_stores_apply_native_membership_and_rooks_decree_price() {
        use halcyon_data::items::StoreSettings;

        let data = GameData::builtin();
        for (store, infusions) in [
            (StoreSettings::BlitzStandard, true),
            (StoreSettings::BlitzRevamp, false),
        ] {
            let mut world = World::from_data(1, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
            if infusions {
                world.use_blitz().unwrap();
            } else {
                world
                    .use_blitz_variant(crate::map_blitz::BlitzVariant::Revamp)
                    .unwrap();
            }
            world.use_catalog_store(store);
            world.use_item_store(data.store_for_settings(store.key()).unwrap());
            assert_eq!(world.purchase(1, RooksDecree).unwrap().paid, 2_000);
            assert_eq!(world.purchase(1, WeaponInfusion).is_ok(), infusions);
        }
    }

    #[test]
    fn standard_store_filters_supported_solo_purchases_before_consuming_anything() {
        let names = [
            WeaponBlade.definition().name.to_owned(),
            "Item_Cheater".to_owned(),
        ]
        .into();
        let mut world = World::new(1, 1);
        world.use_solo_mid_lane().unwrap();
        world.shop.set_standard_5v5(&names);
        world.entities.set_gold(0, 20_000);
        let id = world.entities[0].id;
        let blade = world.purchase(id, WeaponBlade).unwrap();
        let balance = world.entities.gold(0);
        assert_eq!(world.try_purchase(id, HeavySteel), Err("item unavailable"));
        assert_eq!(world.entities[0].inventory, [blade.granted]);
        assert_eq!(world.entities.gold(0), balance);
        world.shop.set_standard_5v5(&Default::default());
        assert_eq!(world.try_purchase(id, WeaponBlade), Err("item unavailable"));
        for aral in [false, true] {
            let mut other = World::new(2, if aral { 6 } else { 1 });
            if aral {
                other.use_six_human_roster().unwrap();
                other.use_aral_lane().unwrap();
            } else {
                other.use_solo_mid_lane().unwrap();
            }
            if aral {
                other.shop.set_standard_5v5(&Default::default());
            }
            let actor = other.entities[0].id;
            assert!(other.purchase(actor, WeaponBlade).is_ok());
        }
    }

    #[test]
    fn expanded_catalog_trades_owned_components_and_enforces_store_membership() {
        use halcyon_data::items::StoreSettings;
        let mut world = World::new(1, 1);
        world.entities.set_gold(0, 10_000);
        world.use_catalog_store(StoreSettings::Five);
        assert_eq!(world.purchase(1, ScoutTrap), Err("item unavailable"));
        let scout = world.purchase(1, FlareLoader).unwrap();
        let tuff = world.purchase(1, ScoutTuff).unwrap();
        assert_eq!((scout.paid, tuff.paid), (300, 200));
        assert_eq!(tuff.consumed, vec![scout.granted]);
        let pak = world.purchase(1, ScoutPak).unwrap();
        let full = world.purchase(1, SuperScout2000).unwrap();
        assert_eq!((pak.paid, full.paid), (500, 1000));
        assert_eq!(full.consumed, vec![tuff.granted, pak.granted]);
        assert!(world.sell_item(1, tuff.granted.instance).is_err());
        assert_eq!(
            world.sell_item(1, full.granted.instance).unwrap().refund,
            1000
        );
        assert!(world.sell_item(1, full.granted.instance).is_err());
        world.use_catalog_store(StoreSettings::HalcyonFold);
        assert_eq!(world.purchase(1, FlareLoader), Err("item unavailable"));
        let trap = world.purchase(1, ScoutTrap).unwrap();
        assert_eq!(
            world.sell_item(1, trap.granted.instance).unwrap().refund,
            25
        );
        assert_eq!(BasicItem::from_template(549), None);
    }

    #[test]
    fn every_recorded_supported_recipe_debits_and_consumes_the_correct_instances() {
        for (index, definition) in OFFERS.iter().enumerate() {
            assert_eq!(definition.kind as usize, index);
            assert_eq!(
                BasicItem::from_template(definition.template),
                Some(definition.kind)
            );
        }
        let profiles: &[(u32, u32, &[u32])] = &[
            (458, 300, &[]),
            (459, 300, &[]),
            (460, 300, &[]),
            (461, 350, &[458]),
            (461, 650, &[]),
            (462, 350, &[459]),
            (462, 650, &[]),
            (463, 400, &[460]),
            (463, 700, &[]),
            (464, 1300, &[461, 505]),
            (464, 2150, &[461, 458]),
            (464, 2500, &[458, 458]),
            (464, 2800, &[458]),
            (464, 3100, &[]),
            (465, 1300, &[462, 512]),
            (465, 1650, &[459, 512]),
            (465, 1950, &[512]),
            (465, 2400, &[459, 459]),
            (465, 3000, &[]),
            (467, 300, &[]),
            (469, 300, &[]),
            (470, 750, &[]),
            (471, 1900, &[]),
            (472, 300, &[]),
            (473, 250, &[]),
            (474, 400, &[472]),
            (474, 700, &[]),
            (475, 800, &[]),
            (476, 1600, &[475]),
            (476, 2100, &[472]),
            (477, 300, &[]),
            (478, 350, &[477]),
            (478, 650, &[]),
            (479, 850, &[505, 500]),
            (479, 1350, &[505, 499]),
            (479, 2000, &[500]),
            (479, 2800, &[]),
            (485, 400, &[467]),
            (485, 700, &[]),
            (486, 1350, &[512, 459]),
            (486, 2700, &[]),
            (487, 500, &[538, 504]),
            (487, 700, &[469, 501, 504]),
            (488, 1300, &[485]),
            (489, 1100, &[477]),
            (490, 50, &[478, 474]),
            (490, 800, &[477, 472]),
            (490, 1100, &[472]),
            (490, 1100, &[477]),
            (490, 1400, &[]),
            (492, 2600, &[]),
            (497, 950, &[478]),
            (497, 1300, &[477]),
            (497, 1600, &[]),
            (498, 1700, &[]),
            (499, 300, &[]),
            (500, 500, &[499]),
            (500, 800, &[]),
            (501, 300, &[]),
            (502, 750, &[]),
            (504, 500, &[467]),
            (504, 800, &[]),
            (505, 850, &[458]),
            (505, 1150, &[]),
            (507, 1250, &[505, 460]),
            (507, 2700, &[]),
            (509, 1750, &[512]),
            (509, 1800, &[463, 459]),
            (509, 2800, &[]),
            (511, 1900, &[474]),
            (511, 2300, &[459]),
            (512, 750, &[459]),
            (512, 1050, &[]),
            (513, 600, &[]),
            (516, 1500, &[518]),
            (518, 600, &[]),
            (519, 1000, &[513, 475]),
            (520, 1950, &[500]),
            (522, 1000, &[512, 462]),
            (522, 2100, &[459, 459]),
            (522, 2700, &[]),
            (523, 2350, &[462]),
            (523, 3000, &[]),
            (524, 2800, &[]),
            (525, 1050, &[502, 469]),
            (525, 2100, &[]),
            (538, 500, &[469]),
            (538, 800, &[]),
            (539, 1150, &[502]),
            (539, 1200, &[485]),
            (539, 1600, &[501]),
            (506, 900, &[]),
            (510, 900, &[]),
            (482, 2900, &[]),
            (482, 2200, &[463]),
            (482, 2600, &[460]),
            (496, 2900, &[]),
            (496, 1950, &[459, 462]),
            (533, 2000, &[]),
            (537, 250, &[]),
            (483, 75, &[]),
            (521, 2200, &[]),
            (521, 750, &[468, 475]),
            (521, 1300, &[468, 473]),
            (950, 50, &[]),
        ];
        for &(template, debit, parts) in profiles {
            let mut w = World::new(7, 6);
            w.entities.set_position(0, base(0));
            w.entities.set_gold(0, 10_000);
            // Buy finished branches first so acquiring one never consumes
            // a separately held leaf from the captured pre-purchase inventory.
            let mut order: Vec<_> = parts
                .iter()
                .enumerate()
                .map(|(i, &key)| (i, BasicItem::from_template(key).unwrap()))
                .collect();
            order.sort_by_key(|&(_, part)| std::cmp::Reverse(w.acquisition_value(part)));
            let mut held: Vec<_> = order
                .into_iter()
                .map(|(i, part)| (i, w.purchase(1, part).unwrap().granted))
                .collect();
            held.sort_by_key(|&(i, _)| i);
            let owned: Vec<_> = held.into_iter().map(|(_, item)| item).collect();
            let item = BasicItem::from_template(template).unwrap();
            let original_inventory = w.entities[0].inventory.clone();
            w.entities.set_gold(0, debit - 1);
            assert!(w.purchase(1, item).is_err(), "template {template}");
            assert_eq!(w.entities[0].inventory, original_inventory);
            w.entities.set_gold(0, debit);
            let result = w.purchase(1, item).unwrap();
            assert_eq!(result.paid, debit, "template {template}");
            assert_eq!(result.consumed, owned, "template {template}");
            assert_eq!(w.entities[0].inventory, [result.granted]);
            assert_eq!(w.entities.gold(0), 0);
        }
    }

    #[test]
    fn penetration_bypasses_only_its_damage_school_and_speed_amp_changes_distance() {
        let mut w = World::new(3, 10);
        w.entities.set_position(0, base(0));
        w.entities.set_gold(0, 10_000);
        let shard = w.purchase(1, PiercingShard).unwrap();
        let myth = w.purchase(1, BrokenMyth).unwrap();
        assert_eq!(myth.consumed, [shard.granted]);
        assert!((w.entities[0].item_stats.shield_pierce - 0.45).abs() < 0.00001);
        assert_eq!(w.entities[0].item_stats.armor_pierce, 0.);
        let spear = w.purchase(1, PiercingSpear).unwrap();
        let saw = w.purchase(1, Bonesaw).unwrap();
        assert_eq!(saw.consumed, [spear.granted]);
        assert!((w.entities[0].item_stats.armor_pierce - 0.2).abs() < 0.00001);
        assert_eq!(mitigated(100., 100., 0.2), 60.);
        assert_eq!(mitigated(100., 100., 0.45), 72.5);

        w.entities.set_position(1, Position { x: 4., y: 0. });
        let weapon = w.entities[0].weapon_power();
        let armor = w.entities[1].armor();
        let expected = weapon * (100. + armor * 0.2) / (100. + armor);
        w.command(1, Command::Attack(2)).unwrap();
        assert!((0..15).flat_map(|_| w.step()).any(|event| matches!(event,
            Event::Combat(CombatEvent::Damage { source: 1, target: 2, amount, .. }) if (amount-expected).abs()<0.001)));

        let mut slow = World::new(9, 10);
        let mut fast = World::new(9, 10);
        fast.entities.set_gold(0, 2000);
        fast.purchase(1, Pulseweave).unwrap();
        let origin = slow.entities.position(0);
        let dest = Position {
            x: origin.x + 5.,
            y: origin.y,
        };
        for world in [&mut slow, &mut fast] {
            world.command(1, Command::MoveTo(dest)).unwrap();
            world.step();
        }
        let ordinary = origin.dist(slow.entities.position(0));
        assert!(ordinary > 0.);
        assert!((origin.dist(fast.entities.position(0)) - ordinary * 1.08).abs() < 0.00001);
    }

    #[test]
    fn crit_recipes_credit_components_and_replace_their_modifiers() {
        let mut w = World::new(7, 10);
        w.entities.set_gold(0, 20_000);
        let foot = w.purchase(1, MinionsFoot).unwrap();
        let lucky = w.purchase(1, LuckyStrike).unwrap();
        assert_eq!((foot.paid, lucky.paid), (300, 600));
        assert_eq!(lucky.consumed, [foot.granted]);
        let sins = w.purchase(1, SixSins).unwrap();
        let monocle = w.purchase(1, TyrantsMonocle).unwrap();
        assert_eq!(monocle.consumed, [sins.granted, lucky.granted]);
        assert_eq!(monocle.paid, 1350);
        assert_eq!(w.entities[0].item_stats.crit_chance, 0.35);
        assert_eq!(w.entities[0].item_stats.crit_damage, 0.15);
        assert_eq!(w.purchase(1, LuckyStrike).unwrap().paid, 900);
        assert_eq!(w.purchase(1, TyrantsMonocle).unwrap().paid, 2000);
        assert_eq!(w.purchase(1, TyrantsMonocle).unwrap().paid, 2900);
        let stats = w.entities[0].item_stats;
        assert!(stats.crit_chance > 1.);
        for mut seed in 0..64 {
            assert!((weapon_multiplier(&mut seed, stats) - 1.95).abs() < 1e-5);
        }
    }

    #[test]
    fn critical_roll_is_seeded_and_only_drawn_on_a_released_hero_weapon_attack() {
        let run = |seed: u64, retire: bool| {
            let mut w = World::new(seed, 10);
            w.entities.set_gold(0, 2900);
            w.purchase(1, TyrantsMonocle).unwrap();
            let pos = Position { x: 0., y: 0. };
            w.entities.set_position(0, pos);
            w.entities.set_position(1, Position { x: 4., y: 0. });
            w.entities[0].stats.range = 6.;
            w.entities[1].stats.armor = 0.;
            w.command(1, Command::Attack(2)).unwrap();
            w.step();
            w.command(1, Command::Stop).unwrap();
            for _ in 0..5 {
                w.step();
            }
            assert_eq!(w.crit_rng, seed);
            w.command(1, Command::Attack(2)).unwrap();
            let raw = w.entities[0].stats.weapon;
            let mut expected_state = seed;
            let expected = raw * weapon_multiplier(&mut expected_state, w.entities[0].item_stats);
            while !w.step().iter().any(|v| {
                matches!(
                    v,
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    })
                )
            }) {
                assert_eq!(w.crit_rng, seed);
                assert!(w.tick < 20);
            }
            assert_eq!(w.crit_rng, expected_state);
            w.command(1, Command::Stop).unwrap();
            if retire {
                w.entities.set_hp(1, 0.);
                w.entities.set_respawn(1, u64::MAX);
            }
            let hits: Vec<_> = (0..10)
                .flat_map(|_| w.step())
                .filter_map(|v| match v {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        ..
                    }) => Some(amount),
                    _ => None,
                })
                .collect();
            if retire {
                assert!(hits.is_empty());
            } else {
                assert_eq!(hits.len(), 1);
                assert!((hits[0] - expected).abs() < 0.001);
            }
            assert_eq!(w.crit_rng, expected_state);
            expected > raw
        };
        assert_eq!(run(3, false), run(3, true));
        assert_ne!(run(3, false), run(0, false));
    }

    #[test]
    fn ardan_converts_bonus_energy_and_regeneration_to_crystal_power() {
        let data = GameData::builtin();
        let mut world = World::from_data(3, 2, data).unwrap();
        world.select_hero(0, "Ardan", data).unwrap();
        world.entities.set_position(0, base(0));
        world.entities.set_gold(0, 1000);
        let source = world.entities[0].id;
        let battery = world.purchase(source, EnergyBattery).unwrap();
        assert_eq!(world.entities[0].item_stats.crystal, 5.75);
        world.sell_item(source, battery.granted.instance).unwrap();
        assert_eq!(world.entities[0].item_stats.crystal, 0.);
    }

    #[test]
    fn bought_crystal_power_contributes_the_published_karas_basic_ratio() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.select_hero(0, "Karas", data).unwrap();
        world.entities[0].bot = false;
        world.entities[1].bot = false;
        world.entities.set_position(0, base(0));
        world.entities.set_position(1, Position { x: 4., y: 0. });
        world.entities.set_gold(0, 300);
        world.purchase(1, CrystalBit).unwrap();
        let expected = (70. + 15. * 0.6) * 100. / (100. + world.entities[1].stats.shield);

        world.command(1, Command::Attack(2)).unwrap();
        let applied = (0..30).flat_map(|_| world.step()).any(|event| {
            matches!(event, Event::Combat(CombatEvent::Damage {
                source: 1, target: 2, amount, ..
            }) if (amount - expected).abs() < 0.001)
        });
        assert!(applied);
    }

    #[test]
    fn archived_aral_build_consumes_exact_components_and_preserves_balance_on_failure() {
        let mut world = World::new(4, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        assert_eq!(
            world.player_score(1).unwrap().gold_income.starting_balance,
            2000
        );
        let bit = world.purchase(1, CrystalBit).unwrap();
        let swift = world.purchase(1, SwiftShooter).unwrap();
        let boots = world.purchase(1, SprintBoots).unwrap();
        let salvo = world.purchase(1, BlazingSalvo).unwrap();
        assert_eq!(
            [bit.paid, swift.paid, boots.paid, salvo.paid],
            [300, 300, 300, 400]
        );
        assert_eq!(salvo.consumed, [swift.granted]);
        assert_eq!(world.entities.gold(0), 700);
        let inventory = world.entities[0].inventory.clone();
        let next = world.next_item;
        assert!(world.purchase(1, AlternatingCurrent).is_err());
        assert_eq!(world.entities[0].inventory, inventory);
        assert_eq!(world.next_item, next);
        assert_eq!(world.entities.gold(0), 700);
        world.entities.set_hp(1, 0.);
        world.entities.set_respawn(1, u64::MAX);
        let before = world.entities.gold(1);
        while world.entities.gold(0) < 2150 {
            world.step();
        }
        assert_eq!(world.entities.gold(0), 2155);
        assert_eq!(world.entities.gold(1) - before, 1455);
        assert_eq!(
            world.player_score(1).unwrap().gold_income.passive_awards,
            1455
        );
        let current = world.purchase(1, AlternatingCurrent).unwrap();
        assert_eq!(current.paid, 1800);
        assert_eq!(current.consumed, [salvo.granted, bit.granted]);
        assert_eq!(world.entities[0].item_stats.crystal, 45.);
        assert_eq!(world.entities[0].item_stats.attack_speed, 0.4);
        assert_eq!(world.acquisition_value(AlternatingCurrent), 2800);
        let hp = world.entities.max_hp(0);
        let travel = world.purchase(1, TravelBoots).unwrap();
        assert_eq!(travel.paid, 350);
        assert_eq!(travel.consumed, [boots.granted]);
        assert_eq!(world.entities.max_hp(0), hp + 100.);
        assert_eq!(
            world.entities[0].inventory,
            [current.granted, travel.granted]
        );
        assert_eq!(world.entities.gold(0), 5);
    }

    #[test]
    fn direct_and_partial_recipes_apply_measured_modifiers_and_shop_constraints() {
        let mut w = World::new(4, 1);
        w.entities.set_position(0, base(0));
        w.entities.set_gold(0, 20000);
        let banner = w.purchase(1, StormguardBanner).unwrap();
        assert_eq!(banner.paid, 600);
        assert_eq!(w.entities.bonus_hp(0), 150.);
        let chrono = w.purchase(1, Chronograph).unwrap();
        assert_eq!(chrono.paid, 800);
        assert_eq!(w.entities[0].item_stats.cooldown, 0.15);
        assert_eq!(w.entities[0].item_stats.energy_regen, 0.75);
        let glass = w.purchase(1, Hourglass).unwrap();
        let upgraded = w.purchase(1, Chronograph).unwrap();
        assert_eq!(upgraded.paid, 550);
        assert_eq!(upgraded.consumed, [glass.granted]);
        assert_eq!(w.entities[0].item_stats.cooldown, 0.3);
        assert_eq!(w.entities[0].item_stats.energy_regen, 1.5);
        let swift = w.purchase(1, SwiftShooter).unwrap();
        let bit = w.purchase(1, CrystalBit).unwrap();
        w.purchase(1, WeaponBlade).unwrap();
        assert!(w.purchase(1, SprintBoots).is_err());
        let current = w.purchase(1, AlternatingCurrent).unwrap();
        assert_eq!(current.paid, 2200);
        assert_eq!(current.consumed, [swift.granted, bit.granted]);
        assert_eq!(w.entities[0].inventory.len(), 5);
        w.entities.set_position(0, base(1));
        let before = w.entities.gold(0);
        assert!(w.purchase(1, SprintBoots).is_err());
        assert_eq!(w.entities.gold(0), before);
    }

    #[test]
    fn bot_receipt_and_exact_component_instances_survive_duplicate_templates() {
        let mut world = World::new(4, 1);
        for idx in 0..10 {
            let team = world.entities[idx].team;
            world.entities.set_position(idx, base(team));
            world.entities.set_gold(idx, 3000);
        }
        let blade = BasicItem::WeaponBlade;
        let first = world.purchase(1, blade).unwrap();
        let second = world.purchase(1, blade).unwrap();
        let upgrade = world.purchase(1, BasicItem::HeavySteel).unwrap();
        assert_eq!(upgrade.consumed, [first.granted]);
        assert_eq!(upgrade.paid, 850);
        assert_eq!(
            world.entities[0].inventory,
            [second.granted, upgrade.granted]
        );
        let receipt = (0..10)
            .flat_map(|_| world.step())
            .find_map(|event| match event {
                Event::Item(ItemEvent::Purchase(receipt)) => Some(receipt),
                _ => None,
            })
            .unwrap();
        let actor = &world.entities[world.index(receipt.actor).unwrap()];
        assert!(actor.bot && actor.inventory.contains(&receipt.granted));
        assert!(receipt.granted.instance > upgrade.granted.instance);
        assert_eq!(receipt.paid, 300);
    }

    #[test]
    fn lethal_awards_match_actual_balance_changes_once() {
        let mut w = World::new(2, 1);
        let pos = base(0);
        let target = w.spawn(1, Kind::Minion, 0, pos, false);
        let idx = w.index(target).unwrap();
        w.entities.set_position(0, pos);
        w.entities.set_position(2, pos);
        let before: Vec<_> = (0..10).map(|i| w.entities.gold(i)).collect();
        let mut events = vec![];
        w.hurt(1, 0, idx, 1., DamageSchool::Weapon, &mut events);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Progression(ProgressionEvent::GoldAward { .. })))
        );
        w.hurt(1, 0, idx, 100000., DamageSchool::Weapon, &mut events);
        let count = events.len();
        w.hurt(1, 0, idx, 100000., DamageSchool::Weapon, &mut events);
        assert_eq!(count, events.len());
        for (i, (e, old)) in w.entities.iter().take(10).zip(before).enumerate() {
            let delta = w.entities.gold(i) - old;
            let income = w.player_score(e.id).unwrap().gold_income;
            assert_eq!(income.starting_balance, old);
            assert_eq!(income.passive_awards, 0);
            assert_eq!(
                income.last_hit_bounties,
                if e.id == 1 { u64::from(delta) } else { 0 }
            );
            assert_eq!(
                income.lane_proximity_awards,
                if e.id != 1 { u64::from(delta) } else { 0 }
            );
            let awards: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::Progression(ProgressionEvent::GoldAward { id, amount, .. })
                        if *id == e.id =>
                    {
                        Some(*amount)
                    }
                    _ => None,
                })
                .collect();
            if delta > 0 {
                assert_eq!(awards, [delta]);
            } else {
                assert!(awards.is_empty());
            }
        }
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Progression(ProgressionEvent::GoldAward { id: 3, .. })
        )));
    }
    #[test]
    fn observed_tier_two_upgrades_consume_one_blade_or_charge_full_price() {
        for (item, upgrade, bonus) in [
            (BasicItem::HeavySteel, 850, 45.),
            (BasicItem::SixSins, 350, 25.),
        ] {
            let mut w = World::new(4, 1);
            w.entities.set_position(0, base(0));
            let start = w.entities[0].stats.weapon;
            w.entities.set_gold(0, upgrade + 300);
            w.command(1, Command::Buy(item)).unwrap();
            assert_eq!(w.entities.gold(0), 0);
            assert_eq!(w.entities[0].stats.weapon, start + bonus);
            {
                let h = &mut w.entities[0];
                h.inventory = (0..5)
                    .map(|instance| HeldItem {
                        kind: BasicItem::LightArmor,
                        instance,
                    })
                    .collect();
                h.stats.weapon = start;
            }
            w.entities.set_gold(0, 300);
            w.command(1, Command::Buy(BasicItem::WeaponBlade)).unwrap();
            w.entities.set_gold(0, upgrade - 1);
            assert!(w.command(1, Command::Buy(item)).is_err());
            assert_eq!(
                w.entities[0].inventory.last().map(|held| held.kind),
                Some(BasicItem::WeaponBlade)
            );
            w.entities.set_gold(0, upgrade);
            w.command(1, Command::Buy(item)).unwrap();
            assert_eq!(w.entities[0].inventory.len(), 6);
            assert_eq!(w.entities[0].inventory.last().map(|v| v.kind), Some(item));
            assert_eq!(w.entities.gold(0), 0);
            assert_eq!(w.entities[0].stats.weapon, start + bonus);
        }
    }

    #[test]
    fn item_upgrade_applies_component_removal_before_grant_matching_sequential_041c() {
        fn client_041c_step(current: f32, max: f32, delta: f32) -> (f32, f32) {
            let next_max = max + delta;
            let next_current = if delta <= 0. {
                current.min(next_max).max(0.)
            } else if current > 0. && max > 0. {
                current + current * (delta / max)
            } else {
                current
            };
            (next_current, next_max)
        }

        // HP upgrade: Oakheart (+150 HP) -> Flaregun (+300 HP) while partially damaged.
        let mut w = World::new(4, 1);
        w.entities.set_position(0, base(0));
        w.entities.set_gold(0, 10_000);
        let oak = w.purchase(1, BasicItem::Oakheart).unwrap();
        let old_max_hp = w.entities.max_hp(0);
        let start_hp = old_max_hp - 250.;
        w.entities.set_hp(0, start_hp);

        let flaregun = w.purchase(1, BasicItem::Flaregun).unwrap();
        assert_eq!(flaregun.consumed, [oak.granted]);

        let (after_remove_hp, after_remove_max_hp) = client_041c_step(start_hp, old_max_hp, -150.);
        let (expected_hp, expected_max_hp) =
            client_041c_step(after_remove_hp, after_remove_max_hp, 300.);
        let single_net_hp = start_hp + start_hp * (150. / old_max_hp);
        assert!(
            (expected_hp - single_net_hp).abs() > 1.,
            "test setup must distinguish split -150/+300 from net +150"
        );
        assert!((w.entities.max_hp(0) - expected_max_hp).abs() < 1e-4);
        assert!((w.entities.hp(0) - expected_hp).abs() < 1e-4);

        // Energy upgrade: EnergyBattery (+100 Energy) -> VoidBattery (+250 Energy) while partially spent.
        let battery = w.purchase(1, BasicItem::EnergyBattery).unwrap();
        let old_max_energy = w.entities.max_energy(0);
        let start_energy = old_max_energy - 150.;
        w.entities.set_energy(0, start_energy);

        let void_battery = w.purchase(1, BasicItem::VoidBattery).unwrap();
        assert_eq!(void_battery.consumed, [battery.granted]);

        let (after_remove_e, after_remove_max_e) =
            client_041c_step(start_energy, old_max_energy, -100.);
        let (expected_e, expected_max_e) =
            client_041c_step(after_remove_e, after_remove_max_e, 250.);
        let single_net_e = start_energy + start_energy * (150. / old_max_energy);
        assert!(
            (expected_e - single_net_e).abs() > 1.,
            "test setup must distinguish split -100/+250 from net +150"
        );
        assert!((w.entities.max_energy(0) - expected_max_e).abs() < 1e-4);
        assert!((w.entities.energy(0) - expected_e).abs() < 1e-4);

        // Multi-component HP upgrade where removal clamps current HP before the grant scales it.
        let mut w2 = World::new(4, 1);
        w2.entities.set_position(0, base(0));
        w2.entities.set_gold(0, 10_000);
        let reflex = w2.purchase(1, BasicItem::ReflexBlock).unwrap(); // +150 HP
        let dragon = w2.purchase(1, BasicItem::Dragonheart).unwrap(); // +350 HP
        let old_max = w2.entities.max_hp(0);
        let start = old_max - 50.;
        w2.entities.set_hp(0, start);

        let crucible = w2.purchase(1, BasicItem::Crucible).unwrap(); // +550 HP
        assert_eq!(crucible.consumed, [reflex.granted, dragon.granted]);

        let (hp1, max1) = client_041c_step(start, old_max, -150.);
        let (hp2, max2) = client_041c_step(hp1, max1, -350.);
        let (exp_hp, exp_max) = client_041c_step(hp2, max2, 550.);
        assert!((w2.entities.max_hp(0) - exp_max).abs() < 1e-4);
        assert!((w2.entities.hp(0) - exp_hp).abs() < 1e-4);
    }
}
