//! Shared 3-lane structure, static scenery, dynamic entity spawn, and opening visibility
//! helpers shared across 3v3 Halcyon Fold, Blitz, ARAL, and 5v5 opening/reconnect snapshots.

use std::collections::HashSet;

use crate::Room;
use crate::replication::{
    Batch, actor_visibility_message, messages::wire_id, uses_visibility_toggle,
};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{EntityLifeState, EntitySpawnBody, Message};
use halcyon_sim::{ActorView, Kind, World};

const SCENERY_ACTOR_BASE: u32 = 2000;
pub(crate) const JUNGLE_SHOP_SLOT: u8 = 16;

pub(crate) const JUNGLE_SHOP_ACTOR: u32 = SCENERY_ACTOR_BASE + JUNGLE_SHOP_SLOT as u32;

/// Ruleset selecting slot lookup and strictness for shared 3-lane structure tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThreeLaneStructureMode {
    /// 3v3 Halcyon Fold or Blitz (`halcyon_fold_structure_slot` / `blitz_structure_slot`).
    FoldOrBlitz,
    /// ARAL (`aral_structure_slot`, requiring exact team bounds & template/slot alignment).
    Aral,
}

/// Static 3-lane scenery table selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SceneryVariant {
    /// 3v3 Halcyon Fold (base shops `slv=1 / 450 HP`, vision beacons, Jungle Shop center).
    Fold,
    /// Standard Blitz (`blitz_bots_solo` / `blitz_pvp_pure` / `blitz_pvp_ranked`: base shops `slv=3 / 526 HP`,
    /// vision beacons, standard Jungle Shop center).
    BlitzStandard,
    /// Blitz Revamp (base shops `slv=3 / 526 HP`, vision beacons, Blitz Jungle Shop center).
    Blitz,
    /// Legacy/Solo ARAL (base shops `slv=12 / 868 HP` + vision beacons only, matching wire sign bits).
    Aral,
}

fn sane_three_lane_entity(entity: ActorView<'_>, check_team_and_cap: bool) -> bool {
    (1..=u32::from(u16::MAX) - 1500).contains(&entity.id)
        && (!check_team_and_cap || (entity.team < 2 && entity.hp() <= entity.max_hp()))
        && entity.position().x.is_finite()
        && entity.position().y.is_finite()
        && entity.hp().is_finite()
        && entity.max_hp().is_finite()
        && (entity.hp() > 0.0
            || (check_team_and_cap
                && entity.kind == Kind::Tower
                && entity.hp() == 0.0
                && entity.max_hp() > 0.0))
}

fn structure_orientation(
    kind: Kind,
    template: EntityTemplate,
    team: u8,
    slot: u8,
    strict_aral: bool,
) -> Option<(f32, [f32; 3], f32)> {
    let dir_sign = if team == 0 { 1.0 } else { -1.0 };
    if strict_aral {
        match (kind, template, slot) {
            (Kind::Crystal, EntityTemplate::VainCrystalHome3v3, 1) => {
                Some((0.0, [0.0, 0.0, 1.0], 12.0))
            }
            (Kind::Crystal, EntityTemplate::VainCrystalAway3v3, 9) => {
                Some((0.1, [0.104_528_464, 0.0, 0.994_521_9], 12.0))
            }
            (Kind::Tower, EntityTemplate::Turret, 5 | 13) => {
                Some((0.0, [dir_sign * 0.965_925_8, 0.0, 0.258_819_07], 1.0))
            }
            (Kind::Tower, EntityTemplate::Turret, 6 | 7 | 14 | 15) => {
                Some((0.0, [dir_sign, 0.0, 0.0], 1.0))
            }
            (Kind::Tower, EntityTemplate::VainTurret, 3 | 4 | 11 | 12) => {
                Some((0.0, [dir_sign * 0.766_044_44, 0.0, -0.642_787_64], 1.0))
            }
            _ => None,
        }
    } else {
        match (kind, template, slot % 8) {
            (Kind::Crystal, EntityTemplate::VainCrystalHome3v3, 1) => {
                Some((0.0, [0.0, 0.0, 1.0], 12.0))
            }
            (Kind::Crystal, EntityTemplate::VainCrystalAway3v3, 1) => {
                Some((0.1, [0.104_528_464, 0.0, 0.994_521_9], 12.0))
            }
            (Kind::Tower, _, 5) => Some((0.0, [dir_sign * 0.965_925_8, 0.0, 0.258_819_07], 1.0)),
            (Kind::Tower, _, 6 | 7) => Some((0.0, [dir_sign, 0.0, 0.0], 1.0)),
            (Kind::Tower, _, 3 | 4) => {
                Some((0.0, [dir_sign * 0.766_044_44, 0.0, -0.642_787_64], 1.0))
            }
            _ => None,
        }
    }
}

/// Builds a compact `0x03F2` structure spawn message shared across Halcyon Fold, Blitz, and ARAL.
pub(crate) fn three_lane_structure_spawn(
    world: &World,
    entity: ActorView<'_>,
    mode: ThreeLaneStructureMode,
) -> Option<Message> {
    let strict_aral = mode == ThreeLaneStructureMode::Aral;
    if !sane_three_lane_entity(entity, strict_aral) {
        return None;
    }
    let slot = match mode {
        ThreeLaneStructureMode::FoldOrBlitz => world
            .halcyon_fold_structure_slot(entity.id)
            .or_else(|| world.blitz_structure_slot(entity.id))?,
        ThreeLaneStructureMode::Aral => world.aral_structure_slot(entity.id)?,
    };
    let template = EntityTemplate::from_raw(entity.type_id)?;
    let (height, forward, stat_level) =
        structure_orientation(entity.kind, template, entity.team, slot, strict_aral)?;
    let mut body = EntitySpawnBody::new(
        u32::from(entity.type_id),
        EntitySpawnBody::STRUCTURE_SKIN,
        u32::from(wire_id(entity.id)),
        slot,
        entity.team + 1,
    );
    body.position = [entity.position().x, height, entity.position().y];
    body.forward = forward;
    body.hp = entity.hp().max(0.0);
    body.max_hp = entity.max_hp();
    if entity.kind == Kind::Tower {
        body.set_attack_speed(1.0);
    }
    body.set_stat_level(if strict_aral && entity.kind == Kind::Tower {
        f32::from(entity.level())
    } else {
        stat_level
    });
    body.set_owner_actor(None);
    body.set_life_state(if entity.hp() > 0.0 {
        EntityLifeState::Alive
    } else {
        EntityLifeState::Dead
    });
    body.set_team_visibility(1, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    Some(body.encode())
}

/// Builds one static 3-lane scenery `EntitySpawnBody` (base shopkeepers, vision beacons, or
/// center Jungle Shop).
pub(crate) fn three_lane_scenery_body(
    variant: SceneryVariant,
    slot: u8,
    skin_lookup: fn(EntityTemplate) -> Option<u32>,
) -> Option<EntitySpawnBody> {
    let slot10_y = if variant == SceneryVariant::Aral {
        -0.0
    } else {
        0.0
    };
    let (store_hp, store_stat_level) = match variant {
        SceneryVariant::Aral => (868.0, 12.0),
        // Official Blitz `Neutral_JungleMinion_Store (314)` uses `slv=3 -> 450 + 2*38 = 526 HP` (#213).
        SceneryVariant::Blitz | SceneryVariant::BlitzStandard => (526.0, 3.0),
        SceneryVariant::Fold => (450.0, 1.0),
    };
    let (template, position, forward, hp, stat_level) = match slot {
        0 => (
            EntityTemplate::NeutralJungleMinionStore,
            [-88.5, 0.89, 2.0],
            [0.766_044_44, 0.0, -0.642_787_64],
            store_hp,
            store_stat_level,
        ),
        8 => (
            EntityTemplate::NeutralJungleMinionStore,
            [88.565, 1.8, 0.51],
            [0.0, 0.0, 1.0],
            store_hp,
            store_stat_level,
        ),
        2 => (
            EntityTemplate::VisionBeacon,
            [-76.12, 0.0, 19.9],
            [0.0, 0.0, 1.0],
            9999.0,
            12.0,
        ),
        10 => (
            EntityTemplate::VisionBeacon,
            [76.12, 0.1, 19.9],
            [0.104_528_464, slot10_y, 0.994_521_9],
            9999.0,
            12.0,
        ),
        JUNGLE_SHOP_SLOT if variant != SceneryVariant::Aral => (
            if variant == SceneryVariant::Blitz {
                EntityTemplate::BlitzJungleShopCenter
            } else {
                EntityTemplate::JungleShopCenter
            },
            [0.2, 0.0, 42.0],
            [0.0, 0.0, -1.0],
            450.0,
            1.0,
        ),
        _ => return None,
    };
    let team_index = if slot == JUNGLE_SHOP_SLOT {
        0
    } else {
        slot / 8 + 1
    };
    let skin = skin_lookup(template).unwrap_or(EntitySpawnBody::STRUCTURE_SKIN);
    let mut body = EntitySpawnBody::new(
        u32::from(template.as_raw()),
        skin,
        SCENERY_ACTOR_BASE + u32::from(slot),
        slot,
        team_index,
    );
    body.position = position;
    body.forward = forward;
    body.hp = hp;
    body.max_hp = hp;
    body.set_stat_level(stat_level);
    let mask_fill = if matches!(
        template,
        EntityTemplate::NeutralJungleMinionStore
            | EntityTemplate::JungleShopCenter
            | EntityTemplate::BlitzJungleShopCenter
    ) {
        body.set_move_speed(2.5);
        body.set_attack_speed(1.0);
        3
    } else {
        0
    };
    body.set_owner_actor(None);
    body.set_life_state(EntityLifeState::Alive);
    body.set_team_visibility(mask_fill, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    Some(body)
}

/// Generates static scenery `0x03F2` messages for `variant`.
pub(crate) fn three_lane_scenery(
    variant: SceneryVariant,
    include_center: bool,
    skin_lookup: fn(EntityTemplate) -> Option<u32>,
) -> Vec<Message> {
    let slots: &[u8] = if !include_center || variant == SceneryVariant::Aral {
        &[0, 2, 8, 10]
    } else {
        &[0, 8, 2, 10, JUNGLE_SHOP_SLOT]
    };
    slots
        .iter()
        .filter_map(|&slot| three_lane_scenery_body(variant, slot, skin_lookup))
        .map(|body| body.encode())
        .collect()
}

const HF_MINION_CAPTAIN_TEMPLATE: u16 = 368;

/// Returns the verified `lookup2(0x12345678)` `<Hero>_DefaultSkin` hash for independent summon
/// templates via `halcyon_data::CombatChildTemplate` (`#255`), never returning `EMPTY_SKIN`.
pub(crate) fn summon_skin_for_template(type_id: u16) -> Option<u32> {
    halcyon_data::CombatChildTemplate::from_raw(type_id).map(|t| t.default_skin_hash())
}

/// Returns the verified skin hash for non-hero templates outside `EntityTemplate`
/// (independent summons and 3v3 `HF_Minion_Captain`).
pub(crate) fn extra_non_hero_skin(type_id: u16) -> Option<u32> {
    if let Some(skin) = summon_skin_for_template(type_id) {
        return Some(skin);
    }
    match type_id {
        HF_MINION_CAPTAIN_TEMPLATE => Some(EntitySpawnBody::MINION_SKIN),
        _ => None,
    }
}

/// Builds a compact `0x03F2` declaration for dynamic lane minions, jungle camps or neutrals.
pub(crate) fn dynamic_entity_spawn(
    slot: u8,
    entity: ActorView<'_>,
    skin: u32,
    first_dynamic_slot: u8,
    actor_slot_limit: u8,
    rotation: Option<f32>,
    lane: Option<u8>,
) -> Option<EntitySpawnBody> {
    if entity.kind == Kind::Hero
        || !(first_dynamic_slot..actor_slot_limit).contains(&slot)
        || !(1..=u32::from(u16::MAX) - 1500).contains(&entity.id)
        || !entity.position().x.is_finite()
        || !entity.position().y.is_finite()
        || !entity.hp().is_finite()
        || !entity.max_hp().is_finite()
        || entity.hp() <= 0.0
        || entity.max_hp() <= 0.0
    {
        return None;
    }
    let hp = entity.hp().min(entity.max_hp());
    let forward = rotation.map_or_else(
        || match entity.team {
            0 => [1.0, 0.0, 0.0],
            1 => [-1.0, 0.0, 0.0],
            _ => [0.0, 0.0, 1.0],
        },
        |degrees| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            [sin, 0.0, cos]
        },
    );
    let effective_skin = if entity.owner.is_some() && skin == EntitySpawnBody::EMPTY_SKIN {
        summon_skin_for_template(entity.type_id).unwrap_or(EntitySpawnBody::MINION_SKIN)
    } else {
        skin
    };
    let stats = entity.replicated_stats();
    let team_index = if entity.team < 2 { entity.team + 1 } else { 0 };
    let mut body = EntitySpawnBody::new(
        u32::from(entity.type_id),
        effective_skin,
        u32::from(wire_id(entity.id)),
        slot,
        team_index,
    );
    body.position = [
        entity.position().x,
        f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS),
        entity.position().y,
    ];
    body.forward = forward;
    body.hp = hp;
    body.max_hp = entity.max_hp();
    body.set_move_speed(stats.move_speed);
    body.set_attack_speed(stats.attack_speed);
    body.set_stat_level(f32::from(entity.level()));
    body.level = entity.level();
    body.set_owner_actor(entity.owner.map(|id| u32::from(wire_id(id))));
    body.set_life_state(if hp > 0.0 {
        EntityLifeState::Alive
    } else {
        EntityLifeState::Dead
    });
    body.lane_index = lane.unwrap_or_else(|| {
        if entity.team < 2 && entity.kind == Kind::Minion && entity.owner.is_none() {
            1 + 3 * entity.team
        } else {
            EntitySpawnBody::NO_LANE_INDEX
        }
    });
    body.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    Some(body)
}

/// Records `entity` as visible to `team` and emits `ModifyVisibility` if required.
pub(crate) fn record_visible_declaration(
    visible: &mut [HashSet<u32>; 2],
    team: u8,
    entity: ActorView<'_>,
    out: &mut Batch,
) {
    visible[usize::from(team)].insert(entity.id);
    if uses_visibility_toggle(team, &entity) {
        out.push(actor_visibility_message(entity.id, team, true));
    }
}

/// Synchronizes `room.visible[team]` and opening `ModifyVisibility` frames across live entities
/// (optionally constrained to `declared` IDs).
pub(crate) fn sync_opening_visibility(
    room: &mut Room,
    team: u8,
    declared: Option<&HashSet<u32>>,
    out: &mut Batch,
) {
    for entity in room.world.entities.iter_views() {
        if entity.hp() <= 0.0
            || declared.is_some_and(|set| !set.contains(&entity.id))
            || !room.world.visible(team, &entity)
        {
            continue;
        }
        record_visible_declaration(&mut room.visible, team, entity, out);
    }
}
