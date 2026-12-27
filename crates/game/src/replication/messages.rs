//! CE server messages. Unidentified fields use zero defaults.

#[path = "messages/aral_contacts.rs"]
mod contacts;

pub(super) mod aral_contacts {
    use super::{contacts, wire_id};
    use crate::replication::{
        Batch,
        mirror::{MOVE_SPEED_ATTRIBUTE_INDEX, MOVE_SPEED_PCT_LAYER},
    };
    pub(crate) use contacts::{Grants, attack_markers, automated_focus_play, remember_skye};
    use halcyon_protocol::{AttributeChange, BuffPrefix};
    use halcyon_sim::{SimBuffKind, sim_buff_instance};

    pub(crate) fn finish(
        room: &crate::Room,
        seat: usize,
        batch: &mut Batch,
        before: &[BuffPrefix],
        grants: &mut Grants,
    ) {
        contacts::finish(room, seat, batch, before, grants);
        // 8033dd36 #13213..16. A teammate receives the charge control
        // itself. Remove its contribution from the aggregate speed delta
        // at both edges, retaining simultaneous equipment changes. The
        // owner's prediction and the server's speed layers stay intact.
        if !batch
            .iter()
            .any(|m| m.is(halcyon_protocol::Opcode::ModifyActorAttribute))
        {
            return;
        }
        let world = &room.world;
        for (index, hero) in world.entities.iter().take(room.seats.len()).enumerate() {
            if index == seat || hero.team != world.entities[seat].team {
                continue;
            }
            let Some((slow, active)) = world.ylva_charge_slow(index) else {
                continue;
            };
            let actor = u32::from(wire_id(hero.id));
            let slot = sim_buff_instance(hero.id, SimBuffKind::YlvaChargeControl);
            let previously_active = room.scene_views[seat]
                .mirror
                .get(hero.id)
                .and_then(|a| a.active_buffs.get(&slot))
                .is_some_and(|&until| until >= world.tick);
            if active == previously_active {
                continue;
            }
            if let Some((i, mut change)) = batch.iter().enumerate().find_map(|(i, m)| {
                let a = AttributeChange::read(m)?;
                (a.actor == actor
                    && a.source == u32::MAX
                    && a.set_mode == 0
                    && a.index == MOVE_SPEED_ATTRIBUTE_INDEX
                    && a.layer == MOVE_SPEED_PCT_LAYER)
                    .then_some((i, a))
            }) {
                change.value += if active { slow } else { -slow };
                if change.value.abs() <= f32::EPSILON {
                    batch.remove(i);
                } else {
                    batch[i] = change.message();
                }
            }
        }
    }
}
mod idris_basic;
#[cfg(test)]
mod vamp_tests;

use super::hero_progress;
use crate::Pick;
use crate::modes::aral::inventory::equipment::{self, Change as EquipmentChange};
use halcyon_data::BotDifficulty;
use halcyon_protocol::{
    ActorResource, ActorRespawnBody, ConsumeItemBody, DraftCatalogEntryBody,
    DraftModeAnnouncementBody, DraftRosterBody, DraftSlotBody, EntitySpawnBody, FixedAscii,
    HealthImpactType, HeroDeathState, HeroSpawnBody, ItemGrantBody, LevelUpBody, MatchSettingsBody,
    Message, PlayerInfoBody, PlayerInfoPrefix, RecallRank, ResourceChange, SceneSettingsBody,
    WorldClockBody,
    ce::{KnownQueue, NativeMode},
};
use halcyon_sim::{ActorReplicatedStats, ActorShieldState, ActorView, Kind, TICK_HZ, World};
use halcyon_sim::{CombatEvent, LifecycleEvent, ProgressionEvent};
use uuid::Uuid;

pub(crate) const GUEST_HANDLE: &str = "Guest";
pub(crate) const BOT_IDENTITY: &str = "__Kindred_Player_Bot__";
use super::impact::ImpactStyle;
pub(crate) use super::impact::{
    CRYSTAL_ABILITY_PRESENTATION, LANCE_SPEAR_SECONDARY, LORELAI_FISH_FOOD,
    SECONDARY_ABILITY_PRESENTATION, STANDARD_PRESENTATION, YLVA_BINDING_MINE_PRESENTATION,
};

pub(crate) fn wire_id(id: u32) -> u16 {
    u16::try_from(1499 + id).unwrap_or(0xffff)
}

/// Native 03F9 / 03FA / 03FB / 0403 carry [X, ground elevation, Z].
/// F002 is flat: all 8,612 mesh vertices and all 117 hero actions in
/// c65272bb use the same elevation as the Solo declaration. Fold and ARAL
/// have slopes, so query the loaded mesh at the actual stop or destination.
pub(crate) fn movement_point(world: &World, point: halcyon_sim::Position) -> [f32; 3] {
    let elevation = if world.is_5v5_enabled() {
        f32::from_bits(HeroSpawnBody::GROUND_HEIGHT_BITS)
    } else {
        world.ground_height(point).unwrap_or_default()
    };
    [point.x, elevation, point.y]
}

fn mode_name(queue: &str) -> &'static str {
    // Operator queues retain their original IDs but use the registered scene asset.
    KnownQueue::parse(queue).map_or(NativeMode::CasualFive.asset(), KnownQueue::asset)
}

/// Maps optional [`BotDifficulty`] onto the `0x03E9 MatchSettings` `bot_difficulty` wire scalar.
pub(crate) fn bot_difficulty_wire(difficulty: Option<BotDifficulty>, fallback: f32) -> f32 {
    match difficulty {
        Some(BotDifficulty::VeryEasy) => 1.0,
        Some(BotDifficulty::Easy) => 2.0,
        Some(BotDifficulty::Medium) => 3.0,
        Some(BotDifficulty::Hard) => 4.0,
        Some(BotDifficulty::VeryHard) => 5.0,
        None => fallback,
    }
}

/// Encodes `0x046F` (`SceneSettings`) with elapsed world time derived from `tick`.
pub(crate) fn scene_mode_at(queue: &str, flag: u8, tick: u64) -> Message {
    SceneSettingsBody::new(mode_name(queue), flag)
        .with_elapsed_seconds(tick as f32 / TICK_HZ as f32)
        .encode()
}

fn settings(
    seat: usize,
    mode: &str,
    draft: bool,
    difficulty: Option<BotDifficulty>,
) -> MatchSettingsBody {
    let local_actor = u32::from(wire_id(seat as u32 + 1));
    if draft {
        let mut body = MatchSettingsBody::draft_five(local_actor, mode);
        body.bot_difficulty = bot_difficulty_wire(difficulty, body.bot_difficulty);
        body
    } else {
        let mut body = MatchSettingsBody::world(local_actor, mode);
        body.bot_difficulty = bot_difficulty_wire(difficulty, body.bot_difficulty);
        body
    }
}

/// Encodes 3-per-side draft `0x03E9` (`MatchSettings`) with optional bot difficulty scaling.
pub(crate) fn draft_three_settings(
    seat: usize,
    queue: &str,
    team_wire: u8,
    difficulty: Option<BotDifficulty>,
) -> Message {
    let local_actor = u32::from(wire_id(seat as u32 + 1));
    let mut body = MatchSettingsBody::draft_three(local_actor, mode_name(queue), team_wire);
    body.bot_difficulty = bot_difficulty_wire(difficulty, body.bot_difficulty);
    body.encode()
}

pub(crate) fn world_settings_with_difficulty(
    seat: usize,
    queue: &str,
    difficulty: Option<BotDifficulty>,
) -> Message {
    settings(seat, mode_name(queue), false, difficulty).encode()
}

pub(crate) fn world_settings(seat: usize, queue: &str) -> Message {
    world_settings_with_difficulty(seat, queue, None)
}

/// The catalog is immutable across rooms on a host. Prepare the exact draft payloads once.
pub(crate) fn catalog_entries(data: Option<&halcyon_data::GameData>) -> std::sync::Arc<[[u8; 32]]> {
    fn entry(name: &str) -> [u8; 32] {
        DraftCatalogEntryBody::new(name).name.into()
    }
    match data.filter(|d| !d.hero_names.is_empty()) {
        Some(data) => data
            .hero_names
            .iter()
            .map(|h| entry(&format!("*{h}*")))
            .chain(data.skin_names.iter().map(|s| entry(s)))
            .collect(),
        None => [entry("*Ringo*")].into(),
    }
}

/// Builds initial `MatchSettings` + draft catalog + roster snapshot with bot difficulty metadata.
pub(crate) fn setup_with_difficulty(
    world: &World,
    players: &[Uuid],
    catalog: &[[u8; 32]],
    seat: usize,
    mode: &str,
    picks: &[Pick],
    difficulty: Option<BotDifficulty>,
) -> Vec<Message> {
    let mut config = settings(seat, mode_name(mode), true, difficulty);
    if matches!(
        KnownQueue::parse(mode).map(KnownQueue::mode),
        Some(
            NativeMode::RankedFold | NativeMode::CasualFold | NativeMode::Blitz | NativeMode::Aral
        )
    ) {
        config = MatchSettingsBody::draft_three(
            config.local_actor,
            mode_name(mode),
            world.entities[seat].team + 1,
        );
        config.bot_difficulty = bot_difficulty_wire(difficulty, config.bot_difficulty);
    }
    let mut out = vec![config.encode()];
    out.extend(draft_catalog(world, players, catalog, mode, picks));
    out
}

pub(crate) fn draft_catalog(
    world: &World,
    players: &[Uuid],
    catalog: &[[u8; 32]],
    queue: &str,
    picks: &[Pick],
) -> Vec<Message> {
    let parsed_mode = KnownQueue::parse(queue).map(KnownQueue::mode);
    let team_size = if matches!(
        parsed_mode,
        Some(
            NativeMode::CasualFold | NativeMode::RankedFold | NativeMode::Blitz | NativeMode::Aral
        )
    ) {
        3
    } else {
        0
    };
    let mut out = Vec::with_capacity(catalog.len() + 2);
    out.push(DraftModeAnnouncementBody::new(team_size, mode_name(queue)).encode());
    out.extend(catalog.iter().map(|entry| {
        DraftCatalogEntryBody {
            name: FixedAscii(*entry),
        }
        .encode()
    }));
    out.push(snapshot(world, players, picks));
    out
}

/// Mode-specific wire slot formatting for `0x0459` / `0x045A` draft rosters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftRosterKind {
    /// Standard 3v3 / 5v5 draft roster (`0x0459`).
    Standard,
    /// ARAL roster (`0x045A`) with human-only populated slots and private identity redaction.
    Aral { private: bool },
}

/// Populates one `DraftSlotBody` (`0x0459` / `0x045A`) entry with unified identity, tag, and
/// pick state across ARAL and standard draft rosters.
pub(crate) fn draft_slot_entry(
    world: &World,
    players: &[Uuid],
    picks: &[Pick],
    idx: usize,
    kind: DraftRosterKind,
) -> DraftSlotBody {
    let mut slot = match kind {
        DraftRosterKind::Standard => DraftSlotBody::empty(idx as u8),
        DraftRosterKind::Aral { .. } => {
            DraftSlotBody::empty_with_skin(idx as u8, DraftSlotBody::ARAL_EMPTY_SKIN)
        }
    };
    let Some((e, pick)) = world
        .entities
        .get_view(idx)
        .filter(|e| e.kind == Kind::Hero)
        .zip(picks.get(idx))
    else {
        return slot;
    };
    if matches!(kind, DraftRosterKind::Aral { .. }) && idx >= players.len() {
        return slot;
    }
    let require_selected = kind == DraftRosterKind::Standard;
    let include_identity = match kind {
        DraftRosterKind::Standard => true,
        DraftRosterKind::Aral { private } => !private,
    };
    slot.occupied = 1;
    slot.set_preferences(pick.preferences.to_wire());
    if !require_selected || pick.selected {
        slot.selected = u8::from(pick.selected);
        slot.locked = u8::from(pick.locked);
        slot.template = e.type_id;
        slot.skin = pick.skin;
    }
    slot.team = e.team + 1;
    slot.entity = wire_id(e.id);
    slot.in_party = 0;
    slot.club_tag = FixedAscii::default();
    slot.guild_tag = FixedAscii::default();
    if let Some(uuid) = players.get(idx) {
        slot.display_name = FixedAscii::from_str_trunc(&pick.handle);
        if include_identity {
            slot.identity = FixedAscii::from_str_trunc(&uuid.to_string());
        }
    } else {
        slot.display_name = FixedAscii::from_str_trunc(&pick.bot_name(true));
        if include_identity {
            slot.identity = FixedAscii::from_str_trunc(BOT_IDENTITY);
        }
    }
    slot
}

pub(crate) fn snapshot_with_timers(
    world: &World,
    players: &[Uuid],
    picks: &[Pick],
    remaining_seconds: f32,
    allotted_seconds: f32,
) -> Message {
    let slots = std::array::from_fn(|idx| {
        draft_slot_entry(world, players, picks, idx, DraftRosterKind::Standard)
    });
    DraftRosterBody::full(remaining_seconds, allotted_seconds, slots).encode_full()
}
pub(crate) fn snapshot(world: &World, players: &[Uuid], picks: &[Pick]) -> Message {
    snapshot_with_timers(
        world,
        players,
        picks,
        (300.0 - world.tick as f32 / 20.).max(0.),
        300.,
    )
}

/// A play point the server picks itself. ARAL places it on the walkable surface.
/// Unprojected Rise aims start at zero. In c65272bb, 20/21 plays (0416)
/// and 14/15 launches (040E) have Y = 0. The exception is a resolved
/// mortar aim, copied verbatim at launch. Neither value is the F002
/// movement height. Resolved aims and 0412 vectors bypass this fallback.
pub(crate) fn surface_point(world: &World, p: halcyon_sim::Position) -> [f32; 3] {
    if world.is_5v5_enabled() {
        return [p.x, 0.0, p.y];
    }
    let height = world
        .placement_height(p)
        .or_else(|| world.ground_height(p))
        .unwrap_or(0.0);
    [p.x, height, p.y]
}

/// Official Vainglory Halcyon Fold blue fountain platform elevation (`seat-0-game.down.tsv`, `#339`).
const FOLD_BLUE_FOUNTAIN_HEIGHT: f32 = 1.27;
/// Official Vainglory Halcyon Fold red fountain platform elevation (`seat-0-game.down.tsv`, `#339`).
const FOLD_RED_FOUNTAIN_HEIGHT: f32 = 1.75;

/// Resolves the authoritative ground elevation `Y` for a hero spawn/recall anchor
/// using the loaded `.navmesh` height when available, falling back to official fountain
/// platform heights (`1.27` blue / `1.75` red on Halcyon Fold) (`#339`).
/// Preserves existing non-zero authored elevations (`fallback > 0.1`, e.g. legacy ARAL `1.2974`).
/// Sovereign's Rise declares heroes at the flat `0x3d75be29` ground height everywhere, in and
/// out of the fountain: 139 of 140 `03F3` rows and checkpoints in `c65272bb`.
pub(crate) fn spawn_stage_height(world: &World, pos: halcyon_sim::Position, fallback: f32) -> f32 {
    if fallback > 0.1 {
        return fallback;
    }
    if world.is_5v5_enabled() {
        return if fallback > 0.0 {
            fallback
        } else {
            f32::from_bits(HeroSpawnBody::GROUND_HEIGHT_BITS)
        };
    }
    fold_ground_height(world, pos, fallback)
}

/// A resumed slide has moved away from the declaration point. Its old Y
/// is only a fallback when the new point has no terrain sample.
pub(crate) fn fold_ground_height(world: &World, pos: halcyon_sim::Position, fallback: f32) -> f32 {
    if world.on_fold_spawn_ramp(pos)
        && let Some(height) = world.ground_height(pos).filter(|y| y.is_finite())
    {
        return height;
    }
    if world.in_spawn_stage(0, pos) {
        return world
            .ground_height(pos)
            .filter(|y| y.is_finite() && *y > 0.5)
            .unwrap_or(FOLD_BLUE_FOUNTAIN_HEIGHT);
    }
    if world.in_spawn_stage(1, pos) {
        return world
            .ground_height(pos)
            .filter(|y| y.is_finite() && *y > 0.5)
            .unwrap_or(FOLD_RED_FOUNTAIN_HEIGHT);
    }
    world
        .ground_height(pos)
        .filter(|y| y.is_finite())
        .unwrap_or(fallback)
}

/// The flag-1 approach and the matching respawn use the same pad Y. In the
/// ARAL previews and c65272bb this differs from the terrain or opening scene.
pub(crate) fn hero_respawn_height(
    world: &World,
    queue: Option<KnownQueue>,
    id: u32,
) -> Option<f32> {
    let actor = &world.entities[world.entities.gameplay_index(id)?];
    if actor.kind != Kind::Hero {
        return None;
    }
    match queue? {
        KnownQueue::CasualAral => Some(if actor.team == 0 { 1.3 } else { 1.5 }),
        KnownQueue::SoloBots if world.is_5v5_enabled() => Some(0.0),
        _ => None,
    }
}

pub(crate) fn actor_respawn(
    world: &World,
    queue: Option<KnownQueue>,
    id: u32,
    position: halcyon_sim::Position,
) -> Message {
    let height = hero_respawn_height(world, queue, id)
        .unwrap_or_else(|| spawn_stage_height(world, position, 0.0));
    ActorRespawnBody {
        actor: u32::from(wire_id(id)),
        position: [position.x, height, position.y],
    }
    .encode_padded()
}

/// Populates `0x03F3` combat progression, death/respawn state, ability slots/cooldowns,
/// and secondary resource defaults when `world` context is available.
pub(crate) fn populate_hero_world_fields(
    world: Option<&World>,
    e: ActorView<'_>,
    body: &mut HeroSpawnBody,
) {
    if e.kind != Kind::Hero {
        return;
    }
    if let Some(w) = world {
        body.position[1] = spawn_stage_height(w, e.position(), body.position[1]);
    }
    body.set_crit_damage_base(0.5);
    body.set_owner(None);
    body.nav_layer = 0;
    if e.hp() > 0.0 {
        body.death_state = HeroDeathState::Alive;
        body.respawn_seconds = -1.0;
    } else {
        body.death_state = HeroDeathState::Dead;
        body.respawn_seconds = world.and_then(|w| w.respawn_seconds(e.id)).unwrap_or(0.0);
    }
    body.ability_slots = halcyon_data::lookup_hero_ability_slots_by_raw(e.type_id)
        .map_or([0, 1, 2], |s| {
            [u32::from(s.a), u32::from(s.b), u32::from(s.c)]
        });
    body.ability_count = 3;
    let ranks = e.ability_ranks();
    body.ability_levels = ranks.map(u32::from);
    if let Some(w) = world {
        if let Some(score) = w.player_score(e.id) {
            body.creep_score = (score.lane_last_hits + score.jungle_last_hits) as f32;
        }
        if let Some(cooldowns) = w.actor_cooldowns(e.id) {
            use halcyon_sim::AbilitySlot::{A, B, C};
            for (slot, ability) in [A, B, C].into_iter().enumerate() {
                let (charges, remaining) =
                    w.ability_charge_state(e.id, ability).unwrap_or_else(|| {
                        let remaining = cooldowns[slot].saturating_sub(w.tick);
                        (u8::from(ranks[slot] > 0 && remaining == 0), remaining)
                    });
                body.ability_cooldowns[slot] = remaining as f32 / TICK_HZ as f32;
                body.ability_cooldown_flags[slot] = charges;
            }
        } else {
            body.ability_cooldown_flags = ranks.map(|rank| u8::from(rank >= 1));
        }
        hero_progress::set_spawn(w, body, e);
    } else {
        body.ability_cooldown_flags = ranks.map(|rank| u8::from(rank >= 1));
    }
}

/// Builds a typed `HeroSpawnBody` (`0x03F3`) using optional ECS/world state and hero unit data.
pub(crate) fn hero_spawn_body(
    world: Option<&World>,
    e: ActorView<'_>,
    picks: &[Pick],
    data: Option<&halcyon_data::GameData>,
) -> HeroSpawnBody {
    let hero = if e.kind == Kind::Hero {
        picks.get(e.id as usize - 1)
    } else {
        None
    };
    let mut body = HeroSpawnBody::new(
        u32::from(e.type_id),
        hero.map_or(0, |p| p.skin),
        u32::from(wire_id(e.id)),
        u32::from(e.team) + 1,
        0,
    );
    body.position = [e.position().x, 0.0, e.position().y];
    body.hp = e.hp();
    body.max_hp = e.max_hp();
    let unit = data.and_then(|d| hero.and_then(|p| d.unit(&p.name)));
    let ecs_stats = world.and_then(|w| {
        w.entities
            .binary_search_by_key(&e.id, |a| a.id)
            .ok()
            .and_then(|idx| w.entities.component::<ActorReplicatedStats>(idx))
    });
    if let Some(unit) = unit {
        body.move_speed = unit.move_speed;
        body.attack_speed = unit.attack_speed;
        body.set_crit_damage_base(0.5);
    } else if hero.is_some()
        && let Some(stats) = ecs_stats
        && e.inventory.is_empty()
    {
        body.move_speed = stats.move_speed;
        body.attack_speed = stats.attack_speed;
    }
    if hero.is_some() {
        body.attack_speed = e.base_attack_speed(e.level()).unwrap_or(body.attack_speed);
        body.energy = e.energy();
        body.max_energy = e.max_energy();
        body.armor = e.armor();
        body.shield = e.shield();
        body.weapon_power = e.weapon_power();
    }
    populate_hero_world_fields(world, e, &mut body);
    body
}

#[cfg(test)]
pub(crate) fn spawn(
    e: ActorView<'_>,
    picks: &[Pick],
    data: Option<&halcyon_data::GameData>,
) -> Message {
    hero_spawn_body(None, e, picks, data).encode()
}

/// Android Solo full declarations keep these selectors for the hero's lifetime.
#[cfg(test)]
pub(crate) fn solo_hero_profile(message: &mut Message, entity: ActorView<'_>, tick: u64) {
    let mut body =
        HeroSpawnBody::read_body(&message.body).expect("solo_hero_profile expects 750B HeroSpawn");
    body.apply_solo_profile(entity.bot, entity.team, tick);
    if entity.hp() <= 0.0 {
        body.death_state = HeroDeathState::Dead;
    }
    body.write_body(&mut message.body)
        .expect("HeroSpawnBody fits 750B buffer");
}

/// Builds a typed `PlayerInfoPrefix` (`0x03EE`) with safe guest/bot cosmetic and tier defaults.
pub(crate) fn player_info_prefix(
    world: &World,
    players: &[Uuid],
    picks: &[Pick],
    i: usize,
    full: bool,
) -> PlayerInfoPrefix {
    let e = world.entities.view(i);
    let p = &picks[i];
    let bot = i >= players.len();
    let name = if bot {
        p.bot_name(full)
    } else {
        p.handle.clone()
    };
    let actor_id = u32::from(wire_id(e.id));
    let hero_template = u32::from(e.type_id);
    let team = e.team + 1;
    let mut prefix = if full {
        let uuid = players
            .get(i)
            .map(ToString::to_string)
            .unwrap_or_else(|| BOT_IDENTITY.to_owned());
        PlayerInfoPrefix::full(&name, &uuid, actor_id, hero_template, p.skin, team, bot)
    } else {
        PlayerInfoPrefix::compact(&name, actor_id, hero_template, p.skin, team, bot)
    };
    prefix.logo_tag = FixedAscii::default();
    prefix.guild_tag = FixedAscii::default();
    prefix.club_tag = FixedAscii::default();
    prefix.recall_rank = RecallRank::None0;
    prefix.in_party = 0;
    prefix.alt_bot_flag = 0;
    prefix.portrait_frame_glow = 0;
    prefix
}

pub(crate) fn info(
    world: &World,
    players: &[Uuid],
    picks: &[Pick],
    i: usize,
    full: bool,
) -> Message {
    let prefix = player_info_prefix(world, players, picks, i, full);
    if full {
        PlayerInfoBody::full(prefix)
    } else {
        PlayerInfoBody::compact(prefix)
    }
    .encode()
}

/// Remove the private human handle and admission identity from a player-info body.
pub(crate) fn redact_player_info(body: &mut [u8]) {
    if let Ok(mut info) = PlayerInfoBody::read_body(body) {
        info.redact();
        let _ = info.write_body(body);
    }
}

pub(crate) fn camp_marker_body(
    actor_id: u32,
    template_raw: u16,
    slot: u8,
    pos: halcyon_sim::Position,
) -> EntitySpawnBody {
    let mut body = EntitySpawnBody::new(
        u32::from(template_raw),
        EntitySpawnBody::EMPTY_SKIN,
        actor_id,
        slot,
        0,
    );
    body.position = [
        pos.x,
        f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS),
        pos.y,
    ];
    body.forward = [0.0, 0.0, 1.0];
    body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
    body.visibility_mask[0] = EntitySpawnBody::VISIBILITY_ACTIVE_MASK;
    body
}

pub(crate) fn world_clock(tick: u64) -> Message {
    WorldClockBody {
        seconds: tick as f32 / halcyon_sim::TICK_HZ as f32,
    }
    .encode()
}

/// Replay chunks contain both roster forms before the first world spawn, wiring room
/// difficulty (`0x03E9`) and elapsed scene seconds (`0x046F`).
pub(crate) fn world_header_at(
    world: &World,
    players: &[Uuid],
    picks: &[Pick],
    mode: &str,
    seat: usize,
    difficulty: Option<BotDifficulty>,
) -> Vec<Message> {
    let seats = picks.len().min(10);
    let mut out: Vec<_> = (0..seats)
        .map(|i| info(world, players, picks, i, false))
        .collect();
    out.push(world_settings_with_difficulty(seat, mode, difficulty));
    out.push(Message::known(crate::Opcode::DraftTransitionToLoading, [0]));
    out.push(scene_mode_at(mode, 1, world.tick));
    out.push(Message::known(crate::Opcode::SceneLoadedDismiss, [0]));
    out.extend((0..seats).map(|i| info(world, players, picks, i, true)));
    out.push(world_clock(world.tick));
    out
}

pub(crate) fn item_grant(actor: u32, item: u32, instance: u32) -> Message {
    ItemGrantBody {
        actor,
        item,
        instance,
    }
    .encode()
}
pub(crate) enum HeroSnapshot {
    Client(Option<halcyon_protocol::InitCooldownBody>),
    Recording,
    MaskedAralClient,
    MaskedAralRecording(super::caine::Ammo),
}

pub(crate) fn append_hero_snapshot(out: &mut Vec<Message>, world: &World, entity: ActorView<'_>) {
    append_hero_snapshot_for(out, world, entity, HeroSnapshot::Client(None));
}

pub(crate) fn append_hero_snapshot_for(
    out: &mut Vec<Message>,
    world: &World,
    entity: ActorView<'_>,
    target: HeroSnapshot,
) {
    if world.is_5v5_enabled()
        && world.tick > 0
        && entity.kind == Kind::Hero
        && let Some(index) = world.entities.gameplay_index(entity.id)
    {
        crate::abilities::cooldowns::rise_inventory(world, index, out);
        if let HeroSnapshot::Client(Some(timer)) = &target {
            out.push(timer.encode());
        }
    }
    append_inventory(out, world, entity);
    super::ace::append_snapshot(out, world, entity.id);
    if entity.kind == Kind::Hero {
        out.extend(crate::abilities::range_snapshot(world, entity.id));
        super::treant_reward::append_snapshot(out, world, entity.id);
        super::baptiste::snapshot(out, world, entity.id);
        super::caine::append_snapshot(out, world, entity.id, &target);
        hero_progress::append_counter_snapshot(out, world, entity.id);
        if entity.type_id == halcyon_data::EntityTemplate::Saw.as_raw()
            && entity.hp() > 0.
            && matches!(target, HeroSnapshot::Client(_))
        {
            contacts::resume_strafe(world, entity.id, out);
        }
        if matches!(target, HeroSnapshot::Client(_))
            && entity.type_id == halcyon_data::EntityTemplate::Gwen.as_raw()
            && entity.hp() > 0.
            && !world.gwen_boomstick_ready(entity.id)
        {
            out.push(contacts::resume_boomstick(world, entity.id));
        }
        if world.tick > 0
            && matches!(
                target,
                HeroSnapshot::Client(_) | HeroSnapshot::MaskedAralClient
            )
        {
            hero_progress::append_rejoin_streaks(out, world, entity.id);
        }
    }
}

/// Returns `true` when `stat` is already baked into `0x03F3 HeroSpawnBody`
/// layer 0/1/2 via `World::hero_stat_layers` / `actor_move_speed_snapshot`.
const fn baked_into_hero_spawn(stat: halcyon_sim::NativeItemStat) -> bool {
    !matches!(stat, halcyon_sim::NativeItemStat::EnergyRegen)
}

pub(crate) fn append_inventory(out: &mut Vec<Message>, world: &World, entity: ActorView<'_>) {
    let actor = u32::from(wire_id(entity.id));
    let hero_layers_baked =
        entity.kind == Kind::Hero && world.entities.gameplay_index(entity.id).is_some();
    // `hero_progress::set_spawn` puts the shield balances in `0x03F3`.
    if !hero_layers_baked {
        append_shields(
            out,
            entity.id,
            ActorShieldState::default(),
            entity.shield_state(),
        );
    }
    // CE ActionSpawnHero (`0xc03b80`) already equips every item embedded in `0x03F3`
    // (`item_count`, `item_ids`, `item_handles`, `item_stacks`, `item_cooldowns`, `item_charges`).
    // Never follow `0x03F3` with duplicate `0x043D ItemGrant` frames for those items (#253).
    if !hero_layers_baked && let Some(slots) = &entity.aral_inventory {
        for held in slots.slots().iter().flatten() {
            out.push(item_grant(actor, held.template, held.instance));
            for _ in 1..held.stacks {
                out.push(item_grant(
                    actor,
                    held.template,
                    ItemGrantBody::STACK_EXISTING,
                ));
            }
        }
    }
    for held in &entity.inventory {
        if !hero_layers_baked && entity.aral_inventory.is_none() {
            out.push(item_grant(actor, held.kind.template(), held.instance));
        }
        // Equipment/kit bonuses backed by `HeroStatLayers` and `actor_move_speed_snapshot`
        // are baked directly into `0x03F3` layer 1/2 across all modes. Only stats without
        // a `HeroSpawnBody` field (e.g. `EnergyRegen`) emit additive `0x041C` here.
        for (stat, bonus) in world.item_modifiers(held.kind) {
            if stat.restore_after_spawn()
                && stat != halcyon_sim::NativeItemStat::MoveSpeedFlat
                && !(hero_layers_baked && baked_into_hero_spawn(stat))
            {
                out.push(modifier(actor, stat, bonus));
            }
        }
        equipment::append(
            out,
            world,
            entity.id,
            held.kind,
            EquipmentChange::Restore {
                handle: held.instance,
            },
        );
    }
}
pub(crate) fn append_purchase(
    out: &mut Vec<Message>,
    world: &World,
    receipt: &halcyon_sim::Purchase,
    include_item_changes: bool,
) {
    append_purchase_for(out, world, receipt, include_item_changes, None);
}

pub(crate) fn append_purchase_for(
    out: &mut Vec<Message>,
    world: &World,
    receipt: &halcyon_sim::Purchase,
    include_item_changes: bool,
    mirror: Option<&super::mirror::ClientActorMirror>,
) {
    let actor = u32::from(wire_id(receipt.actor));
    out.push(
        ResourceChange {
            actor,
            value: -(receipt.paid as f32),
            index: ActorResource::SpendableGold.raw(),
            set_mode: 0,
            flags: [0, 0],
        }
        .message(),
    );
    // A spawn in this batch already describes the post-tick inventory.
    if !include_item_changes {
        return;
    }
    let travel_boots_active = match mirror {
        Some(view) => view.get(receipt.actor).is_some_and(|hero| {
            hero.active_buffs
                .contains_key(&crate::modes::scene::spawn_stage::periodic_instance(
                    halcyon_protocol::BuffDefinition::ItemTravelBoots,
                    receipt.actor,
                ))
        }),
        None => receipt
            .consumed
            .iter()
            .any(|used| equipment::has_travel_boots(used.kind)),
    };
    for used in &receipt.consumed {
        equipment::append(
            out,
            world,
            receipt.actor,
            used.kind,
            EquipmentChange::Consume {
                travel_speed: receipt.removed_travel_speed(),
                cancel_travel_boots: travel_boots_active,
                retained: receipt.retained,
            },
        );
        out.push(
            ConsumeItemBody {
                actor,
                instance: used.instance,
                flags: 1,
            }
            .encode(),
        );
    }
    let granted = receipt.granted;
    let instance = if receipt.delivery == halcyon_sim::PurchaseDelivery::Stack {
        ItemGrantBody::STACK_EXISTING
    } else {
        granted.instance
    };
    out.push(item_grant(actor, granted.kind.template(), instance));
    if receipt.delivery == halcyon_sim::PurchaseDelivery::UseImmediately {
        out.push(
            halcyon_protocol::ItemAction::Activation {
                actor,
                instance,
                target_word: actor,
                coordinate_bits: [0; 2],
                mode: halcyon_protocol::ItemActivationMode::Target,
                suffix: &[],
            }
            .to_message()
            .expect("self-targeted infusion"),
        );
    }
    equipment::append(
        out,
        world,
        receipt.actor,
        granted.kind,
        EquipmentChange::Equip {
            capacity: receipt.initial_vamp_capacity,
        },
    );
}

/// ARAL 00 #57725..27 and 02 #19962..64. Idris and Lance receive different stamina bonuses.
/// The reconnect 03F3 already includes both maxima.
pub(crate) fn append_item_modifier(
    out: &mut Vec<Message>,
    world: &World,
    id: u32,
    stat: halcyon_sim::NativeItemStat,
    value: f32,
) {
    let actor = u32::from(wire_id(id));
    out.push(modifier(actor, stat, value));
    if stat == halcyon_sim::NativeItemStat::Energy
        && let Some(stamina) = world.item_stamina_change(id, value)
    {
        out.push(
            halcyon_protocol::AttributeChange {
                actor,
                source: u32::MAX,
                index: halcyon_protocol::AttributeChange::MAX_ALT_ENERGY_INDEX,
                value: stamina,
                layer: stat.layer(),
                set_mode: 0,
            }
            .message(),
        );
    }
}

pub(crate) fn modifier(actor: u32, stat: halcyon_sim::NativeItemStat, value: f32) -> Message {
    halcyon_protocol::AttributeChange {
        actor,
        source: u32::MAX,
        value,
        index: stat.wire_index(),
        layer: stat.layer(),
        set_mode: 0,
    }
    .message()
}

/// Minimum incremental `0x041D ActorResource::Hp` heal delta (`>= 0.5 HP`).
/// Sub-half-HP per-tick trickle heals (e.g. `+0.006..+0.091 HP`) are dropped from incremental
/// `0x041D` traffic so `res[0]` stays aligned with official CE packet rates (`#213`/`#217`).
pub(crate) const MIN_HP_RESOURCE_DELTA: f32 = 0.5;

/// Minimum healing amount (`>= 1.0 HP`) that emits a visible `0x041E HealthImpact` frame.
/// Smaller per-tick passive/fountain micro-regen ticks sync via `0x041D ActorResource::Hp`
/// instead of flooding `0x041E` (matches official CE captures `#114` / `#120`).
pub(crate) const MIN_HEAL_IMPACT_AMOUNT: f32 = 1.0;

/// Minimum self-heal amount (`>= 10.0 HP`) that emits a visible `0x041E HealthImpact` frame.
/// Small per-hit lifesteal or passive-perk self-heals (`1..10 HP`, e.g. Ardan's Julia's Gift
/// or Eve of Harvest / Serpent Mask procs on minions) sync smoothly via `0x041D ActorResource::Hp`
/// so `0x041E` matches official CE captures (`0.0/min` self `<10 HP` in Blitz, `#152`).
pub(crate) const MIN_SELF_HEAL_IMPACT_AMOUNT: f32 = 10.0;

/// Returns `true` when a `CombatEvent::Heal` should sync smoothly through `0x041D ActorResource::Hp`
/// instead of emitting a floating green `0x041E HealthImpact` number.
fn heal_routes_to_hp_resource_only(
    world: &World,
    source: u32,
    target: u32,
    kind: halcyon_sim::HealKind,
    amount: f32,
) -> bool {
    // ARAL 02 #5641 (+0.78) and #5653 (+0.15) are still distinct 041E
    // impacts. The caster is the recipient, but the source is the sentinel.
    if world.is_aral_lane() && kind == halcyon_sim::HealKind::Lifesteal {
        return false;
    }
    // Rise #10516 and #11334 show Core Overload as positive impacts
    // even on minions, where the reduced heal is just 1.75 or 3.5 HP.
    if source == target
        && kind == halcyon_sim::HealKind::Ability
        && world.is_5v5_enabled()
        && world.entities.gameplay_index(source).is_some_and(|i| {
            world.entities[i].type_id == halcyon_data::EntityTemplate::Alpha.as_raw()
        })
    {
        return false;
    }
    kind.is_continuous_regen()
        || amount < MIN_HEAL_IMPACT_AMOUNT
        || (source == target && amount < MIN_SELF_HEAL_IMPACT_AMOUNT)
}

/// Both references must be known to the recipient. For a lethal tick the victim
/// may already have left the post-step visibility set.
#[cfg(test)]
fn combat_event(
    world: &World,
    event: &halcyon_sim::Event,
    visible: impl Fn(u32) -> bool,
) -> Option<Message> {
    combat_event_with_source(world, event, &visible, None)
}

/// Structures never leave a client's view. All 330 official structure 042B
/// rows keep the visible bit, and Solo c65272bb delivers every structure hit
/// counted in 048D, including bolts from lane minions that already died.
pub(crate) fn is_structure(world: &World, id: u32) -> bool {
    world
        .entities
        .gameplay_index(id)
        .is_some_and(|idx| matches!(world.entities[idx].kind, Kind::Tower | Kind::Crystal))
}

fn combat_event_with_source(
    world: &World,
    event: &halcyon_sim::Event,
    visible: &impl Fn(u32) -> bool,
    source_declared: Option<&dyn Fn(u32) -> bool>,
) -> Option<Message> {
    use halcyon_sim::Event;
    if let Event::Progression(ProgressionEvent::Level { id, .. }) = *event {
        if !visible(id) {
            return None;
        }
        return Some(
            LevelUpBody {
                actor: u32::from(wire_id(id)),
                operand: 1,
            }
            .encode_padded(),
        );
    }
    if let Event::Lifecycle(LifecycleEvent::Respawn { id, position }) = *event {
        return Some(actor_respawn(world, None, id, position));
    }
    if let Event::Lifecycle(LifecycleEvent::Death { id, killer }) = *event {
        let is_hero = world
            .entities
            .gameplay_index(id)
            .is_some_and(|idx| world.entities[idx].kind == Kind::Hero);
        if !visible(id) && !is_hero {
            return None;
        }
        let target = u32::from(wire_id(id));
        let killer_is_hero = killer != 0
            && world
                .entities
                .gameplay_index(killer)
                .is_some_and(|idx| world.entities[idx].kind == Kind::Hero);
        let source_wire = if killer == 0 {
            u32::MAX
        } else if visible(killer)
            || killer_is_hero
            || source_declared.is_some_and(|declared| declared(killer))
        {
            u32::from(wire_id(killer))
        } else {
            u32::MAX
        };
        return Some(Message::actor_death(target, source_wire));
    }
    let (target, source, is_damage) = match *event {
        Event::Combat(CombatEvent::Damage { source, target, .. }) => (target, source, true),
        Event::Combat(CombatEvent::Heal { source, target, .. }) => (target, source, false),
        _ => return None,
    };
    if !visible(target) && !(is_damage && is_structure(world, target)) {
        return None;
    }
    let source_wire = if let Some(declared) = source_declared.filter(|_| is_damage) {
        if source != 0 && (visible(source) || declared(source)) {
            u32::from(wire_id(source))
        } else {
            u32::MAX
        }
    } else {
        if !visible(source) {
            return None;
        }
        u32::from(wire_id(source))
    };
    let target = u32::from(wire_id(target));
    Some(match *event {
        Event::Combat(CombatEvent::Damage {
            target: target_id,
            amount,
            effect,
            presentation,
            ..
        }) => {
            let mut style = ImpactStyle::resolve(world.into(), effect, presentation);
            // 8454884c #17253 and #17591. Only the separate on-hit
            // crystal component carries the persistent damage word.
            if effect == halcyon_sim::ImpactEffect::Standard
                && presentation.is_some_and(|d| {
                    d.origin == halcyon_sim::DamageOrigin::AttackBonus
                        && d.school == halcyon_sim::DamageSchool::Crystal
                })
                && world.is_aral_lane()
                && world.entities.gameplay_index(source).is_some_and(|i| {
                    world.entities[i].type_id == halcyon_data::EntityTemplate::Blackfeather.as_raw()
                })
            {
                style.word = super::impact::PERSISTENT_DAMAGE;
            }
            // 8454884c #17593, #17596 and #17620, #17623.
            if effect == halcyon_sim::ImpactEffect::Standard
                && let Some(d) = presentation
                && world.rose_contact_this_tick(source, target_id)
            {
                use halcyon_sim::{DamageOrigin, DamageSchool};
                style.word = match (d.origin, d.school) {
                    (DamageOrigin::BasicAttack, DamageSchool::Weapon) => super::impact::ROSE_WEAPON,
                    (DamageOrigin::Ability, DamageSchool::Crystal) => super::impact::ROSE_CRYSTAL,
                    _ => style.word,
                };
            }
            // 8454884c #7168, #9149, #16158. Only the weapon contact
            // carries the empowered word. Execute and item procs are separate.
            const FEINT_PRESENTATION: u16 = 15;
            if effect == halcyon_sim::ImpactEffect::Standard
                && presentation.is_some_and(|d| {
                    d.origin == halcyon_sim::DamageOrigin::BasicAttack
                        && d.school == halcyon_sim::DamageSchool::Weapon
                })
                && world.feint_contact_this_tick(source, target_id)
            {
                style.word = FEINT_PRESENTATION;
            }
            Message::health_impact(
                target,
                source_wire,
                -presentation.map_or(amount, |damage| world.impact_damage(damage, amount)),
                style.word,
                style.kind.raw(),
                u8::from(style.critical),
            )
        }
        Event::Combat(CombatEvent::Heal {
            source,
            target: heal_target,
            amount,
            kind,
            ..
        }) => {
            if heal_routes_to_hp_resource_only(world, source, heal_target, kind, amount) {
                return None;
            }
            Message::health_impact(
                target,
                if world.is_aral_lane() && kind == halcyon_sim::HealKind::Lifesteal {
                    u32::MAX
                } else {
                    source_wire
                },
                amount,
                STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            )
        }
        _ => Message::actor_death(target, source_wire),
    })
}

pub(crate) fn append_shields(
    out: &mut Vec<Message>,
    id: u32,
    previous: ActorShieldState,
    current: ActorShieldState,
) {
    ShieldWrite::Set.append(out, id, previous, current);
}

pub(crate) fn append_shield_delta(
    out: &mut Vec<Message>,
    id: u32,
    previous: ActorShieldState,
    current: ActorShieldState,
) {
    ShieldWrite::Delta.append(out, id, previous, current);
}

#[derive(Clone, Copy)]
pub(super) enum ShieldWrite {
    Set,
    Delta,
}

impl ShieldWrite {
    pub(super) fn append(
        self,
        out: &mut Vec<Message>,
        id: u32,
        previous: ActorShieldState,
        current: ActorShieldState,
    ) {
        for (resource, old, new) in [
            (ActorResource::Barrier, previous.barrier, current.barrier),
            (
                ActorResource::FortifiedHealth,
                previous.fortified_health,
                current.fortified_health,
            ),
        ] {
            if old.to_bits() != new.to_bits() {
                let (value, set_mode, flags) = match self {
                    Self::Set => (new, 1, [0, 0]),
                    Self::Delta if new == old => continue,
                    // Both Barrier (res=4) and FortifiedHealth (res=5) emit signed
                    // deltas for gains, decay, and expiry (Vainglory.exe 0x858230/0x858a70,
                    // libGameKindred.so 0xc7fa78/0xc7f9ec); the native client has no local decay.
                    Self::Delta => (new - old, 0, [1, 0]),
                };
                out.push(
                    ResourceChange {
                        actor: u32::from(wire_id(id)),
                        value,
                        index: resource.raw(),
                        set_mode,
                        flags,
                    }
                    .message(),
                );
            }
        }
    }
}

// ARAL 01 #12109..12: each minion grants 2.1625 immediately before
// its own 041E. Keep the operand even when accumulated f32 deltas round.
pub(super) fn append_fortified_delta(
    out: &mut Vec<Message>,
    shields: &mut ActorShieldState,
    actor: u32,
    amount: f32,
    after: f32,
) {
    shields.fortified_health = after;
    out.push(
        ResourceChange {
            actor: u32::from(wire_id(actor)),
            value: amount,
            index: ActorResource::FortifiedHealth.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message(),
    );
}

pub(crate) fn prepare_shield_impact(
    out: &mut Vec<Message>,
    shields: &mut std::collections::HashMap<u32, ActorShieldState>,
    event: &halcyon_sim::Event,
    known: impl Fn(u32) -> bool,
) {
    if let halcyon_sim::Event::Item(halcyon_sim::ItemEvent::FlaskPulse {
        actor,
        shields: Some(current),
        ..
    }) = *event
        && known(actor)
    {
        let previous = shields.insert(actor, current).unwrap_or_default();
        ShieldWrite::Delta.append(out, actor, previous, current);
    }
    if let halcyon_sim::Event::HeroAbility(halcyon_sim::HeroAbilityEvent::ReimFortified {
        source,
        amount,
        after,
    }) = *event
        && known(source)
    {
        append_fortified_delta(
            out,
            shields.entry(source).or_default(),
            source,
            amount,
            after,
        );
    }
    if let halcyon_sim::Event::Combat(CombatEvent::Damage {
        target,
        presentation: Some(damage),
        ..
    }) = *event
        && known(target)
    {
        let previous = shields
            .insert(target, damage.shield_after)
            .unwrap_or_default();
        append_shield_delta(out, target, previous, damage.shield_before);
    }
}

/// Appends a `0x041E HealthImpact` damage frame whenever `target` is visible to the seat,
/// even if `source` is dead or hidden in brush/fog. Uses `wire_id(source)` when `source_declared`
/// reports the attacker is already known to the seat, falling back to `u32::MAX` otherwise.
pub(crate) fn append_combat_damage_for_visible_target(
    out: &mut Vec<Message>,
    world: &World,
    event: &halcyon_sim::Event,
    visible: impl Fn(u32) -> bool,
    source_declared: impl Fn(u32) -> bool,
) {
    if let Some(message) = combat_event_with_source(world, event, &visible, Some(&source_declared))
    {
        out.push(message);
    }
}

pub(crate) fn append_combat(
    out: &mut Vec<Message>,
    world: &World,
    event: &halcyon_sim::Event,
    visible: impl Fn(u32) -> bool,
) {
    append_combat_with_source(out, world, event, visible, None);
}

pub(crate) fn append_combat_with_source(
    out: &mut Vec<Message>,
    world: &World,
    event: &halcyon_sim::Event,
    visible: impl Fn(u32) -> bool,
    source_declared: Option<&dyn Fn(u32) -> bool>,
) {
    if let halcyon_sim::Event::Item(halcyon_sim::ItemEvent::EquipmentHeal {
        actor,
        kind,
        amount,
    }) = *event
    {
        if world.is_aral_lane() && visible(actor) {
            let target = u32::from(wire_id(actor));
            let source = match kind {
                halcyon_sim::EquipmentHeal::LastHit => target,
                halcyon_sim::EquipmentHeal::Vampirism => u32::MAX,
            };
            out.push(Message::health_impact(
                target,
                source,
                amount,
                STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            ));
        }
        return;
    }
    if let halcyon_sim::Event::Item(halcyon_sim::ItemEvent::LifespringPulse {
        actor, amount, ..
    }) = *event
    {
        if visible(actor) {
            out.push(
                ResourceChange {
                    actor: u32::from(wire_id(actor)),
                    value: amount,
                    index: ActorResource::Hp.raw(),
                    set_mode: 0,
                    flags: [1, 0],
                }
                .message(),
            );
        }
        return;
    }
    if let halcyon_sim::Event::Item(halcyon_sim::ItemEvent::FlaskPulse {
        actor,
        energy,
        heal,
        ..
    }) = *event
    {
        if visible(actor) {
            let actor = u32::from(wire_id(actor));
            if energy > 0. {
                out.push(
                    ResourceChange {
                        actor,
                        value: energy,
                        index: ActorResource::Energy.raw(),
                        set_mode: 0,
                        flags: [1, 0],
                    }
                    .message(),
                );
            }
            if heal > 0. {
                out.push(Message::health_impact(
                    actor,
                    actor,
                    heal,
                    STANDARD_PRESENTATION,
                    HealthImpactType::Weapon.raw(),
                    0,
                ));
            }
        }
        return;
    }
    if let halcyon_sim::Event::HeroAbility(halcyon_sim::HeroAbilityEvent::JuliasGift {
        source,
        attacker,
        amount,
    }) = *event
    {
        if visible(source) {
            out.push(Message::health_impact(
                u32::from(wire_id(source)),
                if attacker != 0 && visible(attacker) {
                    u32::from(wire_id(attacker))
                } else {
                    u32::MAX
                },
                amount,
                STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            ));
        }
        return;
    }
    if let halcyon_sim::Event::Combat(CombatEvent::AralTurret { tower, change }) = *event {
        super::aral_towers::effect(out, tower, change, &visible);
        return;
    }
    if let halcyon_sim::Event::Combat(CombatEvent::CaineImpact {
        source,
        target,
        effect,
    }) = *event
    {
        if visible(source)
            && (visible(target)
                || matches!(effect, halcyon_sim::CaineImpact::OnceMoreReduction { .. }))
        {
            out.push(super::caine::impact(source, target, effect));
        }
        return;
    }
    // ARAL 04 #25189..95 and #38448..54. Finish the whole impact
    // group, including any heals, before 382 and the next flight.
    if let halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::BuffApplied { buff, .. }) = *event
        && world.is_aral_lane()
        && buff.kind == halcyon_sim::SimBuffKind::RingoHellfireBurn
    {
        if visible(buff.source)
            && visible(buff.target)
            && let Some(message) = crate::abilities::hero_wire::packets::apply_buff(
                u32::from(wire_id(buff.target)),
                u32::from(wire_id(buff.source)),
                buff.instance,
                halcyon_protocol::BuffDefinition::RingoHellfireBrewBurn,
                buff.remaining_seconds,
            )
        {
            out.push(message);
        }
        return;
    }
    if let halcyon_sim::Event::HeroAbility(
        halcyon_sim::HeroAbilityEvent::HellfireSight {
            source,
            target,
            instance,
        }
        | halcyon_sim::HeroAbilityEvent::ReimSpellSight {
            source,
            target,
            instance,
        },
    ) = *event
    {
        if visible(source)
            && visible(target)
            && let Some(i) = world.entities.gameplay_index(target)
        {
            crate::abilities::hero_wire::impact_sight(
                out,
                source,
                target,
                instance,
                world.entities[i].kind,
            );
        }
        return;
    }
    if let halcyon_sim::Event::HeroAbility(
        ref frost @ halcyon_sim::HeroAbilityEvent::ReimFrost { source, target, .. },
    ) = *event
    {
        if visible(source) && visible(target) {
            crate::abilities::hero_wire::append_reim_frost(out, frost, world.tick);
        }
        return;
    }
    if let halcyon_sim::Event::HeroAbility(
        ref hit @ (halcyon_sim::HeroAbilityEvent::BaptisteOrdained { source, target, .. }
        | halcyon_sim::HeroAbilityEvent::BaptisteMojoHit { source, target, .. }),
    ) = *event
    {
        if visible(source) && visible(target) {
            crate::abilities::hero_wire::baptiste::impact(out, hit);
        }
        return;
    }
    if let halcyon_sim::Event::HeroAbility(halcyon_sim::HeroAbilityEvent::BaptisteShadeHit {
        source,
        target,
        instance,
        direction,
        seconds,
        first,
    }) = *event
    {
        if visible(source) && visible(target) {
            crate::abilities::hero_wire::baptiste::contact(
                out, source, target, instance, direction, seconds, first,
            );
        }
        return;
    }
    if let halcyon_sim::Event::Combat(CombatEvent::BaptisteReap { actor, change }) = *event {
        if visible(actor) {
            super::baptiste::append(out, actor, change);
        }
        return;
    }
    if matches!(
        event,
        halcyon_sim::Event::Combat(CombatEvent::Heal {
            kind: halcyon_sim::HealKind::SoulFragment
                | halcyon_sim::HealKind::ShimmerStrike
                | halcyon_sim::HealKind::AbilityImpact
                | halcyon_sim::HealKind::FlaskPulse
                | halcyon_sim::HealKind::TreantRecovery
                | halcyon_sim::HealKind::Equipment(_)
                | halcyon_sim::HealKind::LifespringPulse
                | halcyon_sim::HealKind::JuliasGift { .. },
            ..
        })
    ) {
        // The corresponding effect publishes the unclipped native heal.
        return;
    }
    if let halcyon_sim::Event::Combat(CombatEvent::CaineAmmo { actor, change }) = *event {
        let declared =
            world.is_aral_lane() && matches!(change, halcyon_sim::CaineAmmo::Controller { .. });
        if !declared && visible(actor) {
            super::caine::append(out, actor, change);
        }
        return;
    }
    if let halcyon_sim::Event::Combat(CombatEvent::Feedback { actor, feedback }) = *event {
        if visible(actor) {
            super::feedback::append(out, actor, feedback);
        }
        return;
    }
    if let halcyon_sim::Event::Combat(CombatEvent::Heal {
        source,
        target,
        amount,
        kind,
        ..
    }) = *event
        && amount > 0.0
        && heal_routes_to_hp_resource_only(world, source, target, kind, amount)
    {
        if visible(target) && (amount >= MIN_HP_RESOURCE_DELTA || world.is_5v5_enabled()) {
            out.push(
                ResourceChange {
                    actor: u32::from(wire_id(target)),
                    value: amount,
                    index: ActorResource::Hp.raw(),
                    set_mode: 0,
                    flags: [1, 0],
                }
                .message(),
            );
        }
        return;
    }
    let Some(message) = combat_event_with_source(world, event, &visible, source_declared) else {
        return;
    };
    if let halcyon_sim::Event::Combat(CombatEvent::Damage {
        source,
        target,
        effect:
            effect @ (halcyon_sim::ImpactEffect::CelesteSolarStorm { reveal }
            | halcyon_sim::ImpactEffect::AmaelDash {
                reveal: Some(reveal),
            }
            | halcyon_sim::ImpactEffect::AmaelSuperKick { reveal }
            | halcyon_sim::ImpactEffect::BaptisteBadMojo { reveal }
            | halcyon_sim::ImpactEffect::LorelaiFishFood {
                reveal: Some(reveal),
                ..
            }
            | halcyon_sim::ImpactEffect::CelesteField { reveal }),
        ..
    }) = *event
        && visible(source)
        && visible(target)
        && let Some(index) = world.entities.gameplay_index(target)
    {
        use crate::abilities::hero_wire;
        if matches!(effect, halcyon_sim::ImpactEffect::AmaelSuperKick { .. }) {
            let pos = world.entities.position(index);
            out.push(Message::actor_bounce(wire_id(target).into(), 6., 5.));
            out.push(Message::position(wire_id(target), pos.x, pos.y));
        }
        hero_wire::impact_sight(out, source, target, reveal, world.entities[index].kind);
        if matches!(effect, halcyon_sim::ImpactEffect::CelesteSolarStorm { .. }) {
            out.push(message);
            out.push(hero_wire::celeste::storm_marker(source, target, reveal));
            return;
        }
    }
    out.push(message);
    if let halcyon_sim::Event::Combat(CombatEvent::Damage {
        source,
        target,
        effect: effect @ halcyon_sim::ImpactEffect::SkyeBarrage { .. },
        ..
    }) = *event
        && visible(source)
        && visible(target)
    {
        crate::abilities::hero_wire::skye::contact(out, source, target, effect, world.tick);
    }
    idris_basic::append_cooldowns(out, world, event, &visible);
    if let halcyon_sim::Event::Lifecycle(LifecycleEvent::Death { id, killer }) = *event
        && (1..=10).contains(&id)
    {
        if (world.is_5v5_enabled() || world.is_aral_lane() || world.blitz_state().is_some())
            && let Some((instance, seconds)) = world.alpha_failed_reboot(id)
        {
            crate::abilities::legacy::reboot::append_failed(out, id, instance, seconds);
        }
        if world.uses_incremental_counters() {
            let Some(victim) = world.player_score(id) else {
                return;
            };
            if victim.death_after_crystal {
                return;
            }
            out.push(hero_counter(
                id,
                halcyon_protocol::AttributeChange::HERO_DEATHS_INDEX,
            ));
            // The two uncredited tower kills of Alpha in c65272bb only
            // change the death total. A credited kill also changes streaks.
            if id == killer || victim.defeat.is_none() && world.player_score(killer).is_none() {
                return;
            }
            use hero_progress::counter_change;
            let cleared = victim.cleared_streaks;
            out.push(counter_change(id, ActorResource::DeathStreak, 1.));
            for (reset, resource) in [
                (cleared.kills, ActorResource::KillStreak),
                (cleared.assists, ActorResource::AssistStreak),
                (cleared.creeps, ActorResource::CreepScoreStreak),
            ] {
                if reset {
                    out.push(counter_change(id, resource, 0.));
                }
            }
            // The scored killer's counters follow the typed gold award.
            return;
        }
        out.push(hero_counter(
            id,
            halcyon_protocol::AttributeChange::HERO_DEATHS_INDEX,
        ));
        if (1..=10).contains(&killer) && killer != id {
            out.push(hero_kill_count(killer));
            hero_progress::append_counters(
                out,
                world,
                killer,
                &[ActorResource::KillStreak, ActorResource::DeathStreak],
            );
        }
        hero_progress::append_counters(
            out,
            world,
            id,
            &[
                ActorResource::DeathStreak,
                ActorResource::KillStreak,
                ActorResource::AssistStreak,
                ActorResource::CreepScoreStreak,
            ],
        );
    }
}
pub(crate) fn append_respawn_timer(out: &mut Vec<Message>, world: &World, actor: u32) {
    if let Some(seconds) = world.respawn_seconds(actor) {
        out.push(Message::actor_respawn_timer(
            u32::from(wire_id(actor)),
            seconds,
        ));
    }
}

/// Emits `0x0430 ActorDeath` -> `0x0431 ActorDead` -> remaining `0x0433 ActorRespawnTimer`
/// after declaring a dead hero during mid-match reconnect. The leading `0x0430` is required so
/// `libGameKindred.so` sets `actor->state = 3` and releases its process-global `MinimapIcon`
/// slot; `0x0431` alone is a no-op and a later `0x0432` would leak the slot and crash the next
/// match on frame 0.
pub(crate) fn append_dead_hero_reconnect_state(out: &mut Vec<Message>, world: &World, actor: u32) {
    let wire = wire_id(actor);
    if wire == u16::MAX {
        return;
    }
    let wire_actor = u32::from(wire);
    out.push(Message::actor_death(wire_actor, u32::MAX));
    out.push(halcyon_protocol::ActorDeadBody { actor: wire_actor }.encode_padded());
    append_respawn_timer(out, world, actor);
}

pub(super) fn hero_kill_count(id: u32) -> Message {
    hero_counter(id, halcyon_protocol::AttributeChange::HERO_KILLS_INDEX)
}

fn hero_counter(id: u32, stat: u8) -> Message {
    halcyon_protocol::AttributeChange {
        actor: u32::from(wire_id(id)),
        source: u32::MAX,
        value: 1.,
        index: stat,
        layer: 0,
        set_mode: 0,
    }
    .message()
}

#[cfg(test)]
mod combat_tests {
    use halcyon_sim::{
        CombatEvent, DamagePresentation, DamageSchool, LifecycleEvent, ProgressionEvent,
    };

    use super::*;
    use halcyon_protocol::Fields;
    use halcyon_sim::Event;

    #[tokio::test]
    async fn rise_mortar_elevation_keeps_the_aim_word_in_both_packets() {
        use crate::Opcode;
        use crate::protocol_invariants_tests::{confirm_solo_roster, run_match};
        use halcyon_protocol::RequestPointAbilityBody;
        use halcyon_sim::Position;

        const PLAY_Y: usize = 8;
        const LAUNCH_Y: usize = 12;
        const MORTAR_SELECTOR: u8 = 1;
        // c65272bb (zero-based rows): last 03F3 position, 0416 aim and
        // independent 040E Y word. Replay the resolved aim via 0412 since
        // the VGR does not record the bot's original targeting decision.
        for (origin, aim, launch_y) in [
            // #9069, #10523, #10539
            (
                [0x4077_03a1, 0xc25e_292c],
                [0xbc5c_be6f, 0, 0xc263_5fdc],
                0_u32,
            ),
            // #22636, #23265, #23288
            (
                [0x4183_ffff, 0xc25a_0000],
                [0x4112_4678, 0x3af8_fec0, 0xc266_8f57],
                0x3af8_fec0,
            ),
        ] {
            let (_rooms, _, shared, mut rx, _) =
                confirm_solo_roster(KnownQueue::SoloBots.as_str(), Some(&["Baron"]), None, None);
            let mut room = shared.lock().unwrap();
            let [x, y] = origin.map(f32::from_bits);
            let position = Position { x, y };
            room.world.entities.set_position(0, position);
            room.world.entities.set_ability_ranks(0, [1, 0, 0]);
            assert_eq!(
                movement_point(&room.world, position)[1].to_bits(),
                0x3d75_be29
            );
            let request = RequestPointAbilityBody {
                coordinates: aim.map(f32::from_bits),
                selector: MORTAR_SELECTOR,
            };
            room.receive(0, 0, request.encode_padded()).unwrap();
            let sent = run_match(&mut room, &mut rx, TICK_HZ);
            let elevation = |opcode, offset: usize| {
                let mut packets = sent.iter().filter(|m| m.is(opcode));
                let packet = packets.next().expect("missing mortar packet");
                assert!(packets.next().is_none(), "duplicate {opcode:?}");
                &packet.body[offset..offset + size_of::<f32>()]
            };
            assert_eq!(
                elevation(Opcode::PlayPointAbility, PLAY_Y),
                aim[1].to_be_bytes()
            );
            assert_eq!(
                elevation(Opcode::FirePointProjectile, LAUNCH_Y),
                launch_y.to_be_bytes()
            );
        }
    }

    #[test]
    fn baron_spawn_tracks_charges_while_the_next_shell_reloads() {
        use halcyon_sim::{AbilitySlot, CastTarget, Command, Position};

        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.select_hero(0, "Baron", data).unwrap();
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_skill_points(0, 1);
        let snapshot =
            |world: &World| hero_spawn_body(Some(world), world.entities.view(0), &[], Some(data));
        assert_eq!(snapshot(&world).ability_cooldown_flags, [0; 3]);
        world.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        let full = snapshot(&world);
        assert_eq!(full.ability_slots, [1, 2, 3]);
        assert_eq!(full.ability_cooldown_flags, [2, 0, 0]);
        assert_eq!(full.ability_cooldowns[0], 0.0);
        for expected in [1, 0] {
            world
                .command(
                    1,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(Position { x: 4., y: 0. }),
                    },
                )
                .unwrap();
            for _ in 0..10 {
                world.step();
            }
            let reloading = snapshot(&world);
            assert_eq!(reloading.ability_cooldown_flags, [expected, 0, 0]);
            assert!(reloading.ability_cooldowns[0] > 0.);
        }
        let snapshot_tick = world.tick;
        for _ in 0..12 * TICK_HZ {
            world.step();
        }
        let mut resumed = Vec::new();
        crate::abilities::hero_wire::resume_owner(&world, 0, snapshot_tick, &mut resumed);
        let reload = resumed
            .iter()
            .find(|m| m.is(crate::Opcode::ModifyAbilityCharges))
            .unwrap();
        let charges =
            halcyon_protocol::ModifyAbilityChargesBody::read_exact_or_padded(&reload.body).unwrap();
        assert_eq!(
            (charges.owner, charges.ability_slot, charges.operand),
            (1500, 1, 2)
        );
        let restored = snapshot(&world);
        assert_eq!(restored.ability_cooldown_flags, [2, 0, 0]);
        assert_eq!(restored.ability_cooldowns[0], 0.0);
    }

    #[test]
    fn blitz_spawn_reports_level_nine_base_attack_speed() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        // Layer-zero float bits from six-seat Standard Blitz hero declarations.
        for (name, expected) in [("Ringo", 0x3fa1_cac0), ("Baron", 0x3f8a_3d71)] {
            world.select_hero(0, name, data).unwrap();
            let picks = [Pick {
                handle: super::GUEST_HANDLE.into(),
                preferences: Default::default(),
                name: name.into(),
                skin: halcyon_data::skins::default_skin_hash(name),
                selected: true,
                locked: true,
            }];
            let hero = world.entities.view(0);
            assert_eq!(hero.level(), 9);
            let body = hero_spawn_body(Some(&world), hero, &picks, Some(data));
            assert_eq!(body.attack_speed.to_bits(), expected);
            assert_eq!(body.attack_speed_bonus, 0.0);
        }
    }

    #[test]
    fn reconnect_restores_split_pierce_and_movement_amplifier_in_the_native_layers() {
        use halcyon_protocol::AttributeChange;
        use halcyon_sim::BasicItem;

        let mut world = World::new(7, 10);
        world.entities.set_gold(0, 10_000);
        let mut expected = Vec::new();
        for item in [
            BasicItem::Bonesaw,
            BasicItem::BrokenMyth,
            BasicItem::Pulseweave,
        ] {
            let receipt = world.purchase(1, item).unwrap();
            let mut frames = Vec::new();
            append_purchase(&mut frames, &world, &receipt, true);
            expected.extend(
                frames
                    .iter()
                    .filter_map(AttributeChange::read)
                    .filter(|m| matches!(m.index, 9 | 11 | 18)),
            );
        }
        let layers: Vec<_> = expected
            .iter()
            .map(|m| (m.index, m.layer, m.value))
            .collect();
        assert_eq!(
            layers,
            [
                (9, 1, 0.1),
                (9, 1, 0.1),
                (11, 1, 0.1),
                (11, 1, 0.35),
                (18, 2, 0.08)
            ]
        );
        // Reconnect bakes pierce and move-speed amplifier directly into 0x03F3 layer 1/2
        // and does not re-emit them as additive 0x041C modifiers in append_inventory.
        let body = hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        assert!((body.armor_pierce_bonus - 0.2).abs() < 1e-4);
        assert!((body.shield_pierce_bonus - 0.45).abs() < 1e-4);
        assert!((body.move_speed_pct - 0.08).abs() < 1e-4);

        let mut snapshot = Vec::new();
        append_inventory(&mut snapshot, &world, world.entities.view(0));
        let restored: Vec<_> = snapshot
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|m| matches!(m.index, 9 | 11 | 18))
            .collect();
        assert!(
            restored.is_empty(),
            "0x03F3-baked pierce/move_speed_pct must not double-add in append_inventory: {restored:?}"
        );
    }

    #[test]
    fn native_crit_upgrade_removes_components_and_restores_final_modifiers() {
        use halcyon_protocol::AttributeChange;
        use halcyon_sim::BasicItem::*;
        let mut world = World::new(12, 10);
        world.entities.set_gold(0, 2900);
        for item in [SixSins, MinionsFoot, LuckyStrike] {
            world.purchase(1, item).unwrap();
        }
        let receipt = world.purchase(1, TyrantsMonocle).unwrap();
        let mut frames = Vec::new();
        append_purchase(&mut frames, &world, &receipt, true);
        assert_eq!(
            frames.iter().map(|m| m.opcode).collect::<Vec<_>>(),
            [
                crate::wire_opcode::ModifyActorResource,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ConsumeItem,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ConsumeItem,
                crate::wire_opcode::ItemGrant,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ModifyActorAttribute
            ]
        );
        let modifiers = |msgs: &[Message]| {
            msgs.iter()
                .filter_map(AttributeChange::read)
                .map(|v| (v.index, v.value, v.layer, v.set_mode))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            modifiers(&frames),
            [
                (4, -25., 1, 0),
                (30, -0.2, 1, 0),
                (31, -0.05, 1, 0),
                (4, 60., 1, 0),
                (30, 0.35, 1, 0),
                (31, 0.15, 1, 0)
            ]
        );
        // Final Tyrant's Monocle bonuses live in 0x03F3 layer 1 (not duplicated in append_inventory).
        let body = hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
        assert!((body.weapon_power_bonus - 60.0).abs() < 1e-4);
        assert!((body.crit_chance_bonus - 0.35).abs() < 1e-4);
        assert!((body.crit_damage_base() - 0.5).abs() < 1e-4);
        assert!((body.crit_damage_bonus - 0.15).abs() < 1e-4);

        frames.clear();
        append_inventory(&mut frames, &world, world.entities.view(0));
        assert!(
            modifiers(&frames).is_empty(),
            "0x03F3-baked crit/WP bonuses must not double-add in append_inventory"
        );
    }

    #[test]
    fn hero_spawn_body_separates_three_stat_layers_and_populates_alpha_alt_hp() {
        use halcyon_protocol::AttributeChange;
        use halcyon_sim::BasicItem;

        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(9, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.select_hero(0, "Alpha", data).unwrap();
        world.enable_builtin_hero_kits();
        world.entities.set_gold(0, 15_000);

        let base_only = hero_spawn_body(Some(&world), world.entities.view(0), &[], Some(data));
        assert_eq!(base_only.max_hp_bonus, 0.0);
        assert_eq!(base_only.weapon_power_bonus, 0.0);
        assert_eq!(base_only.crystal_power_bonus, 0.0);
        assert_eq!(base_only.attack_speed_bonus, 0.0);
        assert_eq!(base_only.cooldown_speed_bonus, 0.0);
        // Alpha Lv9 Reboot alt_hp = 600 + 2000 * 8 / 11 = 2054.5454
        assert!((base_only.max_alt_hp - (600.0 + 2000.0 * 8.0 / 11.0)).abs() < 0.05);
        assert!((base_only.alt_hp - base_only.max_alt_hp).abs() < 0.05);

        world.purchase(1, BasicItem::Sorrowblade).unwrap();
        world.purchase(1, BasicItem::AlternatingCurrent).unwrap();
        world.purchase(1, BasicItem::Clockwork).unwrap();
        world.purchase(1, BasicItem::Oakheart).unwrap();

        let equipped = hero_spawn_body(Some(&world), world.entities.view(0), &[], Some(data));
        // Layer 0 stays pure base + level growth; bonuses move to layer 1.
        assert!((equipped.max_hp - base_only.max_hp).abs() < 1e-3);
        assert!((equipped.max_hp_bonus - 150.0).abs() < 1e-3);
        assert!((equipped.weapon_power - base_only.weapon_power).abs() < 1e-3);
        assert!(equipped.weapon_power_bonus >= 100.0);
        assert!(equipped.crystal_power_bonus >= 45.0);
        assert!((equipped.attack_speed - base_only.attack_speed).abs() < 1e-4);
        assert!(equipped.attack_speed_bonus >= 0.4);
        assert!(equipped.cooldown_speed_bonus > 0.0);
        assert!(equipped.max_energy_bonus > 0.0);

        // append_inventory only emits EnergyRegen (index=3), never duplicating 0x03F3-baked stats.
        let mut restored = Vec::new();
        append_inventory(&mut restored, &world, world.entities.view(0));
        let restored_attrs: Vec<_> = restored.iter().filter_map(AttributeChange::read).collect();
        assert!(
            !restored_attrs.is_empty(),
            "Clockwork EnergyRegen must still restore via 0x041C after 0x03F3"
        );
        assert!(
            restored_attrs
                .iter()
                .all(|a| a.index == halcyon_sim::NativeItemStat::EnergyRegen.wire_index()),
            "only non-0x03F3 stats (EnergyRegen) may emit 0x041C in append_inventory: {restored_attrs:?}"
        );
    }

    #[test]
    fn each_visible_level_gain_uses_the_single_step_wire_operand() {
        let world = World::new(0, 10);
        let mut records = vec![];
        for level in [2, 3] {
            let event = Event::Progression(ProgressionEvent::Level { id: 4, level });
            append_combat(&mut records, &world, &event, |_| false);
            append_combat(&mut records, &world, &event, |id| id == 4);
        }
        assert_eq!(records.len(), 2);
        for message in records {
            assert_eq!(message.opcode, crate::wire_opcode::LevelUp);
            assert!(matches!(
                message.fields().unwrap(),
                Fields::ProgressAction {
                    actor: 1503,
                    operand: 1,
                    remaining: [0, 0, 0, 0, 0, 0],
                    ..
                }
            ));
        }
    }

    #[test]
    fn aral_respawn_heights_follow_both_ff8a37e1_pads_only_for_heroes() {
        let mut world = World::new(0, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_aral_lane().unwrap();
        for (index, x, y, expected) in [
            (0, -78.18, 0.88, [0x3f, 0xa6, 0x66, 0x66]),
            (5, 83.22, 0.72, [0x3f, 0xc0, 0, 0]),
        ] {
            let id = world.entities[index].id;
            let pos = halcyon_sim::Position { x, y };
            let respawn = actor_respawn(&world, Some(KnownQueue::CasualAral), id, pos);
            assert_eq!(respawn.body[8..12], expected);
            assert_eq!(
                hero_respawn_height(&world, Some(KnownQueue::SoloBots), id),
                None
            );
        }
        let crystal = world
            .entities
            .iter()
            .find(|actor| actor.kind == Kind::Crystal)
            .unwrap();
        assert_eq!(
            hero_respawn_height(&world, Some(KnownQueue::CasualAral), crystal.id),
            None
        );
    }

    #[test]
    fn c65272bb_solo_rise_respawn_uses_zero_height_without_changing_the_platform() {
        // 49.119 s, 0432. The local roster uses a different actor pool.
        let mut expected = [
            0, 0, 5, 0xf2, 0x42, 0xca, 0, 0, 0, 0, 0, 0, 0x40, 0x40, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let mut world = World::new(0, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let id = world.entities[5].id;
        let point = halcyon_sim::Position { x: 101., y: 3. };
        expected[..4].copy_from_slice(&u32::from(wire_id(id)).to_be_bytes());
        let respawn = actor_respawn(&world, Some(KnownQueue::SoloBots), id, point);
        assert!(respawn.is(crate::Opcode::ActorRespawn));
        assert_eq!(respawn.body, expected);
        let ground = f32::from_bits(HeroSpawnBody::GROUND_HEIGHT_BITS);
        assert_eq!(spawn_stage_height(&world, point, 0.), ground);
        let other = actor_respawn(&world, Some(KnownQueue::CasualFive), id, point);
        assert_eq!(
            ActorRespawnBody::read_padded_zero(&other.body)
                .unwrap()
                .position,
            [101., ground, 3.]
        );
    }

    #[test]
    fn fold_stationary_declaration_keeps_the_stop_height_inside_the_spawn_stage() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_halcyon_fold().unwrap();
        world.install_map_data(data).unwrap();
        // dafbeff4 chunk 120 row 1446, followed by chunk 121 row 39.
        let point = halcyon_sim::Position {
            x: f32::from_bits(0xc293da43),
            y: f32::from_bits(0x3fde2dc2),
        };
        assert!(world.in_spawn_stage(0, point));
        world.entities.set_position(5, point);
        let stop = movement_point(&world, point);
        assert_eq!(stop[1].to_bits(), 0x3e69e877);
        let body = hero_spawn_body(Some(&world), world.entities.view(5), &[], Some(data));
        assert_eq!(body.position, stop);
        assert_eq!(
            fold_ground_height(&world, point, FOLD_BLUE_FOUNTAIN_HEIGHT),
            stop[1]
        );
    }

    #[test]
    fn fold_respawn_pads_retain_their_platform_height() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_halcyon_fold().unwrap();
        world.install_map_data(data).unwrap();
        for index in 0..6 {
            let actor = world.entities.view(index);
            let pad = actor.position();
            let platform = if actor.team == 0 {
                FOLD_BLUE_FOUNTAIN_HEIGHT
            } else {
                FOLD_RED_FOUNTAIN_HEIGHT
            };
            let expected = world
                .ground_height(pad)
                .filter(|y| y.is_finite() && *y > 0.5)
                .unwrap_or(platform);
            assert_eq!(spawn_stage_height(&world, pad, 0.), expected);
            assert_eq!(
                hero_spawn_body(Some(&world), actor, &[], Some(data)).position[1],
                expected
            );
        }
    }

    #[test]
    fn blitz_hero_declarations_match_movement_height_outside_the_fountains() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        let point = halcyon_sim::Position { x: -66.18, y: 0.88 };
        assert!(!world.in_spawn_stage(0, point) && !world.in_spawn_stage(1, point));
        let height = world.ground_height(point).unwrap();
        assert_ne!(height, 0.);
        world.entities.set_position(0, point);
        let hero = hero_spawn_body(Some(&world), world.entities.view(0), &[], Some(data));
        assert_eq!(hero.position[1], height);
        assert_eq!(hero.position, movement_point(&world, point));
    }

    #[test]
    fn rise_heroes_are_declared_at_the_ground_height_wherever_they_stand() {
        let mut world = World::new(0, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let fountain = world.entities.position(0);
        let lane = halcyon_sim::Position { x: 0., y: 0. };
        assert!(world.in_spawn_stage(0, fountain) || world.in_spawn_stage(1, fountain));
        assert!(!world.in_spawn_stage(0, lane) && !world.in_spawn_stage(1, lane));
        for (tick, position) in [(0, fountain), (0, lane), (900, fountain), (900, lane)] {
            world.tick = tick;
            world.entities.set_position(0, position);
            let hero = hero_spawn_body(Some(&world), world.entities.view(0), &[], None);
            assert_eq!(
                hero.position[1].to_bits(),
                0x3d75_be29,
                "tick {tick} at {position:?}"
            );
            let respawn = actor_respawn(&world, Some(KnownQueue::SoloBots), 1, position);
            let respawn = ActorRespawnBody::read_padded_zero(&respawn.body).unwrap();
            assert_eq!(respawn.position[1].to_bits(), 0);
        }
    }

    #[test]
    fn respawn_uses_the_authoritative_actor_and_spawn_point_even_through_fog() {
        let world = World::new(0, 10);
        let p = halcyon_sim::Position { x: 31.25, y: -4.5 };
        let mut records = vec![];
        append_combat(
            &mut records,
            &world,
            &Event::Lifecycle(LifecycleEvent::Spawn { id: 4 }),
            |_| true,
        );
        assert!(records.is_empty());
        // Respawn penetrates fog so enemies never stay stuck in Dead (state=3) on the client.
        append_combat(
            &mut records,
            &world,
            &Event::Lifecycle(LifecycleEvent::Respawn { id: 4, position: p }),
            |_| false,
        );
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].fields().unwrap(),
            Fields::Respawn {
                actor: 1503,
                position: [31.25, 0., -4.5],
                remaining: &[0; 6]
            }
        );
    }

    #[test]
    fn visible_hero_death_adds_the_authoritative_counters_once() {
        let world = World::new(0, 10);
        let mut out = vec![];
        // Non-hero deaths in fog emit nothing.
        let fog_minion = Event::Lifecycle(LifecycleEvent::Death { id: 500, killer: 7 });
        append_combat(&mut out, &world, &fog_minion, |_| false);
        assert!(out.is_empty());
        // Hero deaths broadcast 0x0430 + counters globally (even when killer/victim are in fog).
        let hero = Event::Lifecycle(LifecycleEvent::Death { id: 3, killer: 7 });
        append_combat(&mut out, &world, &hero, |_| false);
        assert_eq!(
            out.iter().take(3).map(|m| m.opcode).collect::<Vec<_>>(),
            [
                crate::wire_opcode::ActorDeath,
                crate::wire_opcode::ModifyActorAttribute,
                crate::wire_opcode::ModifyActorAttribute
            ]
        );
        assert_eq!(
            (&out[1].body[12..15], &out[2].body[12..15]),
            (&[42, 0, 0][..], &[41, 0, 0][..])
        );
        let counters: Vec<_> = out
            .iter()
            .filter_map(ResourceChange::read)
            .map(|r| (r.resource(), r.set_mode))
            .collect();
        assert_eq!(
            counters,
            [
                (ActorResource::KillStreak, 1),
                (ActorResource::DeathStreak, 1),
                (ActorResource::DeathStreak, 1),
                (ActorResource::KillStreak, 1),
                (ActorResource::AssistStreak, 1),
                (ActorResource::CreepScoreStreak, 1),
            ]
        );
        out.clear();
        append_combat(
            &mut out,
            &world,
            &Event::Lifecycle(LifecycleEvent::Death { id: 21, killer: 3 }),
            |_| true,
        );
        assert_eq!(out.len(), 1);
    }
    #[test]
    fn expired_barrier_is_spent_before_typed_critical_health_impact() {
        let world = World::new(0, 10);
        let shield = ActorShieldState {
            barrier: 50.0,
            fortified_health: 10.0,
        };
        let mut cached = std::collections::HashMap::from([(4, shield)]);
        let event = Event::Combat(CombatEvent::Damage {
            projectile: None,
            effect: halcyon_sim::ImpactEffect::Standard,
            presentation: Some(DamagePresentation {
                origin: halcyon_sim::DamageOrigin::BasicAttack,
                school: DamageSchool::Weapon,
                basic_projectile_release_tick: None,
                source_kind: Some(Kind::Hero),
                critical: true,
                unclamped_hp_damage: 21.5,
                absorbed: 0.0,
                shield_before: ActorShieldState::default(),
                shield_after: ActorShieldState::default(),
            }),
            source: 2,
            target: 4,
            amount: 21.5,
            hp: 153.0,
        });
        let mut out = Vec::new();
        prepare_shield_impact(&mut out, &mut cached, &event, |_| true);
        append_combat(&mut out, &world, &event, |_| true);
        // Both expired Barrier and expired FortifiedHealth are debited before 0x041E.
        assert_eq!(out.len(), 3);
        let barrier_row = ResourceChange::read(&out[0]).unwrap();
        assert_eq!(
            (
                barrier_row.resource(),
                barrier_row.value,
                barrier_row.set_mode,
                barrier_row.flags,
            ),
            (ActorResource::Barrier, -50.0, 0, [1, 0])
        );
        let fortified_row = ResourceChange::read(&out[1]).unwrap();
        assert_eq!(
            (
                fortified_row.resource(),
                fortified_row.value,
                fortified_row.set_mode,
                fortified_row.flags,
            ),
            (ActorResource::FortifiedHealth, -10.0, 0, [1, 0])
        );
        let body = halcyon_protocol::ImpactBody::read_body(&out[2].body).unwrap();
        assert_eq!(body.impact_type(), HealthImpactType::Weapon);
        assert_eq!(body.flag, 1);
        assert_eq!(body.operand, -21.5);
    }

    #[test]
    fn heartthrob_precedes_rose_and_the_next_ordinary_weapon() {
        use halcyon_data::{EntityTemplate, GameData};
        use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, Command, Position};
        let data = GameData::builtin();
        let mut w = World::from_data(71, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.enable_builtin_hero_kits();
        w.select_hero(0, "Blackfeather", data).unwrap();
        w.use_aral_lane().unwrap();
        let actor = w.entities[0].id;
        w.practice_add_levels(actor, 6 - w.entities.level(0))
            .unwrap();
        w.entities.set_ability_ranks(0, [3, 1, 1]);
        w.entities.set_gold(0, 20_000);
        for item in [505, 500, 460, 463, 458] {
            w.purchase(actor, BasicItem::from_template(item).unwrap())
                .unwrap();
        }
        let i = (0..120 * TICK_HZ)
            .find_map(|_| {
                w.step();
                w.entities.iter().position(|e| {
                    e.type_id == EntityTemplate::LeadMinion.as_raw() && e.team != w.entities[0].team
                })
            })
            .unwrap();
        let victim = w.entities[i].id;
        let origin = Position { x: 0., y: 4. };
        w.entities.set_hp(0, w.entities.max_hp(0) - 200.);
        let mut attack = |command, opening: Option<f32>| {
            if let Some(hp) = opening {
                w.entities.set_hp(i, hp);
            }
            w.entities.set_position(0, origin);
            w.entities.set_position(i, Position { x: 1., ..origin });
            w.command(actor, command).unwrap();
            for _ in 0..2 * TICK_HZ {
                let mut out = Vec::new();
                for e in w.step() {
                    append_combat(&mut out, &w, &e, |_| true);
                }
                let hits: Vec<_> = out
                    .iter()
                    .filter(|m| m.is(halcyon_protocol::Opcode::HealthImpact))
                    .map(|m| halcyon_protocol::ImpactBody::read_body(&m.body).unwrap())
                    .filter(|h| {
                        (h.source == u32::from(wire_id(actor))
                            && h.target == u32::from(wire_id(victim)))
                            || (h.target == u32::from(wire_id(actor)) && h.source == u32::MAX)
                    })
                    .map(|h| (h.operand.to_bits(), h.word, h.byte, h.flag))
                    .collect();
                if !hits.is_empty() {
                    w.command(actor, Command::Stop).unwrap();
                    for _ in 0..TICK_HZ {
                        w.step();
                    }
                    return hits;
                }
            }
            panic!("no Blackfeather contact");
        };
        // 8454884c #17402..04, #17591..97, #17724..28. Isolate the
        // three contacts. Replay return fire in capture order before
        // the final attack to check the weapon's shared vamp cap.
        assert_eq!(
            attack(Command::Attack(victim), None),
            [(0xc3360000, 5, 0, 0), (0x4191999a, 5, 0, 0)]
        );
        assert_eq!(
            attack(
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 6., ..origin })
                },
                None
            ),
            [
                (0xc0e8ba2f, 16, 1, 0),
                (0x3f3a2e8c, 5, 0, 0),
                (0xc2e38000, 79, 0, 0),
                (0x41360000, 5, 0, 0),
                (0xc2700000, 67, 1, 0),
                (0x40c00000, 5, 0, 0),
            ]
        );
        let opening = [
            0xc128e38e, 0xc2f20000, 0xc128e38e, 0xc0e8ba2f, 0xc2e38000, 0xc2700000, 0xc209c71c,
            0xc1ceaaab, 0xc1b40000, 0xc2f20000, 0xc128e38e,
        ]
        .into_iter()
        .fold(612., |hp, bits| hp + f32::from_bits(bits));
        assert_eq!(
            attack(Command::Attack(victim), Some(opening)),
            [
                (0xc168ba2f, 16, 1, 0),
                (0x3fba2e8c, 5, 0, 0),
                (0xc3360000, 5, 0, 0),
                (0x40ee8150, 5, 0, 0),
            ]
        );
    }

    #[test]
    fn aral_item_vamp_separates_the_flat_kill_heal_and_damage_school_budget() {
        use crate::modes::aral::fixtures::indexed;
        use halcyon_protocol::ImpactBody;
        use halcyon_sim::{EquipmentHeal, ItemEvent};
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let rows: Vec<_> = indexed(include_str!("../modes/aral/fixtures/vamp_hits.tsv")).collect();
        assert_eq!(rows.len(), 33);
        let mut counts = [0; 3];
        let id = |wire| wire - u32::from(wire_id(0));
        for (at, (game, index, original)) in rows.iter().enumerate() {
            if let Some(update) = original.buff_stack() {
                let hit = ImpactBody::read_body(&rows[at - 1].2.body).unwrap();
                assert_eq!(update.target, hit.source);
                assert!(matches!(
                    (*game, *index, hit.byte),
                    (2, 26453, 0) | (0, 71637, 1)
                ));
                counts[2] += 1;
                continue;
            }
            let impact = ImpactBody::read_body(&original.body).unwrap();
            if impact.operand < 0. {
                continue;
            }
            let actor = id(impact.target);
            let kind = if impact.source == u32::MAX {
                counts[0] += 1;
                if at < 24 {
                    let previous = &rows[at - 1].2;
                    let has_count = previous.buff_stack().is_some();
                    let hit = ImpactBody::read_body(&rows[at - 1 - usize::from(has_count)].2.body)
                        .unwrap();
                    assert_eq!(hit.source, impact.target);
                    let rate = match (*game, *index) {
                        (1, 3928 | 20463) => 0.05,
                        (0, 5705 | 5708) | (4, 96683) => 0.10,
                        _ if has_count => 0.40,
                        _ => 0.15,
                    };
                    assert!((impact.operand + hit.operand * rate).abs() < 1e-4);
                }
                EquipmentHeal::Vampirism
            } else {
                counts[1] += 1;
                assert_eq!(impact.source, impact.target);
                assert!(matches!(impact.operand, 10. | 30.));
                let hit = ImpactBody::read_body(&rows[at + 1].2.body).unwrap();
                assert_eq!(hit.source, impact.target);
                EquipmentHeal::LastHit
            };
            let event = Event::Item(ItemEvent::EquipmentHeal {
                actor,
                amount: impact.operand,
                kind,
            });
            let mut emitted = Vec::new();
            append_combat(&mut emitted, &world, &event, |_| true);
            assert_eq!(emitted.len(), 1);
            let mut row = emitted.pop().unwrap();
            row.pad_transport_body();
            assert_eq!(&row, original, "{game} #{index}");
        }
        assert_eq!(counts, [14, 3, 2]);
    }

    #[test]
    fn aral_equipment_impacts_keep_the_native_crystal_presentation() {
        use crate::modes::aral::fixtures::indexed;
        use halcyon_sim::{DamageOrigin, ImpactEffect};
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let mut counts = [0; 5];
        let aftershock = indexed(include_str!("../modes/aral/fixtures/aftershock.tsv"))
            .filter(|(_, _, msg)| msg.is(halcyon_protocol::Opcode::HealthImpact));
        let stormcrown =
            indexed(include_str!("../modes/aral/fixtures/stormcrown.tsv")).filter(|(_, _, msg)| {
                msg.is(halcyon_protocol::Opcode::HealthImpact)
                    && halcyon_protocol::ImpactBody::read_body(&msg.body)
                        .is_ok_and(|hit| hit.impact_type() == HealthImpactType::True)
            });
        for (game, index, original) in
            indexed(include_str!("../modes/aral/fixtures/equipment_impacts.tsv"))
                .chain(aftershock)
                .chain(stormcrown)
        {
            let impact = halcyon_protocol::ImpactBody::read_body(&original.body).unwrap();
            if game == 8 && impact.operand > 0. {
                counts[3] += 1;
                let actor = impact.target - u32::from(wire_id(0));
                let heal = Event::Combat(CombatEvent::Heal {
                    source: actor,
                    target: actor,
                    amount: impact.operand,
                    hp: 100.,
                    kind: halcyon_sim::HealKind::Lifesteal,
                });
                let mut row = combat_event(&world, &heal, |_| true).unwrap();
                row.pad_transport_body();
                assert_eq!(row, original, "{game} #{index}");
                continue;
            }
            let effect = match (game, index) {
                (4, _) if impact.impact_type() == HealthImpactType::True => {
                    counts[4] += 1;
                    ImpactEffect::StormguardHit
                }
                (8, _) if impact.word == 1 => {
                    counts[2] += 1;
                    ImpactEffect::Aftershock
                }
                (8, _) => continue, // Blackfeather's preceding weapon component.
                (7, _) | (4, 79988..=83007) => {
                    counts[0] += 1;
                    ImpactEffect::SpellfireBurn
                }
                _ => {
                    counts[1] += 1;
                    ImpactEffect::PulseweaveBurst
                }
            };
            let amount = -impact.operand;
            let event = Event::Combat(CombatEvent::Damage {
                source: impact.source - u32::from(wire_id(0)),
                target: impact.target - u32::from(wire_id(0)),
                amount,
                hp: 100.,
                projectile: None,
                effect,
                presentation: Some(DamagePresentation {
                    origin: DamageOrigin::ItemProc,
                    school: if effect == ImpactEffect::StormguardHit {
                        DamageSchool::True
                    } else {
                        DamageSchool::Crystal
                    },
                    basic_projectile_release_tick: None,
                    source_kind: Some(Kind::Hero),
                    critical: false,
                    unclamped_hp_damage: amount,
                    absorbed: 0.,
                    shield_before: ActorShieldState::default(),
                    shield_after: ActorShieldState::default(),
                }),
            });
            let mut row = combat_event(&world, &event, |_| true).unwrap();
            row.pad_transport_body();
            assert_eq!(row, original, "{game} #{index}");
            assert!(crate::transport::recording::is_recordable_message(row));
        }
        assert_eq!(counts, [18, 13, 8, 3, 10]);
    }

    #[test]
    fn varya_chain_distinguishes_primary_and_secondary_from_basic_and_spell_impacts() {
        use halcyon_sim::{DamageOrigin, ImpactEffect};
        let mut world = World::new(3, 6);
        world.entities[0].type_id = halcyon_data::EntityTemplate::Varya.as_raw();
        // c65272bb 51.667s: 963 and two 964s each accompany a 78 crystal hit.
        for (origin, effect, word) in [
            (DamageOrigin::BasicAttack, ImpactEffect::Standard, 5),
            (DamageOrigin::Ability, ImpactEffect::VaryaChainPrimary, 1),
            (DamageOrigin::Ability, ImpactEffect::VaryaChainSecondary, 0),
            (DamageOrigin::Ability, ImpactEffect::Standard, 10),
        ] {
            let event = Event::Combat(CombatEvent::Damage {
                source: 1,
                target: 2,
                amount: 78.,
                hp: 200.,
                projectile: None,
                effect,
                presentation: Some(DamagePresentation {
                    origin,
                    school: DamageSchool::Crystal,
                    basic_projectile_release_tick: None,
                    source_kind: Some(Kind::Hero),
                    critical: false,
                    unclamped_hp_damage: 78.,
                    absorbed: 0.,
                    shield_before: ActorShieldState::default(),
                    shield_after: ActorShieldState::default(),
                }),
            });
            let message = combat_event(&world, &event, |_| true).unwrap();
            let impact = halcyon_protocol::ImpactBody::read_body(&message.body).unwrap();
            assert_eq!(
                (impact.operand, impact.word, impact.byte, impact.flag),
                (-78., word, 1, 0)
            );
        }
    }

    #[test]
    fn rise_hero_and_item_impacts_match_native_operands() {
        use halcyon_sim::{DamageOrigin, ImpactEffect};
        let mut world = World::new(3, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let impact = |source, target, amount, effect, school| {
            let event = Event::Combat(CombatEvent::Damage {
                source: source - 1499u32,
                target: target - 1499u32,
                amount,
                hp: 1.,
                projectile: None,
                effect,
                presentation: Some(DamagePresentation {
                    origin: DamageOrigin::Ability,
                    school,
                    basic_projectile_release_tick: None,
                    source_kind: Some(Kind::Hero),
                    critical: false,
                    unclamped_hp_damage: amount,
                    absorbed: 0.,
                    shield_before: ActorShieldState::default(),
                    shield_after: ActorShieldState::default(),
                }),
            });
            let row = combat_event(&world, &event, |_| true).unwrap();
            assert!(row.is(crate::Opcode::HealthImpact));
            row.body
        };
        // Core Charge primary weapon and crystal hits, then a secondary
        // minion at 51.951 s. Tony's third punch at 50.451 s.
        for (source, target, amount, effect, school, expected) in [
            (
                1520,
                8539,
                f32::from_bits(0x42de_c5a2),
                ImpactEffect::AlphaCoreStrike,
                DamageSchool::Weapon,
                [
                    0, 0, 0x21, 0x5b, 0, 0, 5, 0xf0, 0xc2, 0xde, 0xc5, 0xa2, 0, 15, 0, 0, 0, 0, 0,
                    0, 0, 0,
                ],
            ),
            (
                1520,
                8539,
                24.4,
                ImpactEffect::AlphaCoreBlast,
                DamageSchool::Crystal,
                [
                    0, 0, 0x21, 0x5b, 0, 0, 5, 0xf0, 0xc1, 0xc3, 0x33, 0x33, 0, 3, 1, 0, 0, 0, 0,
                    0, 0, 0,
                ],
            ),
            (
                1520,
                8508,
                12.2,
                ImpactEffect::AlphaCoreSplash,
                DamageSchool::Crystal,
                [
                    0, 0, 0x21, 0x3c, 0, 0, 5, 0xf0, 0xc1, 0x43, 0x33, 0x33, 0, 74, 1, 0, 0, 0, 0,
                    0, 0, 0,
                ],
            ),
            (
                1517,
                9203,
                50.65,
                ImpactEffect::TonyFinalPunch,
                DamageSchool::Weapon,
                [
                    0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0xc2, 0x4a, 0x99, 0x9a, 0, 15, 0, 0, 0, 0, 0,
                    0, 0, 0,
                ],
            ),
        ] {
            assert_eq!(
                &impact(source, target, amount, effect, school)[..],
                &expected
            );
        }
        // Solo c65272bb, 83.248 s and 48.629 s, including trailing padding.
        assert_eq!(
            &impact(
                1523,
                1518,
                35.5,
                ImpactEffect::Standard,
                DamageSchool::Weapon
            )[..],
            &[
                0, 0, 5, 0xee, 0, 0, 5, 0xf3, 0xc2, 0x0e, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        assert_eq!(
            &impact(
                1523,
                9707,
                71. * 0.9 * 0.5,
                ImpactEffect::BaronRocketSplash,
                DamageSchool::Weapon
            )[..],
            &[
                0, 0, 0x25, 0xeb, 0, 0, 5, 0xf3, 0xc1, 0xff, 0x99, 0x99, 0, 0x41, 0, 0, 0, 0, 0, 0,
                0, 0
            ]
        );
        assert_eq!(
            &impact(
                1517,
                9203,
                250.,
                ImpactEffect::StormguardHit,
                DamageSchool::True
            )[..],
            &[
                0, 0, 0x23, 0xf3, 0, 0, 5, 0xed, 0xc3, 0x7a, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn rise_lethal_and_turret_hits_keep_the_observed_operands_and_presentations() {
        use halcyon_sim::{DamageOrigin, ImpactEffect};
        let mut world = World::new(3, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let offset = u32::from(wire_id(0));
        // c65272bb #9773, #10649, #14403, #14790 and #18531. The two
        // hero hits spend less HP than the operand in the 041E body.
        for (source, target, kind, school, full, lost, body) in [
            (
                1515,
                1522,
                Kind::Hero,
                DamageSchool::Weapon,
                66.,
                64.6,
                "000005f2000005ebc284000000050000000000000000",
            ),
            (
                1518,
                1523,
                Kind::Hero,
                DamageSchool::Crystal,
                f32::from_bits(0x42c0_2614),
                81.905,
                "000005f3000005eec2c0261400050100000000000000",
            ),
            (
                2009,
                1520,
                Kind::Tower,
                DamageSchool::Weapon,
                380.,
                380.,
                "000005f0000007d9c3be000000000300000000000000",
            ),
            (
                2009,
                8443,
                Kind::Tower,
                DamageSchool::Weapon,
                f32::from_bits(0x4428_e599),
                f32::from_bits(0x4428_e599),
                "000020fb000007d9c428e59900000300000000000000",
            ),
            (
                9205,
                1517,
                Kind::Neutral,
                DamageSchool::Weapon,
                8.,
                8.,
                "000005ed000023f5c100000000050300000000000000",
            ),
        ] {
            let event = Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: Some(DamagePresentation {
                    origin: DamageOrigin::BasicAttack,
                    school,
                    basic_projectile_release_tick: None,
                    source_kind: Some(kind),
                    critical: false,
                    unclamped_hp_damage: full,
                    absorbed: 0.,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
                source: source - offset,
                target: target - offset,
                amount: lost,
                hp: 0.,
            });
            let mut message = combat_event(&world, &event, |_| true).unwrap();
            message.pad_transport_body();
            assert_eq!(message.body, crate::modes::aral::fixtures::bytes(body));
        }
    }

    #[test]
    fn aral_lethal_hero_impacts_match_the_preceding_full_hit() {
        use halcyon_sim::{DamageOrigin, ImpactEffect};
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.use_aral_lane().unwrap();
        // ARAL 00 #37795 and #37972, followed by 0430 #38008.
        let expected =
            crate::modes::aral::fixtures::bytes("000005e0000005ddc302f0f100050000000000000000");
        let full = 130.94118;
        for (amount, hp) in [(full, 15.), (15., 0.)] {
            let event = Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect: ImpactEffect::Standard,
                presentation: Some(DamagePresentation {
                    origin: DamageOrigin::BasicAttack,
                    school: DamageSchool::Weapon,
                    basic_projectile_release_tick: None,
                    source_kind: Some(Kind::Hero),
                    critical: false,
                    unclamped_hp_damage: full,
                    absorbed: 0.,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
                source: 2,
                target: 5,
                amount,
                hp,
            });
            let mut message = combat_event(&world, &event, |_| true).unwrap();
            message.pad_transport_body();
            assert_eq!(message.body, expected);
        }
    }

    #[test]
    fn standard_blitz_hero_basics_and_rocket_splash_match_stock_impact_fields() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Gwen", data).unwrap();
        world.use_blitz().unwrap();
        let damage = |origin, effect, basic_projectile_release_tick| {
            Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect,
                presentation: Some(DamagePresentation {
                    origin,
                    school: DamageSchool::Weapon,
                    basic_projectile_release_tick,
                    source_kind: Some(Kind::Hero),
                    critical: false,
                    unclamped_hp_damage: 111.67,
                    absorbed: 0.0,
                    shield_before: ActorShieldState::default(),
                    shield_after: ActorShieldState::default(),
                }),
                source: 1,
                target: 2,
                // The stock lethal operand retains the full projectile damage.
                amount: 60.13,
                hp: 0.0,
            })
        };
        use halcyon_sim::{DamageOrigin, ImpactEffect};
        let packet = combat_event(
            &world,
            &damage(DamageOrigin::BasicAttack, ImpactEffect::Standard, Some(19)),
            |_| true,
        )
        .unwrap();
        let impact = halcyon_protocol::ImpactBody::read_body(&packet.body).unwrap();
        assert_eq!((impact.word, impact.byte, impact.flag), (5, 0, 0));
        assert_eq!(impact.operand, -111.67);

        let packet = combat_event(
            &world,
            &damage(DamageOrigin::BasicAttack, ImpactEffect::Standard, None),
            |_| true,
        )
        .unwrap();
        let impact = halcyon_protocol::ImpactBody::read_body(&packet.body).unwrap();
        assert_eq!((impact.word, impact.byte, impact.flag), (5, 0, 0));
        let packet = combat_event(
            &world,
            &damage(DamageOrigin::Ability, ImpactEffect::BaronRocketSplash, None),
            |_| true,
        )
        .unwrap();
        let impact = halcyon_protocol::ImpactBody::read_body(&packet.body).unwrap();
        assert_eq!((impact.word, impact.byte, impact.flag), (65, 0, 0));
        let packet = combat_event(
            &world,
            &damage(DamageOrigin::Ability, ImpactEffect::Standard, None),
            |_| true,
        )
        .unwrap();
        let impact = halcyon_protocol::ImpactBody::read_body(&packet.body).unwrap();
        assert_eq!((impact.word, impact.byte, impact.flag), (5, 0, 0));
    }

    #[test]
    fn structure_damage_reaches_a_seat_that_lost_sight_of_the_structure() {
        // Local ARAL 8033dd36 at 1534.9. The attacking team's last minion died
        // with its bolt in flight, and three seats missed 66.67 crystal damage.
        let world = World::new(0, 10);
        for kind in [Kind::Tower, Kind::Crystal] {
            let target = world.entities.iter().find(|e| e.kind == kind).unwrap().id;
            let damage = Event::Combat(CombatEvent::Damage {
                projectile: None,
                effect: halcyon_sim::ImpactEffect::Standard,
                presentation: None,
                source: 2,
                target,
                amount: 66.666_67,
                hp: 100.,
            });
            for (declared, source) in [(true, 1501), (false, u32::MAX)] {
                let mut records = vec![];
                append_combat_damage_for_visible_target(
                    &mut records,
                    &world,
                    &damage,
                    |_| false,
                    |_| declared,
                );
                let [impact] = &records[..] else {
                    panic!("{records:?}");
                };
                let impact = halcyon_protocol::ImpactBody::read_body(&impact.body).unwrap();
                assert_eq!(impact.target, u32::from(wire_id(target)));
                assert_eq!((impact.source, impact.operand), (source, -66.666_67));
            }
            // Repairs outside a seat's vision stay private.
            let heal = Event::Combat(CombatEvent::Heal {
                source: target,
                target,
                amount: 3.5,
                hp: 100.,
                kind: halcyon_sim::HealKind::Ability,
            });
            assert!(combat_event(&world, &heal, |_| false).is_none());
        }
    }

    #[test]
    fn signed_health_and_death_require_both_visible_references() {
        let world = World::new(0, 10);
        let damage = Event::Combat(CombatEvent::Damage {
            projectile: None,
            effect: halcyon_sim::ImpactEffect::Standard,
            presentation: None,
            source: 2,
            target: 4,
            amount: 7.25,
            hp: 0.,
        });
        let heal = Event::Combat(CombatEvent::Heal {
            source: 2,
            target: 4,
            amount: 3.5,
            hp: 8.,
            kind: halcyon_sim::HealKind::Ability,
        });
        let death = Event::Lifecycle(LifecycleEvent::Death { id: 4, killer: 2 });
        for (e, expected) in [(&damage, -7.25), (&heal, 3.5)] {
            assert!(combat_event(&world, e, |id| id == 4).is_none());
            assert!(combat_event(&world, e, |id| id == 2).is_none());
            let msg = combat_event(&world, e, |_| true).unwrap();
            assert_eq!(
                msg.fields().unwrap(),
                Fields::HealthImpact {
                    target: 1503,
                    source: 1501,
                    operand: expected,
                    word: 5,
                    byte: 0,
                    flag: 0,
                    remaining: &[0; 6]
                }
            );
        }
        // Hero deaths broadcast 0x0430 globally (even through fog) so every client releases its
        // MinimapIcon slot before a future 0x0432 ActorRespawn; non-hero fog deaths stay hidden.
        assert_eq!(
            combat_event(&world, &death, |id| id == 2)
                .unwrap()
                .fields()
                .unwrap(),
            Fields::ActorDeath {
                victim: 1503,
                source: 1501,
                remaining: &[0; 6]
            }
        );
        let fog_minion_death = Event::Lifecycle(LifecycleEvent::Death { id: 500, killer: 2 });
        assert!(combat_event(&world, &fog_minion_death, |id| id == 2).is_none());
        let fog_jungle_hero_death = Event::Lifecycle(LifecycleEvent::Death { id: 4, killer: 500 });
        assert_eq!(
            combat_event(&world, &fog_jungle_hero_death, |_| false)
                .unwrap()
                .fields()
                .unwrap(),
            Fields::ActorDeath {
                victim: 1503,
                source: u32::MAX,
                remaining: &[0; 6]
            }
        );
        assert_eq!(
            combat_event(&world, &death, |id| id == 4)
                .unwrap()
                .fields()
                .unwrap(),
            Fields::ActorDeath {
                victim: 1503,
                source: 1501,
                remaining: &[0; 6]
            }
        );
        assert_eq!(
            combat_event(&world, &death, |_| true)
                .unwrap()
                .fields()
                .unwrap(),
            Fields::ActorDeath {
                victim: 1503,
                source: 1501,
                remaining: &[0; 6]
            }
        );
    }

    #[test]
    fn micro_heal_uses_hp_resource_delta_instead_of_041e_health_impact() {
        let world = World::new(7, 6);
        // Sub-0.5 HP trickle heals emit neither 0x041E nor 0x041D micro-spam.
        let trickle_heal = Event::Combat(CombatEvent::Heal {
            source: 1,
            target: 1,
            amount: 0.09,
            hp: 500.09,
            kind: halcyon_sim::HealKind::Ability,
        });
        assert!(combat_event(&world, &trickle_heal, |_| true).is_none());
        let mut trickle_out = Vec::new();
        append_combat(&mut trickle_out, &world, &trickle_heal, |_| true);
        assert!(trickle_out.is_empty());

        // 0.5..1.0 HP heals sync via 0x041D Hp delta without emitting 0x041E.
        let micro_heal = Event::Combat(CombatEvent::Heal {
            source: 1,
            target: 1,
            amount: 0.75,
            hp: 500.75,
            kind: halcyon_sim::HealKind::Ability,
        });
        assert!(combat_event(&world, &micro_heal, |_| true).is_none());
        let mut out = Vec::new();
        append_combat(&mut out, &world, &micro_heal, |_| true);
        assert_eq!(out.len(), 1);
        let rc = ResourceChange::read(&out[0]).expect("micro-heal uses 0x041D Hp delta");
        assert_eq!(rc.actor, 1500);
        assert_eq!(rc.index, ActorResource::Hp.raw());
        assert_eq!(rc.set_mode, 0);
        assert!((rc.value - 0.75).abs() < 1e-5);
    }

    #[test]
    fn continuous_regen_heal_over_1hp_uses_041d_never_041e() {
        let world = World::new(7, 6);
        for kind in [
            halcyon_sim::HealKind::PassiveRegen,
            halcyon_sim::HealKind::ItemOverTime,
        ] {
            let regen = Event::Combat(CombatEvent::Heal {
                source: 1,
                target: 1,
                amount: 4.5,
                hp: 504.5,
                kind,
            });
            assert!(
                combat_event(&world, &regen, |_| true).is_none(),
                "{kind:?} must never emit 0x041E HealthImpact"
            );
            let mut out = Vec::new();
            append_combat(&mut out, &world, &regen, |_| true);
            assert_eq!(out.len(), 1);
            let rc = ResourceChange::read(&out[0]).expect("continuous regen emits 0x041D Hp");
            assert_eq!(rc.actor, 1500);
            assert_eq!(rc.index, ActorResource::Hp.raw());
            assert!((rc.value - 4.5).abs() < 1e-5);
        }
        // Official CE fountain pulses (+5.4% max HP / +25% recall) and burst combat heals
        // emit positive 0x041E HealthImpact with word=5 and ty=Weapon(0).
        for kind in [
            halcyon_sim::HealKind::Fountain,
            halcyon_sim::HealKind::Ability,
            halcyon_sim::HealKind::Lifesteal,
            halcyon_sim::HealKind::Item,
        ] {
            let burst = Event::Combat(CombatEvent::Heal {
                source: 1,
                target: 1,
                amount: 145.0,
                hp: 645.0,
                kind,
            });
            let msg = combat_event(&world, &burst, |_| true)
                .unwrap_or_else(|| panic!("{kind:?} burst heal should emit 0x041E HealthImpact"));
            let impact = halcyon_protocol::ImpactBody::read_body(&msg.body).unwrap();
            assert_eq!(
                (impact.word, impact.byte, impact.flag),
                (5, HealthImpactType::Weapon.raw(), 0)
            );
            assert_eq!(impact.operand, 145.0);
        }
    }

    #[test]
    fn damage_from_hidden_or_dead_source_still_emits_041e_for_visible_target() {
        let world = World::new(7, 6);
        let damage = Event::Combat(CombatEvent::Damage {
            projectile: None,
            effect: halcyon_sim::ImpactEffect::Standard,
            presentation: Some(DamagePresentation {
                origin: halcyon_sim::DamageOrigin::Ability,
                school: DamageSchool::Crystal,
                source_kind: Some(Kind::Hero),
                critical: false,
                unclamped_hp_damage: 85.0,
                absorbed: 0.0,
                shield_before: ActorShieldState::default(),
                shield_after: ActorShieldState::default(),
                basic_projectile_release_tick: None,
            }),
            source: 2,
            target: 1,
            amount: 85.0,
            hp: 400.0,
        });
        // Attacker declared on this seat but hidden in brush/fog -> preserves attacker wire_id.
        let mut declared_out = Vec::new();
        append_combat_damage_for_visible_target(
            &mut declared_out,
            &world,
            &damage,
            |id| id == 1,
            |id| id == 2,
        );
        assert_eq!(declared_out.len(), 1);
        let impact = halcyon_protocol::ImpactBody::read_body(&declared_out[0].body).unwrap();
        assert_eq!(
            (impact.target, impact.source, impact.word, impact.byte),
            (1500, 1501, 10, HealthImpactType::Crystal.raw())
        );

        // Attacker undeclared on this seat -> falls back safely to u32::MAX.
        let mut unknown_out = Vec::new();
        append_combat_damage_for_visible_target(
            &mut unknown_out,
            &world,
            &damage,
            |id| id == 1,
            |_| false,
        );
        assert_eq!(unknown_out.len(), 1);
        let impact = halcyon_protocol::ImpactBody::read_body(&unknown_out[0].body).unwrap();
        assert_eq!(
            (impact.target, impact.source, impact.word, impact.byte),
            (1500, u32::MAX, 10, HealthImpactType::Crystal.raw())
        );
    }

    #[test]
    fn crystal_ability_damage_uses_0x000a_and_crit_sets_flag_one() {
        let world = World::new(7, 6);
        let crystal_hit = Event::Combat(CombatEvent::Damage {
            projectile: None,
            effect: halcyon_sim::ImpactEffect::Standard,
            presentation: Some(DamagePresentation {
                origin: halcyon_sim::DamageOrigin::Ability,
                school: DamageSchool::Crystal,
                source_kind: Some(Kind::Hero),
                critical: true,
                unclamped_hp_damage: 120.0,
                absorbed: 0.0,
                shield_before: ActorShieldState::default(),
                shield_after: ActorShieldState::default(),
                basic_projectile_release_tick: None,
            }),
            source: 1,
            target: 2,
            amount: 120.0,
            hp: 400.0,
        });
        let msg = combat_event(&world, &crystal_hit, |_| true).expect("0x041E");
        assert_eq!(
            msg.fields().unwrap(),
            Fields::HealthImpact {
                target: 1501,
                source: 1500,
                operand: -120.0,
                word: 10,
                byte: HealthImpactType::Crystal.raw(),
                flag: 1,
                remaining: &[0; 6],
            }
        );
    }
}

#[cfg(test)]
mod mode_tests {
    use super::mode_name;

    #[test]
    fn maps_queue_names_to_manifest_labels() {
        for (queue, name) in [
            ("5v5_pvp_casual", "*GameMode_5v5_Casual*"),
            ("5v5_casual", "*GameMode_5v5_Casual*"),
            ("casual_5v5", "*GameMode_5v5_Casual*"),
            ("5v5_pvp_ranked", "*GameMode_5v5_Ranked*"),
            ("5v5_ranked", "*GameMode_5v5_Ranked*"),
            ("ranked_5v5", "*GameMode_5v5_Ranked*"),
            ("5v5_bots_solo", "*GameMode_5v5_SoloBots*"),
            ("solo", "*GameMode_5v5_SoloBots*"),
            ("5v5_bots_coop", "*GameMode_5v5_CoopBots*"),
            ("5v5_private", "*GameMode_5v5_Private*"),
            ("5v5_private_draft", "*GameMode_5v5_PrivateDraft*"),
            ("5v5_private_bots", "*GameMode_5v5_PrivateBots*"),
            ("5v5_practice", "*GameMode_5v5_Practice*"),
            ("3v3_pvp_casual", "*GameMode_HF_Casual*"),
            ("3v3_pvp_ranked", "*GameMode_HF_Ranked*"),
            ("ranked", "*GameMode_HF_Ranked*"),
            ("blitz_3v3", "*GameMode_Blitz_Revamp*"),
            ("blitz", "*GameMode_Blitz_Revamp*"),
            ("blitz_pvp_ranked", "*GameMode_Blitz_Ranked*"),
            ("aral_casual", "*GameMode_Aral_Casual*"),
            ("casual_aral", "*GameMode_Aral_Casual*"),
            ("custom_pool", "*GameMode_5v5_Casual*"),
            ("3v3_standard", "*GameMode_5v5_Casual*"),
        ] {
            assert_eq!(mode_name(queue), name, "{queue}");
        }
    }

    #[test]
    fn camp_marker_spawn_and_solo_hero_profile_match_golden_offsets() {
        let marker =
            super::camp_marker_body(2055, 345, 40, halcyon_sim::Position { x: 12.5, y: -7.25 })
                .encode();
        assert_eq!(marker.opcode, crate::wire_opcode::EntitySpawn);
        assert_eq!(marker.body.len(), 122);
        assert_eq!(&marker.body[..4], &345u32.to_be_bytes());
        assert_eq!(&marker.body[4..8], &0x3df6_41a9_u32.to_be_bytes());
        assert_eq!(&marker.body[8..12], &2055u32.to_be_bytes());
        assert_eq!(&marker.body[12..16], &12.5f32.to_be_bytes());
        assert_eq!(&marker.body[16..20], &0x3d75_be29_u32.to_be_bytes());
        assert_eq!(&marker.body[20..24], &(-7.25f32).to_be_bytes());
        assert_eq!(&marker.body[24..32], &[0; 8]);
        assert_eq!(&marker.body[32..36], &1.0_f32.to_be_bytes());
        assert_eq!(&marker.body[88..96], &[1; 8]);
        assert_eq!(marker.body[96], 15);
        assert_eq!(&marker.body[112..116], &u32::MAX.to_be_bytes());
        assert_eq!(&marker.body[116..122], &[40, 0, 0, 1, 255, 0]);

        let world = halcyon_sim::World::new(1, 10);
        let mut msg = super::spawn(world.entities.view(0), &[], None);
        super::solo_hero_profile(&mut msg, world.entities.view(0), 0);
        assert_eq!(msg.body.len(), 750);
        assert_eq!(&msg.body[22..26], &0x3d75_be29_u32.to_be_bytes());
        assert_eq!(&msg.body[34..38], &(-0.0_f32).to_be_bytes());
        assert_eq!(&msg.body[0x2c5..0x2c9], &u32::MAX.to_be_bytes());
        assert_eq!(&msg.body[0x2c9..0x2d1], &[1; 8]);
        assert_eq!(
            msg.body[0x2d1 + usize::from(world.entities[0].team) + 1],
            15
        );
        assert_eq!(&msg.body[0x2e5..0x2e9], &u32::MAX.to_be_bytes());
    }

    #[test]
    fn bot_labels_match_the_cosmetic_catalog_for_every_playable_hero() {
        let data = halcyon_data::GameData::builtin();
        let heroes = &data.cosmetics().unwrap().heroes;
        assert_eq!(data.hero_names.len(), 57);
        for key in &data.hero_names {
            let hero = heroes.iter().find(|h| &h.hero_id == key).unwrap();
            let pick = super::Pick {
                name: key.clone(),
                skin: hero.default_skin_hash_u32,
                selected: true,
                locked: true,
                handle: super::GUEST_HANDLE.into(),
                preferences: Default::default(),
            };
            assert_eq!(pick.bot_name(false), hero.name_en, "{key}");
            assert_eq!(
                pick.bot_name(true),
                format!("{} Bot", hero.name_en),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn unified_hero_spawn_player_info_draft_slot_and_scene_settings_fields() {
        use crate::{host::manager::Rooms, modes::aral};
        use halcyon_data::BotDifficulty;
        use halcyon_protocol::{
            DraftRosterBody, FixedAscii, HeroDeathState, MatchSettingsBody, PlayerInfoBody,
            RecallRank, SceneSettingsBody,
        };
        use halcyon_types::{MatchHost, Reservation};
        use uuid::Uuid;

        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let match_id = Uuid::new_v4();
        let player = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id,
                players: vec![player],
                teams: vec![0],
                mode: "5v5_bots_solo".into(),
                difficulty: Some(BotDifficulty::Hard),
            })
            .unwrap();
        let shared = rooms.room(match_id).unwrap();
        let mut room = shared.lock().unwrap();
        room.combat[0].kills = 3;
        room.combat[0].deaths = 1;
        room.world.tick = 120;
        room.world.entities.set_ability_ranks(0, [2, 1, 0]);

        let mut living = super::hero_spawn_body(
            Some(&room.world),
            room.world.entities.view(0),
            &room.picks,
            room.data.as_deref(),
        );
        crate::room::populate_hero_spawn_body(&room, room.world.entities.view(0), &mut living);
        assert_eq!(living.kills, 3.0);
        assert_eq!(living.deaths, 1.0);
        assert_eq!(living.assists, 0.0);
        assert_eq!(living.creep_score, 0.0);
        assert_eq!(living.death_state, HeroDeathState::Alive);
        assert_eq!(living.respawn_seconds, -1.0);
        assert_eq!(living.crit_damage_base(), 0.5);
        assert_eq!(living.ability_slots, [0, 1, 2]);
        assert_eq!(living.ability_count, 3);
        assert_eq!(living.ability_levels, [2, 1, 0]);
        assert_eq!(living.ability_cooldown_flags, [1, 1, 0]);
        assert_eq!(living.nav_layer, 0);
        assert_eq!(living.owner(), None);
        assert_eq!(living.alt_hp, 0.0);
        assert_eq!(living.max_alt_hp, 0.0);
        assert_eq!(living.alt_energy, 0.0);
        assert_eq!(living.max_alt_energy, 0.0);

        // Non-standard ability slots (e.g. Baron = [1, 2, 3]) reflect CE CFF0 slots.
        let type_id = room.world.entities[0].type_id;
        room.world.entities[0].type_id = halcyon_data::EntityTemplate::Baron.as_raw();
        let baron = room.world.entities.view(0);
        let mut baron_body =
            super::hero_spawn_body(Some(&room.world), baron, &room.picks, room.data.as_deref());
        crate::room::populate_hero_spawn_body(&room, baron, &mut baron_body);
        assert_eq!(baron_body.ability_slots, [1, 2, 3]);

        room.world.entities[0].type_id = type_id;
        room.world.entities.set_hp(0, 0.0);
        let mut dead = super::hero_spawn_body(
            Some(&room.world),
            room.world.entities.view(0),
            &room.picks,
            room.data.as_deref(),
        );
        crate::room::populate_hero_spawn_body(&room, room.world.entities.view(0), &mut dead);
        assert_eq!(dead.death_state, HeroDeathState::Dead);
        assert!(dead.respawn_seconds >= 0.0);

        let human_info = PlayerInfoBody::read_body(
            &super::info(&room.world, &room.players, &room.picks, 0, true).body,
        )
        .unwrap();
        let PlayerInfoBody::Full { info: human, .. } = human_info else {
            panic!("expected full PlayerInfo");
        };
        assert_eq!(
            human.player_name,
            FixedAscii::from_str_trunc(super::GUEST_HANDLE)
        );
        assert_eq!(human.recall_rank, RecallRank::None0);
        assert_eq!(human.brawl_rating, -1);
        assert_eq!(human.skill_tier_5v5, -1);
        assert_eq!(human.in_party, 0);
        assert_eq!(human.alt_bot_flag, 0);
        assert_eq!(human.portrait_frame_glow, 0);
        assert_eq!(human.logo_tag, FixedAscii::default());
        assert_eq!(human.guild_tag, FixedAscii::default());
        assert_eq!(human.club_tag, FixedAscii::default());

        room.picks[1].name = "Hero010".into();
        let bot_info = PlayerInfoBody::read_body(
            &super::info(&room.world, &room.players, &room.picks, 1, true).body,
        )
        .unwrap();
        let PlayerInfoBody::Full { info: bot, .. } = bot_info else {
            panic!("expected full PlayerInfo for bot");
        };
        assert_eq!(bot.is_bot, 1);
        assert_eq!(bot.skill_tier_3v3, -1);
        assert_eq!(bot.player_name, FixedAscii::from_str_trunc("Skaarf Bot"));
        let compact = super::player_info_prefix(&room.world, &room.players, &room.picks, 1, false);
        assert_eq!(compact.player_name, FixedAscii::from_str_trunc("Skaarf"));
        assert_eq!(compact.hero_template, bot.hero_template);
        assert_eq!(compact.skin_hash, bot.skin_hash);
        let participants = room.view(true).participants.unwrap();
        assert_eq!(participants[1].display_name, "Skaarf Bot");
        assert_eq!(participants[1].hero, "Hero010");

        let draft = super::setup_with_difficulty(
            &room.world,
            &room.players,
            &room.catalog,
            0,
            &room.queue,
            &room.picks,
            room.difficulty,
        );
        let settings = MatchSettingsBody::read_body(&draft[0].body).unwrap();
        assert_eq!(settings.bot_difficulty, 4.0);

        let roster = DraftRosterBody::read_body(&draft.last().unwrap().body).unwrap();
        assert_eq!(
            roster.slots[0].display_name,
            FixedAscii::from_str_trunc(super::GUEST_HANDLE)
        );
        assert_eq!(roster.slots[0].in_party, 0);
        assert_eq!(roster.slots[0].club_tag, FixedAscii::default());
        assert_eq!(roster.slots[0].guild_tag, FixedAscii::default());
        assert_eq!(
            roster.slots[1].display_name,
            FixedAscii::from_str_trunc("Skaarf Bot")
        );

        let aral_msg = aral::roster(&room, 12.0, true);
        let aral_roster = DraftRosterBody::read_body(&aral_msg.body).unwrap();
        assert_eq!(
            aral_roster.slots[0].display_name,
            FixedAscii::from_str_trunc(super::GUEST_HANDLE)
        );
        assert_eq!(aral_roster.slots[0].identity, FixedAscii::default());
        assert_eq!(aral_roster.slots[1].occupied, 0);

        let header = super::world_header_at(
            &room.world,
            &room.players,
            &room.picks,
            &room.queue,
            0,
            room.difficulty,
        );
        let header_settings = header
            .iter()
            .find_map(|m| MatchSettingsBody::read_body(&m.body).ok())
            .unwrap();
        assert_eq!(header_settings.bot_difficulty, 4.0);
        let scene_settings = header
            .iter()
            .find_map(|m| SceneSettingsBody::read_body(&m.body).ok())
            .unwrap();
        assert!((scene_settings.elapsed_seconds - 6.0).abs() < 1e-4);
    }
}
