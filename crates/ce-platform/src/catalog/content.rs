//! Optional game content and built-in catalog/exchange defaults. Only a
//! configured or built-in recipe can change inventory. The client supplies an
//! identifier, never a price.
use crate::RpcMethod;
use crate::auth::profile::{Currency, PlayerEntitlements};
use crate::{Error, Platform};
use halcyon_community::{
    Action, Community, ItemDefinition, QuestDefinition, Recipe,
    views::{Inventory, InventoryItem},
};
use halcyon_platform::PlayerProfile;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

pub const WEEKLY_FREE_ROTATION_COUNT: usize = 6;

/// All 57 canonical playable Vainglory 4.13.4 hero IDs matching `heroes_and_skins.json`.
pub const CANONICAL_PLAYABLE_HEROES: &[&str] = &[
    "Adagio",
    "Alpha",
    "Amael",
    "Anka",
    "Ardan",
    "Baptiste",
    "Baron",
    "Blackfeather",
    "Caine",
    "Catherine",
    "Celeste",
    "Churnwalker",
    "Flicker",
    "Fortress",
    "Glaive",
    "Grace",
    "Grumpjaw",
    "Gwen",
    "Hero009",
    "Hero010",
    "Hero016",
    "Idris",
    "Inara",
    "Ishtar",
    "Joule",
    "Karas",
    "Kensei",
    "Kestrel",
    "Kinetic",
    "Koshka",
    "Lance",
    "Leo",
    "Lorelai",
    "Lyra",
    "Magnus",
    "Malene",
    "Miho",
    "Ozo",
    "Petal",
    "Phinn",
    "Reim",
    "Reza",
    "Ringo",
    "SAW",
    "Samuel",
    "Sanfeng",
    "Sayoc",
    "Shin",
    "Silvernail",
    "Skye",
    "Tony",
    "Varya",
    "Viola",
    "Vox",
    "Warhawk",
    "Yates",
    "Ylva",
];

const BUILTIN_SKINS: &[(&str, &str)] = &[
    ("Ringo_Skin_Shogun_T1", "Ringo"),
    ("Ringo_Skin_Shogun_T2", "Ringo"),
    ("Ringo_Skin_Shogun_T3", "Ringo"),
    ("Ringo_Skin_Pirate", "Ringo"),
    ("Ringo_Skin_Cowboy", "Ringo"),
    ("Catherine_Skin_Vampire_T1", "Catherine"),
    ("Catherine_Skin_Glad", "Catherine"),
    ("Catherine_Skin_Summer", "Catherine"),
    ("Koshka_Skin_Rave_T1", "Koshka"),
    ("Koshka_Skin_School", "Koshka"),
    ("Skaarf_Skin_Infinity_T1", "Hero010"),
    ("Krul_Skin_Cyber", "Hero009"),
    ("Krul_Skin_Pirate", "Hero009"),
    ("Taka_Skin_Shin_T1", "Sayoc"),
    ("Baron_Skin_Terran_T1", "Baron"),
    ("Idris_Skin_Ninja", "Idris"),
    ("Lyra_Skin_Unicorn", "Lyra"),
    ("Ardan_Skin_Fallen_T1", "Ardan"),
    ("Vox_Skin_Pirate_T1", "Vox"),
    ("Gwen_Skin_Hitman", "Gwen"),
];

const BUILTIN_TALENT_SKUS: &[&str] = &[
    "ringo_rare",
    "catherine_rare",
    "koshka_rare",
    "skaarf_rare",
    "baron_rare",
];

/// Compute a deterministic weekly free-hero rotation slice for the given UTC week index.
pub fn deterministic_weekly_rotation(pool: &[&str], week_index: i64, count: usize) -> Vec<String> {
    if pool.is_empty() || count == 0 {
        return Vec::new();
    }
    let len = pool.len();
    let take = count.min(len);
    let stride_start = (week_index.rem_euclid(len as i64) as usize * take) % len;
    (0..take)
        .map(|offset| pool[(stride_start + offset) % len].to_owned())
        .collect()
}

fn current_utc_week_index() -> i64 {
    chrono::Utc::now().timestamp().div_euclid(7 * 86_400)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    #[serde(rename = "talentProgress")]
    talent_progress: BTreeMap<String, super::talents::Binding>,
    items: Vec<ItemDefinition>,
    quests: Vec<QuestDefinition>,
    views: BTreeMap<String, Value>,
    exchanges: BTreeMap<String, BTreeMap<String, Recipe>>,
}

pub(crate) struct OwnershipConfig {
    enforce_ownership: AtomicBool,
    free_hero_rotation: RwLock<Option<Vec<String>>>,
    starter_heroes: RwLock<Vec<String>>,
}

impl Default for OwnershipConfig {
    fn default() -> Self {
        Self {
            enforce_ownership: AtomicBool::new(false),
            free_hero_rotation: RwLock::new(None),
            starter_heroes: RwLock::new(
                Community::DEFAULT_STARTER_HEROES
                    .iter()
                    .map(|hero| (*hero).to_owned())
                    .collect(),
            ),
        }
    }
}

pub(crate) struct Content {
    views: BTreeMap<String, Value>,
    exchanges: BTreeMap<String, BTreeMap<String, Recipe>>,
    pub(crate) ownership: OwnershipConfig,
}

impl Default for Content {
    fn default() -> Self {
        Self::builtin_defaults()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CardBoxManifestView {
    card_box_manifest: Vec<CardBoxOffer>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CardBoxOffer {
    id: &'static str,
    sku: &'static str,
    title: &'static str,
    cost_currency: &'static str,
    cost_amount: u32,
    card_count: u32,
    guaranteed_rarity: &'static str,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForgeManifestView {
    forge_manifest: Vec<ForgeRecipeEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForgeRecipeEntry {
    id: &'static str,
    sku: &'static str,
    operation: &'static str,
    cost: BTreeMap<&'static str, u32>,
    reward: BTreeMap<String, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BuffManifestView {
    buff_manifest: Vec<BuffManifestEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BuffManifestEntry {
    id: &'static str,
    sku: &'static str,
    title: &'static str,
    duration_seconds: u64,
    multiplier: f64,
    cost_currency: &'static str,
    cost_amount: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SeasonRewardsManifestView {
    season_models: Vec<SeasonModelEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SeasonModelEntry {
    season_id: &'static str,
    season_number: u32,
    name: &'static str,
    active: bool,
    min_skill_tier: u8,
    reward_sku: &'static str,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RewardsManifestView {
    reward_chests: Vec<RewardChestEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RewardChestEntry {
    chest_id: &'static str,
    sku: &'static str,
    title: &'static str,
    limit: Option<u32>,
    cost: BTreeMap<&'static str, u32>,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RewardChestDefinitionsView {
    reward_chest_definitions: Vec<RewardChestDefinitionEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RewardChestDefinitionEntry {
    id: &'static str,
    sku: &'static str,
    operation: &'static str,
    title: &'static str,
    cost: BTreeMap<&'static str, u32>,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressiveChestDescriptionsView {
    progressive_chests: Vec<ProgressiveChestEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressiveChestEntry {
    id: &'static str,
    sku: &'static str,
    title: &'static str,
    goal: u32,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeroChestDataView {
    hero_chests: Vec<HeroChestEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeroChestEntry {
    id: &'static str,
    sku: &'static str,
    hero: Option<&'static str>,
    title: &'static str,
    limit: Option<u32>,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AscensionDisplayDataView {
    player_ascension_data: Vec<AscensionEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AscensionEntry {
    id: &'static str,
    sku: &'static str,
    operation: &'static str,
    title: &'static str,
    required_level: u32,
    cost: BTreeMap<&'static str, u32>,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DailyPickerView {
    daily_picker: Vec<DailyPickEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DailyPickEntry {
    id: &'static str,
    sku: &'static str,
    title: &'static str,
    cost: BTreeMap<&'static str, u32>,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OffersDataView {
    active_campaigns: Vec<OfferCampaignEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferCampaignEntry {
    campaign_id: &'static str,
    sku: &'static str,
    title: &'static str,
    active: bool,
    cost: BTreeMap<&'static str, u32>,
    rewards: BTreeMap<&'static str, u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LiveEventDataView {
    events: Vec<LiveEventEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LiveEventEntry {
    event_id: &'static str,
    title: &'static str,
    description: &'static str,
    active: bool,
    featured_sku: &'static str,
}

fn is_manifest_method(method: RpcMethod) -> bool {
    matches!(
        method,
        RpcMethod::GetCardBoxManifest
            | RpcMethod::RefreshCardBoxManifest
            | RpcMethod::GetForgeManifest
            | RpcMethod::GetBuffManifest
            | RpcMethod::GetSeasonRewardsManifest
            | RpcMethod::GetRewardsManifest
            | RpcMethod::GetRewardChestDefinitions
            | RpcMethod::GetProgressiveChestDescriptions
            | RpcMethod::GetHeroChestData
            | RpcMethod::GetAscensionDisplayData
            | RpcMethod::GetDailyPicker
            | RpcMethod::OffersGetData
            | RpcMethod::GetLiveEventData
    )
}

fn canonical_manifest_method(method: RpcMethod) -> RpcMethod {
    if method == RpcMethod::RefreshCardBoxManifest {
        RpcMethod::GetCardBoxManifest
    } else {
        method
    }
}

fn default_manifest_value(method: RpcMethod) -> Option<Value> {
    let value = match canonical_manifest_method(method) {
        RpcMethod::GetCardBoxManifest => serde_json::to_value(CardBoxManifestView {
            card_box_manifest: vec![
                CardBoxOffer {
                    id: "card_pack_glory",
                    sku: "card_pack_glory",
                    title: "Glory Card Box",
                    cost_currency: "silver",
                    cost_amount: 479,
                    card_count: 3,
                    guaranteed_rarity: "rare",
                    rewards: BTreeMap::from([("card_common", 2), ("card_rare", 1)]),
                },
                CardBoxOffer {
                    id: "card_pack_ice",
                    sku: "card_pack_ice",
                    title: "ICE Card Box",
                    cost_currency: "gold",
                    cost_amount: 199,
                    card_count: 3,
                    guaranteed_rarity: "epic",
                    rewards: BTreeMap::from([("card_rare", 2), ("card_epic", 1)]),
                },
                CardBoxOffer {
                    id: "card_pack_legendary",
                    sku: "card_pack_legendary",
                    title: "Legendary Card Box",
                    cost_currency: "gold",
                    cost_amount: 499,
                    card_count: 3,
                    guaranteed_rarity: "legendary",
                    rewards: BTreeMap::from([("card_epic", 2), ("card_legendary", 1)]),
                },
            ],
        }),
        RpcMethod::GetForgeManifest => serde_json::to_value(ForgeManifestView {
            forge_manifest: vec![
                ForgeRecipeEntry {
                    id: "forge_card_common",
                    sku: "card_common",
                    operation: "forgeCard",
                    cost: BTreeMap::from([("essence", 30)]),
                    reward: BTreeMap::from([("card_common".into(), 1)]),
                },
                ForgeRecipeEntry {
                    id: "forge_card_rare",
                    sku: "card_rare",
                    operation: "forgeCard",
                    cost: BTreeMap::from([("essence", 120)]),
                    reward: BTreeMap::from([("card_rare".into(), 1)]),
                },
                ForgeRecipeEntry {
                    id: "forge_card_epic",
                    sku: "card_epic",
                    operation: "forgeCard",
                    cost: BTreeMap::from([("essence", 360)]),
                    reward: BTreeMap::from([("card_epic".into(), 1)]),
                },
                ForgeRecipeEntry {
                    id: "forge_card_legendary",
                    sku: "card_legendary",
                    operation: "forgeCard",
                    cost: BTreeMap::from([("essence", 720)]),
                    reward: BTreeMap::from([("card_legendary".into(), 1)]),
                },
                ForgeRecipeEntry {
                    id: "forge_essence_rare",
                    sku: "card_rare",
                    operation: "forgeEssence",
                    cost: BTreeMap::from([("card_rare", 1)]),
                    reward: BTreeMap::from([("essence".into(), 30)]),
                },
                ForgeRecipeEntry {
                    id: "weave_ringo_shogun",
                    sku: "Ringo_Skin_Shogun_T1",
                    operation: "weaveHeroSkin",
                    cost: BTreeMap::from([("essence", 500)]),
                    reward: BTreeMap::from([(Community::skin_item_id("Ringo_Skin_Shogun_T1"), 1)]),
                },
                ForgeRecipeEntry {
                    id: "decraft_ringo_shogun",
                    sku: "blueprint_ringo_shogun",
                    operation: "decraftSkinBlueprint",
                    cost: BTreeMap::from([("blueprint_ringo_shogun", 1)]),
                    reward: BTreeMap::from([("essence".into(), 300)]),
                },
            ],
        }),
        RpcMethod::GetBuffManifest => serde_json::to_value(BuffManifestView {
            buff_manifest: vec![
                BuffManifestEntry {
                    id: "buff_glory_boost",
                    sku: "buff_glory_boost",
                    title: "Double Glory Boost",
                    duration_seconds: 259_200,
                    multiplier: 2.0,
                    cost_currency: "gold",
                    cost_amount: 150,
                },
                BuffManifestEntry {
                    id: "buff_sunlight_boost",
                    sku: "buff_sunlight_boost",
                    title: "Double Sunlight Boost",
                    duration_seconds: 259_200,
                    multiplier: 2.0,
                    cost_currency: "gold",
                    cost_amount: 200,
                },
            ],
        }),
        RpcMethod::GetSeasonRewardsManifest => serde_json::to_value(SeasonRewardsManifestView {
            season_models: vec![
                SeasonModelEntry {
                    season_id: "season_18",
                    season_number: 18,
                    name: "Community Edition Season",
                    active: true,
                    min_skill_tier: 1,
                    reward_sku: "ascension_season_end_1",
                    rewards: BTreeMap::from([("silver", 1000), ("opal", 50)]),
                },
                SeasonModelEntry {
                    season_id: "season_18_gold",
                    season_number: 18,
                    name: "Season Gold Tier Milestone",
                    active: true,
                    min_skill_tier: 6,
                    reward_sku: "ascension_rank_up_1",
                    rewards: BTreeMap::from([("opal", 100), ("epic_key", 1)]),
                },
            ],
        }),
        RpcMethod::GetRewardsManifest => serde_json::to_value(RewardsManifestView {
            reward_chests: vec![
                RewardChestEntry {
                    chest_id: "welcome",
                    sku: "welcome",
                    title: "Welcome Reward Chest",
                    limit: Some(1),
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([
                        ("silver", 2000),
                        ("gold", 300),
                        ("essence", 600),
                        ("opal", 150),
                        ("rare_key", 1),
                    ]),
                },
                RewardChestEntry {
                    chest_id: "daily_free",
                    sku: "daily_free",
                    title: "Daily Free Reward Chest",
                    limit: Some(1),
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([("silver", 250), ("talent_coin_rare", 5)]),
                },
                RewardChestEntry {
                    chest_id: "mystery_rare",
                    sku: "mystery_rare",
                    title: "Rare Mystery Chest",
                    limit: None,
                    cost: BTreeMap::from([("rare_key", 1)]),
                    rewards: BTreeMap::from([("silver", 500), ("essence", 150), ("card_rare", 1)]),
                },
                RewardChestEntry {
                    chest_id: "mystery_epic",
                    sku: "mystery_epic",
                    title: "Epic Mystery Chest",
                    limit: None,
                    cost: BTreeMap::from([("epic_key", 1)]),
                    rewards: BTreeMap::from([("gold", 150), ("essence", 500), ("card_epic", 1)]),
                },
            ],
        }),
        RpcMethod::GetRewardChestDefinitions => serde_json::to_value(RewardChestDefinitionsView {
            reward_chest_definitions: vec![
                RewardChestDefinitionEntry {
                    id: "welcome",
                    sku: "welcome",
                    operation: "openRewardChest",
                    title: "Welcome Reward Chest",
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([
                        ("silver", 2000),
                        ("gold", 300),
                        ("essence", 600),
                        ("opal", 150),
                        ("rare_key", 1),
                    ]),
                },
                RewardChestDefinitionEntry {
                    id: "chest_rare_mystery",
                    sku: "chest_rare_mystery",
                    operation: "openInventoryChest",
                    title: "Rare Mystery Inventory Chest",
                    cost: BTreeMap::from([("chest_rare_mystery", 1)]),
                    rewards: BTreeMap::from([("silver", 500), ("essence", 200)]),
                },
                RewardChestDefinitionEntry {
                    id: "chest_epic_mystery",
                    sku: "chest_epic_mystery",
                    operation: "openInventoryChest",
                    title: "Epic Mystery Inventory Chest",
                    cost: BTreeMap::from([("chest_epic_mystery", 1)]),
                    rewards: BTreeMap::from([("gold", 200), ("opal", 50)]),
                },
                RewardChestDefinitionEntry {
                    id: "guild_chest_tier1",
                    sku: "guild_chest_tier1",
                    operation: "guildRedeemChest",
                    title: "Guild Season Chest",
                    cost: BTreeMap::from([("silver", 200)]),
                    rewards: BTreeMap::from([("essence", 200), ("opal", 25)]),
                },
            ],
        }),
        RpcMethod::GetProgressiveChestDescriptions => {
            serde_json::to_value(ProgressiveChestDescriptionsView {
                progressive_chests: vec![
                    ProgressiveChestEntry {
                        id: "five_hero_chest",
                        sku: "five_hero_chest",
                        title: "Five Hero Quest Chest",
                        goal: 5,
                        rewards: BTreeMap::from([("silver", 500), ("rare_key", 1)]),
                    },
                    ProgressiveChestEntry {
                        id: "sinister_seven",
                        sku: "sinister_seven",
                        title: "Sinister Seven Chest",
                        goal: 7,
                        rewards: BTreeMap::from([("silver", 1000), ("essence", 200)]),
                    },
                    ProgressiveChestEntry {
                        id: "daily_wins_3",
                        sku: "daily_wins_3",
                        title: "Three Wins Chest",
                        goal: 3,
                        rewards: BTreeMap::from([("silver", 350), ("talent_coin_rare", 3)]),
                    },
                ],
            })
        }
        RpcMethod::GetHeroChestData => serde_json::to_value(HeroChestDataView {
            hero_chests: vec![
                HeroChestEntry {
                    id: "starter",
                    sku: "starter",
                    hero: None,
                    title: "Starter Hero Chest",
                    limit: Some(1),
                    rewards: BTreeMap::from([("silver", 6500), ("essence", 200)]),
                },
                HeroChestEntry {
                    id: "hero_chest_ringo",
                    sku: "hero_chest_ringo",
                    hero: Some("Ringo"),
                    title: "Ringo Mastery Chest",
                    limit: Some(1),
                    rewards: BTreeMap::from([("silver", 250), ("talent_frag:ringo_rare", 10)]),
                },
                HeroChestEntry {
                    id: "hero_chest_catherine",
                    sku: "hero_chest_catherine",
                    hero: Some("Catherine"),
                    title: "Catherine Mastery Chest",
                    limit: Some(1),
                    rewards: BTreeMap::from([("silver", 250), ("talent_frag:catherine_rare", 10)]),
                },
                HeroChestEntry {
                    id: "hero_chest_koshka",
                    sku: "hero_chest_koshka",
                    hero: Some("Koshka"),
                    title: "Koshka Mastery Chest",
                    limit: Some(1),
                    rewards: BTreeMap::from([("silver", 250), ("talent_frag:koshka_rare", 10)]),
                },
            ],
        }),
        RpcMethod::GetAscensionDisplayData => serde_json::to_value(AscensionDisplayDataView {
            player_ascension_data: vec![
                AscensionEntry {
                    id: "ascension_chest_1",
                    sku: "ascension_chest_1",
                    operation: "attemptRedeemAscensionChest",
                    title: "Free Ascension Chest",
                    required_level: 1,
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([("silver", 300), ("talent_coin_rare", 2)]),
                },
                AscensionEntry {
                    id: "ascension_rank_up_1",
                    sku: "ascension_rank_up_1",
                    operation: "attemptRedeemAscensionRankUpChest",
                    title: "Ascension Rank-Up Chest",
                    required_level: 5,
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([("opal", 25), ("essence", 150)]),
                },
                AscensionEntry {
                    id: "ascension_season_end_1",
                    sku: "ascension_season_end_1",
                    operation: "attemptRedeemAscensionSeasonEndChest",
                    title: "Season End Ascension Chest",
                    required_level: 10,
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([("silver", 1000), ("opal", 50)]),
                },
                AscensionEntry {
                    id: "ascension_seasonal_1",
                    sku: "ascension_seasonal_1",
                    operation: "attemptRedeemSeasonalAscensionChest",
                    title: "Seasonal Ascension Key Chest",
                    required_level: 1,
                    cost: BTreeMap::from([("seasonal_key", 1)]),
                    rewards: BTreeMap::from([("opal", 50), ("essence", 250)]),
                },
                AscensionEntry {
                    id: "ascension_seasonal_bundle",
                    sku: "ascension_seasonal_bundle",
                    operation: "buyAscensionSeasonalBundle",
                    title: "Seasonal Battle Pass Bundle",
                    required_level: 1,
                    cost: BTreeMap::from([("gold", 250)]),
                    rewards: BTreeMap::from([
                        ("ascension_pass_seasonal", 1),
                        ("seasonal_key", 1),
                        ("silver", 500),
                    ]),
                },
            ],
        }),
        RpcMethod::GetDailyPicker => serde_json::to_value(DailyPickerView {
            daily_picker: vec![
                DailyPickEntry {
                    id: "daily_pick_1",
                    sku: "daily_pick_1",
                    title: "Daily Talent & Glory Bundle",
                    cost: BTreeMap::from([("silver", 250)]),
                    rewards: BTreeMap::from([
                        ("talent_frag:ringo_rare", 10),
                        ("talent_coin_rare", 5),
                    ]),
                },
                DailyPickEntry {
                    id: "daily_pick_ringo_skin",
                    sku: "daily_pick_ringo_skin",
                    title: "Daily Ringo Shogun Skin Offer",
                    cost: BTreeMap::from([("opal", 100)]),
                    rewards: BTreeMap::from([("skin:Ringo_Skin_Shogun_T1", 1)]),
                },
                DailyPickEntry {
                    id: "daily_pick_talent_rare",
                    sku: "daily_pick_talent_rare",
                    title: "Daily Rare Talent Coin Pack",
                    cost: BTreeMap::from([("silver", 400)]),
                    rewards: BTreeMap::from([("talent_coin_rare", 10)]),
                },
            ],
        }),
        RpcMethod::OffersGetData => serde_json::to_value(OffersDataView {
            active_campaigns: vec![
                OfferCampaignEntry {
                    campaign_id: "welcome_campaign",
                    sku: "welcome_offer",
                    title: "Community Edition Welcome Bundle",
                    active: true,
                    cost: BTreeMap::new(),
                    rewards: BTreeMap::from([("silver", 500), ("essence", 100)]),
                },
                OfferCampaignEntry {
                    campaign_id: "starter_hero_campaign",
                    sku: "starter_hero_bundle",
                    title: "Baron & Idris Starter Bundle",
                    active: true,
                    cost: BTreeMap::from([("silver", 6000)]),
                    rewards: BTreeMap::from([("hero:Baron", 1), ("hero:Idris", 1)]),
                },
            ],
        }),
        RpcMethod::GetLiveEventData => serde_json::to_value(LiveEventDataView {
            events: vec![
                LiveEventEntry {
                    event_id: "ce_season_launch",
                    title: "OpenHalcyon Community Season",
                    description: "Earn Glory, Essence, and Talent rewards across 5v5 and ARAL matches.",
                    active: true,
                    featured_sku: "welcome_offer",
                },
                LiveEventEntry {
                    event_id: "weekend_double_glory",
                    title: "Double Glory Weekend",
                    description: "Boosted Silver rewards and Daily Picker specials.",
                    active: true,
                    featured_sku: "daily_pick_1",
                },
            ],
        }),
        _ => return None,
    };
    Some(value.expect("built-in manifest serialization"))
}

pub(crate) fn default_items() -> Vec<ItemDefinition> {
    let mut items = vec![
        ItemDefinition {
            id: "silver".into(),
            slot: "currency".into(),
            name: "Silver".into(),
        },
        ItemDefinition {
            id: "gold".into(),
            slot: "currency".into(),
            name: "Gold".into(),
        },
        ItemDefinition {
            id: "essence".into(),
            slot: "currency".into(),
            name: "Essence".into(),
        },
        ItemDefinition {
            id: "opal".into(),
            slot: "currency".into(),
            name: "Opals".into(),
        },
        ItemDefinition {
            id: "epic_key".into(),
            slot: "currency".into(),
            name: "Epic Mystery Key".into(),
        },
        ItemDefinition {
            id: "seasonal_key".into(),
            slot: "currency".into(),
            name: "Seasonal Key".into(),
        },
        ItemDefinition {
            id: "rare_key".into(),
            slot: "currency".into(),
            name: "Rare Mystery Key".into(),
        },
        ItemDefinition {
            id: "card_common".into(),
            slot: "card".into(),
            name: "Common Card".into(),
        },
        ItemDefinition {
            id: "card_rare".into(),
            slot: "card".into(),
            name: "Rare Card".into(),
        },
        ItemDefinition {
            id: "card_epic".into(),
            slot: "card".into(),
            name: "Epic Card".into(),
        },
        ItemDefinition {
            id: "card_legendary".into(),
            slot: "card".into(),
            name: "Legendary Card".into(),
        },
        ItemDefinition {
            id: "chest_rare_mystery".into(),
            slot: "chest".into(),
            name: "Rare Mystery Chest".into(),
        },
        ItemDefinition {
            id: "chest_epic_mystery".into(),
            slot: "chest".into(),
            name: "Epic Mystery Chest".into(),
        },
        ItemDefinition {
            id: "chest_blueprint".into(),
            slot: "chest".into(),
            name: "Blueprint Chest".into(),
        },
        ItemDefinition {
            id: "chest_talent_rare".into(),
            slot: "chest".into(),
            name: "Rare Talent Chest".into(),
        },
        ItemDefinition {
            id: "buff_glory_boost".into(),
            slot: "buff".into(),
            name: "Double Glory Boost".into(),
        },
        ItemDefinition {
            id: "buff_sunlight_boost".into(),
            slot: "buff".into(),
            name: "Double Sunlight Boost".into(),
        },
        ItemDefinition {
            id: "blueprint_ringo_shogun".into(),
            slot: "blueprint".into(),
            name: "Ringo Shogun Blueprint".into(),
        },
        ItemDefinition {
            id: "blueprint_catherine_vampire".into(),
            slot: "blueprint".into(),
            name: "Catherine Vampire Blueprint".into(),
        },
        ItemDefinition {
            id: "blueprint_koshka_rave".into(),
            slot: "blueprint".into(),
            name: "Koshka Rave Blueprint".into(),
        },
        ItemDefinition {
            id: "talent_coin_rare".into(),
            slot: "talent".into(),
            name: "Rare Talent Coin".into(),
        },
        ItemDefinition {
            id: "talent_coin_epic".into(),
            slot: "talent".into(),
            name: "Epic Talent Coin".into(),
        },
        ItemDefinition {
            id: "talent_coin_legendary".into(),
            slot: "talent".into(),
            name: "Legendary Talent Coin".into(),
        },
        ItemDefinition {
            id: "ascension_pass_seasonal".into(),
            slot: "ascension".into(),
            name: "Seasonal Battle Pass".into(),
        },
        ItemDefinition {
            id: "season_trophy_bronze".into(),
            slot: "trophy".into(),
            name: "Season Bronze Trophy".into(),
        },
        ItemDefinition {
            id: "badge_founders".into(),
            slot: "badge".into(),
            name: "Founders Badge".into(),
        },
    ];
    for talent_id in BUILTIN_TALENT_SKUS {
        items.push(ItemDefinition {
            id: format!("talent_level:{talent_id}"),
            slot: "talent".into(),
            name: format!("{talent_id} level"),
        });
        items.push(ItemDefinition {
            id: format!("talent_frag:{talent_id}"),
            slot: "talent".into(),
            name: format!("{talent_id} fragments"),
        });
    }
    for &hero_id in CANONICAL_PLAYABLE_HEROES {
        items.push(ItemDefinition {
            id: Community::hero_item_id(hero_id),
            slot: "hero".into(),
            name: hero_id.to_owned(),
        });
    }
    for &(skin_key, _) in BUILTIN_SKINS {
        items.push(ItemDefinition {
            id: Community::skin_item_id(skin_key),
            slot: "skin".into(),
            name: skin_key.to_owned(),
        });
    }
    items
}

fn recipe(
    cost: impl IntoIterator<Item = (&'static str, u32)>,
    reward: impl IntoIterator<Item = (&'static str, u32)>,
    limit: Option<u32>,
) -> Recipe {
    Recipe {
        cost: cost.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        reward: reward.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        limit,
    }
}

fn default_views() -> BTreeMap<String, Value> {
    let mut views = BTreeMap::new();
    for &method in &[
        RpcMethod::GetCardBoxManifest,
        RpcMethod::GetForgeManifest,
        RpcMethod::GetBuffManifest,
        RpcMethod::GetSeasonRewardsManifest,
        RpcMethod::GetRewardsManifest,
        RpcMethod::GetRewardChestDefinitions,
        RpcMethod::GetProgressiveChestDescriptions,
        RpcMethod::GetHeroChestData,
        RpcMethod::GetAscensionDisplayData,
        RpcMethod::GetDailyPicker,
        RpcMethod::OffersGetData,
        RpcMethod::GetLiveEventData,
    ] {
        if let Some(view) = default_manifest_value(method) {
            views.insert(method.as_str().to_owned(), view);
        }
    }
    views
}

fn insert_skin_recipes(exchanges: &mut BTreeMap<String, BTreeMap<String, Recipe>>, skin_key: &str) {
    let weave = exchanges
        .entry(RpcMethod::WeaveHeroSkin.as_str().to_owned())
        .or_default();
    let weave_recipe = Recipe::skin_unlock(skin_key, "essence", 500);
    weave
        .entry(skin_key.to_owned())
        .or_insert_with(|| weave_recipe.clone());
    weave
        .entry(Community::skin_item_id(skin_key))
        .or_insert(weave_recipe);

    let store = exchanges
        .entry(RpcMethod::StoreRequestPurchaseSKU.as_str().to_owned())
        .or_default();
    let skin_id = Community::skin_item_id(skin_key);
    store
        .entry(skin_id.clone())
        .or_insert_with(|| Recipe::skin_unlock(skin_key, "opal", 150));
    store
        .entry(format!("{skin_id}:gold"))
        .or_insert_with(|| Recipe::skin_unlock(skin_key, "gold", 1499));
}

fn insert_hero_recipes(exchanges: &mut BTreeMap<String, BTreeMap<String, Recipe>>, hero_id: &str) {
    let store = exchanges
        .entry(RpcMethod::StoreRequestPurchaseSKU.as_str().to_owned())
        .or_default();
    let item_id = Community::hero_item_id(hero_id);
    store
        .entry(item_id.clone())
        .or_insert_with(|| Recipe::hero_unlock(hero_id, "silver", 8000));
    store
        .entry(format!("{item_id}:gold"))
        .or_insert_with(|| Recipe::hero_unlock(hero_id, "gold", 900));

    let offers = exchanges
        .entry(RpcMethod::OffersRedeemSku.as_str().to_owned())
        .or_default();
    offers
        .entry(item_id)
        .or_insert_with(|| Recipe::hero_unlock(hero_id, "silver", 8000));
}

fn default_exchanges() -> BTreeMap<String, BTreeMap<String, Recipe>> {
    let mut exchanges: BTreeMap<String, BTreeMap<String, Recipe>> = BTreeMap::new();

    exchanges.insert(
        RpcMethod::PurchaseDailyPick.as_str().into(),
        BTreeMap::from([
            (
                "daily_pick_1".into(),
                recipe(
                    [("silver", 250)],
                    [("talent_frag:ringo_rare", 10), ("talent_coin_rare", 5)],
                    None,
                ),
            ),
            (
                "daily_pick_ringo_skin".into(),
                Recipe::skin_unlock("Ringo_Skin_Shogun_T1", "opal", 100),
            ),
            (
                "daily_pick_talent_rare".into(),
                recipe([("silver", 400)], [("talent_coin_rare", 10)], None),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::DecraftSkinBlueprint.as_str().into(),
        BTreeMap::from([
            (
                "blueprint_ringo_shogun".into(),
                recipe([("blueprint_ringo_shogun", 1)], [("essence", 300)], None),
            ),
            (
                "blueprint_catherine_vampire".into(),
                recipe(
                    [("blueprint_catherine_vampire", 1)],
                    [("essence", 300)],
                    None,
                ),
            ),
            (
                "blueprint_koshka_rave".into(),
                recipe([("blueprint_koshka_rave", 1)], [("essence", 300)], None),
            ),
        ]),
    );

    let mut talent_upgrades = BTreeMap::new();
    for talent_id in BUILTIN_TALENT_SKUS {
        talent_upgrades.insert(
            (*talent_id).to_owned(),
            Recipe {
                cost: BTreeMap::from([
                    (format!("talent_frag:{talent_id}"), 5),
                    ("silver".to_owned(), 100),
                ]),
                reward: BTreeMap::from([(format!("talent_level:{talent_id}"), 1)]),
                limit: None,
            },
        );
    }
    exchanges.insert(RpcMethod::UpgradeTalent.as_str().into(), talent_upgrades);

    exchanges.insert(
        RpcMethod::PurchaseCardPack.as_str().into(),
        BTreeMap::from([
            (
                "card_pack_glory".into(),
                recipe(
                    [("silver", 479)],
                    [("card_common", 2), ("card_rare", 1)],
                    None,
                ),
            ),
            (
                "card_pack_ice".into(),
                recipe([("gold", 199)], [("card_rare", 2), ("card_epic", 1)], None),
            ),
            (
                "card_pack_legendary".into(),
                recipe(
                    [("gold", 499)],
                    [("card_epic", 2), ("card_legendary", 1)],
                    None,
                ),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::ForgeCard.as_str().into(),
        BTreeMap::from([
            (
                "card_common".into(),
                recipe([("essence", 30)], [("card_common", 1)], None),
            ),
            (
                "card_rare".into(),
                recipe([("essence", 120)], [("card_rare", 1)], None),
            ),
            (
                "card_epic".into(),
                recipe([("essence", 360)], [("card_epic", 1)], None),
            ),
            (
                "card_legendary".into(),
                recipe([("essence", 720)], [("card_legendary", 1)], None),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::ForgeEssence.as_str().into(),
        BTreeMap::from([
            (
                "card_common".into(),
                recipe([("card_common", 1)], [("essence", 8)], None),
            ),
            (
                "card_rare".into(),
                recipe([("card_rare", 1)], [("essence", 30)], None),
            ),
            (
                "card_epic".into(),
                recipe([("card_epic", 1)], [("essence", 90)], None),
            ),
            (
                "card_legendary".into(),
                recipe([("card_legendary", 1)], [("essence", 180)], None),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::OpenRewardChest.as_str().into(),
        BTreeMap::from([
            (
                "welcome".into(),
                recipe(
                    [],
                    [
                        ("silver", 2000),
                        ("gold", 300),
                        ("essence", 600),
                        ("opal", 150),
                        ("rare_key", 1),
                    ],
                    Some(1),
                ),
            ),
            (
                "daily_free".into(),
                recipe([], [("silver", 250), ("talent_coin_rare", 5)], Some(1)),
            ),
            (
                "mystery_rare".into(),
                recipe(
                    [("rare_key", 1)],
                    [("silver", 500), ("essence", 150), ("card_rare", 1)],
                    None,
                ),
            ),
            (
                "mystery_epic".into(),
                recipe(
                    [("epic_key", 1)],
                    [("gold", 150), ("essence", 500), ("card_epic", 1)],
                    None,
                ),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::OpenInventoryChest.as_str().into(),
        BTreeMap::from([
            (
                "chest_rare_mystery".into(),
                recipe(
                    [("chest_rare_mystery", 1)],
                    [("silver", 500), ("essence", 200)],
                    None,
                ),
            ),
            (
                "chest_epic_mystery".into(),
                recipe(
                    [("chest_epic_mystery", 1)],
                    [("gold", 200), ("opal", 50)],
                    None,
                ),
            ),
            (
                "chest_blueprint".into(),
                recipe(
                    [("chest_blueprint", 1)],
                    [("blueprint_ringo_shogun", 1), ("essence", 100)],
                    None,
                ),
            ),
            (
                "chest_talent_rare".into(),
                recipe(
                    [("chest_talent_rare", 1)],
                    [("talent_frag:ringo_rare", 10), ("talent_coin_rare", 5)],
                    None,
                ),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::CollectProgressiveChest.as_str().into(),
        BTreeMap::from([
            (
                "five_hero_chest".into(),
                recipe([], [("silver", 500), ("rare_key", 1)], Some(1)),
            ),
            (
                "sinister_seven".into(),
                recipe([], [("silver", 1000), ("essence", 200)], Some(1)),
            ),
            (
                "daily_wins_3".into(),
                recipe([], [("silver", 350), ("talent_coin_rare", 3)], Some(1)),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::CollectHeroChest.as_str().into(),
        BTreeMap::from([
            (
                "starter".into(),
                recipe([], [("silver", 6500), ("essence", 200)], Some(1)),
            ),
            (
                "hero_chest_ringo".into(),
                recipe(
                    [],
                    [("silver", 250), ("talent_frag:ringo_rare", 10)],
                    Some(1),
                ),
            ),
            (
                "hero_chest_catherine".into(),
                recipe(
                    [],
                    [("silver", 250), ("talent_frag:catherine_rare", 10)],
                    Some(1),
                ),
            ),
            (
                "hero_chest_koshka".into(),
                recipe(
                    [],
                    [("silver", 250), ("talent_frag:koshka_rare", 10)],
                    Some(1),
                ),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::AttemptRedeemAscensionChest.as_str().into(),
        BTreeMap::from([(
            "ascension_chest_1".into(),
            recipe([], [("silver", 300), ("talent_coin_rare", 2)], Some(1)),
        )]),
    );
    exchanges.insert(
        RpcMethod::AttemptRedeemAscensionRankUpChest.as_str().into(),
        BTreeMap::from([(
            "ascension_rank_up_1".into(),
            recipe([], [("opal", 25), ("essence", 150)], Some(1)),
        )]),
    );
    exchanges.insert(
        RpcMethod::AttemptRedeemAscensionSeasonEndChest
            .as_str()
            .into(),
        BTreeMap::from([(
            "ascension_season_end_1".into(),
            recipe([], [("silver", 1000), ("opal", 50)], Some(1)),
        )]),
    );
    exchanges.insert(
        RpcMethod::AttemptRedeemSeasonalAscensionChest
            .as_str()
            .into(),
        BTreeMap::from([(
            "ascension_seasonal_1".into(),
            recipe(
                [("seasonal_key", 1)],
                [("opal", 50), ("essence", 250)],
                None,
            ),
        )]),
    );
    exchanges.insert(
        RpcMethod::BuyAscensionSeasonalBundle.as_str().into(),
        BTreeMap::from([(
            "ascension_seasonal_bundle".into(),
            recipe(
                [("gold", 250)],
                [
                    ("ascension_pass_seasonal", 1),
                    ("seasonal_key", 1),
                    ("silver", 500),
                ],
                Some(1),
            ),
        )]),
    );

    exchanges.insert(
        RpcMethod::OffersRedeemSku.as_str().into(),
        BTreeMap::from([
            (
                "welcome_offer".into(),
                recipe([], [("silver", 500), ("essence", 100)], Some(1)),
            ),
            (
                "starter_hero_bundle".into(),
                recipe(
                    [("silver", 6000)],
                    [("hero:Baron", 1), ("hero:Idris", 1)],
                    Some(1),
                ),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::StoreRequestPurchaseSKU.as_str().into(),
        BTreeMap::from([
            (
                "buff_glory_boost".into(),
                recipe([("gold", 150)], [("buff_glory_boost", 1)], None),
            ),
            (
                "buff_sunlight_boost".into(),
                recipe([("gold", 200)], [("buff_sunlight_boost", 1)], None),
            ),
            (
                "rare_key".into(),
                recipe([("gold", 100)], [("rare_key", 1)], None),
            ),
            (
                "epic_key".into(),
                recipe([("gold", 299)], [("epic_key", 1)], None),
            ),
            (
                "chest_rare_mystery".into(),
                recipe([("silver", 750)], [("chest_rare_mystery", 1)], None),
            ),
            (
                "chest_epic_mystery".into(),
                recipe([("gold", 350)], [("chest_epic_mystery", 1)], None),
            ),
        ]),
    );

    exchanges.insert(
        RpcMethod::GuildRedeemChest.as_str().into(),
        BTreeMap::from([(
            "guild_chest_tier1".into(),
            recipe([("silver", 200)], [("essence", 200), ("opal", 25)], None),
        )]),
    );
    exchanges.insert(
        RpcMethod::GuildCollectJoinBonus.as_str().into(),
        BTreeMap::from([(
            "guild_join_bonus".into(),
            recipe([], [("silver", 500)], Some(1)),
        )]),
    );

    for &hero_id in CANONICAL_PLAYABLE_HEROES {
        insert_hero_recipes(&mut exchanges, hero_id);
    }
    for &(skin_key, _) in BUILTIN_SKINS {
        insert_skin_recipes(&mut exchanges, skin_key);
    }

    exchanges
}

#[derive(Clone, Copy)]
enum InventoryClass {
    Card,
    Skin,
    Mastery,
    Trophy,
    Badge,
}

impl InventoryClass {
    fn from_method(method: RpcMethod) -> Option<Self> {
        Some(match method {
            RpcMethod::GetPlayerCardInventory => Self::Card,
            RpcMethod::GetPlayerSkinProgress | RpcMethod::GetSkinProgress => Self::Skin,
            RpcMethod::GetHeroMastery => Self::Mastery,
            RpcMethod::GetTrophyCase => Self::Trophy,
            RpcMethod::GetPlayerEsportsBadgeData => Self::Badge,
            _ => return None,
        })
    }

    fn slot(self) -> &'static str {
        match self {
            Self::Card => "card",
            Self::Skin => "skin",
            Self::Mastery => "mastery",
            Self::Trophy => "trophy",
            Self::Badge => "badge",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum InventoryField<'a> {
    OwnedCards(Vec<OwnedCard<'a>>),
    TrophyCase(Vec<&'a InventoryItem>),
    EsportsBadges(Vec<&'a InventoryItem>),
    #[serde(untagged)]
    SkinProgress(SkinProgress<'a>),
}

// The native card inventory reader looks up cardID and amount on every
// element. Keep the local inventory fields available to existing clients.
#[derive(Serialize)]
struct OwnedCard<'a> {
    #[serde(rename = "cardID")]
    card_id: &'a str,
    amount: u32,
    #[serde(flatten)]
    item: &'a InventoryItem,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SkinState {
    owned: bool,
    blueprints_owned: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SkinProgress<'a> {
    skins: BTreeMap<&'a str, SkinState>,
    currencies: Currency,
    // Local exchange recipes price individual items. No authoritative
    // per-rarity essence table is available.
    skin_tier_values: [(); 0],
    skin_progress: Vec<&'a InventoryItem>,
}

impl<'a> SkinProgress<'a> {
    fn from_inventory(items: &'a [InventoryItem]) -> Self {
        let mut view = Self::default();
        view.currencies.extend(
            items
                .iter()
                .filter(|item| item.slot == "currency")
                .map(|item| (item.id.clone(), item.count)),
        );
        for item in items {
            match item.slot.as_str() {
                "skin" => {
                    view.skin_progress.push(item);
                    if item.count > 0 {
                        let key = item.id.strip_prefix("skin:").unwrap_or(&item.id);
                        view.skins.entry(key).or_default().owned = true;
                    }
                }
                "blueprint" if item.count > 0 => {
                    // Only the built-in blueprint identifiers have a known
                    // skin association. Preserve unrelated operator inventory.
                    let key = match item.id.as_str() {
                        "blueprint_ringo_shogun" => "Ringo_Skin_Shogun_T1",
                        "blueprint_catherine_vampire" => "Catherine_Skin_Vampire_T1",
                        "blueprint_koshka_rave" => "Koshka_Skin_Rave_T1",
                        _ => continue,
                    };
                    view.skins.entry(key).or_default().blueprints_owned = true;
                }
                _ => {}
            }
        }
        view
    }
}

// Android 147219 and Windows 102405 both iterate every returnValue member
// as a player record. Even a fresh guest needs a nested heroes object.
#[derive(Serialize)]
#[serde(transparent)]
struct NativeMastery(BTreeMap<Uuid, PlayerMastery>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerMastery {
    heroes: BTreeMap<String, HeroMastery>,
    // Local match history is separate from inventory-backed mastery levels.
    #[serde(skip_serializing_if = "Option::is_none")]
    hero_stats: Option<Value>,
}

#[derive(Serialize)]
struct HeroMastery {
    mastery: u32,
}

impl NativeMastery {
    fn for_player<'a>(
        player_id: Uuid,
        items: impl Iterator<Item = &'a InventoryItem>,
        hero_stats: Option<Value>,
    ) -> Self {
        let heroes = items
            .map(|item| {
                let mastery = item.count;
                (item.id.clone(), HeroMastery { mastery })
            })
            .collect();
        Self(BTreeMap::from([(
            player_id,
            PlayerMastery { heroes, hero_stats },
        )]))
    }
}

#[derive(Serialize)]
struct ReceiptInventory {
    owned: Vec<InventoryItem>,
    success: bool,
}

#[derive(Serialize)]
struct TargetingCurrency<'a> {
    currency: &'a crate::auth::profile::Currency,
}

fn is_exchange(m: RpcMethod) -> bool {
    matches!(
        m,
        RpcMethod::PurchaseDailyPick
            | RpcMethod::DecraftSkinBlueprint
            | RpcMethod::UpgradeTalent
            | RpcMethod::PurchaseCardPack
            | RpcMethod::ForgeCard
            | RpcMethod::ForgeEssence
            | RpcMethod::WeaveHeroSkin
            | RpcMethod::OpenRewardChest
            | RpcMethod::OpenInventoryChest
            | RpcMethod::CollectProgressiveChest
            | RpcMethod::CollectHeroChest
            | RpcMethod::AttemptRedeemAscensionChest
            | RpcMethod::AttemptRedeemAscensionRankUpChest
            | RpcMethod::AttemptRedeemAscensionSeasonEndChest
            | RpcMethod::AttemptRedeemSeasonalAscensionChest
            | RpcMethod::BuyAscensionSeasonalBundle
            | RpcMethod::OffersRedeemSku
            | RpcMethod::StoreRequestPurchaseSKU
            | RpcMethod::GuildRedeemChest
            | RpcMethod::GuildCollectJoinBonus
    )
}

impl Content {
    pub(crate) fn builtin_defaults() -> Self {
        Self {
            views: default_views(),
            exchanges: default_exchanges(),
            ownership: OwnershipConfig::default(),
        }
    }

    pub(crate) fn merge_cosmetics(
        &mut self,
        catalog: &halcyon_data::skins::Catalog,
    ) -> Vec<ItemDefinition> {
        let mut items = Vec::new();
        for hero in &catalog.heroes {
            if hero.entity_type_id.is_none() {
                continue;
            }
            let id = Community::hero_item_id(&hero.hero_id);
            let display = Community::normalize_hero_id(&hero.hero_id).to_owned();
            items.push(ItemDefinition {
                id,
                slot: "hero".into(),
                name: display,
            });
            insert_hero_recipes(&mut self.exchanges, &hero.hero_id);
        }
        for skin in &catalog.official_skins {
            let id = Community::skin_item_id(&skin.skin_key);
            items.push(ItemDefinition {
                id,
                slot: "skin".into(),
                name: skin.skin_key.clone(),
            });
            insert_skin_recipes(&mut self.exchanges, &skin.skin_key);
        }
        items
    }

    pub fn handles(m: RpcMethod) -> bool {
        is_exchange(m) || is_manifest_method(m) || InventoryClass::from_method(m).is_some()
    }
}

impl Platform {
    /// Enable or disable hero & skin ownership enforcement (`false` by default).
    pub fn configure_enforce_ownership(&self, enabled: bool) {
        self.content
            .ownership
            .enforce_ownership
            .store(enabled, Ordering::Relaxed);
    }

    /// Returns whether hero & skin ownership enforcement is currently enabled.
    pub fn enforce_ownership(&self) -> bool {
        self.content
            .ownership
            .enforce_ownership
            .load(Ordering::Relaxed)
    }

    /// Override the weekly free-hero rotation with an explicit hero ID list.
    pub fn configure_free_hero_rotation(&self, heroes: Vec<String>) {
        let normalized: Vec<String> = heroes
            .into_iter()
            .map(|hero| Community::normalize_hero_id(&hero).to_owned())
            .filter(|hero| !hero.is_empty())
            .collect();
        *self
            .content
            .ownership
            .free_hero_rotation
            .write()
            .expect("rotation lock") = Some(normalized);
    }

    /// Clear any explicit free-hero rotation override and resume deterministic weekly rotation.
    pub fn clear_free_hero_rotation(&self) {
        *self
            .content
            .ownership
            .free_hero_rotation
            .write()
            .expect("rotation lock") = None;
    }

    /// Returns the active weekly free-hero rotation (explicit override or current UTC week).
    pub fn free_hero_rotation(&self) -> Vec<String> {
        self.free_hero_rotation_for_week(current_utc_week_index())
    }

    /// Returns the active free-hero rotation, computing the deterministic set for `week_index` if unoverridden.
    pub fn free_hero_rotation_for_week(&self, week_index: i64) -> Vec<String> {
        if let Some(configured) = self
            .content
            .ownership
            .free_hero_rotation
            .read()
            .expect("rotation lock")
            .as_ref()
        {
            return configured.clone();
        }
        deterministic_weekly_rotation(
            CANONICAL_PLAYABLE_HEROES,
            week_index,
            WEEKLY_FREE_ROTATION_COUNT,
        )
    }

    /// Override starter heroes granted idempotently to players when ownership enforcement is active.
    pub fn configure_starter_heroes(&self, heroes: Vec<String>) {
        let normalized: Vec<String> = heroes
            .into_iter()
            .map(|hero| Community::normalize_hero_id(&hero).to_owned())
            .filter(|hero| !hero.is_empty())
            .collect();
        *self
            .content
            .ownership
            .starter_heroes
            .write()
            .expect("starter lock") = normalized;
    }

    /// Returns the configured starter hero IDs.
    pub fn starter_heroes(&self) -> Vec<String> {
        self.content
            .ownership
            .starter_heroes
            .read()
            .expect("starter lock")
            .clone()
    }

    pub(crate) async fn ensure_starter_heroes_if_enforced(
        &self,
        player: Uuid,
    ) -> Result<(), Error> {
        if !self.enforce_ownership() {
            return Ok(());
        }
        let starters = self.starter_heroes();
        if !starters.is_empty() {
            self.community
                .ensure_starter_heroes(player, &starters)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn ownership_entitlements(
        &self,
        player: Uuid,
    ) -> Result<PlayerEntitlements, Error> {
        if !self.enforce_ownership() {
            return Ok(PlayerEntitlements::open());
        }
        self.ensure_starter_heroes_if_enforced(player).await?;
        let balances = self.community.inventory_balances(player).await?;
        let unlocks = Community::unlock_strings_from_balances(&balances);
        let free_unlocks = self
            .free_hero_rotation()
            .into_iter()
            .map(|hero| format!("*{}*", Community::normalize_hero_id(&hero)))
            .collect();
        Ok(PlayerEntitlements {
            can_use_all_heroes: false,
            free_unlocks,
            unlocks,
        })
    }

    /// Install trusted definitions before publishing the HTTP router.
    /// External `content.json` merges over built-in catalog views and exchange recipes.
    pub async fn with_content(mut self: Arc<Self>, path: &Path) -> Result<Arc<Self>, Error> {
        let data: File = serde_json::from_reader(std::fs::File::open(path)?)?;
        let file_ids: BTreeSet<String> = data.items.iter().map(|i| i.id.clone()).collect();
        if file_ids.len() != data.items.len()
            || data
                .views
                .iter()
                .any(|(m, v)| !is_manifest_method(RpcMethod::from_wire(m)) || !v.is_object())
        {
            return Err(Error::Config("duplicate item or invalid content view"));
        }
        let default_item_list = default_items();
        let mut known_ids: BTreeSet<String> =
            default_item_list.iter().map(|i| i.id.clone()).collect();
        known_ids.extend(file_ids.iter().cloned());
        if let Some(cosmetics) = self
            .game_data
            .as_deref()
            .and_then(halcyon_data::GameData::cosmetics)
        {
            for hero in &cosmetics.heroes {
                if hero.entity_type_id.is_some() {
                    known_ids.insert(Community::hero_item_id(&hero.hero_id));
                }
            }
            for skin in &cosmetics.official_skins {
                known_ids.insert(Community::skin_item_id(&skin.skin_key));
            }
        }
        for (method, offers) in &data.exchanges {
            if !is_exchange(RpcMethod::from_wire(method)) {
                return Err(Error::Config("unknown content exchange method"));
            }
            for (id, recipe) in offers {
                recipe.validate()?;
                if RpcMethod::from_wire(method) == RpcMethod::GuildCollectJoinBonus
                    && recipe.limit != Some(1)
                {
                    return Err(Error::Config("guild join bonus must have limit 1"));
                }
                if id.is_empty()
                    || recipe
                        .cost
                        .keys()
                        .chain(recipe.reward.keys())
                        .any(|item| !known_ids.contains(item))
                {
                    return Err(Error::Config("invalid SKU or undefined content item"));
                }
            }
        }
        let this = Arc::get_mut(&mut self)
            .ok_or(Error::Config("content must be installed before serving"))?;
        let known_refs: BTreeSet<&String> = known_ids.iter().collect();
        this.talents.configure(data.talent_progress, &known_refs)?;
        this.community.define_items(data.items).await?;
        for quest in data.quests {
            this.community.define_quest(quest).await?;
        }
        let mut merged_views = default_views();
        for (method, view) in data.views {
            let key = canonical_manifest_method(RpcMethod::from_wire(&method))
                .as_str()
                .to_owned();
            merged_views.insert(key, view);
        }
        let mut merged_exchanges = default_exchanges();
        if let Some(cosmetics) = this
            .game_data
            .as_deref()
            .and_then(halcyon_data::GameData::cosmetics)
        {
            let mut temp = Content {
                views: BTreeMap::new(),
                exchanges: merged_exchanges,
                ownership: OwnershipConfig::default(),
            };
            let _ = temp.merge_cosmetics(cosmetics);
            merged_exchanges = temp.exchanges;
        }
        for (method, offers) in data.exchanges {
            merged_exchanges.entry(method).or_default().extend(offers);
        }
        this.content.views = merged_views;
        this.content.exchanges = merged_exchanges;
        this.talents.install_match_authority(&this.app)?;
        Ok(self)
    }

    pub(crate) async fn content_rpc(
        &self,
        build: crate::ClientBuild,
        profile: &PlayerProfile,
        m: RpcMethod,
        params: &[Value],
    ) -> Result<Value, Error> {
        if is_manifest_method(m) {
            let canonical = canonical_manifest_method(m);
            let view = match self.content.views.get(canonical.as_str()) {
                Some(view) => view.clone(),
                None => default_manifest_value(canonical).ok_or(Error::Internal)?,
            };
            let fields = self.meta.player_fields(profile.player_id).await?;
            let entitlements = self.ownership_entitlements(profile.player_id).await?;
            let mut info = self.player_info_with_entitlements(
                build,
                profile,
                Default::default(),
                entitlements,
            );
            let target_currency = serde_json::to_value(TargetingCurrency {
                currency: &fields.currency,
            })?;
            info.as_object_mut()
                .expect("profile")
                .extend(view.as_object().expect("manifest fields").clone());
            let authority = serde_json::to_value(fields)?;
            info.as_object_mut()
                .expect("profile")
                .extend(authority.as_object().expect("profile activity").clone());
            // Configured targeting fields are opaque. Currency remains authoritative.
            if let Some(targeting) = info.get_mut("targeting").and_then(Value::as_object_mut) {
                targeting.extend(
                    target_currency
                        .as_object()
                        .expect("targeting currency")
                        .clone(),
                );
            }
            // The PC menu parses these two documents from a string returnValue.
            // getSkinManifest already has that representation on both builds.
            if build == crate::ClientBuild::Windows102405
                && matches!(
                    m,
                    RpcMethod::GetBuffManifest | RpcMethod::GetSeasonRewardsManifest
                )
            {
                return Ok(Value::String(serde_json::to_string(&info)?));
            }
            return Ok(info);
        }
        if let Some(class) = InventoryClass::from_method(m) {
            self.ensure_starter_heroes_if_enforced(profile.player_id)
                .await?;
            let owned = Inventory::deserialize(
                self.community
                    .execute(profile.player_id, Action::Inventory)
                    .await?,
            )?;
            let items = owned.items.iter().filter(|item| item.slot == class.slot());
            let inventory = match class {
                InventoryClass::Card => InventoryField::OwnedCards(
                    items
                        .map(|item| OwnedCard {
                            card_id: &item.id,
                            amount: item.count,
                            item,
                        })
                        .collect(),
                ),
                InventoryClass::Skin => {
                    InventoryField::SkinProgress(SkinProgress::from_inventory(&owned.items))
                }
                InventoryClass::Mastery => {
                    let hero_stats = match build {
                        crate::ClientBuild::Android147219 => {
                            let stats = self.meta.hero_stats(profile.player_id).await?;
                            stats
                                .as_array()
                                .is_some_and(|v| !v.is_empty())
                                .then_some(stats)
                        }
                        crate::ClientBuild::Windows102405 => None,
                    };
                    return Ok(serde_json::to_value(NativeMastery::for_player(
                        profile.player_id,
                        items,
                        hero_stats,
                    ))?);
                }
                InventoryClass::Trophy => InventoryField::TrophyCase(items.collect()),
                InventoryClass::Badge => InventoryField::EsportsBadges(items.collect()),
            };
            let mut info = self.project_player_info(build, profile).await?;
            let patch = serde_json::to_value(inventory)?;
            info.as_object_mut()
                .expect("player profile")
                .extend(patch.as_object().expect("inventory projection").clone());
            return Ok(info);
        }
        let offers = self
            .content
            .exchanges
            .get(m.as_str())
            .ok_or(Error::Unavailable("offer unavailable"))?;
        let first = params.get(1);
        let resource = first.and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| {
                    ["sku", "product_id", "resourceId", "id", "chestId"]
                        .iter()
                        .find_map(|k| v.get(k)?.as_str().map(str::to_owned))
                })
        });
        let sku = resource.as_deref().unwrap_or("default");
        let recipe = offers
            .get(sku)
            .or_else(|| {
                if m == RpcMethod::StoreRequestPurchaseSKU && sku.starts_with('*') {
                    offers.get(&Community::hero_item_id(sku))
                } else {
                    None
                }
            })
            .ok_or(Error::Unavailable("offer unavailable"))?;
        let original_receipt = Sha256::digest(serde_json::to_vec(&(m, params))?).into();
        let (receipt, previous) = if m == RpcMethod::UpgradeTalent {
            let key = match first.and_then(|arg| arg.get("operationId")) {
                None => original_receipt,
                Some(value) => {
                    let id = value
                        .as_str()
                        .and_then(|raw| uuid::Uuid::parse_str(raw).ok())
                        .filter(|id| !id.is_nil())
                        .ok_or(Error::Invalid)?;
                    // Local extension. Reusing the operation ID for a different SKU
                    // reaches the storage transaction's existing conflict check.
                    Sha256::digest(serde_json::to_vec(&("talent-upgrade-operation", id))?).into()
                }
            };
            // Recognize an existing bearer-independent receipt once. Moving it to
            // the new key frees subsequent native actions for the same talent.
            (
                key,
                Some(Sha256::digest(serde_json::to_vec(&(m, &params[1..]))?).into()),
            )
        } else {
            (original_receipt, None)
        };
        self.community
            .redeem_with_previous_key(
                profile.player_id,
                m.as_str().into(),
                sku.into(),
                receipt,
                previous,
                recipe.clone(),
            )
            .await?;
        if matches!(
            m,
            RpcMethod::GuildRedeemChest | RpcMethod::GuildCollectJoinBonus
        ) {
            return crate::social::community::guild_state(&self.community, profile.player_id).await;
        }
        let owned = Inventory::deserialize(
            self.community
                .execute(profile.player_id, Action::Inventory)
                .await?,
        )?;
        let mut info = self.project_player_info(build, profile).await?;
        let patch = serde_json::to_value(ReceiptInventory {
            owned: owned.items,
            success: true,
        })?;
        info.as_object_mut()
            .expect("player profile")
            .extend(patch.as_object().expect("receipt inventory").clone());
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Platform};
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
    };
    use halcyon_platform::{
        AppState, HostError, HostResult, HostedMatch, MatchHost, PlatformConfig, Reservation,
    };
    use serde::Serialize;
    use tower::ServiceExt;

    #[test]
    fn native_mastery_uses_hero_keys_and_integer_values() {
        let id = Uuid::nil();
        let item = InventoryItem {
            id: "*Amael*".into(),
            name: "Amael".into(),
            slot: "mastery".into(),
            count: 17,
            equipped: false,
        };
        let value =
            serde_json::to_value(NativeMastery::for_player(id, std::iter::once(&item), None))
                .unwrap();
        let record = &value[id.to_string()];
        assert_eq!(record.as_object().unwrap().len(), 1);
        let hero = &record["heroes"]["*Amael*"];
        assert_eq!(hero.as_object().unwrap().len(), 1);
        assert_eq!(hero["mastery"].as_u64(), Some(17));
    }

    struct DummyHost;
    impl MatchHost for DummyHost {
        fn reserve(&self, _reservation: Reservation) -> HostResult<HostedMatch> {
            Err(HostError::HostUnavailable)
        }
    }

    #[derive(Serialize)]
    struct TestEnvelope<'a, P> {
        method: &'a str,
        params: P,
    }

    #[derive(Serialize)]
    struct TestRecipe {
        cost: BTreeMap<String, u32>,
        reward: BTreeMap<String, u32>,
        limit: Option<u32>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct CustomContentFile {
        items: Vec<ItemDefinition>,
        views: BTreeMap<String, Value>,
        exchanges: BTreeMap<String, BTreeMap<String, TestRecipe>>,
    }

    #[derive(Serialize)]
    struct CustomDailyPickerView {
        #[serde(rename = "dailyPicker")]
        daily_picker: Vec<&'static str>,
        custom_override: bool,
    }

    async fn open_test_platform(dir: &Path) -> Arc<Platform> {
        let db = dir.join("app.sqlite");
        let app = AppState::open(
            PlatformConfig {
                database_path: db.clone(),
                public_address: "localhost:8443".into(),
                seats_per_match: 5,
            },
            Arc::new(DummyHost),
        )
        .unwrap();
        Platform::new(
            app,
            Config {
                authority: "localhost:8443".into(),
                notify_authority: "127.0.0.1:0".into(),
            },
            &[42; 32],
            &db,
            None,
        )
        .unwrap()
    }

    async fn rpc_raw(api: &Router, method: RpcMethod, params: impl Serialize) -> Value {
        let m = method.as_str();
        let req = Request::post(format!("/JSONRpc/{m}"))
            .body(Body::from(
                serde_json::to_string(&TestEnvelope { method: m, params }).unwrap(),
            ))
            .unwrap();
        let resp = api.clone().oneshot(req).await.unwrap();
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap()
    }

    async fn rpc_ok(api: &Router, method: RpcMethod, params: impl Serialize) -> Value {
        let body = rpc_raw(api, method, params).await;
        assert_eq!(body["code"], 0, "{} failed: {body}", method.as_str());
        body
    }

    async fn create_session(api: &Router) -> (Uuid, String, String, Value) {
        let created = rpc_ok(
            api,
            RpcMethod::CreateGuestPlayer,
            (
                "kindred",
                "en",
                "US",
                "production",
                "en",
                "BAKLAVA",
                "android",
                "",
                "147219",
                1,
                "test-device",
                "model",
                "0",
            ),
        )
        .await;
        let guest_handle = created["returnValue"]["playerUUID"]
            .as_str()
            .unwrap()
            .to_owned();
        let session = rpc_ok(
            api,
            RpcMethod::StartSessionForPlayer,
            (guest_handle.as_str(),),
        )
        .await;
        let player_id =
            Uuid::parse_str(session["returnValue"]["playerUUID"].as_str().unwrap()).unwrap();
        let token = session["sessionToken"].as_str().unwrap().to_owned();
        (
            player_id,
            guest_handle,
            token,
            session["returnValue"].clone(),
        )
    }

    #[tokio::test]
    async fn builtin_manifests_cover_all_13_rpcs_without_content_json() {
        let temp = tempfile::tempdir().unwrap();
        let platform = open_test_platform(temp.path()).await;
        assert!(!platform.enforce_ownership());
        let api = platform.rpc();
        let (_, _, token, start_info) = create_session(&api).await;
        assert_eq!(start_info["playerInfo"]["canUseAllHeroes"], true);

        let expected = [
            (RpcMethod::GetCardBoxManifest, "cardBoxManifest"),
            (RpcMethod::RefreshCardBoxManifest, "cardBoxManifest"),
            (RpcMethod::GetForgeManifest, "forgeManifest"),
            (RpcMethod::GetBuffManifest, "buffManifest"),
            (RpcMethod::GetSeasonRewardsManifest, "seasonModels"),
            (RpcMethod::GetRewardsManifest, "rewardChests"),
            (
                RpcMethod::GetRewardChestDefinitions,
                "rewardChestDefinitions",
            ),
            (
                RpcMethod::GetProgressiveChestDescriptions,
                "progressiveChests",
            ),
            (RpcMethod::GetHeroChestData, "heroChests"),
            (RpcMethod::GetAscensionDisplayData, "playerAscensionData"),
            (RpcMethod::GetDailyPicker, "dailyPicker"),
            (RpcMethod::OffersGetData, "activeCampaigns"),
            (RpcMethod::GetLiveEventData, "events"),
        ];
        for (method, key) in expected {
            let resp = rpc_ok(&api, method, (&token,)).await;
            assert!(
                resp["returnValue"].get(key).is_some(),
                "{} missing expected manifest key {key}",
                method.as_str()
            );
            assert!(resp["returnValue"]["targeting"]["currency"].is_object());
        }
    }

    #[tokio::test]
    async fn external_content_json_merges_and_overrides_builtin_defaults() {
        let temp = tempfile::tempdir().unwrap();
        let content_path = temp.path().join("content.json");
        let file = CustomContentFile {
            items: vec![ItemDefinition {
                id: "custom_badge".into(),
                slot: "badge".into(),
                name: "Custom Badge".into(),
            }],
            views: BTreeMap::from([(
                RpcMethod::GetDailyPicker.as_str().to_owned(),
                serde_json::to_value(CustomDailyPickerView {
                    daily_picker: vec!["custom_pick"],
                    custom_override: true,
                })
                .unwrap(),
            )]),
            exchanges: BTreeMap::from([(
                RpcMethod::OpenRewardChest.as_str().to_owned(),
                BTreeMap::from([(
                    "custom_chest".into(),
                    TestRecipe {
                        cost: BTreeMap::new(),
                        reward: BTreeMap::from([
                            ("silver".into(), 777),
                            ("custom_badge".into(), 1),
                        ]),
                        limit: Some(1),
                    },
                )]),
            )]),
        };
        std::fs::write(&content_path, serde_json::to_vec(&file).unwrap()).unwrap();

        let platform = open_test_platform(temp.path())
            .await
            .with_content(&content_path)
            .await
            .unwrap();
        let api = platform.rpc();
        let (_, _, token, _) = create_session(&api).await;

        // Overridden manifest reflects external override.
        let picker = rpc_ok(&api, RpcMethod::GetDailyPicker, (&token,)).await;
        assert_eq!(picker["returnValue"]["custom_override"], true);
        assert_eq!(picker["returnValue"]["dailyPicker"][0], "custom_pick");

        // Unspecified manifests keep built-in defaults.
        let forge = rpc_ok(&api, RpcMethod::GetForgeManifest, (&token,)).await;
        assert!(forge["returnValue"]["forgeManifest"].is_array());

        // Custom exchange and built-in exchange both work cleanly.
        let custom = rpc_ok(&api, RpcMethod::OpenRewardChest, (&token, "custom_chest")).await;
        assert_eq!(custom["returnValue"]["currency"]["silver"], 777);
        let welcome = rpc_ok(&api, RpcMethod::OpenRewardChest, (&token, "welcome")).await;
        assert_eq!(welcome["returnValue"]["currency"]["silver"], 2777);
    }

    #[tokio::test]
    async fn builtin_exchanges_execute_chests_cards_forge_talents_and_guild_authoritatively() {
        let temp = tempfile::tempdir().unwrap();
        let platform = open_test_platform(temp.path()).await;
        let api = platform.rpc();
        let (player_id, _, token, _) = create_session(&api).await;

        // Welcome chest -> +2000 silver, +300 gold, +600 essence, +150 opal, +1 rare_key
        let welcome = rpc_ok(&api, RpcMethod::OpenRewardChest, (&token, "welcome")).await;
        assert_eq!(welcome["returnValue"]["currency"]["silver"], 2000);
        assert_eq!(welcome["returnValue"]["currency"]["gold"], 300);

        // Mystery chest consumes rare_key -> +500 silver, +150 essence, +1 card_rare
        let mystery = rpc_ok(&api, RpcMethod::OpenRewardChest, (&token, "mystery_rare")).await;
        assert_eq!(mystery["returnValue"]["currency"]["silver"], 2500);

        // Decraft rare card -> +30 essence, craft common card -> -30 essence
        rpc_ok(&api, RpcMethod::ForgeEssence, (&token, "card_rare")).await;
        let forged = rpc_ok(&api, RpcMethod::ForgeCard, (&token, "card_common")).await;
        assert_eq!(forged["returnValue"]["currency"]["essence"], 750);

        let cards = rpc_ok(&api, RpcMethod::GetPlayerCardInventory, (&token,)).await;
        let owned_cards = cards["returnValue"]["ownedCards"].as_array().unwrap();
        assert!(
            owned_cards
                .iter()
                .any(|c| c["id"] == "card_common" && c["count"] == 1)
        );

        // Purchase talent fragments via DailyPicker and upgrade talent authoritatively.
        rpc_ok(&api, RpcMethod::PurchaseDailyPick, (&token, "daily_pick_1")).await;
        rpc_ok(&api, RpcMethod::UpgradeTalent, (&token, "ringo_rare")).await;
        let balances = platform
            .community
            .inventory_balances(player_id)
            .await
            .unwrap();
        assert_eq!(balances.get("talent_level:ringo_rare"), Some(&1));
        assert_eq!(balances.get("talent_frag:ringo_rare"), Some(&5));

        let gd_dir = tempfile::tempdir().unwrap();
        let mut gd_platform = open_test_platform(gd_dir.path()).await;
        Platform::configure_game_data(
            &mut gd_platform,
            Some(Arc::clone(halcyon_data::GameData::builtin())),
        )
        .unwrap();
        let gd_api = gd_platform.rpc();
        let (_, _, gd_token, _) = create_session(&gd_api).await;
        rpc_ok(&gd_api, RpcMethod::OpenRewardChest, (&gd_token, "welcome")).await;
        rpc_ok(
            &gd_api,
            RpcMethod::PurchaseDailyPick,
            (&gd_token, "daily_pick_1"),
        )
        .await;
        rpc_ok(&gd_api, RpcMethod::UpgradeTalent, (&gd_token, "ringo_rare")).await;
        let talents = rpc_ok(&gd_api, RpcMethod::GetTalentsData, (&gd_token,)).await;
        assert_eq!(talents["returnValue"]["ringo_rare"]["level"], 1);
        assert_eq!(talents["returnValue"]["ringo_rare"]["fragments"], 5);

        // Guild chest & join bonus require membership, then execute cleanly without content.json.
        let unguilded = rpc_raw(
            &api,
            RpcMethod::GuildCollectJoinBonus,
            (&token, "guild_join_bonus"),
        )
        .await;
        assert_eq!(unguilded["code"], -5);

        #[derive(Serialize)]
        struct GuildArgs {
            name: &'static str,
            tag: &'static str,
        }
        rpc_ok(
            &api,
            RpcMethod::CreateGuild,
            (
                &token,
                GuildArgs {
                    name: "EconomyGuild",
                    tag: "ECO",
                },
            ),
        )
        .await;
        let guild_join = rpc_ok(
            &api,
            RpcMethod::GuildCollectJoinBonus,
            (&token, "guild_join_bonus"),
        )
        .await;
        assert_eq!(guild_join["code"], 0);
        rpc_ok(
            &api,
            RpcMethod::GuildRedeemChest,
            (&token, "guild_chest_tier1"),
        )
        .await;
    }

    #[tokio::test]
    async fn ownership_enforcement_persists_starters_rotation_and_hero_skin_unlocks() {
        let temp = tempfile::tempdir().unwrap();
        let platform = open_test_platform(temp.path()).await;
        platform.configure_enforce_ownership(true);
        platform.configure_free_hero_rotation(vec!["Kestrel".into(), "Skaarf".into()]);
        assert!(platform.enforce_ownership());

        let api = platform.rpc();
        let (player_id, guest_handle, token, info) = create_session(&api).await;
        let pinfo = &info["playerInfo"];
        assert_eq!(pinfo["canUseAllHeroes"], false);
        assert_eq!(
            pinfo["freeunlocks"],
            serde_json::to_value(vec!["*Kestrel*", "*Hero010*"]).unwrap()
        );
        let unlocks: Vec<String> = serde_json::from_value(pinfo["unlocks"].clone()).unwrap();
        for starter in ["*Ringo*", "*Catherine*", "*Koshka*", "*Hero010*"] {
            assert!(unlocks.contains(&starter.to_owned()), "missing {starter}");
        }

        // Welcome chest gives 600 essence + 150 opal + 2000 silver; top up silver via community for hero unlock.
        rpc_ok(&api, RpcMethod::OpenRewardChest, (&token, "welcome")).await;
        platform
            .community
            .award_item(Uuid::new_v4(), player_id, "silver".into(), 7000)
            .await
            .unwrap();

        // Purchase hero:Baron with silver + weave Catherine Vampire skin with essence.
        rpc_ok(
            &api,
            RpcMethod::StoreRequestPurchaseSKU,
            (&token, "hero:Baron"),
        )
        .await;
        rpc_ok(
            &api,
            RpcMethod::WeaveHeroSkin,
            (&token, "Catherine_Skin_Vampire_T1"),
        )
        .await;

        // Re-purchasing an already owned skin via another SKU/method must reject without charging opal.
        let dup = rpc_raw(
            &api,
            RpcMethod::StoreRequestPurchaseSKU,
            (&token, "skin:Catherine_Skin_Vampire_T1"),
        )
        .await;
        assert_ne!(dup["code"], 0);

        // Unowned Ringo Shogun skin CAN still be bought with the unspent 150 opal.
        let bought_skin = rpc_ok(
            &api,
            RpcMethod::StoreRequestPurchaseSKU,
            (&token, "skin:Ringo_Skin_Shogun_T1"),
        )
        .await;
        assert_eq!(bought_skin["returnValue"]["currency"]["opal"], 0);

        let refreshed = rpc_ok(&api, RpcMethod::GetPlayerInfo, (&token,)).await;
        let unlocks: Vec<String> =
            serde_json::from_value(refreshed["returnValue"]["unlocks"].clone()).unwrap();
        for expected in [
            "*Baron*",
            "*Ringo*",
            "Catherine_Skin_Vampire_T1",
            "Ringo_Skin_Shogun_T1",
        ] {
            assert!(unlocks.contains(&expected.to_owned()), "missing {expected}");
        }

        // Unlocks and currency survive platform reopen on the same SQLite database.
        drop(api);
        drop(platform);
        let reopened = open_test_platform(temp.path()).await;
        reopened.configure_enforce_ownership(true);
        let reopened_api = reopened.rpc();
        let restarted = rpc_ok(
            &reopened_api,
            RpcMethod::StartSessionForPlayer,
            (guest_handle.as_str(),),
        )
        .await;
        let reopened_pinfo = &restarted["returnValue"]["playerInfo"];
        let persisted: Vec<String> =
            serde_json::from_value(reopened_pinfo["unlocks"].clone()).unwrap();
        assert_eq!(reopened_pinfo["canUseAllHeroes"], false);
        assert!(persisted.contains(&"*Baron*".to_owned()));
        assert!(persisted.contains(&"Catherine_Skin_Vampire_T1".to_owned()));
        assert!(persisted.contains(&"Ringo_Skin_Shogun_T1".to_owned()));
    }
}
