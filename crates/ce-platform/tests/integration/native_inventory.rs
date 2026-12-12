//! Synthetic contracts based on the Android 147219 and Windows 102405
//! inventory readers. Grants, prices and whole-pack completion are local.
use super::{manifest_platform, rpc};
use crate::native_rpc::guest_with_revision;
use axum::Router;
use halcyon_ce_platform::{ClientBuild, Platform, RpcMethod};
use serde_json::Value;
use std::path::Path;

async fn inventory_router(dir: &Path, build: ClientBuild) -> Router {
    let content =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/native-inventory-content.json");
    let mut platform = manifest_platform(dir, halcyon_data::GameData::builtin(), None)
        .with_content(&content)
        .await
        .unwrap();
    Platform::configure_client_build(&mut platform, build).unwrap();
    platform.rpc()
}

async fn begin(router: &Router, device: &str, build: ClientBuild) -> Value {
    let rev = build.revision().to_string();
    let guest = rpc(
        router,
        RpcMethod::CreateGuestPlayer.as_str(),
        guest_with_revision(device, "0", &rev),
    )
    .await;
    let session = rpc(
        router,
        RpcMethod::StartSessionForPlayer.as_str(),
        (&guest["returnValue"]["playerUUID"],),
    )
    .await;
    assert_eq!(session["code"], 0);
    session
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/native-inventory.json")).unwrap()
}

#[tokio::test]
async fn equipment_cards_and_mastery_are_scoped_to_the_requesting_player() {
    let expected = fixture();
    let dir = tempfile::tempdir().unwrap();
    let build = ClientBuild::Windows102405;
    let router = inventory_router(dir.path(), build).await;
    for (device, granted) in [("owner", true), ("other", false)] {
        let start = begin(&router, device, build).await;
        let token = &start["sessionToken"];
        let player = start["returnValue"]["playerUUID"].as_str().unwrap();
        if granted {
            let result = rpc(
                &router,
                RpcMethod::CollectHeroChest.as_str(),
                (token, "test_loadout"),
            )
            .await;
            assert_eq!(result["code"], 0);
            let method = RpcMethod::EquipToSlot.as_str();
            for (slot, sku) in [
                ("social_ping_pack", "sample_pack"),
                ("charm", "sample_charm"),
                ("hat", "sample_hat"),
            ] {
                let result =
                    rpc(&router, method, (token, "player_global_loadout", slot, sku)).await;
                assert_eq!(result["code"], 0, "{slot}");
                assert_eq!(
                    result["returnValue"]["player_global_loadout"][slot][sku]["equipped"],
                    true
                );
            }
            for (slot, item) in [("hat", "sample_charm"), ("card", "sample_card")] {
                let invalid = rpc(
                    &router,
                    method,
                    (token, "player_global_loadout", slot, item),
                )
                .await;
                assert_eq!(invalid["code"], -32602);
            }
            let equip = rpc(
                &router,
                RpcMethod::EquipToSlot.as_str(),
                (token, "hat", "sample_hat"),
            )
            .await;
            assert_eq!(
                equip["returnValue"]["player_global_loadout"],
                expected["equipped"]
            );
            assert_eq!(
                equip["returnValue"]["playerGlobalLoadout"]["hat"],
                "sample_hat"
            );
        }
        for method in [
            RpcMethod::GetInventoryGroups,
            RpcMethod::GetEquipmentSlotInfo,
            RpcMethod::PlayerGlobalLoadout,
            RpcMethod::EquippedHat,
            RpcMethod::EquippedPingPack,
            RpcMethod::EquippedEmoji,
        ] {
            let result = rpc(&router, method.as_str(), (token,)).await;
            assert_eq!(result["code"], 0, "{}", method.as_str());
            assert_eq!(
                result["returnValue"]["player_global_loadout"],
                expected[if granted { "equipped" } else { "empty" }],
                "{}",
                method.as_str()
            );
        }
        let mastery = rpc(&router, RpcMethod::GetHeroMastery.as_str(), (token,)).await;
        let data = &mastery["returnValue"];
        assert_eq!(data.as_object().unwrap().len(), 1);
        let cards = rpc(
            &router,
            RpcMethod::GetPlayerCardInventory.as_str(),
            (token,),
        )
        .await;
        let cards = &cards["returnValue"]["ownedCards"];
        if granted {
            assert_eq!(data[player], expected["mastery"]);
            assert_eq!(cards, &expected["ownedCards"]);
        } else {
            assert!(data[player]["heroes"].as_object().unwrap().is_empty());
            assert!(cards.as_array().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn player_skin_progress_tracks_store_purchases_and_blueprint_exchange() {
    let expected = fixture();
    for build in [ClientBuild::Android147219, ClientBuild::Windows102405] {
        let dir = tempfile::tempdir().unwrap();
        let router = inventory_router(dir.path(), build).await;
        let session = begin(&router, "skins", build).await;
        let token = &session["sessionToken"];
        let progress = || rpc(&router, RpcMethod::GetPlayerSkinProgress.as_str(), (token,));
        assert!(
            progress().await["returnValue"]["skins"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        let grant = rpc(
            &router,
            RpcMethod::CollectHeroChest.as_str(),
            (token, "test_loadout"),
        )
        .await;
        assert_eq!(grant["code"], 0);
        let initial = progress().await;
        let body = &initial["returnValue"];
        assert_eq!(body["skins"], expected["skins"]);
        assert_eq!(body["currencies"], expected["currencies"]);
        assert!(body["skinTierValues"].as_array().unwrap().is_empty());
        assert_eq!(
            body["skinProgress"][0]["id"],
            "skin:Catherine_Skin_Vampire_T1"
        );
        for (method, sku) in [
            (
                RpcMethod::StoreRequestPurchaseSKU,
                "skin:Ringo_Skin_Shogun_T1",
            ),
            (RpcMethod::DecraftSkinBlueprint, "blueprint_ringo_shogun"),
        ] {
            let done = rpc(&router, method.as_str(), (token, sku)).await;
            assert_eq!(done["code"], 0, "{}", method.as_str());
        }
        let after = progress().await;
        let body = &after["returnValue"];
        assert_eq!(body["skins"]["Ringo_Skin_Shogun_T1"]["owned"], true);
        assert_eq!(
            body["skins"]["Ringo_Skin_Shogun_T1"]["blueprintsOwned"],
            false
        );
        assert_eq!(body["currencies"]["opal"].as_u64(), Some(150));
        assert_eq!(body["currencies"]["essence"].as_u64(), Some(300));
    }
}
