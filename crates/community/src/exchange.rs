use crate::{
    Community, CommunityError, GroupKind, Result,
    economy::{
        HERO_ITEM_PREFIX, SKIN_ITEM_PREFIX, hero_item_id, skin_item_id,
        store::{add_item, held},
    },
    orm::ensure_player,
    schema::{
        community_equipment as equipment, community_inventory as inventory,
        community_members as members, community_redemptions as receipts,
    },
};
use diesel::{dsl::exists, prelude::*};
use halcyon_types::ce::RpcMethod;
use serde::Deserialize;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Costs, rewards and lifetime purchase limits are operator-owned game rules.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    #[serde(default)]
    pub cost: BTreeMap<String, u32>,
    pub reward: BTreeMap<String, u32>,
    pub limit: Option<u32>,
}

impl Recipe {
    /// Construct a one-time server-authoritative recipe unlocking a hero entitlement.
    pub fn hero_unlock(hero_id: &str, currency: &str, cost: u32) -> Self {
        Self {
            cost: BTreeMap::from([(currency.to_owned(), cost)]),
            reward: BTreeMap::from([(hero_item_id(hero_id), 1)]),
            limit: Some(1),
        }
    }

    /// Construct a one-time server-authoritative recipe unlocking a skin entitlement.
    pub fn skin_unlock(skin_key: &str, currency: &str, cost: u32) -> Self {
        Self {
            cost: BTreeMap::from([(currency.to_owned(), cost)]),
            reward: BTreeMap::from([(skin_item_id(skin_key), 1)]),
            limit: Some(1),
        }
    }

    fn is_paid_single_entitlement(&self) -> bool {
        self.limit == Some(1)
            && !self.cost.is_empty()
            && !self.reward.is_empty()
            && self.reward.iter().all(|(item, &count)| {
                count == 1
                    && (item.starts_with(HERO_ITEM_PREFIX) || item.starts_with(SKIN_ITEM_PREFIX))
            })
    }

    pub fn validate(&self) -> Result<()> {
        if self.reward.is_empty()
            || self.limit == Some(0)
            || (self.cost.is_empty() && self.limit.is_none())
            || self
                .cost
                .values()
                .chain(self.reward.values())
                .any(|&n| n == 0)
        {
            return Err(CommunityError::Invalid(
                "invalid cost, reward or grant limit",
            ));
        }
        Ok(())
    }
}

impl Community {
    /// Spend and grant atomically. An exact transport retry has no side effects.
    pub async fn redeem(
        &self,
        player: Uuid,
        operation: String,
        sku: String,
        request: [u8; 32],
        recipe: Recipe,
    ) -> Result<()> {
        self.redeem_with_previous_key(player, operation, sku, request, None, recipe)
            .await
    }

    /// Recognize an exact request already committed under an older receipt key.
    pub async fn redeem_with_previous_key(
        &self,
        player: Uuid,
        operation: String,
        sku: String,
        request: [u8; 32],
        previous: Option<[u8; 32]>,
        recipe: Recipe,
    ) -> Result<()> {
        recipe.validate()?;
        let method = RpcMethod::from_wire(&operation);
        if method == RpcMethod::GuildCollectJoinBonus && recipe.limit != Some(1) {
            return Err(CommunityError::Invalid(
                "guild join bonus must have a one-claim limit",
            ));
        }
        self.orm_transaction(move |db| {
            let player = player.to_string();
            ensure_player(db, &player)?;
            if matches!(
                method,
                RpcMethod::GuildRedeemChest | RpcMethod::GuildCollectJoinBonus
            ) {
                let member = diesel::select(exists(
                    members::table
                        .filter(members::player.eq(&player))
                        .filter(members::kind.eq(GroupKind::Guild.as_str())),
                ))
                .get_result::<bool>(db)?;
                if !member {
                    return Err(CommunityError::Forbidden);
                }
            }
            let request = request.as_slice();
            let prior_query = |receipt| {
                receipts::table
                    .find((&player, receipt))
                    .select((receipts::operation, receipts::sku))
            };
            let mut prior = prior_query(request)
                .first::<(String, String)>(db)
                .optional()?
                .map(|row| (true, row));
            if prior.is_none()
                && let Some(previous) = previous.as_ref()
            {
                prior = prior_query(previous.as_slice())
                    .first::<(String, String)>(db)
                    .optional()?
                    .map(|row| (false, row));
            }
            if let Some((current, (old_operation, old_sku))) = prior {
                if old_operation != operation || old_sku != sku {
                    return Err(CommunityError::Conflict("receipt already used"));
                }
                if !current && let Some(previous) = previous.as_ref() {
                    diesel::update(receipts::table.find((&player, previous.as_slice())))
                        .set(receipts::request.eq(request))
                        .execute(db)?;
                }
                return Ok(());
            }
            let offers = receipts::table
                .filter(receipts::player.eq(&player))
                .filter(receipts::operation.eq(&operation));
            if method == RpcMethod::GuildCollectJoinBonus
                && diesel::select(exists(offers)).get_result::<bool>(db)?
            {
                return Err(CommunityError::Conflict(
                    "guild join bonus was already collected",
                ));
            }
            if let Some(limit) = recipe.limit {
                let used = offers
                    .filter(receipts::sku.eq(&sku))
                    .count()
                    .get_result::<i64>(db)?;
                if used >= i64::from(limit) {
                    return Err(CommunityError::Conflict("offer limit reached"));
                }
            }
            if recipe.is_paid_single_entitlement() {
                let mut already_owned = true;
                for item in recipe.reward.keys() {
                    if held(db, &player, item)? == 0 {
                        already_owned = false;
                        break;
                    }
                }
                if already_owned {
                    return Err(CommunityError::Conflict("entitlement already owned"));
                }
            }
            for (item, cost) in &recipe.cost {
                match held(db, &player, item)?.checked_sub(*cost) {
                    None => return Err(CommunityError::Conflict("insufficient inventory")),
                    Some(0) => {
                        diesel::delete(
                            equipment::table
                                .filter(equipment::player.eq(&player))
                                .filter(equipment::item.eq(item)),
                        )
                        .execute(db)?;
                        diesel::delete(inventory::table.find((&player, item))).execute(db)?;
                    }
                    Some(remaining) => {
                        diesel::update(inventory::table.find((&player, item)))
                            .set(inventory::count.eq(i64::from(remaining)))
                            .execute(db)?;
                    }
                }
            }
            for (item, count) in &recipe.reward {
                add_item(db, &player, item, *count)?;
            }
            diesel::insert_into(receipts::table)
                .values((
                    receipts::player.eq(&player),
                    receipts::operation.eq(operation),
                    receipts::sku.eq(sku),
                    receipts::request.eq(request),
                ))
                .execute(db)?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ItemDefinition;
    use crate::economy::{hero_item_id, skin_item_id};

    #[tokio::test]
    async fn starter_heroes_and_hero_skin_unlock_recipes_enforce_single_ownership() {
        let store = Community::open(":memory:".as_ref()).unwrap();
        let player = Uuid::new_v4();
        store
            .observe_player(player, "StarterTester".into(), true)
            .await
            .unwrap();
        store
            .define_items(vec![
                ItemDefinition {
                    id: "silver".into(),
                    slot: "currency".into(),
                    name: "Silver".into(),
                },
                ItemDefinition {
                    id: "essence".into(),
                    slot: "currency".into(),
                    name: "Essence".into(),
                },
                ItemDefinition {
                    id: hero_item_id("Baron"),
                    slot: "hero".into(),
                    name: "Baron".into(),
                },
                ItemDefinition {
                    id: skin_item_id("Ringo_Skin_Pirate"),
                    slot: "skin".into(),
                    name: "Ringo_Skin_Pirate".into(),
                },
            ])
            .await
            .unwrap();

        let starters: Vec<String> = Community::DEFAULT_STARTER_HEROES
            .iter()
            .map(|h| (*h).to_owned())
            .collect();
        let first_grant = store
            .ensure_starter_heroes(player, &starters)
            .await
            .unwrap();
        assert_eq!(first_grant.len(), Community::DEFAULT_STARTER_HEROES.len());
        let repeat_grant = store
            .ensure_starter_heroes(player, &starters)
            .await
            .unwrap();
        assert!(repeat_grant.is_empty());
        assert!(store.has_hero(player, "Ringo").await.unwrap());
        assert!(!store.has_hero(player, "Baron").await.unwrap());

        store
            .award_item(Uuid::new_v4(), player, "silver".into(), 10_000)
            .await
            .unwrap();
        store
            .award_item(Uuid::new_v4(), player, "essence".into(), 500)
            .await
            .unwrap();

        // Attempting to buy an already-owned starter hero is rejected without debiting silver.
        let ringo_buy = store
            .redeem(
                player,
                "storeRequestPurchaseSKU".into(),
                "hero:Ringo".into(),
                [1; 32],
                Recipe::hero_unlock("Ringo", "silver", 8_000),
            )
            .await;
        assert!(matches!(ringo_buy, Err(CommunityError::Conflict(_))));
        assert_eq!(
            store.inventory_balances(player).await.unwrap()["silver"],
            10_000
        );

        // Purchasing Baron succeeds once and is idempotent under the same receipt.
        let baron_recipe = Recipe::hero_unlock("Baron", "silver", 8_000);
        store
            .redeem(
                player,
                "storeRequestPurchaseSKU".into(),
                "hero:Baron".into(),
                [2; 32],
                baron_recipe.clone(),
            )
            .await
            .unwrap();
        store
            .redeem(
                player,
                "storeRequestPurchaseSKU".into(),
                "hero:Baron".into(),
                [2; 32],
                baron_recipe.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            store.inventory_balances(player).await.unwrap()["silver"],
            2_000
        );
        assert!(store.has_hero(player, "Baron").await.unwrap());

        // Weaving an unowned skin works once and updates unlock projection.
        let skin_recipe = Recipe::skin_unlock("Ringo_Skin_Pirate", "essence", 500);
        store
            .redeem(
                player,
                "weaveHeroSkin".into(),
                "Ringo_Skin_Pirate".into(),
                [3; 32],
                skin_recipe.clone(),
            )
            .await
            .unwrap();
        assert!(store.has_skin(player, "Ringo_Skin_Pirate").await.unwrap());
        assert!(
            !store
                .inventory_balances(player)
                .await
                .unwrap()
                .contains_key("essence")
        );

        let unlocks = store.player_unlock_strings(player).await.unwrap();
        assert!(unlocks.contains(&"*Baron*".to_owned()));
        assert!(unlocks.contains(&"*Ringo*".to_owned()));
        assert!(unlocks.contains(&"Ringo_Skin_Pirate".to_owned()));
    }
}
