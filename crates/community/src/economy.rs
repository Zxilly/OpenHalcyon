pub(crate) mod store;

use diesel::SqliteConnection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use crate::{Community, CommunityError, Result, validated};

pub(crate) const HERO_ITEM_PREFIX: &str = "hero:";
pub(crate) const SKIN_ITEM_PREFIX: &str = "skin:";

pub(crate) fn normalize_hero_id(raw: &str) -> &str {
    Community::normalize_hero_id(raw)
}

pub(crate) fn hero_item_id(hero_id: &str) -> String {
    Community::hero_item_id(hero_id)
}

pub(crate) fn skin_item_id(skin_key: &str) -> String {
    Community::skin_item_id(skin_key)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDefinition {
    pub id: String,
    pub slot: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestDefinition {
    pub id: String,
    pub category: String,
    pub title: String,
    pub goal: u32,
    pub skippable: bool,
    pub reward: Option<(String, u32)>,
}

pub(crate) fn key(value: String) -> Result<String> {
    let value = validated(value, 80, true)?;
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
    {
        return Err(CommunityError::Invalid("invalid item, slot, or quest id"));
    }
    Ok(value)
}

fn validate_item_batch(definitions: &[ItemDefinition]) -> Result<Vec<(String, String, String)>> {
    definitions
        .iter()
        .map(|definition| {
            let id = key(definition.id.clone())?;
            let slot = key(definition.slot.clone())?;
            let name = validated(definition.name.clone(), 64, true)?;
            Ok((id, slot, name))
        })
        .collect()
}

impl Community {
    /// Default starter heroes granted to new accounts when ownership enforcement is active.
    pub const DEFAULT_STARTER_HEROES: &'static [&'static str] =
        &["Ringo", "Catherine", "Koshka", "Hero010"];

    /// Strips surrounding `*...*` / `hero:` delimiters and canonicalizes official engine aliases.
    pub fn normalize_hero_id(raw: &str) -> &str {
        let trimmed = raw.trim();
        let trimmed = trimmed.strip_prefix(HERO_ITEM_PREFIX).unwrap_or(trimmed);
        let inner = trimmed
            .strip_prefix('*')
            .and_then(|s| s.strip_suffix('*'))
            .unwrap_or(trimmed);
        match inner {
            "Krul" => "Hero009",
            "Skaarf" => "Hero010",
            "Rona" => "Hero016",
            "Taka" => "Sayoc",
            other => other,
        }
    }

    /// Canonical community inventory key for an owned hero entitlement (`hero:<id>`).
    pub fn hero_item_id(hero_id: &str) -> String {
        let stripped = hero_id.trim();
        let stripped = stripped.strip_prefix(HERO_ITEM_PREFIX).unwrap_or(stripped);
        format!("{HERO_ITEM_PREFIX}{}", Self::normalize_hero_id(stripped))
    }

    /// Canonical community inventory key for an owned skin entitlement (`skin:<key>`).
    pub fn skin_item_id(skin_key: &str) -> String {
        let trimmed = skin_key.trim();
        let stripped = trimmed.strip_prefix(SKIN_ITEM_PREFIX).unwrap_or(trimmed);
        format!("{SKIN_ITEM_PREFIX}{stripped}")
    }

    /// Extracts CE wire unlock strings (`*<hero>*` and `<skin_key>`) from inventory balances.
    pub fn unlock_strings_from_balances(balances: &BTreeMap<String, u32>) -> Vec<String> {
        let mut unlocks = BTreeSet::new();
        for (item, &count) in balances {
            if count == 0 {
                continue;
            }
            if let Some(hero) = item.strip_prefix(HERO_ITEM_PREFIX) {
                let hero = Self::normalize_hero_id(hero);
                if !hero.is_empty() {
                    unlocks.insert(format!("*{hero}*"));
                }
            } else if let Some(skin) = item.strip_prefix(SKIN_ITEM_PREFIX)
                && !skin.is_empty()
            {
                unlocks.insert(skin.to_owned());
            }
        }
        unlocks.into_iter().collect()
    }

    /// Extracts owned canonical hero IDs from inventory balances (`hero:<id>` with count > 0).
    pub fn owned_hero_ids_from_balances(balances: &BTreeMap<String, u32>) -> BTreeSet<String> {
        balances
            .iter()
            .filter(|(_, count)| **count > 0)
            .filter_map(|(item, _)| item.strip_prefix(HERO_ITEM_PREFIX))
            .map(Self::normalize_hero_id)
            .filter(|hero| !hero.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Extracts owned skin keys from inventory balances (`skin:<key>` with count > 0).
    pub fn owned_skin_keys_from_balances(balances: &BTreeMap<String, u32>) -> BTreeSet<String> {
        balances
            .iter()
            .filter(|(_, count)| **count > 0)
            .filter_map(|(item, _)| item.strip_prefix(SKIN_ITEM_PREFIX))
            .filter(|skin| !skin.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Read the player's canonical inventory balances for a trusted content projection.
    pub async fn inventory_balances(
        &self,
        player: Uuid,
    ) -> Result<std::collections::BTreeMap<String, u32>> {
        self.with_orm(move |db| store::inventory_balances(db, &player.to_string()))
            .await
    }

    /// Define equipable content from trusted configuration.
    pub async fn define_item(&self, definition: ItemDefinition) -> Result<()> {
        let id = key(definition.id)?;
        let slot = key(definition.slot)?;
        let name = validated(definition.name, 64, true)?;
        self.orm_transaction(move |db| store::define_item(db, &id, &slot, &name))
            .await
    }

    /// Define a batch of catalog items inside a single synchronous transaction.
    pub fn define_items_sync(&self, definitions: &[ItemDefinition]) -> Result<()> {
        let validated = validate_item_batch(definitions)?;
        self.orm_transaction_sync(move |db| store::define_items_batch(db, &validated))
    }

    /// Define a batch of catalog items inside a single async transaction.
    pub async fn define_items(&self, definitions: Vec<ItemDefinition>) -> Result<()> {
        let validated = validate_item_batch(&definitions)?;
        self.orm_transaction(move |db| store::define_items_batch(db, &validated))
            .await
    }

    /// Grant starter hero entitlements once per player atomically and idempotently.
    pub async fn ensure_starter_heroes(
        &self,
        player: Uuid,
        hero_ids: &[String],
    ) -> Result<Vec<String>> {
        let hero_ids = hero_ids.to_vec();
        self.orm_transaction(move |db| store::ensure_starter_heroes(db, player, &hero_ids))
            .await
    }

    /// Read owned hero IDs and skin keys from persisted player inventory.
    pub async fn owned_unlocks(
        &self,
        player: Uuid,
    ) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
        let balances = self.inventory_balances(player).await?;
        Ok((
            Self::owned_hero_ids_from_balances(&balances),
            Self::owned_skin_keys_from_balances(&balances),
        ))
    }

    /// Project owned hero (`*Hero*`) and skin (`Skin_Key`) wire unlock strings.
    pub async fn player_unlock_strings(&self, player: Uuid) -> Result<Vec<String>> {
        let balances = self.inventory_balances(player).await?;
        Ok(Self::unlock_strings_from_balances(&balances))
    }

    /// Return whether the player owns `hero:<id>` in persisted inventory.
    pub async fn has_hero(&self, player: Uuid, hero_id: &str) -> Result<bool> {
        let target = Self::hero_item_id(hero_id);
        let balances = self.inventory_balances(player).await?;
        Ok(balances.get(&target).copied().unwrap_or(0) > 0)
    }

    /// Return whether the player owns `skin:<key>` in persisted inventory.
    pub async fn has_skin(&self, player: Uuid, skin_key: &str) -> Result<bool> {
        let target = Self::skin_item_id(skin_key);
        let balances = self.inventory_balances(player).await?;
        Ok(balances.get(&target).copied().unwrap_or(0) > 0)
    }

    pub async fn define_quest(&self, definition: QuestDefinition) -> Result<()> {
        let id = key(definition.id)?;
        let category = key(definition.category)?;
        let title = validated(definition.title, 128, true)?;
        let goal = definition.goal;
        let skippable = definition.skippable;
        if goal == 0
            || definition
                .reward
                .as_ref()
                .is_some_and(|(_, count)| *count == 0)
        {
            return Err(CommunityError::Invalid(
                "quest goal and reward count must be positive",
            ));
        }
        let (item, count) = match definition.reward {
            Some((item, count)) => (Some(key(item)?), Some(count)),
            None => (None, None),
        };
        self.orm_transaction(move |db| {
            store::define_quest(
                db,
                &store::QuestRow {
                    id,
                    category,
                    title,
                    goal: i64::from(goal),
                    skippable,
                    reward_item: item,
                    reward_count: count.map(i64::from),
                },
            )
        })
        .await
    }

    /// Grant an earned item exactly once per trusted grant id.
    pub async fn award_item(
        &self,
        grant: Uuid,
        player: Uuid,
        item: String,
        count: u32,
    ) -> Result<()> {
        self.orm_transaction(move |db| store::award_item(db, grant, player, &item, count))
            .await
    }

    /// Apply the grant inside a caller-owned Diesel transaction with its source receipt.
    pub fn award_item_in_orm_transaction(
        db: &mut SqliteConnection,
        grant: Uuid,
        player: Uuid,
        item: &str,
        count: u32,
    ) -> Result<()> {
        store::award_item(db, grant, player, item, count)
    }

    /// Apply verified progress exactly once per trusted event id.
    pub async fn record_progress(
        &self,
        event: Uuid,
        player: Uuid,
        quest: String,
        amount: u32,
    ) -> Result<()> {
        let quest = key(quest)?;
        if amount == 0 {
            return Err(CommunityError::Invalid("progress must be positive"));
        }
        self.orm_transaction(move |db| store::record_progress(db, event, player, &quest, amount))
            .await
    }
}
