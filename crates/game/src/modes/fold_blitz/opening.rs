//! Scene declarations and `0x046E` solo opening snapshot assembly for 3v3 Halcyon Fold,
//! `Blitz`, and `BattleRoyaleBotsSolo`.

use super::setup::{
    ACTOR_SLOT_LIMIT, BUFF_GLOBALLY_VISIBLE, BUFF_INVULNERABLE, BUFF_SHOP_GRANT_BASE_3V3,
    BUFF_SHOP_GRANT_JUNGLE, FIRST_DYNAMIC_SLOT, PERMANENT_DURATION_BITS, hero_slot, is_blitz,
    is_halcyon_fold, is_managed, non_hero_skin, prepare_world,
};
use super::tick_sync::blitz_mode_var_snapshot;
use crate::abilities::cooldowns as native_cooldown;
use crate::modes::{
    aral, scene,
    scene::spawn_common::{
        SceneryVariant, ThreeLaneStructureMode, dynamic_entity_spawn, record_visible_declaration,
        sync_opening_visibility, three_lane_scenery, three_lane_structure_spawn,
    },
};
use crate::replication::{Batch, messages, slots::point_move};
use crate::{Opcode, Room, RoomPhase};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{BuffApplication, BuffPrefix, Message, ce::KnownQueue};
use halcyon_sim::{ActorView, Kind, World};

/// Opens a Pure PvP scene over the authenticated control stream, using its regular
/// team-filtered PvP declarations and slot numbering.
pub(crate) fn control_opening(room: &mut Room, seat: usize) -> Batch {
    let team = room.world.entities[seat].team;
    let mut out = vec![messages::scene_mode_at(&room.queue, 1, room.world.tick)];
    out.extend(scene::players(room));
    out.push(messages::world_clock(room.world.tick));
    let declared = append_opening(room, Some(team), false, &mut out);
    let owner = room.world.entities.view(seat);
    if owner.hp() <= 0.0
        && let Some(slot) = hero_slot(&owner)
    {
        out.push(hero_spawn(room, owner, slot, false));
        messages::append_hero_snapshot(&mut out, &room.world, owner);
        super::tick_sync::append_blitz_score_snapshot(&mut out, owner);
    }
    sync_opening_visibility(room, team, Some(&declared), &mut out);
    out.push(Message::known(Opcode::SceneLoadedDismiss, [0]));
    out
}

/// Builds the single-channel `solo_opening` (`0x046E`) batch when a 3v3 Fold, Blitz, or ARAL
/// solo-bots queue uses `ch == 0` solo control loading instead of opening a second stream.
pub(crate) fn solo_opening(room: &mut Room, seat: usize) -> std::io::Result<Option<Batch>> {
    let aral_solo = room.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo);
    if !is_managed(room.known_queue) && !aral_solo {
        return Ok(None);
    }
    prepare_world(room)?;
    let team = room.world.entities[seat].team;
    let initial = room.phase == RoomPhase::Loading && room.world.tick == 0;
    let mut out = vec![
        messages::scene_mode_at(&room.queue, 1, room.world.tick),
        Message::known(Opcode::SceneLoadedDismiss, [0]),
    ];
    out.extend(scene::players(room));
    out.push(messages::world_clock(room.world.tick));
    room.visible[usize::from(team)].clear();
    room.visibility_rows[usize::from(team)].clear();
    if !initial {
        room.solo_slots.retain_living(&room.world.entities);
    }
    if is_managed(room.known_queue) {
        let view_team = (!initial).then_some(team);
        let declared = append_opening(room, view_team, true, &mut out);
        if !initial && room.known_queue == Some(KnownQueue::BlitzBotsSolo) {
            let owner = room.world.entities.view(seat);
            if owner.hp() <= 0.0
                && let Some(slot) = hero_slot(&owner)
            {
                // A fresh scene needs its owned actor even during the respawn countdown.
                out.push(hero_spawn(room, owner, slot, true));
                messages::append_hero_snapshot(&mut out, &room.world, owner);
                super::tick_sync::append_blitz_score_snapshot(&mut out, owner);
            }
        }
        sync_opening_visibility(room, team, Some(&declared), &mut out);
        out.extend(room.recommended_paths(Some(team)));
    } else {
        out.extend(aral::spawn::scenery());
        for i in 0..room.world.entities.len() {
            let e = room.world.entities.view(i);
            if e.hp() <= 0.0 {
                continue;
            }
            let visible = room.world.visible(team, &e);
            let show = if initial {
                matches!(e.kind, Kind::Hero | Kind::Crystal | Kind::Tower) || visible
            } else {
                visible
            };
            if !show {
                continue;
            }
            let mut declared = false;
            if let Some(msg) = aral::spawn::structure(&room.world, e) {
                out.push(msg);
                declared = true;
            } else if e.kind == Kind::Hero {
                let Some(slot) = point_move::aral_slot(&e) else {
                    continue;
                };
                out.push(hero_spawn(room, e, slot, true));
                declared = true;
                if initial {
                    native_cooldown::opening(&mut out, &e, halcyon_protocol::ce::NativeMode::Aral);
                }
                messages::append_hero_snapshot(&mut out, &room.world, e);
                crate::abilities::hero_wire::rona_whirlwind_opening(room, e.id, &mut out);
            } else if let Some(slot) = room.solo_slots.alloc_dynamic(e.id)
                && let Some(msg) = entity_spawn(&room.world, slot, e)
            {
                out.push(msg);
                declared = true;
            }
            if visible && declared {
                record_visible_declaration(&mut room.visible, team, e, &mut out);
            }
        }
        out.extend(scene::mode_variables::Opening::Aral.messages());
        out.extend(aral::talent_snapshot(room));
        out.extend(room.recommended_paths(Some(team)));
    }
    Ok(Some(out))
}

/// Generates a 122-byte `EntitySpawn` (`0x03F2`) frame for a Halcyon Fold or Blitz structure.
pub(crate) fn structure_spawn(world: &World, entity: ActorView<'_>) -> Option<Message> {
    three_lane_structure_spawn(world, entity, ThreeLaneStructureMode::FoldOrBlitz)
}

/// Generates static scenery `0x03F2` declarations (base shops, vision beacons, Jungle Shop).
pub(crate) fn scenery(blitz: bool) -> Vec<Message> {
    let variant = if blitz {
        SceneryVariant::Blitz
    } else {
        SceneryVariant::Fold
    };
    three_lane_scenery(variant, non_hero_skin)
}

/// Opening shopkeeper access, invulnerability, and visibility buffs for base shops (`2000`, `2008`)
/// and center Jungle Shop (`2016`).
pub(crate) fn shopkeeper_opening_buffs() -> Vec<Message> {
    const SPECS: [(u32, u32, [u16; 3]); 3] = [
        (
            2000,
            2200,
            [
                BUFF_SHOP_GRANT_BASE_3V3,
                BUFF_INVULNERABLE,
                BUFF_GLOBALLY_VISIBLE,
            ],
        ),
        (
            2008,
            2208,
            [
                BUFF_SHOP_GRANT_BASE_3V3,
                BUFF_INVULNERABLE,
                BUFF_GLOBALLY_VISIBLE,
            ],
        ),
        (
            2016,
            2216,
            [
                BUFF_SHOP_GRANT_JUNGLE,
                BUFF_INVULNERABLE,
                BUFF_GLOBALLY_VISIBLE,
            ],
        ),
    ];
    let mut out = Vec::with_capacity(9);
    for (actor, first_instance, defs) in SPECS {
        for (offset, definition) in defs.into_iter().enumerate() {
            out.push(
                BuffApplication {
                    prefix: BuffPrefix {
                        target: actor,
                        source: actor,
                        duration_bits: PERMANENT_DURATION_BITS,
                        instance: first_instance + offset as u32,
                        definition,
                    },
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .expect("verified 3v3/Blitz shopkeeper buff"),
            );
        }
    }
    out
}

/// Builds a compact 122-byte `EntitySpawn` (`0x03F2`) frame with verified CFF0 skin hashes for
/// every live non-hero unit (minions, jungle camps, miners, Blitz sentries, captured Kraken).
pub(crate) fn entity_spawn(world: &World, slot: u8, entity: ActorView<'_>) -> Option<Message> {
    let template = EntityTemplate::from_raw(entity.type_id)?;
    let skin = non_hero_skin(template)?;
    dynamic_entity_spawn(
        slot,
        entity,
        skin,
        FIRST_DYNAMIC_SLOT,
        ACTOR_SLOT_LIMIT,
        world.blitz_spawn_rotation(entity.id),
    )
}

fn hero_spawn(room: &Room, entity: ActorView<'_>, slot: u8, solo: bool) -> Message {
    let mut body =
        messages::hero_spawn_body(Some(&room.world), entity, &room.picks, room.data.as_deref());
    if solo {
        body.apply_solo_profile(entity.bot, entity.team, room.world.tick);
    }
    body.slot = slot;
    crate::room::populate_hero_spawn_body(room, entity, &mut body);
    body.encode()
}

pub(crate) fn solo_settlement_roster(room: &Room, seat: usize) -> Batch {
    if room.known_queue != Some(KnownQueue::BlitzBotsSolo)
        || room.phase != RoomPhase::Ending
        || room.world.winner.is_none()
    {
        return Vec::new();
    }
    let view = &room.scene_views[seat];
    let mut out = Vec::new();
    for hero in room
        .world
        .entities
        .iter_views()
        .take(room.picks.len())
        .filter(|hero| hero.kind == Kind::Hero && !view.knows(hero.id))
    {
        let Some(slot) = hero_slot(&hero) else {
            continue;
        };
        out.push(hero_spawn(room, hero, slot, true));
        let actor = u32::from(messages::wire_id(hero.id));
        out.extend(
            hero.inventory
                .iter()
                .map(|held| messages::item_grant(actor, held.kind.template(), held.instance)),
        );
    }
    out
}

fn append_opening_with_slot(
    room: &Room,
    team: Option<u8>,
    solo: bool,
    batch: &mut Batch,
    mut alloc_dynamic: impl FnMut(u32) -> Option<u8>,
) -> std::collections::HashSet<u32> {
    let blitz = is_blitz(room.known_queue);
    let mut declared = std::collections::HashSet::new();
    batch.extend(scenery(blitz));
    batch.extend(shopkeeper_opening_buffs());
    let viewer = team
        .or_else(|| solo.then_some(room.world.entities[0].team))
        .map_or(0, |t| t + 1);
    room.camp_markers.append_opening(batch, &room.world, viewer);
    for e in room.world.entities.iter_views() {
        if e.hp() <= 0.0 || team.is_some_and(|side| !room.world.visible(side, &e)) {
            continue;
        }
        if let Some(structure) = structure_spawn(&room.world, e) {
            batch.push(structure);
            if let Some(slot) = room
                .world
                .halcyon_fold_structure_slot(e.id)
                .or_else(|| room.world.blitz_structure_slot(e.id))
                && let Some(opening) = crate::replication::structure_effects::Opening::fold_blitz(
                    slot,
                    room.world.turret_guard_active(&e),
                )
            {
                batch.extend(opening.messages());
            }
            declared.insert(e.id);
            continue;
        }
        if e.kind == Kind::Hero {
            if let Some(slot) = hero_slot(&e) {
                batch.push(hero_spawn(room, e, slot, solo));
                scene::spawn_stage::opening(&room.world, e.id, batch);
                declared.insert(e.id);
                messages::append_hero_snapshot(batch, &room.world, e);
                super::tick_sync::append_blitz_score_snapshot(batch, e);
                crate::abilities::hero_wire::rona_whirlwind_opening(room, e.id, batch);
            }
            continue;
        }
        if let Some(slot) = alloc_dynamic(e.id)
            && let Some(msg) = entity_spawn(&room.world, slot, e)
        {
            batch.push(msg);
            declared.insert(e.id);
        }
    }
    if blitz {
        batch.push(
            halcyon_protocol::ModifyGameModeVarBody {
                key: scene::mode_variables::BOT_DIFFICULTY_KEY,
                value: 3,
            }
            .encode_padded(),
        );
        batch.extend(blitz_mode_var_snapshot(&room.world));
        batch.extend(aral::talent_snapshot(room));
    } else if is_halcyon_fold(room.known_queue) {
        batch.extend(scene::mode_variables::Opening::HalcyonFold.messages());
    }
    declared
}

/// Appends opening declarations into `room.solo_slots` for connected solo and PvP peers.
/// Returns the set of entity IDs whose `0x03F2`/`0x03F3` spawn frame was emitted into `batch`.
pub(crate) fn append_opening(
    room: &mut Room,
    team: Option<u8>,
    solo: bool,
    batch: &mut Batch,
) -> std::collections::HashSet<u32> {
    let mut allocated = Vec::new();
    for i in 0..room.world.entities.len() {
        let e = room.world.entities.view(i);
        if e.hp() <= 0.0 || team.is_some_and(|side| !room.world.visible(side, &e)) {
            continue;
        }
        if !matches!(e.kind, Kind::Hero | Kind::Crystal | Kind::Tower)
            && let Some(slot) = room.solo_slots.alloc_dynamic(e.id)
        {
            allocated.push((e.id, slot));
        }
    }
    append_opening_with_slot(room, team, solo, batch, |id| {
        allocated
            .iter()
            .find_map(|&(eid, slot)| (eid == id).then_some(slot))
    })
}

/// Read-only opening snapshot variant used by observers and read-only view callers.
pub(crate) fn append_opening_snapshot(
    room: &Room,
    team: Option<u8>,
    solo: bool,
    batch: &mut Batch,
) {
    let mut next_fallback = FIRST_DYNAMIC_SLOT;
    let _ = append_opening_with_slot(room, team, solo, batch, |id| {
        room.solo_slots.assigned_dynamic(id).or_else(|| {
            while next_fallback < ACTOR_SLOT_LIMIT {
                let candidate = next_fallback;
                next_fallback += 1;
                if room
                    .world
                    .entities
                    .iter_views()
                    .all(|other| room.solo_slots.assigned_dynamic(other.id) != Some(candidate))
                {
                    return Some(candidate);
                }
            }
            None
        })
    });
}

/// Allocates a single live declaration (`0x03F3` for heroes, `0x03F2` for everything else)
/// on 3v3 Halcyon Fold and Blitz rooms. Never emits `0x03F3` for non-hero actors.
pub(crate) fn allocate_declaration(room: &mut Room, index: usize, solo: bool) -> Option<Message> {
    let e = room.world.entities.view(index);
    if e.hp() <= 0.0 {
        return None;
    }
    if let Some(structure) = structure_spawn(&room.world, e) {
        return Some(structure);
    }
    if e.kind == Kind::Hero {
        return hero_slot(&e).map(|slot| hero_spawn(room, e, slot, solo));
    }
    let slot = room.solo_slots.alloc_dynamic(e.id)?;
    entity_spawn(&room.world, slot, e)
}

/// Allocates a single live declaration on `BattleRoyaleBotsSolo` (`use_aral_lane`), keeping all
/// structures and minions on `0x03F2` and heroes on `0x03F3` slots `16..=21`.
pub(crate) fn allocate_aral_solo_declaration(room: &mut Room, index: usize) -> Option<Message> {
    let e = room.world.entities.view(index);
    if e.hp() <= 0.0 {
        return None;
    }
    if let Some(structure) = aral::spawn::structure(&room.world, e) {
        return Some(structure);
    }
    if e.kind == Kind::Hero {
        return point_move::aral_slot(&e).map(|slot| hero_spawn(room, e, slot, true));
    }
    let slot = room.solo_slots.alloc_dynamic(e.id)?;
    entity_spawn(&room.world, slot, e)
}
