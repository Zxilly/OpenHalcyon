//! Native scene negotiation on an authenticated control stream.
pub(crate) mod hero_passives;
pub(crate) mod mode_variables;
pub(crate) mod rise_shop;
pub(crate) mod rise_snapshot;
pub(crate) mod spawn_common;
pub(crate) mod spawn_stage;
use crate::abilities::cooldowns as native_cooldown;
use crate::modes::fold_blitz as modes_3v3_blitz;
use crate::replication::{Batch, compact, messages, structure_effects};
use crate::room::{Room, Seat};
use crate::transport;
use crate::{Message, RoomPhase};
use halcyon_protocol::{BuffChange, BuffMutation, SoloStructure, ce::KnownQueue};
#[derive(Default)]
pub(crate) struct Preamble {
    stage: usize,
    implicit: bool,
}

impl Preamble {
    const OPS: [u16; 3] = [
        crate::wire_opcode::RequestSceneSnapshot,
        crate::wire_opcode::ConfirmSceneOwner,
        crate::wire_opcode::SceneReadyConfirm,
    ];

    pub fn observe(&mut self, message: &Message, actor: u32) {
        let known = match message.known_opcode() {
            Some(crate::Opcode::RequestSceneSnapshot | crate::Opcode::SceneReadyConfirm) => {
                matches!(
                    message.fields(),
                    Ok(halcyon_protocol::Fields::ControlByte {
                        value: 0,
                        remaining: [0, 0, 0, 0, 0],
                    })
                )
            }
            Some(crate::Opcode::ConfirmSceneOwner) => {
                halcyon_protocol::ConfirmSceneOwnerBody::read_padded(&message.body)
                    .is_ok_and(|(owner, pad)| owner.actor == actor && owner.flag == 1 && pad == 0)
            }
            _ => false,
        };
        if known && Self::OPS.get(self.stage) == Some(&message.opcode) {
            self.stage += 1;
        }
    }

    pub fn confirm_world_input(&mut self) {
        debug_assert!(self.scene_requested() && !self.confirmed());
        self.stage = Self::OPS.len();
        self.implicit = true;
    }
    pub fn take_late_confirmation(&mut self, m: &Message) -> bool {
        m.is(crate::Opcode::SceneReadyConfirm)
            && matches!(
                m.fields(),
                Ok(halcyon_protocol::Fields::ControlByte {
                    value: 0,
                    remaining: [0, 0, 0, 0, 0],
                })
            )
            && std::mem::take(&mut self.implicit)
    }
    pub fn scene_requested(&self) -> bool {
        self.stage >= 2
    }

    pub fn confirmed(&self) -> bool {
        self.stage == Self::OPS.len()
    }
}

/// An already connected draft seat can observe a different reserved seat's first registration.
pub(crate) fn announce_aral_registration(room: &Room, entering: usize) {
    let mut recipients = room
        .seats
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != entering)
        .filter_map(|(_, seat)| seat.peers[0].as_ref())
        .peekable();
    if recipients.peek().is_none() {
        return;
    }
    let mut uuid_bytes = [0u8; 64];
    room.players[entering]
        .as_hyphenated()
        .encode_lower(&mut uuid_bytes[..36]);
    let notice = transport::TeamBatch::new(vec![
        halcyon_protocol::RegisterPlayerUuidBody {
            player_uuid: halcyon_protocol::FixedAscii(uuid_bytes),
        }
        .encode(),
    ]);
    for peer in recipients {
        peer.send(transport::Delivery::Team(notice.clone()));
    }
}

/// A control connection already in the scene can observe another seat joining it.
pub(crate) fn announce_control_entry(room: &Room, entering: usize, registration: &Message) {
    let mut recipients = room
        .seats
        .iter()
        .enumerate()
        .filter(|(index, seat)| {
            *index != entering
                && seat.preamble.scene_requested()
                && if room.shared_scene() {
                    seat.control_world && seat.peers[1].is_none()
                } else {
                    seat.world_actor_written
                }
        })
        .filter_map(|(_, seat)| seat.peers[0].as_ref())
        .peekable();
    if recipients.peek().is_none() {
        return;
    }
    let actor = messages::wire_id(room.world.entities[entering].id);
    let loaded = halcyon_protocol::PlayerLoadedSceneBody::new(
        &room.picks[entering].handle,
        entering as u32,
        u32::from(actor),
    )
    .encode_padded();
    let batch = transport::TeamBatch::new(vec![
        loaded,
        Message::known(crate::Opcode::RequestSceneSnapshot, [0; 6]),
        registration.clone(),
    ]);
    for peer in recipients {
        peer.send(transport::Delivery::Team(batch.clone()));
    }
}

pub(crate) fn players(room: &Room) -> impl Iterator<Item = Message> {
    (0..room.picks.len()).map(|i| messages::info(&room.world, &room.players, &room.picks, i, true))
}
pub(crate) fn begin_loading(room: &Room) -> Batch {
    players(room)
        .chain(std::iter::once(Message::known(
            crate::Opcode::DraftTransitionToLoading,
            [0],
        )))
        .collect()
}

pub(crate) fn readiness_table(room: &Room) -> Message {
    let mut table = halcyon_protocol::SceneReadinessRowsBody::default();
    for (index, (row, actor)) in table
        .rows
        .iter_mut()
        .zip(room.world.entities.iter_views().take(room.picks.len()))
        .enumerate()
    {
        let ready = actor.bot
            || room
                .seats
                .get(index)
                .is_some_and(|seat| seat.peers[0].is_some() && seat.preamble.confirmed());
        *row = halcyon_protocol::SceneReadinessRow::occupied(
            u32::from(messages::wire_id(actor.id)),
            ready,
        );
    }
    table.encode()
}

pub(crate) fn solo_table(room: &Room) -> Message {
    let mut table = halcyon_protocol::SceneReadinessRowsBody::default();
    for (row, actor) in table
        .rows
        .iter_mut()
        .zip(room.world.entities.iter_views().take(room.picks.len()))
    {
        *row = halcyon_protocol::SceneReadinessRow::occupied(
            u32::from(messages::wire_id(actor.id)),
            actor.bot,
        );
    }
    table.encode()
}
pub(crate) fn solo_opening(room: &mut Room, seat: usize) -> std::io::Result<Batch> {
    if let Some(batch) = modes_3v3_blitz::solo_opening(room, seat)? {
        return Ok(batch);
    }
    rise_opening(room, seat)
}

pub(crate) fn rise_opening(room: &mut Room, seat: usize) -> std::io::Result<Batch> {
    let shared = room.shared_rise_scene();
    let initial = room.phase == RoomPhase::Loading && room.world.tick == 0;
    if initial && !room.world.is_5v5_enabled() {
        room.world
            .use_sovereigns_rise_5v5(room.data.as_deref())
            .map_err(std::io::Error::other)?;
    }
    if initial && room.known_queue == Some(KnownQueue::SoloBots) {
        room.world.configure_solo_rise_owner(seat);
    }
    // The shared clock starts only after the last ready confirmation.
    let mut out = vec![messages::scene_mode_at(
        &room.queue,
        u8::from(!shared),
        room.world.tick,
    )];
    if !shared {
        out.push(Message::known(crate::Opcode::SceneLoadedDismiss, [0]));
    }
    out.extend(players(room));
    out.push(messages::world_clock(room.world.tick));
    Ok(rise_declarations(room, seat, out))
}

/// The data socket supplies its own header. It must share slots and team
/// visibility with every player who stays on the control socket.
pub(crate) fn rise_declarations(room: &mut Room, seat: usize, mut out: Batch) -> Batch {
    let shared = room.shared_rise_scene();
    let solo_rise = room.known_queue == Some(KnownQueue::SoloBots) && room.world.is_5v5_enabled();
    let team = room.world.entities[seat].team;
    let initial = room.phase != RoomPhase::Running && room.world.tick == 0;
    if initial {
        room.ability_wire.seed_boomstick(&room.world);
    }
    let mut starter_grants = Vec::new();
    let mut declared_minions = std::collections::HashSet::new();
    let mut statuses = crate::replication::mirror::StatusSnapshot::default();
    if !shared {
        room.visible[team as usize].clear();
        room.visibility_rows[team as usize].clear();
    }
    if !initial && !shared {
        // A shared slot can still be waiting for 040B on another seat.
        room.solo_slots.retain_living(&room.world.entities);
    }
    for idx in 0..room.world.entities.len() {
        let (e_hp, visible, is_hero) = {
            let e = room.world.entities.view(idx);
            (
                e.hp(),
                e.hp() > 0.0 && room.world.visible(team, &e),
                e.kind == halcyon_sim::Kind::Hero,
            )
        };
        if e_hp <= 0.0 && !is_hero {
            continue;
        }
        // Declare all roster heroes at opening and mid-match reconnect (keeping fogged enemies
        // masked via team visibility so scoreboard KDA/items/timers are complete).
        if is_hero || (!initial && visible) {
            let Some(message) = room.solo_slots.declaration(
                &room.world,
                room.world.entities.view(idx),
                &room.picks,
                room.data.as_deref(),
            ) else {
                continue;
            };
            let e = room.world.entities.view(idx);
            let mut decl = crate::room::populate_hero_spawn(room, e, message);
            if is_hero
                && let Ok(mut body) =
                    halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&decl.body)
            {
                if !initial || shared {
                    body.visibility_required =
                        halcyon_protocol::EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
                    body.visibility_mask = [0; 8];
                    body.visibility_mask[usize::from(e.team) + 1] =
                        halcyon_protocol::EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
                    decl = body.encode();
                }
                if initial && e.inventory.is_empty() && e.aral_inventory.is_some() {
                    // Solo c65272bb declares the roster before the two independent
                    // 043D grants. Rejoin and respawn keep their full 03F3 slots.
                    for slot in 0..body.item_count as usize {
                        starter_grants.push(messages::item_grant(
                            u32::from(messages::wire_id(e.id)),
                            body.item_ids[slot],
                            body.item_handles[slot],
                        ));
                        body.item_ids[slot] = 0;
                        body.item_handles[slot] = 0;
                        body.item_stacks[slot] = 0;
                        body.item_cooldowns[slot] = 0.;
                        body.item_charges[slot] = 0;
                    }
                    body.item_count = 0;
                    decl = body.encode();
                }
            }
            out.push(decl);
            if initial {
                let before = out.len();
                native_cooldown::opening(&mut out, &e, halcyon_protocol::ce::NativeMode::SoloBots);
                if out.len() == before {
                    native_cooldown::opening(&mut out, &e, halcyon_protocol::ce::NativeMode::Aral);
                }
            }
            // Rejoin declares even fogged opponents for the scoreboard.
            // An attack in progress is only observable for visible heroes.
            let attack_timer =
                if !initial && is_hero && visible && room.known_queue == Some(KnownQueue::SoloBots)
                {
                    native_cooldown::rise_attack_timer(&room.world, idx)
                } else {
                    None
                };
            if e.kind == halcyon_sim::Kind::Minion {
                declared_minions.insert(e.id);
            }
            messages::append_hero_snapshot_for(
                &mut out,
                &room.world,
                e,
                messages::HeroSnapshot::Client(attack_timer),
            );
            if is_hero {
                hero_passives::append(&room.world, e, &mut out);
            }
            // A source can be declared after its target. Resolve both from
            // this opening, never from the previous connection's slots.
            if !initial && e_hp > 0.0 && (visible || solo_rise) {
                statuses.declare(e.id);
            }
            if is_hero && e_hp <= 0.0 {
                statuses.declare_dead_hero(e.id);
                messages::append_dead_hero_reconnect_state(&mut out, &room.world, e.id);
            } else if is_hero {
                spawn_stage::opening(room, e.id, &mut out);
                if !initial {
                    spawn_stage::opening_rise_mid_match_speed(
                        room,
                        e.id,
                        Some(team),
                        visible,
                        &mut out,
                    );
                }
                if initial && room.known_queue == Some(KnownQueue::SoloBots) {
                    let grant = rise_shop::opening(room, e.id, &mut out);
                    room.scene_views[seat].rise_shop_refresh.insert(e.id, grant);
                }
                if visible || solo_rise {
                    crate::abilities::hero_wire::rona_whirlwind_opening_from_state(
                        &room.world,
                        &room.ability_wire,
                        e.id,
                        &mut out,
                    );
                }
            }
            if visible {
                spawn_common::record_visible_declaration(&mut room.visible, team, e, &mut out);
            }
            if !initial && is_hero && e_hp > 0. && room.known_queue == Some(KnownQueue::SoloBots) {
                rise_shop::restore_respawn(room, seat, idx, &mut out);
            }
        }
    }
    if initial {
        room.ability_wire.append_boomstick_overrides(&mut out);
        out.extend(starter_grants);
        out.extend(mode_variables::Opening::Solo.messages());
        if shared {
            append_initial_structures(room, seat, &mut out);
        }
    } else {
        statuses.append(&room.world, &room.ability_wire, &mut out);
        crate::replication::captain::snapshot(
            &mut out,
            &room.world,
            |id| declared_minions.contains(&id),
            false,
        );
        room.solo_structure_snapshot.append(&mut out);
        rise_shop::declare(
            room.known_queue,
            &room.world,
            &mut room.solo_slots,
            &mut room.scene_views[seat],
            &mut out,
            rise_shop::KeeperPhase::Snapshot,
        );
        crate::replication::rise_map::restore_hero_effects(&room.world, &mut out);
        structure_effects::append_turret_effects(&mut out, &room.world);
        room.camp_markers
            .append_opening(&mut out, &room.world, team + 1);
        if room.known_queue == Some(KnownQueue::SoloBots) && room.world.is_5v5_enabled() {
            rise_snapshot::order(&mut out);
        }
    }
    out.extend(room.recommended_paths(Some(team)));
    out
}

/// First authoritative tick, before stepping the pristine world. Mark only structures
/// actually sent to this team; normal replication handles everything else.
pub(crate) fn initial_structures(room: &mut Room) {
    let mut batch = Vec::new();
    append_initial_structures(room, 0, &mut batch);
    if !batch.is_empty()
        && let Some(peer) = room.seats[0].gameplay_peer()
    {
        room.scene_views[0].declarations(&batch);
        peer.send(transport::Delivery::Private(batch));
    }
}

fn append_initial_structures(room: &mut Room, seat: usize, out: &mut Batch) {
    let team = room.world.entities[seat].team;
    let shared = room.shared_rise_scene();
    let known = &mut room.visible[usize::from(team)];
    let mut batch = Vec::new();
    let mut effects = Vec::new();
    for entity in room.world.entities.iter_views() {
        if (shared || !known.contains(&entity.id))
            && room.world.visible(team, &entity)
            && let Some(message) = compact::structure(room.world.tick, entity)
        {
            known.insert(entity.id);
            if let Ok(spawn) = halcyon_protocol::EntitySpawnBody::read_body(&message.body)
                && let Some(opening) = structure_effects::Opening::solo(spawn.slot)
                && opening.actor() == u32::from(messages::wire_id(entity.id))
            {
                effects.push(opening);
            }
            batch.push(message);
        }
    }
    if !batch.is_empty() {
        structure_effects::append_solo(&mut batch, &mut effects);
        structure_effects::append_crystal_start(&mut batch, &effects);
        crate::replication::rise_map::append_checkers(&room.world, &mut batch, |id| {
            room.scene_views[seat].knows(id)
        });
        structure_effects::append_turret_effects(&mut batch, &room.world);
        if room.known_queue == Some(KnownQueue::SoloBots) && room.world.is_5v5_enabled() {
            rise_shop::declare(
                room.known_queue,
                &room.world,
                &mut room.solo_slots,
                &mut room.scene_views[seat],
                &mut batch,
                rise_shop::KeeperPhase::Live,
            );
        } else if let Some((actor, _, message)) =
            halcyon_protocol::SoloStructure::base_shopkeeper(team)
        {
            batch.push(message);
            batch.extend(halcyon_protocol::SoloStructure::shopkeeper_opening_buffs(
                actor,
            ));
            room.scene_views[seat].shop_base_declared = true;
        }
        room.camp_markers
            .append_opening(&mut batch, &room.world, team + 1);
        out.extend(batch);
    }
}

/// Closed per-mode configuration for shopkeeper declarations and purchase authorization buffs.
enum ShopSyncMode {
    /// 5v5 Sovereign's Rise (`base_shopkeeper` / `river_shopkeeper` declarations + operand `451`).
    Sovereigns5v5 { river_ready: bool },
    /// 3v3 Halcyon Fold (`452`) or Blitz (`453`) fixed-scenery shopkeepers.
    FoldOrBlitz { store_operand: u32 },
}

fn shop_sync_mode(room: &Room) -> Option<ShopSyncMode> {
    if modes_3v3_blitz::is_managed(room.known_queue) {
        let store_operand = if modes_3v3_blitz::is_blitz(room.known_queue) {
            SoloStructure::STORE_BLITZ_OPERAND
        } else {
            SoloStructure::STORE_3V3_OPERAND
        };
        return Some(ShopSyncMode::FoldOrBlitz { store_operand });
    }
    if room.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo) {
        return None;
    }
    let solo_active = room.solo_scene() && room.seats[0].control_world;
    if !solo_active && !room.world.is_5v5_enabled() {
        return None;
    }
    let river_ready = room.world.is_5v5_enabled()
        && room.world.tick >= halcyon_sim::map_5v5::RIVER_SHOP_SPAWN_TICK;
    Some(ShopSyncMode::Sovereigns5v5 { river_ready })
}

pub(super) fn shop_peer_channel(seat: &Seat) -> Option<usize> {
    if seat.peers[1].is_some() {
        Some(1)
    } else if seat.peers[0].is_some() && seat.control_events_ready() {
        Some(0)
    } else {
        None
    }
}

/// Only the newest permission can be interrupted. Earlier pulses time out locally.
#[derive(Clone, Copy)]
pub(crate) struct ShopGrant {
    instance: u32,
    refresh: u64,
    expires: u64,
}

impl ShopGrant {
    fn new(instance: u32, tick: u64) -> Self {
        Self {
            instance,
            refresh: tick + halcyon_sim::TICK_HZ,
            expires: tick + 3 * halcyon_sim::TICK_HZ / 2,
        }
    }
}

const SHOP_ICON_INSTANCE_BASE: u32 = 0x10_0000;

// A public respawn names the same icon on every seat and after a reconnect.
// The simulation retains the spawn tick until the hero dies again.
pub(super) fn respawn_icon(actor: u32, tick: u64) -> u32 {
    const RESPAWN_ICON_BASE: u32 = 0x3300_0000;
    const TICK_BITS: u32 = 20;
    const TICK_MASK: u32 = (1 << TICK_BITS) - 1;
    let index = actor - u32::from(messages::wire_id(1));
    RESPAWN_ICON_BASE | (index << TICK_BITS) | (tick as u32 & TICK_MASK)
}

pub(super) fn owner_shop_icon(room: &Room, seat: usize) -> Message {
    let actor = u32::from(messages::wire_id(room.world.entities[seat].id));
    let tick = room.world.entities.respawn_tick(seat);
    let instance = if tick != 0 && tick <= room.world.tick {
        respawn_icon(actor, tick)
    } else {
        SHOP_ICON_INSTANCE_BASE + seat as u32
    };
    SoloStructure::shop_can_icon_message(actor, instance)
}

/// Synchronizes shopkeeper declarations (`329`/`330` on 5v5), `Buff_Shop_CanShopIcon` (`173`),
/// and `Buff_Shop_AllowStorePurchase` (`174`) directly into per-seat `FrameFlush` buffers.
pub(crate) fn collect_shops_into_frames(
    room: &mut Room,
    frames: &mut [crate::replication::SeatTickFrame],
) {
    if room.legacy_aral() {
        super::aral::shop::collect(room, frames);
        return;
    }
    if room.standard_blitz_pvp() && room.world.blitz_prep_active() {
        // Spawn-stage controllers carry all six grants during the countdown.
        return;
    }
    let Some(mode) = shop_sync_mode(room) else {
        return;
    };
    for seat_idx in 0..room.seats.len() {
        let Some(ch) = shop_peer_channel(&room.seats[seat_idx]) else {
            continue;
        };
        if room.seats[seat_idx].peers[ch].is_none() {
            continue;
        }
        let Some(seat_frame) = frames.get_mut(seat_idx) else {
            continue;
        };
        let Some((actor_id, team)) = room
            .world
            .entities
            .get_view(seat_idx)
            .filter(|e| e.kind == halcyon_sim::Kind::Hero)
            .map(|e| (e.id, e.team))
        else {
            continue;
        };
        if let ShopSyncMode::Sovereigns5v5 { river_ready } = mode {
            // Corpse cleanup has already returned slots to the allocator, but
            // its 040B is still queued in phase 5. On witnessing seats place
            // the keepers after those destroys and before their store grants.
            let declarations = if river_ready
                && !room.scene_views[seat_idx].shop_river_declared
                && seat_frame
                    .phase5_cleanup_clock
                    .iter()
                    .any(|m| m.is(crate::Opcode::DestroyEntity))
            {
                &mut seat_frame.phase5_cleanup_clock
            } else {
                &mut seat_frame.phase1_declare_aoi
            };
            if room.known_queue == Some(KnownQueue::SoloBots) && room.world.is_5v5_enabled() {
                rise_shop::declare(
                    room.known_queue,
                    &room.world,
                    &mut room.solo_slots,
                    &mut room.scene_views[seat_idx],
                    declarations,
                    rise_shop::KeeperPhase::Live,
                );
                rise_shop::sync(room, seat_idx, seat_frame);
                continue;
            }
            if !room.scene_views[seat_idx].shop_base_declared
                && let Some((actor, _, message)) = SoloStructure::base_shopkeeper(team)
            {
                let mut decl = vec![message];
                decl.extend(SoloStructure::shopkeeper_opening_buffs(actor));
                room.scene_views[seat_idx].declarations_at(&decl, room.world.tick);
                room.scene_views[seat_idx].shop_base_declared = true;
                declarations.extend(decl);
            }
            if river_ready && !room.scene_views[seat_idx].shop_river_declared {
                let start = declarations.len();
                let view = &mut room.scene_views[seat_idx];
                rise_shop::declare_rivers(
                    &mut room.solo_slots,
                    view,
                    declarations,
                    rise_shop::KeeperPhase::Live,
                );
                view.declarations_at(&declarations[start..], room.world.tick);
            }
        }
        if room.known_queue == Some(KnownQueue::SoloBots)
            && matches!(mode, ShopSyncMode::Sovereigns5v5 { .. })
        {
            rise_shop::sync(room, seat_idx, seat_frame);
            continue;
        }
        if matches!(
            room.known_queue,
            Some(KnownQueue::BlitzBotsSolo | KnownQueue::SoloBotsFold)
        ) && room.world.entities.hp(seat_idx) <= 0.
        {
            // Death clears the owner's icon. Reissue it on the next living frame.
            room.scene_views[seat_idx].shop_can_icon_sent = false;
            room.scene_views[seat_idx].shop_allow_active_instance = None;
            continue;
        }
        let wire_actor = u32::from(messages::wire_id(actor_id));
        if room.standard_blitz_pvp()
            && room.scene_views[seat_idx]
                .mirror
                .get(actor_id)
                .is_some_and(|actor| {
                    actor
                        .active_buffs
                        .contains_key(&spawn_stage::periodic_instance(
                            halcyon_protocol::BuffDefinition::ShopCanShopIcon,
                            actor_id,
                        ))
                })
        {
            room.scene_views[seat_idx].shop_can_icon_sent = true;
        }
        if !room.scene_views[seat_idx].shop_can_icon_sent {
            seat_frame
                .phase5_cleanup_clock
                .push(owner_shop_icon(room, seat_idx));
            room.scene_views[seat_idx].shop_can_icon_sent = true;
        }
        let allow_msg = match mode {
            ShopSyncMode::Sovereigns5v5 { .. } => room
                .world
                .shop_5v5_keeper_for_actor(actor_id)
                .map(|keeper| (keeper, None)),
            ShopSyncMode::FoldOrBlitz { store_operand } => room
                .world
                .shop_3v3_blitz_keeper_for_actor(actor_id)
                .map(|keeper| (keeper, Some(store_operand))),
        };
        if let Some((keeper_actor, store_operand)) = allow_msg {
            let due = room.scene_views[seat_idx].shop_allow_active_instance;
            if due.is_none_or(|grant| room.world.tick >= grant.refresh) {
                let instance = room.allocate_combat_buff_instance();
                seat_frame.phase5_cleanup_clock.push(match store_operand {
                    Some(op) => SoloStructure::shop_allow_purchase_for_store(
                        wire_actor,
                        keeper_actor,
                        instance,
                        op,
                    ),
                    None => SoloStructure::shop_allow_purchase_message(
                        wire_actor,
                        keeper_actor,
                        instance,
                    ),
                });
                room.scene_views[seat_idx].shop_allow_active_instance =
                    Some(ShopGrant::new(instance, room.world.tick));
            }
        } else if let Some(grant) = room.scene_views[seat_idx].shop_allow_active_instance.take()
            && room.world.tick < grant.expires
            && let Ok(cancel) = (BuffMutation {
                target: wire_actor,
                instance: grant.instance,
                change: BuffChange::Cancel,
                padding: &[],
            })
            .to_message()
        {
            seat_frame.phase5_cleanup_clock.push(cancel);
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sync_shops(room: &mut Room) {
    let mut frames = vec![crate::replication::SeatTickFrame::default(); room.seats.len()];
    collect_shops_into_frames(room, &mut frames);
    for (seat_idx, frame) in frames.into_iter().enumerate() {
        let Some(ch) = shop_peer_channel(&room.seats[seat_idx]) else {
            continue;
        };
        let batch = frame.into_combined();
        if !batch.is_empty()
            && let Some(peer) = &room.seats[seat_idx].peers[ch]
        {
            peer.send(transport::Delivery::Private(batch));
        }
    }
}

#[cfg(test)]
mod shared_tests;
#[cfg(test)]
mod tests;
