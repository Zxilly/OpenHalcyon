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
        JUNGLE_SHOP_ACTOR, JUNGLE_SHOP_SLOT, SceneryVariant, ThreeLaneStructureMode,
        dynamic_entity_spawn, record_visible_declaration, sync_opening_visibility,
        three_lane_scenery, three_lane_scenery_body, three_lane_structure_spawn,
    },
};
use crate::replication::{Batch, messages, slots::point_move};
use crate::{Opcode, Room, RoomPhase};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffDefinition, BuffPrefix, EntitySpawnBody, EntityStatMask,
    Message, ce::KnownQueue,
};
use halcyon_sim::{
    ActorView, Kind, World,
    maps::blitz::{BlitzVariant, blitz_lane_move_bonus, blitz_lane_spawn_position},
};

/// Opens a Fold or Blitz PvP scene over the authenticated control stream, using its regular
/// team-filtered PvP declarations and slot numbering.
pub(crate) fn control_opening(room: &mut Room, seat: usize) -> Batch {
    let team = room.world.entities[seat].team;
    // Sending 0470 in the snapshot lets CE skip its own loading
    // confirmation. Only dismiss on the seat's matching 046D.
    let mut out = vec![messages::scene_mode_at(&room.queue, 0, room.world.tick)];
    out.extend(scene::players(room));
    out.push(messages::world_clock(room.world.tick));
    let declared = append_opening(room, Some(team), false, &mut out);
    let owner = room.world.entities.view(seat);
    if owner.hp() <= 0.0
        && !declared.contains(&owner.id)
        && let Some(slot) = hero_slot(&owner)
    {
        out.push(hero_spawn(room, owner, slot, false));
        messages::append_hero_snapshot(&mut out, &room.world, owner);
        super::tick_sync::append_blitz_score_snapshot(&mut out, owner);
        messages::append_dead_hero_reconnect_state(&mut out, &room.world, owner.id);
    }
    sync_opening_visibility(room, team, Some(&declared), &mut out);
    // Only a passed Pure ballot is public. During the outro the winner
    // and the surrendering team both restore the same final panel.
    out.extend(room.blitz_surrender_snapshot(team));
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
        if initial_standard_blitz(room) {
            aral::inventory::append_starters(room, &mut out);
        }
        if !initial
            && matches!(
                room.known_queue,
                Some(KnownQueue::BlitzBotsSolo | KnownQueue::SoloBotsFold)
            )
        {
            let owner = room.world.entities.view(seat);
            if owner.hp() <= 0.0
                && !declared.contains(&owner.id)
                && let Some(slot) = hero_slot(&owner)
            {
                // A fresh scene needs its owned actor even during the respawn countdown.
                out.push(hero_spawn(room, owner, slot, true));
                messages::append_hero_snapshot(&mut out, &room.world, owner);
                super::tick_sync::append_blitz_score_snapshot(&mut out, owner);
                messages::append_dead_hero_reconnect_state(&mut out, &room.world, owner.id);
            }
            if owner.hp() > 0. {
                out.push(scene::owner_shop_icon(room, seat));
                room.scene_views[seat].shop_can_icon_sent = true;
            }
        }
        sync_opening_visibility(room, team, Some(&declared), &mut out);
        out.extend(room.recommended_paths(Some(team)));
    } else {
        out.extend(aral::spawn::scenery());
        for i in 0..room.world.entities.len() {
            let e = room.world.entities.view(i);
            let is_roster_hero = e.kind == Kind::Hero;
            let is_structure = matches!(e.kind, Kind::Crystal | Kind::Tower);
            if e.hp() <= 0.0 && !is_roster_hero && !is_structure {
                continue;
            }
            let visible = e.hp() > 0.0 && room.world.visible(team, &e);
            if !(is_roster_hero || is_structure || visible) {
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
                // Solo ARAL also owns travel for the lifetime of the scene.
                out.push(scene::hero_passives::aral_travel(&room.world, e));
                if e.hp() <= 0.0 {
                    messages::append_dead_hero_reconnect_state(&mut out, &room.world, e.id);
                } else if visible {
                    if !initial {
                        crate::replication::mirror::append_active_sim_buffs_snapshot(
                            &room.world,
                            &room.ability_wire,
                            e.id,
                            &mut out,
                        );
                    }
                    crate::abilities::hero_wire::rona_whirlwind_opening_from_state(
                        &room.world,
                        &room.ability_wire,
                        e.id,
                        &mut out,
                    );
                }
            } else if let Some(slot) = room.solo_slots.alloc_dynamic(e.id)
                && let Some(msg) = entity_spawn(&room.world, slot, e, false)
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
pub(crate) fn scenery(blitz: bool, standard_blitz: bool, include_center: bool) -> Vec<Message> {
    let variant = if standard_blitz {
        SceneryVariant::BlitzStandard
    } else if blitz {
        SceneryVariant::Blitz
    } else {
        SceneryVariant::Fold
    };
    three_lane_scenery(variant, include_center, non_hero_skin)
}

/// Opening shopkeeper access, invulnerability, and visibility buffs for base shops (`2000`, `2008`)
/// and center Jungle Shop (`2016`).
pub(crate) fn shopkeeper_opening_buffs(include: impl Fn(u32) -> bool) -> Vec<Message> {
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
    for (actor, first_instance, defs) in SPECS.into_iter().filter(|(actor, _, _)| include(*actor)) {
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

/// The Pure queue introduces the globally visible center shop with the first wave.
pub(crate) fn append_center_shop_birth(out: &mut Batch) {
    let mut shop = three_lane_scenery_body(SceneryVariant::Fold, JUNGLE_SHOP_SLOT, non_hero_skin)
        .expect("Fold center shop slot");
    shop.set_team_visibility(0, EntitySpawnBody::VISIBILITY_ACTIVE_MASK);
    out.push(shop.encode());
    out.extend(shopkeeper_opening_buffs(|actor| actor == JUNGLE_SHOP_ACTOR));
    for index in 0..shop.visibility_mask.len() {
        out.push(Message::actor_visibility(
            shop.actor,
            index as u8,
            halcyon_protocol::VISIBILITY_BIT_NORMAL,
            [halcyon_protocol::MASK_BRUSH, 0],
        ));
    }
}

pub(crate) fn standard_blitz_lane_index(world: &World, entity: ActorView<'_>) -> Option<u8> {
    (entity.kind == Kind::Minion
        && entity.team < 2
        && EntityTemplate::from_raw(entity.type_id)
            .is_some_and(EntityTemplate::is_aral_lane_minion)
        && world
            .blitz_state()
            .is_some_and(|blitz| blitz.variant == BlitzVariant::Standard))
    .then_some(entity.team)
}

fn blitz_lane_birth(template: u16, actor: u32, slot: u8, team: u8, level: u8) -> EntitySpawnBody {
    let point = blitz_lane_spawn_position(team);
    let mut body = EntitySpawnBody::new(
        u32::from(template),
        EntitySpawnBody::MINION_SKIN,
        actor,
        slot,
        team + 1,
    );
    body.position = [point.x, 0., point.y];
    body.forward = [0., 0., 1.];
    body.set_stat_mask(EntityStatMask::Pristine);
    // Standard Blitz declares lane minions through the full visibility
    // contract, then sends their initial 0x042B row separately. Keeping the
    // pristine team mask while requiring all rows matches the official
    // `03F2 -> 042B` birth sequence seen by every viewer.
    body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
    body.set_team_visibility(0, EntitySpawnBody::VISIBILITY_PRISTINE_MASK);
    body.level = level;
    body.lane_index = team;
    body
}

pub(crate) fn recordable_blitz_lane_spawn(body: &EntitySpawnBody) -> bool {
    let Ok(template) = u16::try_from(body.template) else {
        return false;
    };
    if !EntityTemplate::from_raw(template).is_some_and(EntityTemplate::is_aral_lane_minion)
        || !(1..=2).contains(&body.team_index)
        || body.lane_index != body.team_index - 1
    {
        return false;
    }
    let team = body.team_index - 1;
    match body.flag117 {
        0 => body.hp > 0. && body.max_hp >= body.hp && (4. ..=12.).contains(&body.word84),
        1 => {
            (4..=12).contains(&body.level)
                && body.bit_eq(&blitz_lane_birth(
                    template, body.actor, body.slot, team, body.level,
                ))
        }
        _ => false,
    }
}

/// Six views of 20bfc7d1 show 24 lane, 15 jungle and 10 turret
/// controllers. The numeric movement delta accompanies only a pristine
/// birth. A full-state declaration already carries effective speed.
pub(crate) fn append_unit_declaration(
    world: &World,
    unit: ActorView<'_>,
    message: Message,
    born: bool,
    out: &mut Batch,
) {
    let first = out.len();
    out.push(message);
    if born && world.is_aral_lane() && unit.kind == Kind::Minion && unit.owner.is_none() {
        aral::spawn::append_minion_birth(unit, first, out);
        return;
    }
    if !out[first].is(Opcode::EntitySpawn)
        || !world
            .blitz_state()
            .is_some_and(|s| s.variant == BlitzVariant::Standard)
        || unit.owner.is_some()
    {
        return;
    }
    let actor = u32::from(messages::wire_id(unit.id));
    let instance = |def| scene::spawn_stage::periodic_instance(def, unit.id);
    let controller = |def: BuffDefinition| {
        BuffApplication {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                instance: instance(def),
                definition: def.as_raw(),
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .expect("Blitz unit controller")
    };
    use BuffDefinition as Buff;
    match unit.kind {
        Kind::Tower => out.push(controller(Buff::BlitzTurretStats)),
        Kind::Minion if standard_blitz_lane_index(world, unit).is_some() => {
            if born
                && let Ok(body) = EntitySpawnBody::read_body(&out[first].body)
                && body.flag117 == 1
                && recordable_blitz_lane_spawn(&body)
            {
                out.push(
                    AttributeChange::flat_move_speed(actor, blitz_lane_move_bonus(body.level))
                        .message(),
                );
            }
            out.push(controller(Buff::BlitzMinionStats));
        }
        Kind::Neutral if let Some(rotation) = world.blitz_spawn_rotation(unit.id) => {
            out.push(controller(Buff::JungleMinionNetWorthScaling));
            out.push(controller(Buff::BlitzMonsterStats));
            match EntityTemplate::from_raw(unit.type_id) {
                Some(EntityTemplate::JungleMinionTreeEnt) => {
                    out.push(controller(Buff::TreeEntCancelRootOnDeath))
                }
                Some(EntityTemplate::BlitzAllySentry) => {
                    out.push(controller(Buff::BlitzSentryDefense))
                }
                _ => {}
            }
            if born {
                let (sin, cos) = rotation.to_radians().sin_cos();
                out.extend(point_move::face_dir(unit.id, sin, cos));
                out.extend(crate::replication::attack_reveal_buff_message(
                    unit.id,
                    instance(Buff::Revealed),
                    Buff::Revealed,
                ));
            }
        }
        _ => {}
    }
}

/// Emits numeric state for visibility/rejoin snapshots; a pristine Standard
/// Blitz lane birth uses its native template level and the simulation anchor.
pub(crate) fn entity_spawn(
    world: &World,
    slot: u8,
    entity: ActorView<'_>,
    born: bool,
) -> Option<Message> {
    let skin = crate::modes::scene::spawn_common::extra_non_hero_skin(entity.type_id)
        .or_else(|| EntityTemplate::from_raw(entity.type_id).and_then(non_hero_skin))
        .or_else(|| {
            (entity.owner.is_some() && entity.kind == Kind::Minion)
                .then_some(EntitySpawnBody::MINION_SKIN)
        })?;
    let lane = if entity.owner.is_some() {
        None
    } else {
        standard_blitz_lane_index(world, entity)
    };
    if let Some(team) = lane
        && born
        && entity.hp() == entity.max_hp()
    {
        return Some(
            blitz_lane_birth(
                entity.type_id,
                u32::from(messages::wire_id(entity.id)),
                slot,
                team,
                entity.level(),
            )
            .encode(),
        );
    }
    dynamic_entity_spawn(
        slot,
        entity,
        skin,
        FIRST_DYNAMIC_SLOT,
        ACTOR_SLOT_LIMIT,
        world.blitz_spawn_rotation(entity.id),
        lane,
    )
    .map(|body| body.encode())
}

fn hero_spawn(room: &Room, entity: ActorView<'_>, slot: u8, solo: bool) -> Message {
    let mut body =
        messages::hero_spawn_body(Some(&room.world), entity, &room.picks, room.data.as_deref());
    if solo {
        body.apply_solo_profile(entity.bot, entity.team, room.world.tick);
        if room.phase == RoomPhase::Running || room.world.tick > 0 {
            // Mid-match reconnect declares all roster heroes for full scoreboard KDA/items/timers,
            // while keeping enemy heroes hidden in fog until Enter-AoI visibility turns them on.
            body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
            body.visibility_mask = [0; 8];
            body.visibility_mask[usize::from(entity.team) + 1] =
                EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
        }
    } else if room.shared_scene() || room.phase == RoomPhase::Running || room.world.tick > 0 {
        body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
        body.visibility_mask[usize::from(entity.team) + 1] =
            EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
    }
    body.slot = slot;
    crate::room::populate_hero_spawn_body(room, entity, &mut body);
    room.adjust_5v5_snapshot_bars(entity, &mut body);
    if initial_standard_blitz(room) {
        aral::inventory::defer_initial_slots(entity, &mut body);
    }
    body.encode()
}

fn initial_standard_blitz(room: &Room) -> bool {
    room.is_standard_blitz() && room.phase == RoomPhase::Loading && room.world.tick == 0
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
    let standard_blitz = room.is_standard_blitz();
    let include_center =
        !standard_blitz || room.world.tick >= halcyon_sim::map_blitz::BLITZ_WAVE_START;
    let initial = initial_standard_blitz(room);
    let mut deferred = Vec::new();
    let scenery_out = if initial { &mut deferred } else { &mut *batch };
    scenery_out.extend(scenery(blitz, standard_blitz, include_center));
    scenery_out.extend(shopkeeper_opening_buffs(|actor| {
        include_center || actor != JUNGLE_SHOP_ACTOR
    }));
    let viewer = team
        .or_else(|| solo.then_some(room.world.entities[0].team))
        .map_or(0, |t| t + 1);
    room.camp_markers
        .append_opening(scenery_out, &room.world, viewer);
    let reconnect = room.phase == RoomPhase::Running || room.world.tick > 0;
    // Opposing team in reverse seat order, then the home team, regardless of
    // how the six connections were interleaved. Do not change actor IDs.
    let initial_roster = || {
        [1, 0].into_iter().flat_map(|team| {
            room.world
                .entities
                .iter_views()
                .rev()
                .filter(move |e| initial && e.kind == Kind::Hero && e.team == team)
        })
    };
    let actors = room
        .world
        .entities
        .iter_views()
        .filter(|e| !initial || e.kind != Kind::Hero)
        .chain(initial_roster());
    for e in actors {
        // CE declares the full hero roster at opening and mid-match reconnect so scoreboard
        // KDA, items, level, and respawn timers are complete; team masks keep fogged enemies hidden.
        let roster_hero = e.kind == Kind::Hero && (room.shared_scene() || initial || reconnect);
        let public_structure =
            matches!(e.kind, Kind::Tower | Kind::Crystal) && (blitz || reconnect);
        if (e.hp() <= 0.0 && !roster_hero && !public_structure)
            || (!roster_hero
                && !public_structure
                && team.is_some_and(|side| !room.world.visible(side, &e)))
        {
            continue;
        }
        if let Some(structure) = structure_spawn(&room.world, e) {
            let structure_out = if initial { &mut deferred } else { &mut *batch };
            append_unit_declaration(&room.world, e, structure, false, structure_out);
            if e.hp() > 0.0
                && let Some(slot) = room
                    .world
                    .halcyon_fold_structure_slot(e.id)
                    .or_else(|| room.world.blitz_structure_slot(e.id))
                && let Some(opening) = crate::replication::structure_effects::Opening::fold_blitz(
                    slot,
                    room.world.turret_guard_active(&e),
                )
            {
                structure_out.extend(opening.messages());
            }
            declared.insert(e.id);
            continue;
        }
        if e.kind == Kind::Hero {
            if let Some(slot) = hero_slot(&e) {
                batch.push(hero_spawn(room, e, slot, solo));
                // The opening 048A presets have zero charges and zero capacity
                // for unlearned skills. Replaying those over a live 03F3 leaves
                // every learned skill disabled at zero seconds on Android.
                if !reconnect {
                    let before = batch.len();
                    if standard_blitz {
                        native_cooldown::opening(
                            batch,
                            &e,
                            halcyon_protocol::ce::NativeMode::Blitz,
                        );
                    }
                    if batch.len() == before {
                        native_cooldown::opening(batch, &e, halcyon_protocol::ce::NativeMode::Aral);
                    }
                    if batch.len() == before {
                        native_cooldown::opening(
                            batch,
                            &e,
                            halcyon_protocol::ce::NativeMode::SoloBots,
                        );
                    }
                }
                declared.insert(e.id);
                messages::append_hero_snapshot(batch, &room.world, e);
                super::tick_sync::append_blitz_score_snapshot(batch, e);
                if !initial {
                    if standard_blitz {
                        scene::hero_passives::standard_blitz(&room.world, e, batch);
                    } else if blitz {
                        scene::spawn_stage::opening_blitz_mode_buffs(&room.world, e.id, batch);
                    }
                }
                if e.hp() <= 0.0 {
                    messages::append_dead_hero_reconnect_state(batch, &room.world, e.id);
                } else {
                    let visible_to_viewer = team.is_none_or(|side| room.world.visible(side, &e));
                    if !initial {
                        if room.standard_blitz_pvp() && room.world.blitz_prep_active() {
                            scene::spawn_stage::standard_blitz_pad(room, e.id, true, batch);
                        }
                        scene::spawn_stage::opening(room, e.id, batch);
                        if !blitz && reconnect {
                            scene::spawn_stage::opening_rise_mid_match_speed(
                                room,
                                e.id,
                                team,
                                visible_to_viewer,
                                batch,
                            );
                        }
                    }
                    if visible_to_viewer {
                        if reconnect {
                            crate::replication::mirror::append_active_sim_buffs_snapshot(
                                &room.world,
                                &room.ability_wire,
                                e.id,
                                batch,
                            );
                        }
                        crate::abilities::hero_wire::rona_whirlwind_opening_from_state(
                            &room.world,
                            &room.ability_wire,
                            e.id,
                            batch,
                        );
                    }
                }
            }
            continue;
        }
        if let Some(slot) = alloc_dynamic(e.id)
            && let Some(msg) = entity_spawn(&room.world, slot, e, false)
        {
            append_unit_declaration(&room.world, e, msg, false, batch);
            if reconnect {
                crate::replication::mirror::append_active_sim_buffs_snapshot(
                    &room.world,
                    &room.ability_wire,
                    e.id,
                    batch,
                );
            }
            declared.insert(e.id);
        }
    }
    if initial {
        // 20bfc7d1, seat 0: hero declarations and cooldowns #396..446,
        // 2015..2000 #447..462, then hero controllers starting at #463.
        let (mut statics, effects): (Batch, Batch) = deferred
            .into_iter()
            .partition(|m| m.is(Opcode::EntitySpawn));
        statics.sort_by_cached_key(|message| {
            std::cmp::Reverse(
                EntitySpawnBody::read_body(&message.body)
                    .expect("fixed 3v3 scenery declaration")
                    .actor,
            )
        });
        batch.extend(statics);
        for hero in initial_roster() {
            scene::hero_passives::standard_blitz(&room.world, hero, batch);
        }
        batch.extend(effects);
        room.ability_wire.append_boomstick_overrides(batch);
        for hero in initial_roster() {
            if room.standard_blitz_pvp() {
                scene::spawn_stage::standard_blitz_pad(room, hero.id, true, batch);
            } else {
                scene::spawn_stage::opening(room, hero.id, batch);
            }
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
    if initial_standard_blitz(room) {
        room.ability_wire.seed_boomstick(&room.world);
    }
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
pub(crate) fn allocate_declaration(
    room: &mut Room,
    index: usize,
    solo: bool,
    born: bool,
) -> Option<Message> {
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
    let message = entity_spawn(&room.world, slot, e, born)?;
    if born && room.is_standard_blitz() && e.kind == Kind::Neutral && e.team < 2 {
        let mut body = EntitySpawnBody::read_body(&message.body).ok()?;
        body.set_team_visibility(0, 0);
        return Some(body.encode());
    }
    Some(message)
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
    entity_spawn(&room.world, slot, e, false)
}

#[cfg(test)]
mod tests {
    use halcyon_sim::{
        Event, LifecycleEvent,
        map_blitz::{BLITZ_WAVE_INTERVAL, BLITZ_WAVE_START},
    };

    use super::*;

    #[test]
    fn standard_blitz_minion_birth_uses_native_anchor_and_rejoin_uses_numeric_state() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for (wave_index, level) in [(0, 4), (5, 5), (11, 6)] {
            world.tick = BLITZ_WAVE_START + wave_index * BLITZ_WAVE_INTERVAL - 1;
            let spawns = world.step();
            let mut teams = [false; 2];
            for event in spawns {
                let Event::Lifecycle(LifecycleEvent::Spawn { id }) = event else {
                    continue;
                };
                let idx = world.entities.gameplay_index(id).unwrap();
                let minion = world.entities.view(idx);
                if minion.kind != Kind::Minion {
                    continue;
                }
                let team = minion.team;
                teams[usize::from(team)] = true;
                let frame = entity_spawn(&world, 52, minion, true).unwrap();
                let birth = EntitySpawnBody::read_body(&frame.body).unwrap();
                assert_eq!((birth.team_index, birth.lane_index), (team + 1, team));
                assert_eq!(
                    birth.visibility_required,
                    EntitySpawnBody::VISIBILITY_ALL_REQUIRED
                );
                assert_eq!((birth.flag117, birth.level, birth.word84), (1, level, 0.));
                let anchor = blitz_lane_spawn_position(team);
                assert_eq!(birth.position, [anchor.x, 0., anchor.y]);
                assert!(recordable_blitz_lane_spawn(&birth));
                let mut declarations = Vec::new();
                append_unit_declaration(&world, minion, frame, true, &mut declarations);
                assert_eq!(declarations.len(), 3);
                let halcyon_protocol::Fields::BuffApplication(buff) =
                    declarations[2].fields().unwrap()
                else {
                    panic!("missing lane stats")
                };
                assert_eq!(
                    (
                        buff.prefix.target,
                        buff.prefix.definition,
                        buff.prefix.duration_bits
                    ),
                    (birth.actor, 145, 0xbc00)
                );
                assert!(buff.extras.is_none());
                let speed = AttributeChange::read(&declarations[1]).unwrap();
                assert_eq!(
                    (speed.actor, speed.index, speed.layer, speed.set_mode),
                    (birth.actor, 18, 1, 0)
                );
                assert!((speed.value - f32::from(level) / 10.).abs() < 0.0001);
                let mut wrong_lane = birth;
                wrong_lane.lane_index = 4;
                assert!(!recordable_blitz_lane_spawn(&wrong_lane));

                let hp = minion.hp() - 10.;
                world.entities.set_hp(idx, hp);
                let snapshot = entity_spawn(&world, 52, world.entities.view(idx), false).unwrap();
                let mut declarations = Vec::new();
                append_unit_declaration(
                    &world,
                    world.entities.view(idx),
                    snapshot,
                    false,
                    &mut declarations,
                );
                assert_eq!(declarations.len(), 2);
                assert!(declarations[1].is(Opcode::ApplyBuffCompact));
                let snapshot = EntitySpawnBody::read_body(&declarations[0].body).unwrap();
                assert!((snapshot.move_speed() - (3.2 + f32::from(level) / 10.)).abs() < 0.0001);
                assert_eq!((snapshot.flag117, snapshot.lane_index), (0, team));
                assert_eq!(snapshot.word84, f32::from(level));
                assert_eq!(snapshot.hp, hp);
                assert!(recordable_blitz_lane_spawn(&snapshot));
            }
            assert!(teams.into_iter().all(|spawned| spawned));
        }
    }

    #[test]
    fn standard_blitz_base_shops_use_slv3_526_hp_while_preserving_standard_center_shop() {
        let standard_blitz_msgs = scenery(true, true, true);
        let stores: Vec<_> = standard_blitz_msgs
            .iter()
            .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
            .filter(|b| b.template == u32::from(EntityTemplate::NeutralJungleMinionStore.as_raw()))
            .collect();
        assert_eq!(stores.len(), 2);
        for store in stores {
            assert_eq!(store.hp, 526.0);
            assert_eq!(store.max_hp, 526.0);
            assert_eq!(store.word84, 3.0);
        }
        let center = standard_blitz_msgs
            .iter()
            .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
            .find(|b| b.slot == JUNGLE_SHOP_SLOT)
            .expect("center shop in standard blitz");
        assert_eq!(
            center.template,
            u32::from(EntityTemplate::JungleShopCenter.as_raw())
        );

        let fold_stores: Vec<_> = scenery(false, false, true)
            .iter()
            .filter_map(|m| EntitySpawnBody::read_body(&m.body).ok())
            .filter(|b| b.template == u32::from(EntityTemplate::NeutralJungleMinionStore.as_raw()))
            .collect();
        assert_eq!(fold_stores.len(), 2);
        for store in fold_stores {
            assert_eq!(store.hp, 450.0);
            assert_eq!(store.word84, 1.0);
        }
    }

    #[test]
    fn sprint6_summon_spawn_uses_verified_default_skin_owner_and_face_dir_is_16_bytes() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(5, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        let owner_id = world.entities[0].id;
        for (raw_tpl, expected_skin) in [
            (
                247u16,
                halcyon_data::CombatChildTemplate::PetalMinion.default_skin_hash(),
            ),
            (
                284u16,
                halcyon_data::CombatChildTemplate::FortressMinion.default_skin_hash(),
            ),
            (
                923u16,
                halcyon_data::CombatChildTemplate::IshtarMinion.default_skin_hash(),
            ),
        ] {
            let mut entity = world.entities[0].clone();
            entity.id = 400 + u32::from(raw_tpl);
            entity.kind = Kind::Minion;
            entity.type_id = raw_tpl;
            entity.owner = Some(owner_id);
            let idx = world.entities.len();
            world.entities.push(entity);
            let msg = entity_spawn(&world, 60, world.entities.view(idx), false)
                .expect("summon 0x03F2 spawn");
            let body = EntitySpawnBody::read_body(&msg.body).unwrap();
            assert_eq!(body.skin, expected_skin);
            assert_ne!(body.skin, EntitySpawnBody::EMPTY_SKIN);
            assert_eq!(
                body.owner_actor(),
                Some(u32::from(messages::wire_id(owner_id)))
            );
            assert_eq!(body.lane_index, EntitySpawnBody::NO_LANE_INDEX);
        }
        let face = point_move::face_dir(owner_id, 3.0, 4.0).expect("0x0401 FaceDir");
        assert_eq!(face.opcode, crate::wire_opcode::FaceDir);
        assert_eq!(face.body.len(), 16);
        assert!(crate::transport::recording::is_recordable_message(face));
    }
}
