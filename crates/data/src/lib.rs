//! Embedded CE 4.13.4 game data and typed lookup indexes. Unknown fields retain their original names and values.
mod ability_parameter;
pub use ability_parameter::{AbilityParameter, DamageOperand, ModeledTalent, TalentParameter};
pub mod ability_profiles;
pub use ability_profiles::{
    BuffKind, BuffTarget, BuffWireSpec, CcKind, ChildEntityWireSpec, CombatChildTemplate,
    DEFAULT_MUZZLE_LOCATOR_HASH, FlyoutKind, HeroAbilityPfx, HeroAbilityProfile, HitEffectSpec,
    HydratedAbilityCatalog, HydratedSlotParams, MotionKind, MotionWireSpec,
    NON_PLAYABLE_HERO_TEMPLATES, ProjectileKind, ProjectileWireSpec, RecastWireSpec, SlotWireSpec,
    StatModKind, ZoneKind, ZoneWireSpec, all_hero_ability_profiles, hero_ability_profile,
    hero_ability_profile_by_id, hero_ability_profile_by_template, hero_projectile_def_idx,
    hero_slot_muzzle_hash, hero_slot_projectile_def_idx, playable_hero_ability_profiles,
    resolve_slot_pfx,
};
mod ability_slots;
pub use ability_slots::{
    AbilityAction, AbilityEntryKind, AbilityForm, AbilitySetEntry, AbilitySlot, HeroAbilitySlots,
    HeroSystemAbility, all_hero_ability_slots, lookup_hero_ability_slots,
    lookup_hero_ability_slots_by_id, lookup_hero_ability_slots_by_raw,
};
pub mod ability_table;
pub use ability_table::{
    NATIVE_ABILITIES, NativeAbilityMeta, native_ability, native_ability_by_key, native_cooldowns,
    native_energy_costs, native_range, native_startup,
};
pub mod baptiste;
mod basic_attacks;
pub use basic_attacks::{
    BaptisteBasicAttack, BasicProjectileProfile, CELESTE_QUEEN_T3_PROJECTILE, CaineBasicAttack,
    GWEN_BOOMSTICK_PROJECTILE, HERO_BASIC_ATTACKS, HeroBasicAttackProfile,
    IDRIS_EMPOWERED_PROJECTILE, IDRIS_RANGED_PROJECTILE, IdrisBasicAttack, KarasAttack,
    LYRA_HEAVY_PROJECTILE, MagnusAttack, RingoAttack, YlvaAttack, fnv1a_32_const,
    hero_basic_attack_profile, hero_basic_attack_profile_by_raw, is_valid_hero_basic_projectile,
    is_valid_hero_basic_selector,
};
mod assets;
pub mod combat_content;
pub use combat_content::TalentRarity;
mod difficulty;
mod entity_template;
mod item_bonuses;
pub mod items;
mod native_maps;
mod navmesh;
pub mod navmesh_polyanya;
pub use polyanya;
pub mod pfx_effects;
pub use pfx_effects::{
    PfxArchetype, PfxEffectEntry, PfxRole, archetype_pfx, hero_ability_pfx, lookup_pfx_by_hash,
    pfx_hash,
};
pub mod reference;
pub use native_maps::{
    Area, CampOrMode, CampSpawn, ExtractedParameter, LevelLayout, MeshHeader, MeshInfo, NativeMaps,
    PlacedCamp, Placement,
};
pub use navmesh::{NavMesh, NavMeshError, RouteSearch};
pub mod skins;
mod talent_buffs;
mod unit_rewards;
pub use difficulty::{BotDifficulty, BotDifficultyExt, bot_difficulty_rules_digest};
pub use entity_template::{EntityTemplate, TemplateRole};
pub use halcyon_types::ce::{KnownQueue, NativeMode};
pub use halcyon_types::{RULES_VERSION, TalentLevels};
pub use talent_buffs::{
    hero_talent_slot_is_reversed, talent_buff_by_name, talent_buff_definition, talent_buff_name,
    talent_component_hash,
};
pub use unit_rewards::SoloLaneRewards;

/// Matchmaking ID observed in the iOS-era ARAL requests.
pub const LEGACY_ARAL_QUEUE: &str = KnownQueue::CasualAral.as_str();
pub const THREE_PER_SIDE_SEATS: usize = 6;
pub const LEGACY_ARAL_SEATS: usize = THREE_PER_SIDE_SEATS;

/// Numeric ARAL entitlement per hero template. This never identifies a named talent.
pub const ARAL_TALENT_RULES_PREFIX: &str = "aral-talent-levels:";

/// Public talent triplets independently cross-checked against delivery entity template IDs.
pub struct AralTalentHero {
    pub template: u16,
    pub hero: &'static str,
    pub inventory_family: &'static str,
    pub asset_family: &'static str,
    pub definitions_by_rarity: [&'static str; 3],
}

pub const ARAL_TALENT_HEROES: [AralTalentHero; 25] = [
    AralTalentHero {
        template: 249,
        hero: "*Glaive*",
        inventory_family: "glaive",
        asset_family: "Glaive",
        definitions_by_rarity: ["ViolentAfterburn", "StunningBloodsong", "TwistedPursuit"],
    },
    AralTalentHero {
        template: 250,
        hero: "*SAW*",
        inventory_family: "saw",
        asset_family: "SAW",
        definitions_by_rarity: ["PiercingBullets", "SpeedySpinUp", "RoadRage"],
    },
    AralTalentHero {
        template: 254,
        hero: "*Hero009*",
        inventory_family: "krul",
        asset_family: "Krul",
        definitions_by_rarity: ["DeadMansBarrier", "HealingSmite", "CursedBlade"],
    },
    AralTalentHero {
        template: 255,
        hero: "*Hero010*",
        inventory_family: "skaarf",
        asset_family: "Skaarf",
        definitions_by_rarity: ["Splitfire", "FlashFire", "FlamingSludge"],
    },
    AralTalentHero {
        template: 257,
        hero: "*Ardan*",
        inventory_family: "ardan",
        asset_family: "Ardan",
        definitions_by_rarity: ["Vanguardian", "HeavyHitter", "KnockoutPunch"],
    },
    AralTalentHero {
        template: 258,
        hero: "*Vox*",
        inventory_family: "vox",
        asset_family: "Vox",
        definitions_by_rarity: ["DeepDash", "SoundBarrier", "EchoChamber"],
    },
    AralTalentHero {
        template: 260,
        hero: "*Hero016*",
        inventory_family: "rona",
        asset_family: "Rona",
        definitions_by_rarity: ["MOARRage", "HeroicBrawler", "FastWhirlwind"],
    },
    AralTalentHero {
        template: 265,
        hero: "*Skye*",
        inventory_family: "skye",
        asset_family: "Skye",
        definitions_by_rarity: ["EnhancedThrusters", "RainingDeath", "PiercingBarrage"],
    },
    AralTalentHero {
        template: 266,
        hero: "*Reim*",
        inventory_family: "reim",
        asset_family: "Reim",
        definitions_by_rarity: ["CreepingCold", "LongWinter", "Revenant"],
    },
    AralTalentHero {
        template: 268,
        hero: "*Alpha*",
        inventory_family: "alpha",
        asset_family: "Alpha",
        definitions_by_rarity: ["CoreOverclock", "PrimeTime", "Acceleration"],
    },
    AralTalentHero {
        template: 269,
        hero: "*Lyra*",
        inventory_family: "lyra",
        asset_family: "Lyra",
        definitions_by_rarity: ["TwinMissiles", "MobileBulwark", "GythianWard"],
    },
    AralTalentHero {
        template: 273,
        hero: "*Idris*",
        inventory_family: "idris",
        asset_family: "Idris",
        definitions_by_rarity: ["PathOfTheSeeker", "ChaChaChakram", "ShimmerHeal"],
    },
    AralTalentHero {
        template: 275,
        hero: "*Lance*",
        inventory_family: "lance",
        asset_family: "Lance",
        definitions_by_rarity: ["ReinforcedWalls", "Rollout", "Striker"],
    },
    AralTalentHero {
        template: 280,
        hero: "*Blackfeather*",
        inventory_family: "blackfeather",
        asset_family: "Blackfeather",
        definitions_by_rarity: ["HummingbirdHeart", "PointGuard", "Elusiveness"],
    },
    AralTalentHero {
        template: 285,
        hero: "*Celeste*",
        inventory_family: "celeste",
        asset_family: "Celeste",
        definitions_by_rarity: ["YoungStar", "CoreLeafClover", "GalaxyCollapse"],
    },
    AralTalentHero {
        template: 395,
        hero: "*Gwen*",
        inventory_family: "gwen",
        asset_family: "Gwen",
        definitions_by_rarity: ["SpeedLoader", "Skedaddling", "ThreeOfAKind"],
    },
    AralTalentHero {
        template: 399,
        hero: "*Baptiste*",
        inventory_family: "baptiste",
        asset_family: "Baptiste",
        definitions_by_rarity: ["BadBadMojo", "TheReaper", "ArmyOfSouls"],
    },
    AralTalentHero {
        template: 413,
        hero: "*Varya*",
        inventory_family: "varya",
        asset_family: "Varya",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 418,
        hero: "*Magnus*",
        inventory_family: "magnus",
        asset_family: "Magnus",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 436,
        hero: "*Ylva*",
        inventory_family: "ylva",
        asset_family: "Ylva",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 439,
        hero: "*Yates*",
        inventory_family: "yates",
        asset_family: "Yates",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 440,
        hero: "*Inara*",
        inventory_family: "inara",
        asset_family: "Inara",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 915,
        hero: "*Caine*",
        inventory_family: "caine",
        asset_family: "Caine",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 925,
        hero: "*Amael*",
        inventory_family: "amael",
        asset_family: "Amael",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
    AralTalentHero {
        template: 926,
        hero: "*Karas*",
        inventory_family: "karas",
        asset_family: "Karas",
        definitions_by_rarity: ["TalentA", "TalentB", "TalentC"],
    },
];

/// Returns whether a queue mode uses equippable Hero Talents (ARAL, Blitz, or Practice).
pub fn supports_talents(mode: &str) -> bool {
    mode == LEGACY_ARAL_QUEUE
        || KnownQueue::parse(mode).is_some_and(|queue| {
            queue.mode().is_blitz()
                || matches!(
                    queue,
                    KnownQueue::BattleRoyaleBotsSolo | KnownQueue::Practice
                )
        })
}

pub fn valid_talent_levels(mode: &str, seats: usize, grants: &[TalentLevels]) -> bool {
    let allow_all_heroes = KnownQueue::parse(mode)
        .is_some_and(|queue| queue.mode().is_blitz() || queue == KnownQueue::Practice);
    grants.is_empty()
        || (supports_talents(mode)
            && seats == grants.len()
            && grants.iter().flatten().all(|(hero, _)| {
                ARAL_TALENT_HEROES
                    .iter()
                    .any(|entry| entry.template == *hero)
                    || (allow_all_heroes && *hero > 0)
            }))
}

/// These exact queue IDs advertise six human seats (three per side).
pub fn three_per_side(mode: &str) -> bool {
    KnownQueue::parse(mode).is_some_and(KnownQueue::requires_six_humans)
}

/// Returns true for any 3-per-side (6-hero) map mode, including solo bot queues.
pub fn three_per_side_map(mode: &str) -> bool {
    KnownQueue::parse(mode).is_some_and(KnownQueue::is_three_per_side_map)
}

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, OnceLock},
};

#[derive(Debug, Deserialize)]
pub struct Unit {
    pub name: String,
    pub hp: f32,
    pub energy: f32,
    pub weapon: f32,
    pub armor: f32,
    pub shield: f32,
    pub range: f32,
    pub attack_speed: f32,
    pub move_speed: f32,
    pub hp_per_level: f32,
    pub energy_per_level: f32,
    pub weapon_per_level: f32,
    pub armor_per_level: f32,
    pub shield_per_level: f32,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub cost_a: Option<u32>,
    pub cost_b: Option<u32>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestEntry {
    pub name: String,
    pub entity_type_id: u16,
    pub pair_index: u16,
    pub path: String,
}

#[derive(Debug, Default)]
pub struct GameData {
    pub units: Vec<Unit>,
    pub items: Vec<Item>,
    pub manifest: Vec<ManifestEntry>,
    pub rules: Vec<Value>,
    pub official_rules: Value,
    pub abilities: Vec<Value>,
    pub combat_constants: Value,
    pub hero_names: Vec<String>,
    pub skin_names: Vec<String>,
    pub(crate) references: Option<reference::References>,
    pub(crate) native_maps: Option<NativeMaps>,
    pub(crate) solo_lane_rewards: Option<SoloLaneRewards>,
    pub(crate) item_bonuses: item_bonuses::ItemBonuses,
    pub(crate) skins: Option<skins::SkinIndex>,
    pub(crate) combat: combat_content::CombatContent,
    pub(crate) item_catalog: Option<items::ItemCatalog>,
}
impl GameData {
    /// Returns the lazily parsed singleton built from the repository's embedded CE 4.13.4 assets.
    pub fn builtin() -> &'static Arc<Self> {
        static BUILTIN: OnceLock<Arc<GameData>> = OnceLock::new();
        BUILTIN.get_or_init(|| {
            Arc::new(
                Self::load_builtin().expect("embedded built-in CE 4.13.4 game data must be valid"),
            )
        })
    }

    fn load_builtin() -> io::Result<Self> {
        let catalog = parse_catalog(assets::CATALOG)?;
        let references = reference::References::load_builtin()?;
        let mut combat = combat_content::CombatContent::load_builtin()?;
        combat.resolve_tooltip_operands(&references);
        let item_catalog = items::ItemCatalog::load_builtin()?;
        let solo_lane_rewards = SoloLaneRewards::from_rows(combat.units())?;
        let item_bonuses = item_bonuses::ItemBonuses::from_catalog(&item_catalog)?;
        let native_maps = NativeMaps::load_builtin()?;
        let mut opt_catalog = Some(catalog);
        let skins = skins::SkinIndex::load_builtin(&mut opt_catalog)?;
        let mut catalog = opt_catalog.unwrap_or_default();
        Ok(Self {
            units: parse_json(assets::UNITS, "delivery/units.json")?,
            items: parse_json(assets::ITEMS, "delivery/items.json")?,
            manifest: parse_json(assets::ENTITY_MANIFEST, "delivery/entity_manifest.json")?,
            rules: parse_json(assets::RULES, "delivery/rules.json")?,
            official_rules: parse_json(assets::OFFICIAL_RULES, "delivery/official_rules.json")?,
            abilities: parse_json(assets::ABILITY_RAW, "delivery/ability_raw.json")?,
            combat_constants: parse_json(
                assets::COMBAT_CONSTANTS,
                "delivery/combat_constants.json",
            )?,
            hero_names: std::mem::take(&mut catalog.heroes),
            skin_names: catalog.skins,
            references: Some(references),
            native_maps: Some(native_maps),
            solo_lane_rewards: Some(solo_lane_rewards),
            item_bonuses,
            skins: Some(skins),
            combat,
            item_catalog: Some(item_catalog),
        })
    }

    pub fn references(&self) -> Option<&reference::References> {
        self.references.as_ref()
    }
    /// Borrows an unambiguous rank table. Lookups preserve the hero and ability IDs.
    pub fn ability_ranks(&self, hero: &str, ability: &str, variable: &str) -> Option<&[f32]> {
        self.combat
            .ability(hero, ability)?
            .variable(variable)?
            .ranks
            .as_deref()
    }
    pub fn item_catalog(&self) -> Option<&items::ItemCatalog> {
        self.item_catalog.as_ref()
    }
    pub fn standard_5v5_items(&self) -> Option<&BTreeSet<String>> {
        self.item_catalog.as_ref().map(|i| i.standard_five())
    }
    pub fn supplemental_item_bonus(&self, item: &str, stat: u8) -> Option<f32> {
        self.item_bonuses.get(item, stat)
    }
    pub fn unit(&self, name: &str) -> Option<&Unit> {
        self.units.iter().find(|v| v.name == name)
    }
    pub fn native_maps(&self) -> Option<&NativeMaps> {
        self.native_maps.as_ref()
    }
    pub fn type_id(&self, name: &str) -> Option<u16> {
        self.manifest
            .iter()
            .find(|v| v.name.trim_matches('*') == name)
            .map(|v| v.entity_type_id)
    }
}

pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8], name: &str) -> io::Result<T> {
    serde_json::from_slice(bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{name}: {e}")))
}

#[derive(Default)]
pub(crate) struct DraftCatalog {
    pub(crate) heroes: Vec<String>,
    pub(crate) skins: Vec<String>,
}

pub(crate) fn parse_catalog(bytes: &[u8]) -> io::Result<DraftCatalog> {
    let names: Vec<String> = parse_json(bytes, "delivery/catalog.json")?;
    let mut catalog = DraftCatalog::default();
    for name in names {
        validate_name(&name)?;
        if let Some(hero) = name.strip_prefix('*').and_then(|s| s.strip_suffix('*')) {
            catalog.heroes.push(hero.to_owned())
        } else {
            catalog.skins.push(name)
        }
    }
    Ok(catalog)
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty() || name.len() > 32 || !name.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid 0x0453 catalog name",
        ));
    }
    Ok(())
}

/// Extract the names advertised in server-to-client 0x0453 records, in order.
pub fn catalog_from_trace(trace: impl io::BufRead) -> io::Result<Vec<String>> {
    #[derive(Deserialize)]
    enum Direction {
        #[serde(rename = "S2C")]
        ServerToClient,
        #[serde(other)]
        Other,
    }
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid 0x0453 record");
    let mut names = Vec::new();
    for line in trace.lines() {
        let row: Value = serde_json::from_str(&line?).map_err(io::Error::other)?;
        if !matches!(
            Direction::deserialize(&row["dir"]),
            Ok(Direction::ServerToClient)
        ) || row["opcode"].as_u64() != Some(u64::from(halcyon_types::DRAFT_CATALOG_ENTRY_TAG))
        {
            continue;
        }
        let hex = row["payload"].as_str().ok_or_else(invalid)?;
        let mut bytes = [0; 38];
        if hex.len() != bytes.len() * 2 {
            return Err(invalid());
        }
        data_encoding::HEXLOWER_PERMISSIVE
            .decode_mut(hex.as_bytes(), &mut bytes)
            .map_err(|_| invalid())?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        let name = std::str::from_utf8(&bytes[..end]).map_err(|_| invalid())?;
        validate_name(name)?;
        names.push(name.to_owned());
    }
    Ok(names)
}
