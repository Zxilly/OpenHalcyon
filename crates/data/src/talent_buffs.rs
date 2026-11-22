//! Authoritative mapping between published Blitz talent identifiers and `*KindredBuffs*`
//! definition IDs, plus wire slot-order and `TalentComponent` hash helpers.

use crate::EntityTemplate;

/// Sorted `(talent_id, buff_name, kindred_buff_def_id)` entries for all 189 talents.
const TALENT_BUFF_ENTRIES: &[(&str, &str, u16)] = &[
    (
        "Talent_Adagio_AvengingWrath",
        "Buff_Adagio_Talent_AvengingWrath",
        393,
    ),
    (
        "Talent_Adagio_GiftOfLife",
        "Buff_Adagio_Talent_GiftOfLife",
        394,
    ),
    (
        "Talent_Adagio_HealingVerse",
        "Buff_Adagio_Talent_HealingVerse",
        395,
    ),
    (
        "Talent_Alpha_Acceleration",
        "Buff_Alpha_Talent_Acceleration",
        695,
    ),
    (
        "Talent_Alpha_CoreOverclock",
        "Buff_Alpha_Talent_CoreOverclock",
        698,
    ),
    ("Talent_Alpha_PrimeTime", "Buff_Alpha_Talent_PrimeTime", 696),
    ("Talent_Amael_TalentA", "Buff_Amael_Talent_TalentA", 1368),
    ("Talent_Amael_TalentB", "Buff_Amael_Talent_TalentB", 1369),
    ("Talent_Amael_TalentC", "Buff_Amael_Talent_TalentC", 1370),
    ("Talent_Anka_TalentA", "Buff_Anka_Talent_TalentA", 1105),
    ("Talent_Anka_TalentB", "Buff_Anka_Talent_TalentB", 1106),
    ("Talent_Anka_TalentC", "Buff_Anka_Talent_TalentC", 1107),
    (
        "Talent_Ardan_HeavyHitter",
        "Buff_Ardan_Talent_HeavyHitter",
        525,
    ),
    (
        "Talent_Ardan_KnockoutPunch",
        "Buff_Ardan_Talent_KnockoutPunch",
        523,
    ),
    (
        "Talent_Ardan_Vanguardian",
        "Buff_Ardan_Talent_Vanguardian",
        524,
    ),
    (
        "Talent_Baptiste_ArmyOfSouls",
        "Buff_Baptiste_Talent_ArmyOfSouls",
        946,
    ),
    (
        "Talent_Baptiste_BadBadMojo",
        "Buff_Baptiste_Talent_BadBadMojo",
        945,
    ),
    (
        "Talent_Baptiste_TheReaper",
        "Buff_Baptiste_Talent_TheReaper",
        944,
    ),
    (
        "Talent_Baron_EndlessMortars",
        "Buff_Baron_Talent_EndlessMortars",
        597,
    ),
    (
        "Talent_Baron_TrionCannon",
        "Buff_Baron_Talent_TrionCannon",
        598,
    ),
    ("Talent_Baron_TurboJets", "Buff_Baron_Talent_TurboJets", 599),
    (
        "Talent_Blackfeather_Elusiveness",
        "Buff_Blackfeather_Talent_Elusiveness",
        651,
    ),
    (
        "Talent_Blackfeather_HummingbirdHeart",
        "Buff_Blackfeather_Talent_HummingbirdHeart",
        650,
    ),
    (
        "Talent_Blackfeather_PointGuard",
        "Buff_Blackfeather_Talent_PointGuard",
        649,
    ),
    ("Talent_BonusAttackRange", "Buff_Talent_BonusAttackRange", 1),
    ("Talent_BonusAttackSpeed", "Buff_Talent_BonusAttackSpeed", 4),
    (
        "Talent_BonusAttackSpeedCooldown",
        "Buff_Talent_BonusAttackSpeedCooldown",
        16,
    ),
    ("Talent_BonusCooldown", "Buff_Talent_BonusCooldown", 3),
    ("Talent_BonusCritChance", "Buff_Talent_BonusCritChance", 10),
    (
        "Talent_BonusCritChanceDamage",
        "Buff_Talent_BonusCritChanceDamage",
        12,
    ),
    ("Talent_BonusCritDamage", "Buff_Talent_BonusCritDamage", 11),
    ("Talent_BonusCrystal", "Buff_Talent_BonusCrystal", 7),
    (
        "Talent_BonusCrystalPierce",
        "Buff_Talent_BonusCrystalPierce",
        9,
    ),
    (
        "Talent_BonusCrystalVamp",
        "Buff_Talent_BonusCrystalVamp",
        14,
    ),
    (
        "Talent_BonusDamageAttackSpeed",
        "Buff_Talent_BonusDamageAttackSpeed",
        5,
    ),
    ("Talent_BonusDefense", "Buff_Talent_BonusDefense", 2),
    (
        "Talent_BonusMovementSpeed",
        "Buff_Talent_BonusMovementSpeed",
        0,
    ),
    ("Talent_BonusRegen", "Buff_Talent_BonusRegen", 15),
    ("Talent_BonusWeapon", "Buff_Talent_BonusWeapon", 6),
    (
        "Talent_BonusWeaponPierce",
        "Buff_Talent_BonusWeaponPierce",
        8,
    ),
    ("Talent_BonusWeaponVamp", "Buff_Talent_BonusWeaponVamp", 13),
    ("Talent_Caine_TalentA", "Buff_Caine_Talent_TalentA", 1218),
    ("Talent_Caine_TalentB", "Buff_Caine_Talent_TalentB", 1219),
    ("Talent_Caine_TalentC", "Buff_Caine_Talent_TalentC", 1220),
    (
        "Talent_Catherine_AdvancingGuard",
        "Buff_Catherine_Talent_AdvancingGuard",
        375,
    ),
    (
        "Talent_Catherine_QuickPursuit",
        "Buff_Catherine_Talent_QuickPursuit",
        376,
    ),
    (
        "Talent_Catherine_Shockwave",
        "Buff_Catherine_Talent_Shockwave",
        377,
    ),
    (
        "Talent_Celeste_CoreLeafClover",
        "Buff_Celeste_Talent_CoreLeafClover",
        538,
    ),
    (
        "Talent_Celeste_GalaxyCollapse",
        "Buff_Celeste_Talent_GalaxyCollapse",
        540,
    ),
    (
        "Talent_Celeste_YoungStar",
        "Buff_Celeste_Talent_YoungStar",
        541,
    ),
    (
        "Talent_Churnwalker_TalentA",
        "Buff_Churnwalker_Talent_TalentA",
        787,
    ),
    (
        "Talent_Churnwalker_TalentB",
        "Buff_Churnwalker_Talent_TalentB",
        788,
    ),
    (
        "Talent_Churnwalker_TalentC",
        "Buff_Churnwalker_Talent_TalentC",
        789,
    ),
    (
        "Talent_Flicker_BindingDust",
        "Buff_Flicker_Talent_BindingDust",
        803,
    ),
    (
        "Talent_Flicker_FairyHealing",
        "Buff_Flicker_Talent_FairyHealing",
        805,
    ),
    (
        "Talent_Flicker_SwarmingLight",
        "Buff_Flicker_Talent_SwarmingLight",
        804,
    ),
    (
        "Talent_Fortress_CriticalWounds",
        "Buff_Fortress_Talent_CriticalWounds",
        568,
    ),
    (
        "Talent_Fortress_FlankAttack",
        "Buff_Fortress_Talent_FlankAttack",
        566,
    ),
    (
        "Talent_Fortress_Longtooth",
        "Buff_Fortress_Talent_Longtooth",
        571,
    ),
    (
        "Talent_Glaive_StunningBloodsong",
        "Buff_Glaive_Talent_StunningBloodsong",
        415,
    ),
    (
        "Talent_Glaive_TwistedPursuit",
        "Buff_Glaive_Talent_TwistedPursuit",
        416,
    ),
    (
        "Talent_Glaive_ViolentAfterburn",
        "Buff_Glaive_Talent_ViolentAfterburn",
        417,
    ),
    (
        "Talent_Grace_DoubleBenediction",
        "Buff_Grace_Talent_DoubleBenediction",
        933,
    ),
    (
        "Talent_Grace_SealOfRetribution",
        "Buff_Grace_Talent_SealOfRetribution",
        932,
    ),
    (
        "Talent_Grace_UnitedFront",
        "Buff_Grace_Talent_UnitedFront",
        934,
    ),
    (
        "Talent_Grumpjaw_BigAppetite",
        "Buff_Grumpjaw_Talent_BigAppetite",
        855,
    ),
    (
        "Talent_Grumpjaw_Rampage",
        "Buff_Grumpjaw_Talent_Rampage",
        853,
    ),
    (
        "Talent_Grumpjaw_Reconstitution",
        "Buff_Grumpjaw_Talent_Reconstitution",
        851,
    ),
    (
        "Talent_Gwen_Skedaddling",
        "Buff_Gwen_Talent_Skedaddling",
        814,
    ),
    (
        "Talent_Gwen_SpeedLoader",
        "Buff_Gwen_Talent_SpeedLoader",
        815,
    ),
    (
        "Talent_Gwen_ThreeOfAKind",
        "Buff_Gwen_Talent_ThreeOfAKind",
        816,
    ),
    (
        "Talent_Idris_ChaChaChakram",
        "Buff_Idris_Talent_ChaChaChakram",
        837,
    ),
    (
        "Talent_Idris_PathOfTheSeeker",
        "Buff_Idris_Talent_PathOfTheSeeker",
        839,
    ),
    (
        "Talent_Idris_ShimmerHeal",
        "Buff_Idris_Talent_ShimmerHeal",
        840,
    ),
    ("Talent_Inara_TalentA", "Buff_Inara_Talent_TalentA", 1168),
    ("Talent_Inara_TalentB", "Buff_Inara_Talent_TalentB", 1169),
    ("Talent_Inara_TalentC", "Buff_Inara_Talent_TalentC", 1170),
    ("Talent_Ishtar_TalentA", "Buff_Ishtar_Talent_TalentA", 1283),
    ("Talent_Ishtar_TalentB", "Buff_Ishtar_Talent_TalentB", 1284),
    ("Talent_Ishtar_TalentC", "Buff_Ishtar_Talent_TalentC", 1285),
    (
        "Talent_Joule_BackupButton",
        "Buff_Joule_Talent_BackupButton",
        468,
    ),
    (
        "Talent_Joule_RocketLeapfrog",
        "Buff_Joule_Talent_RocketLeapfrog",
        465,
    ),
    (
        "Talent_Joule_ThunderingSteps",
        "Buff_Joule_Talent_ThunderingSteps",
        464,
    ),
    ("Talent_Karas_TalentA", "Buff_Karas_Talent_TalentA", 1348),
    ("Talent_Karas_TalentB", "Buff_Karas_Talent_TalentB", 1349),
    ("Talent_Karas_TalentC", "Buff_Karas_Talent_TalentC", 1350),
    ("Talent_Kensei_TalentA", "Buff_Kensei_Talent_TalentA", 1008),
    ("Talent_Kensei_TalentB", "Buff_Kensei_Talent_TalentB", 1009),
    ("Talent_Kensei_TalentC", "Buff_Kensei_Talent_TalentC", 1010),
    (
        "Talent_Kestrel_ActiveReload",
        "Buff_Kestrel_Talent_ActiveReload",
        681,
    ),
    (
        "Talent_Kestrel_GlimmerVolley",
        "Buff_Kestrel_Talent_GlimmerVolley",
        680,
    ),
    (
        "Talent_Kestrel_PiercingShot",
        "Buff_Kestrel_Talent_PiercingShot",
        679,
    ),
    (
        "Talent_Kinetic_TalentA",
        "Buff_Kinetic_Talent_TalentA",
        1075,
    ),
    (
        "Talent_Kinetic_TalentB",
        "Buff_Kinetic_Talent_TalentB",
        1076,
    ),
    (
        "Talent_Kinetic_TalentC",
        "Buff_Kinetic_Talent_TalentC",
        1077,
    ),
    ("Talent_Koshka_Frenzied", "Buff_Koshka_Talent_Frenzied", 404),
    (
        "Talent_Koshka_SlashyPlayTime",
        "Buff_Koshka_Talent_SlashyPlayTime",
        405,
    ),
    (
        "Talent_Koshka_TwirlyLife",
        "Buff_Koshka_Talent_TwirlyLife",
        402,
    ),
    (
        "Talent_Krul_CursedBlade",
        "Buff_Krul_Talent_CursedBlade",
        481,
    ),
    (
        "Talent_Krul_DeadMansBarrier",
        "Buff_Krul_Talent_DeadMansBarrier",
        480,
    ),
    (
        "Talent_Krul_HealingSmite",
        "Buff_Krul_Talent_HealingSmite",
        479,
    ),
    (
        "Talent_Lance_ReinforcedWalls",
        "Buff_Lance_Talent_ReinforcedWalls",
        756,
    ),
    ("Talent_Lance_Rollout", "Buff_Lance_Talent_Rollout", 758),
    ("Talent_Lance_Striker", "Buff_Lance_Talent_Striker", 755),
    ("Talent_Leo_TalentA", "Buff_Leo_Talent_TalentA", 1199),
    ("Talent_Leo_TalentB", "Buff_Leo_Talent_TalentB", 1200),
    ("Talent_Leo_TalentC", "Buff_Leo_Talent_TalentC", 1201),
    ("Talent_Lorelai_TalentA", "Buff_Lorelai_Talent_TalentA", 956),
    ("Talent_Lorelai_TalentB", "Buff_Lorelai_Talent_TalentB", 957),
    ("Talent_Lorelai_TalentC", "Buff_Lorelai_Talent_TalentC", 958),
    (
        "Talent_Lyra_GythianWard",
        "Buff_Lyra_Talent_GythianWard",
        719,
    ),
    (
        "Talent_Lyra_MobileBulwark",
        "Buff_Lyra_Talent_MobileBulwark",
        717,
    ),
    (
        "Talent_Lyra_TwinMissiles",
        "Buff_Lyra_Talent_TwinMissiles",
        718,
    ),
    ("Talent_Magnus_TalentA", "Buff_Magnus_Talent_TalentA", 1019),
    ("Talent_Magnus_TalentB", "Buff_Magnus_Talent_TalentB", 1020),
    ("Talent_Magnus_TalentC", "Buff_Magnus_Talent_TalentC", 1021),
    ("Talent_Malene_TalentA", "Buff_Malene_Talent_TalentA", 885),
    ("Talent_Malene_TalentB", "Buff_Malene_Talent_TalentB", 886),
    ("Talent_Malene_TalentC", "Buff_Malene_Talent_TalentC", 887),
    ("Talent_Miho_TalentA", "Buff_Miho_Talent_TalentA", 1256),
    ("Talent_Miho_TalentB", "Buff_Miho_Talent_TalentB", 1257),
    ("Talent_Miho_TalentC", "Buff_Miho_Talent_TalentC", 1258),
    (
        "Talent_Ozo_Bangarangarang",
        "Buff_Ozo_Talent_Bangarangarang",
        738,
    ),
    ("Talent_Ozo_RingLeader", "Buff_Ozo_Talent_RingLeader", 736),
    ("Talent_Ozo_SecondWind", "Buff_Ozo_Talent_SecondWind", 737),
    ("Talent_Petal_Bouncer", "Buff_Petal_Talent_Bouncer", 441),
    (
        "Talent_Petal_ExplosionForce",
        "Buff_Petal_Talent_ExplosionForce",
        443,
    ),
    (
        "Talent_Petal_KaboomSeeds",
        "Buff_Petal_Talent_KaboomSeeds",
        440,
    ),
    (
        "Talent_Phinn_FriendlyCavil",
        "Buff_Phinn_Talent_FriendlyCavil",
        638,
    ),
    ("Talent_Phinn_Phaster", "Buff_Phinn_Talent_Phaster", 635),
    ("Talent_Phinn_RaidBoss", "Buff_Phinn_Talent_RaidBoss", 637),
    (
        "Talent_Reim_CreepingCold",
        "Buff_Reim_Talent_CreepingCold",
        659,
    ),
    ("Talent_Reim_LongWinter", "Buff_Reim_Talent_LongWinter", 660),
    ("Talent_Reim_Revenant", "Buff_Reim_Talent_Revenant", 661),
    (
        "Talent_Reza_BurningBarrier",
        "Buff_Reza_Talent_BurningBarrier",
        901,
    ),
    ("Talent_Reza_Firemaker", "Buff_Reza_Talent_Firemaker", 902),
    ("Talent_Reza_NetherRage", "Buff_Reza_Talent_NetherRage", 903),
    (
        "Talent_Ringo_AnotherRound",
        "Buff_Ringo_Talent_AnotherRound",
        385,
    ),
    (
        "Talent_Ringo_BulletSplit",
        "Buff_Ringo_Talent_BulletSplit",
        383,
    ),
    ("Talent_Ringo_LongShot", "Buff_Ringo_Talent_LongShot", 386),
    (
        "Talent_Ringo_SpikedBrew",
        "Buff_Ringo_Talent_SpikedBrew",
        384,
    ),
    (
        "Talent_Rona_FastWhirlwind",
        "Buff_Rona_Talent_FastWhirlwind",
        582,
    ),
    (
        "Talent_Rona_HeroicBrawler",
        "Buff_Rona_Talent_HeroicBrawler",
        584,
    ),
    ("Talent_Rona_MOARRage", "Buff_Rona_Talent_MOARRage", 583),
    (
        "Talent_SAW_PiercingBullets",
        "Buff_SAW_Talent_PiercingBullets",
        454,
    ),
    ("Talent_SAW_RoadRage", "Buff_SAW_Talent_RoadRage", 457),
    (
        "Talent_SAW_SpeedySpinUp",
        "Buff_SAW_Talent_SpeedySpinUp",
        453,
    ),
    (
        "Talent_Samuel_PowerSiphon",
        "Buff_Samuel_Talent_PowerSiphon",
        773,
    ),
    (
        "Talent_Samuel_UnwakingNightmare",
        "Buff_Samuel_Talent_UnwakingNightmare",
        772,
    ),
    (
        "Talent_Samuel_ViscousDarkness",
        "Buff_Samuel_Talent_ViscousDarkness",
        774,
    ),
    (
        "Talent_Sanfeng_TalentA",
        "Buff_Sanfeng_Talent_TalentA",
        1187,
    ),
    (
        "Talent_Sanfeng_TalentB",
        "Buff_Sanfeng_Talent_TalentB",
        1188,
    ),
    (
        "Talent_Sanfeng_TalentC",
        "Buff_Sanfeng_Talent_TalentC",
        1189,
    ),
    ("Talent_Shin_TalentA", "Buff_Shin_Talent_TalentA", 1360),
    ("Talent_Shin_TalentB", "Buff_Shin_Talent_TalentB", 1361),
    ("Talent_Shin_TalentC", "Buff_Shin_Talent_TalentC", 1362),
    (
        "Talent_Silvernail_TalentA",
        "Buff_Silvernail_Talent_TalentA",
        1127,
    ),
    (
        "Talent_Silvernail_TalentB",
        "Buff_Silvernail_Talent_TalentB",
        1128,
    ),
    (
        "Talent_Silvernail_TalentC",
        "Buff_Silvernail_Talent_TalentC",
        1129,
    ),
    (
        "Talent_Skaarf_FlamingSludge",
        "Buff_Skaarf_Talent_FlamingSludge",
        500,
    ),
    (
        "Talent_Skaarf_FlashFire",
        "Buff_Skaarf_Talent_FlashFire",
        499,
    ),
    (
        "Talent_Skaarf_Splitfire",
        "Buff_Skaarf_Talent_Splitfire",
        496,
    ),
    (
        "Talent_Skye_EnhancedThrusters",
        "Buff_Skye_Talent_EnhancedThrusters",
        624,
    ),
    (
        "Talent_Skye_PiercingBarrage",
        "Buff_Skye_Talent_PiercingBarrage",
        622,
    ),
    (
        "Talent_Skye_RainingDeath",
        "Buff_Skye_Talent_RainingDeath",
        621,
    ),
    (
        "Talent_Taka_ProtectiveDecoy",
        "Buff_Taka_Talent_ProtectiveDecoy",
        510,
    ),
    (
        "Talent_Taka_RangedKaiten",
        "Buff_Taka_Talent_RangedKaiten",
        512,
    ),
    ("Talent_Taka_XXXRetsu", "Buff_Taka_Talent_XXXRetsu", 509),
    ("Talent_Tony_TalentA", "Buff_Tony_Talent_TalentA", 868),
    ("Talent_Tony_TalentB", "Buff_Tony_Talent_TalentB", 870),
    ("Talent_Tony_TalentC", "Buff_Tony_Talent_TalentC", 871),
    ("Talent_Varya_TalentA", "Buff_Varya_Talent_TalentA", 991),
    ("Talent_Varya_TalentB", "Buff_Varya_Talent_TalentB", 992),
    ("Talent_Varya_TalentC", "Buff_Varya_Talent_TalentC", 993),
    ("Talent_Viola_TalentA", "Buff_Viola_Talent_TalentA", 1338),
    ("Talent_Viola_TalentB", "Buff_Viola_Talent_TalentB", 1339),
    ("Talent_Viola_TalentC", "Buff_Viola_Talent_TalentC", 1340),
    ("Talent_Vox_DeepDash", "Buff_Vox_Talent_DeepDash", 551),
    ("Talent_Vox_EchoChamber", "Buff_Vox_Talent_EchoChamber", 552),
    (
        "Talent_Vox_SoundBarrier",
        "Buff_Vox_Talent_SoundBarrier",
        549,
    ),
    (
        "Talent_Warhawk_TalentA",
        "Buff_Warhawk_Talent_TalentA",
        1235,
    ),
    (
        "Talent_Warhawk_TalentB",
        "Buff_Warhawk_Talent_TalentB",
        1236,
    ),
    (
        "Talent_Warhawk_TalentC",
        "Buff_Warhawk_Talent_TalentC",
        1237,
    ),
    ("Talent_Yates_TalentA", "Buff_Yates_Talent_TalentA", 1153),
    ("Talent_Yates_TalentB", "Buff_Yates_Talent_TalentB", 1154),
    ("Talent_Yates_TalentC", "Buff_Yates_Talent_TalentC", 1155),
    ("Talent_Ylva_TalentA", "Buff_Ylva_Talent_TalentA", 1058),
    ("Talent_Ylva_TalentB", "Buff_Ylva_Talent_TalentB", 1059),
    ("Talent_Ylva_TalentC", "Buff_Ylva_Talent_TalentC", 1060),
];

/// Look up the client `*KindredBuffs*` definition ID (`0..=1380`) for `talent_id`.
pub fn talent_buff_definition(talent_id: &str) -> Option<u16> {
    let idx = TALENT_BUFF_ENTRIES
        .binary_search_by_key(&talent_id, |entry| entry.0)
        .ok()?;
    Some(TALENT_BUFF_ENTRIES[idx].2)
}

/// Look up the client `*KindredBuffs*` definition ID (`0..=1380`) by buff asset name.
pub fn talent_buff_by_name(buff_name: &str) -> Option<u16> {
    TALENT_BUFF_ENTRIES
        .iter()
        .find(|entry| entry.1 == buff_name)
        .map(|entry| entry.2)
}

/// Look up the client buff asset name for `talent_id`.
pub fn talent_buff_name(talent_id: &str) -> Option<&'static str> {
    let idx = TALENT_BUFF_ENTRIES
        .binary_search_by_key(&talent_id, |entry| entry.0)
        .ok()?;
    Some(TALENT_BUFF_ENTRIES[idx].1)
}

/// Return `true` when the hero's CFF0 talent array is ordered `[Legendary, Epic, Rare]`
/// (`Idris` = `273`) rather than the standard `[Rare, Epic, Legendary]` order.
pub const fn hero_talent_slot_is_reversed(type_id: u16) -> bool {
    type_id == EntityTemplate::Idris.as_raw()
}

/// Compute the client `TalentComponent` key hash (`lookup2(0x12345678)` of `"*<TalentId>*"`).
pub fn talent_component_hash(talent_id: &str) -> u32 {
    halcyon_types::skin_hash(&format!("*{talent_id}*"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn talent_buff_table_is_sorted_unique_and_in_kindred_bounds() {
        assert_eq!(TALENT_BUFF_ENTRIES.len(), 189);
        let mut buff_names = BTreeSet::new();
        for pair in TALENT_BUFF_ENTRIES.windows(2) {
            assert!(pair[0].0 < pair[1].0, "unsorted entry near {}", pair[0].0);
        }
        for &(talent_id, buff_name, def_id) in TALENT_BUFF_ENTRIES {
            assert!(buff_names.insert(buff_name), "duplicate buff {buff_name}");
            assert!(
                def_id <= 1380,
                "out-of-range buff ID {def_id} for {talent_id}"
            );
            assert_eq!(talent_buff_definition(talent_id), Some(def_id));
            assert_eq!(talent_buff_by_name(buff_name), Some(def_id));
            assert_eq!(talent_buff_name(talent_id), Some(buff_name));
        }
    }

    #[test]
    fn matches_observed_hacked_glory_buff_ids_and_hashes() {
        assert_eq!(
            talent_buff_definition("Talent_Idris_ShimmerHeal"),
            Some(0x0348)
        );
        assert_eq!(
            talent_buff_definition("Talent_Celeste_YoungStar"),
            Some(0x021d)
        );
        assert_eq!(talent_buff_definition("Talent_Caine_TalentC"), Some(0x04c4));
        assert_eq!(
            talent_buff_definition("Talent_Ringo_BulletSplit"),
            Some(0x017f)
        );
        assert_eq!(talent_buff_definition("Talent_Amael_TalentA"), Some(0x0558));
        assert_eq!(talent_buff_definition("Talent_DoesNotExist"), None);

        assert!(hero_talent_slot_is_reversed(EntityTemplate::Idris.as_raw()));
        assert!(!hero_talent_slot_is_reversed(
            EntityTemplate::Hero009.as_raw()
        ));
        assert!(!hero_talent_slot_is_reversed(
            EntityTemplate::Ringo.as_raw()
        ));
        assert!(!hero_talent_slot_is_reversed(
            EntityTemplate::Baron.as_raw()
        ));

        assert_eq!(talent_component_hash("Talent_Amael_TalentA"), 0x1e33_04fc);
        assert_eq!(talent_component_hash("Talent_Amael_TalentB"), 0x9486_85f5);
        assert_eq!(talent_component_hash("Talent_Amael_TalentC"), 0x6c37_1076);
        assert_eq!(
            talent_component_hash("Talent_Idris_ShimmerHeal"),
            0xd652_0ef8
        );
        assert_eq!(
            talent_component_hash("Talent_Idris_ChaChaChakram"),
            0xed98_45f9
        );
        assert_eq!(
            talent_component_hash("Talent_Idris_PathOfTheSeeker"),
            0x2c76_5a5e
        );
        assert_eq!(talent_component_hash("Talent_Baron_TurboJets"), 0x940f_7e0f);
        assert_eq!(
            talent_component_hash("Talent_Baron_EndlessMortars"),
            0xdb21_307f
        );
        assert_eq!(
            talent_component_hash("Talent_Baron_TrionCannon"),
            0x9919_e305
        );
    }
}
