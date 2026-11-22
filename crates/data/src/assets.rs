//! Embedded static CE 4.13.4 game data and navigation mesh bytes.

pub(crate) const UNITS: &[u8] = include_bytes!("../assets/delivery/units.json");
pub(crate) const ITEMS: &[u8] = include_bytes!("../assets/delivery/items.json");
pub(crate) const ENTITY_MANIFEST: &[u8] = include_bytes!("../assets/delivery/entity_manifest.json");
pub(crate) const RULES: &[u8] = include_bytes!("../assets/delivery/rules.json");
pub(crate) const OFFICIAL_RULES: &[u8] = include_bytes!("../assets/delivery/official_rules.json");
pub(crate) const ABILITY_RAW: &[u8] = include_bytes!("../assets/delivery/ability_raw.json");
pub(crate) const COMBAT_CONSTANTS: &[u8] =
    include_bytes!("../assets/delivery/combat_constants.json");
pub(crate) const CATALOG: &[u8] = include_bytes!("../assets/delivery/catalog.json");

pub(crate) const ABILITIES: &[u8] = include_bytes!("../assets/extra/abilities.json");
pub(crate) const UNITS_FULL: &[u8] = include_bytes!("../assets/extra/units_full.json");
pub(crate) const TALENTS_FULL: &[u8] = include_bytes!("../assets/extra/talents_full.json");
pub(crate) const ITEMS_FULL: &[u8] = include_bytes!("../assets/extra/items_full.json");
pub(crate) const ITEM_STORES: &[u8] = include_bytes!("../assets/extra/item_stores.json");
pub(crate) const HEROES_AND_SKINS: &[u8] = include_bytes!("../assets/extra/heroes_and_skins.json");
pub(crate) const SERVER_CONSTANTS: &[u8] = include_bytes!("../assets/extra/server_constants.json");
pub(crate) const CFF0_COMPLETE_INDEX: &[u8] =
    include_bytes!("../assets/extra/cff0_complete_index.json");

pub(crate) const LANGUAGES_INDEX: &[u8] =
    include_bytes!("../assets/extra/localization/languages_index.json");
pub(crate) const LANG_EN: &[u8] = include_bytes!("../assets/extra/localization/en.json");
pub(crate) const LANG_ZH_CN: &[u8] = include_bytes!("../assets/extra/localization/zh_CN.json");

pub(crate) const MAPS_NAVMESH_INDEX: &[u8] =
    include_bytes!("../assets/extra/maps/navmesh_index.json");
pub(crate) const MAPS_LEVEL_LAYOUTS: &[u8] =
    include_bytes!("../assets/extra/maps/level_layouts.json");
pub(crate) const MAPS_CAMPS_AND_MODES: &[u8] =
    include_bytes!("../assets/extra/maps/camps_and_modes.json");

pub(crate) const OPCODES_OBSERVED: &[u8] =
    include_bytes!("../assets/extra/protocol_empirical/opcodes_observed.json");
pub(crate) const REPLAY_ENTITIES_5V5: &[u8] =
    include_bytes!("../assets/extra/protocol_empirical/replay_entities_5v5.json");

macro_rules! navmesh_assets {
    ($($file:literal),* $(,)?) => {
        pub(crate) fn embedded_navmesh(file: &str) -> Option<&'static [u8]> {
            match file {
                $($file => Some(include_bytes!(concat!("../assets/extra/maps/navmesh/", $file))),)*
                _ => None,
            }
        }
    };
}

navmesh_assets!(
    "A001__A001_nav.navmesh",
    "A001__A001_vis.navmesh",
    "A001__navMesh_aramWOSpawn.navmesh",
    "A001__navMesh_aramWSpawn.navmesh",
    "A001__navmesh_horde.navmesh",
    "C001__C001_navMesh.navmesh",
    "C001__C001_visMesh.navmesh",
    "D001__D001_navMesh.navmesh",
    "D001__D001_visMesh.navmesh",
    "F002__F002_navMesh.navmesh",
    "F002__F002_visMesh.navmesh",
    "F002__Tutorial_5v5_01.navmesh",
    "F002__Tutorial_5v5_02.navmesh",
    "F002__Tutorial_5v5_02_Koshka.navmesh",
    "F003__navMeshes__ARAL_5v5_WO_Platforms_andMidJungle.navmesh",
    "F003__navMeshes__ARAL_5v5_W_Platforms_andMidJungle.navmesh",
);
