use super::actions::{player_actions, player_presence, surrender};
use super::tick_latency::TickLatency;
use crate::abilities;
use crate::abilities::legacy::ringo;
use crate::host::admin_views::{
    self, EventDetail, EventKind, RoomEndReason, RoomParticipant, RoomPhase, RoomSummary,
};
use crate::host::manager::now;
use crate::modes::{aral, draft_5v5, draft_preferences, fold_blitz, scene};
use crate::replication::slots::{actor_slots, point_move, tower_aggro};
use crate::replication::structure_effects;
use crate::replication::wire_buffs::{SharedWireBuffInstances, Viewer};
use crate::transport::{self, observer};
use chrono::{DateTime, Utc};
use halcyon_data::GameData;
use halcyon_protocol::ce::KnownQueue;
use halcyon_sim::ActorView;
use halcyon_sim::World;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::AtomicU64},
    time::Instant,
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

pub(crate) type Sink = mpsc::Sender<transport::Delivery>;

pub(crate) struct Peer {
    pub(crate) generation: u64,
    pub(crate) tx: Sink,
    pub(crate) stalled: watch::Sender<bool>,
    pub(crate) wire_buffs: SharedWireBuffInstances,
}

impl Peer {
    pub(crate) fn unavailable(&self) -> bool {
        *self.stalled.borrow() || self.tx.is_closed()
    }

    pub(crate) fn send(&self, batch: transport::Delivery) {
        let reservation = self
            .wire_buffs
            .reserve_for(Viewer::Peer(self.generation), batch.messages());
        if self
            .tx
            .try_send(batch.reserved_in(Some(reservation)))
            .is_err()
        {
            self.stalled.send_replace(true);
        }
    }
}

/// The snapshot may represent tick zero of an already running match.
/// Shared scenes continue to publish actor lifetimes while CE loads assets.
#[derive(Clone, Copy)]
pub(crate) struct RejoinSnapshot {
    pub(crate) tick: u64,
    pub(crate) stream_updates: bool,
}

#[derive(Default)]
pub(crate) struct Seat {
    pub(crate) last_hud: Option<Instant>,
    pub(crate) last_voice_line: Option<Instant>,
    pub(crate) used_aral_reroll: bool,
    pub(crate) presence: player_presence::Presence,
    pub(crate) action_receipts: player_actions::Receipts,
    pub(crate) locked: bool,
    pub(crate) draft_sync_sent: bool,
    /// This control connection has entered the shared Pure Blitz draft.
    pub(crate) draft_refreshed: bool,
    pub(crate) recommended_path: Option<halcyon_protocol::RecommendedBuildPath>,
    pub(crate) equipped_talent: Option<halcyon_protocol::EquippedTalent>,
    /// `0x0483` switched the equipped talent's effect off. Equipping any talent restores it.
    pub(crate) talent_invalidated: bool,
    pub(crate) active_talent_buff: Option<(u32, u16, u8)>,
    pub(crate) active_talent_stat_deltas: Vec<halcyon_protocol::AttributeChange>,
    pub(crate) next_talent_buff_seq: u32,
    pub(crate) aral_reorder_view: Option<aral::inventory::ProjectedSlots>,
    pub(crate) preamble: scene::Preamble,
    pub(crate) loading_roster_sent: bool,
    pub(crate) control_world: bool,
    pub(crate) scene_written: bool,
    pub(crate) rejoin: Option<RejoinSnapshot>,
    pub(crate) world_actor_written: bool,
    pub(crate) native_abilities: abilities::NativeAbilities,
    /// Original 044A aim for an accepted device, until the next tick flush.
    pub(crate) placement_requests: Vec<(u32, [u32; 3])>,
    pub(crate) peers: [Option<Peer>; 2],
    pub(crate) last: Option<DateTime<Utc>>,
    pub(crate) seen: [HashSet<u16>; 2],
}

impl Seat {
    pub(super) fn waiting_for_control_loading(&self) -> bool {
        !self.loading_roster_sent && self.peers[0].is_some() && self.peers[1].is_none()
    }

    // The snapshot enters the same FIFO under the room lock. A fresh
    // join waits for 046D, but a running ARAL or shared scene needs all
    // events between 0471 and 046D, even on a slow socket.
    fn streaming_rejoin(&self) -> bool {
        self.rejoin.is_some_and(|snapshot| snapshot.stream_updates)
    }

    pub(crate) fn control_events_ready(&self) -> bool {
        (self.world_actor_written && self.preamble.confirmed()) || self.streaming_rejoin()
    }

    pub(crate) fn scene_events_ready(&self) -> bool {
        self.peers[1].is_some() || self.control_events_ready()
    }

    pub(crate) fn gameplay_peer(&self) -> Option<&Peer> {
        self.peers[1].as_ref().or_else(|| {
            // Outbound only. Room::receive still requires 046D for input.
            self.peers[0]
                .as_ref()
                .filter(|_| self.preamble.confirmed() || self.streaming_rejoin())
        })
    }
}

fn default_talent_level(hero_type_id: u16, selection: halcyon_protocol::TalentSelection) -> u8 {
    use halcyon_protocol::TalentSelection;
    if halcyon_data::hero_talent_slot_is_reversed(hero_type_id) {
        match selection {
            TalentSelection::Slot0 => 5,
            TalentSelection::Slot1 | TalentSelection::Slot2 => 10,
            TalentSelection::NoTalent => 0,
        }
    } else {
        match selection {
            TalentSelection::Slot0 | TalentSelection::Slot1 => 10,
            TalentSelection::Slot2 => 5,
            TalentSelection::NoTalent => 0,
        }
    }
}

pub(crate) fn authorize_talent_level(
    room: &Room,
    seat: usize,
    hero_type_id: u16,
    selection: halcyon_protocol::TalentSelection,
) -> Option<u8> {
    use halcyon_protocol::TalentSelection;
    if !room.allows_talents() {
        return None;
    }
    if selection == TalentSelection::NoTalent {
        return Some(0);
    }
    if let Some(level) = room
        .talent_levels
        .get(seat)
        .and_then(|levels| levels.get(&hero_type_id))
    {
        return Some(level.get());
    }
    room.unlock_all_talents
        .then(|| default_talent_level(hero_type_id, selection))
}

/// Populate the native 03F3 talent catalogue. Solo c65272bb includes it
/// only in the opening declarations. No talent is equipped in this mode.
pub(crate) fn populate_hero_talents(
    room: &Room,
    entity: ActorView<'_>,
    body: &mut halcyon_protocol::HeroSpawnBody,
) {
    use halcyon_protocol::TalentSelection;
    let solo_opening = room.known_queue == Some(KnownQueue::SoloBots) && room.world.tick == 0;
    if (!room.talent_mode_enabled() && !solo_opening) || entity.kind != halcyon_sim::Kind::Hero {
        return;
    }
    let Some(seat_idx) = room.world.entities.iter().position(|e| e.id == entity.id) else {
        return;
    };
    let mut slots = Vec::with_capacity(3);
    for (wire_slot, sel) in [
        (0u8, TalentSelection::Slot0),
        (1u8, TalentSelection::Slot1),
        (2u8, TalentSelection::Slot2),
    ] {
        let Some(talent_id) =
            halcyon_sim::World::hero_talent_id(entity.type_id, wire_slot, room.data.as_deref())
        else {
            return;
        };
        let level = if solo_opening {
            if entity.bot {
                1
            } else {
                room.talent_levels
                    .get(seat_idx)
                    .and_then(|levels| levels.get(&entity.type_id))
                    .copied()
                    .map(std::num::NonZeroU8::get)
                    .unwrap_or_else(|| default_talent_level(entity.type_id, sel))
            }
        } else {
            authorize_talent_level(room, seat_idx, entity.type_id, sel).unwrap_or(0)
        };
        slots.push((
            halcyon_data::talent_component_hash(talent_id),
            u32::from(level),
            level > 0,
        ));
    }
    if !slots.iter().any(|s| s.2) {
        return;
    }
    if solo_opening {
        body.set_talents(&slots, None);
        return;
    }
    let equipped = room
        .seats
        .get(seat_idx)
        .and_then(|s| s.equipped_talent)
        .filter(|eq| eq.selection != TalentSelection::NoTalent && eq.level > 0)
        .and_then(|eq| {
            let wire_slot = eq.selection.slot()?;
            let tid = halcyon_sim::World::hero_talent_id(
                entity.type_id,
                wire_slot,
                room.data.as_deref(),
            )?;
            Some((
                halcyon_data::talent_component_hash(tid),
                u32::from(eq.level),
            ))
        });
    body.set_talents(&slots, equipped);
}

/// Populates `HeroSpawnBody` (`0x03F3`) combat KDA, CS, lifecycle/respawn, ability state,
/// and active talents for one hero declaration.
pub(crate) fn populate_hero_spawn_body(
    room: &Room,
    entity: ActorView<'_>,
    body: &mut halcyon_protocol::HeroSpawnBody,
) {
    if entity.kind != halcyon_sim::Kind::Hero {
        return;
    }
    crate::replication::messages::populate_hero_world_fields(Some(&room.world), entity, body);
    // Without a dynamic scene both the opening and respawn declarations
    // must name the fixed Rise or solo ARAL slot used by the live view.
    if body.slot == 0
        && (room.world.is_5v5_enabled()
            || room.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo))
        && let Some(slot) = room.hero_slot(&entity)
    {
        body.slot = slot;
    }
    if let Some(combat) = entity
        .id
        .checked_sub(1)
        .and_then(|idx| room.combat.get(idx as usize))
    {
        body.kills = combat.kills as f32;
        body.deaths = combat.deaths as f32;
        body.assists = room
            .world
            .player_score(entity.id)
            .map_or(0.0, |score| score.combat_counters.assists as f32);
    }
    populate_hero_talents(room, entity, body);
    if !room.legacy_aral() {
        return;
    }
    // The 42 original ARAL declarations all use a human controller and
    // team-only sight, including the opponents registered at their pads.
    body.selector = halcyon_protocol::HeroSpawnBody::HUMAN_SELECTOR;
    body.set_team_visibility();
    if room.world.tick == 0 {
        let team_slot = room
            .world
            .entities
            .iter()
            .take_while(|other| other.id != entity.id)
            .filter(|other| other.kind == halcyon_sim::Kind::Hero && other.team == entity.team)
            .count();
        if let Some(facing) = crate::modes::aral::spawn::pad_facing(entity.team, team_slot) {
            body.forward = facing;
        }
    }
}

/// Populates unified hero fields and talents on an encoded `0x03F3` hero spawn frame.
pub(crate) fn populate_hero_spawn(
    room: &Room,
    entity: ActorView<'_>,
    decl: crate::Message,
) -> crate::Message {
    if entity.kind == halcyon_sim::Kind::Hero
        && decl.is(crate::Opcode::HeroSpawn)
        && let Ok(mut body) = halcyon_protocol::HeroSpawnBody::read_body(&decl.body)
    {
        populate_hero_spawn_body(room, entity, &mut body);
        room.adjust_5v5_snapshot_bars(entity, &mut body);
        return body.encode();
    }
    decl
}

fn collect_passive_stat_deltas(
    bonus: halcyon_sim::TalentStatBonus,
) -> Vec<(halcyon_sim::NativeItemStat, u8, f32)> {
    use halcyon_sim::NativeItemStat;
    [
        (NativeItemStat::WeaponPower, 2, bonus.weapon_pct),
        (NativeItemStat::WeaponPower, 1, bonus.weapon_flat),
        (NativeItemStat::CrystalPower, 2, bonus.crystal_pct),
        (NativeItemStat::CrystalPower, 1, bonus.crystal_flat),
        (NativeItemStat::AttackSpeed, 1, bonus.attack_speed),
        (NativeItemStat::AttackRange, 1, bonus.attack_range),
        (NativeItemStat::Armor, 2, bonus.armor_pct),
        (NativeItemStat::Armor, 1, bonus.armor_flat),
        (NativeItemStat::Shield, 2, bonus.shield_pct),
        (NativeItemStat::Shield, 1, bonus.shield_flat),
        (NativeItemStat::MoveSpeedAmplifier, 2, bonus.move_speed_pct),
        (NativeItemStat::MoveSpeedFlat, 1, bonus.move_speed_flat),
        (NativeItemStat::CritChance, 1, bonus.crit_chance),
        (NativeItemStat::CritDamage, 1, bonus.crit_damage),
        (NativeItemStat::CooldownSpeed, 1, bonus.cooldown_accel),
        (NativeItemStat::ArmorPierce, 1, bonus.armor_pierce),
        (NativeItemStat::ShieldPierce, 1, bonus.shield_pierce),
        (NativeItemStat::Energy, 1, bonus.max_resource_bonus),
    ]
    .into_iter()
    .filter(|&(_, _, v)| v.is_finite() && v.abs() > 1e-4)
    .collect()
}

/// Emit `0x0445` cancel + negated `0x041c` for prior talent, then `0x043f` + `0x041c` for new talent.
pub(crate) fn apply_talent_wire_effects(
    room: &mut Room,
    seat: usize,
    hero_type_id: u16,
    wire_actor: u32,
    selection: halcyon_protocol::TalentSelection,
    level: u8,
    out: &mut Vec<crate::Message>,
) {
    use halcyon_protocol::{
        AttributeChange, BuffApplication, BuffChange, BuffMutation, TalentSelection,
    };
    if let Some((old_instance, _, _)) = room.seats[seat].active_talent_buff.take()
        && let Ok(cancel) = (BuffMutation {
            target: wire_actor,
            instance: old_instance,
            change: BuffChange::Cancel,
            padding: &[],
        })
        .to_message()
    {
        out.push(cancel);
    }
    for prior in room.seats[seat].active_talent_stat_deltas.drain(..) {
        out.push(
            AttributeChange {
                value: -prior.value,
                ..prior
            }
            .message(),
        );
    }
    if selection == TalentSelection::NoTalent {
        return;
    }
    let Some(nz_level) = std::num::NonZeroU8::new(level) else {
        return;
    };
    let Some(wire_slot) = selection.slot() else {
        return;
    };
    let talent_id =
        halcyon_sim::World::hero_talent_id(hero_type_id, wire_slot, room.data.as_deref());
    if let Some(def_id) = talent_id.and_then(halcyon_data::talent_buff_definition) {
        let seq = room.seats[seat].next_talent_buff_seq.wrapping_add(1).max(1);
        room.seats[seat].next_talent_buff_seq = seq;
        let instance = 0x7000_0000 | ((seat as u32) << 16) | (seq & 0xffff);
        if let Ok(msg) =
            BuffApplication::talent_extended(wire_actor, instance, def_id, level).to_message()
        {
            out.push(msg);
            room.seats[seat].active_talent_buff = Some((instance, def_id, level));
        }
    }
    if let Some(tid) = talent_id {
        let bonus = room.world.talent_passive_bonuses(tid, nz_level);
        use halcyon_protocol::BuffDefinition as Buff;
        // ARAL 00 (Mobile Bulwark) and 06 (The Reaper) carry the extended
        // buff handle. The passive bonuses on Alpha, Reim and SAW use -1.
        let source = room.seats[seat]
            .active_talent_buff
            .filter(|&(_, def, _)| {
                def == Buff::LyraTalentMobileBulwark.as_raw()
                    || def == Buff::BaptisteTalentTheReaper.as_raw()
            })
            .map_or(u32::MAX, |(instance, _, _)| instance);
        for (stat, layer, value) in collect_passive_stat_deltas(bonus) {
            let change = AttributeChange {
                actor: wire_actor,
                source,
                value,
                index: stat.wire_index(),
                layer,
                set_mode: 0,
            };
            out.push(change.message());
            room.seats[seat].active_talent_stat_deltas.push(change);
        }
    }
}

pub(crate) struct Pick {
    /// Account handle follows the seat through hero changes and swaps.
    pub(crate) handle: String,
    pub(crate) preferences: draft_preferences::Preferences,
    pub(crate) name: String,
    pub(crate) skin: u32,
    pub(crate) selected: bool,
    pub(crate) locked: bool,
}

impl Pick {
    pub(crate) fn select(&mut self, name: String, skin: u32) {
        self.name = name;
        self.skin = skin;
        self.selected = true;
        self.locked = false;
    }

    /// The compact player profile omits the suffix. Keep the internal hero
    /// key intact for template, skin, ability and draft lookups.
    pub(crate) fn bot_name(&self, full: bool) -> String {
        let label = match self.name.as_str() {
            "Hero009" => "Krul",
            "Hero010" => "Skaarf",
            "Hero016" => "Rona",
            "Sayoc" => "Taka",
            "Sanfeng" => "San Feng",
            key => key,
        };
        if full {
            format!("{label} Bot")
        } else {
            label.into()
        }
    }
}

#[derive(Clone, Copy, Default, serde::Serialize)]
pub(crate) struct Combat {
    pub(crate) kills: u32,
    pub(crate) deaths: u32,
    pub(crate) damage: f64,
    pub(crate) healing: f64,
}

#[derive(PartialEq, Eq)]
pub(crate) struct FederationOrigin {
    pub(crate) pool: Uuid,
    pub(crate) homes: Vec<Uuid>,
}

pub(crate) struct Room {
    pub(crate) free_aral_reroll: bool,
    pub(crate) unlock_all_talents: bool,
    pub(crate) federation: Option<FederationOrigin>,
    pub(crate) draft_5v5: Option<draft_5v5::Draft5v5>,
    pub(crate) practice: crate::modes::practice::PracticeState,
    pub(crate) fun_mode: crate::modes::fun_modes::FunModeState,
    pub(crate) camp_markers: crate::replication::camp_markers::CampMarkers,
    pub(crate) scene_views: Vec<tower_aggro::View>,
    pub(crate) rise_pulses:
        tower_aggro::HeroWitnesses<crate::modes::scene::spawn_stage::RisePulses>,
    pub(crate) ability_wire: abilities::AbilityWireState,
    pub(crate) ringo_attacks: ringo::AttackHistory,
    pub(crate) solo_slots: actor_slots::ActorSlots,
    pub(crate) solo_structure_snapshot: structure_effects::SoloSnapshot,
    pub(crate) aral_slots: aral::spawn::WaveSlots,
    pub(crate) dead_actors: Vec<aral::death::Pending>,
    pub(crate) aral_announcements: aral::announcements::Announcements,
    pub(crate) surrender: [surrender::Ballot; 2],
    pub(crate) visible: [HashSet<u32>; 2],
    pub(crate) next_visible: [HashSet<u32>; 2],
    pub(crate) actor_shields: [HashMap<u32, halcyon_sim::ActorShieldState>; 2],
    pub(crate) visibility_rows: [HashMap<(u32, u8), crate::replication::VisibilityRow>; 2],
    pub(crate) visibility_hold_until: [HashMap<u32, u64>; 2],
    pub(crate) attack_swing_parity: HashMap<u32, bool>,
    pub(crate) next_combat_buff_instance: std::sync::atomic::AtomicU32,
    pub(crate) projectile_trace: Option<tokio::sync::broadcast::Sender<crate::ProjectileFrame>>,
    pub(crate) wire_buff_instances: SharedWireBuffInstances,
    /// Requested sales already sent, until the next tick publishes their events.
    pub(crate) announced_sales: Vec<crate::modes::aral::item_actions::AnnouncedSale>,
    pub(crate) replay_bytes: Arc<AtomicU64>,
    pub(crate) replay_keyframe: Option<crate::transport::recording::keyframe::Snapshot>,
    pub(crate) replay_effects: crate::transport::recording::keyframe::SharedEffects,
    pub(crate) observers: HashMap<Uuid, observer::Observer>,
    pub(crate) latency: TickLatency,
    pub(crate) admitted: bool,
    pub(crate) admission_ready: watch::Sender<bool>,
    pub(crate) data: Option<Arc<GameData>>,
    pub(crate) picks: Vec<Pick>,
    pub(crate) id: Uuid,
    pub(crate) address: String,
    pub(crate) queue: String,
    pub(crate) known_queue: Option<KnownQueue>,
    pub(crate) difficulty: Option<halcyon_data::BotDifficulty>,
    pub(crate) players: Vec<Uuid>,
    pub(crate) requested_teams: Vec<u8>,
    pub(crate) talent_levels: Vec<halcyon_data::TalentLevels>,
    pub(crate) combat: [Combat; 10],
    pub(crate) catalog: Arc<[[u8; 32]]>,
    pub(crate) seats: Vec<Seat>,
    pub(crate) world: World,
    pub(crate) phase: RoomPhase,
    pub(crate) created: DateTime<Utc>,
    pub(crate) since: DateTime<Utc>,
    pub(crate) ended: Option<DateTime<Utc>>,
    pub(crate) reason: Option<RoomEndReason>,
    pub(crate) dodgers: Vec<Uuid>,
    pub(crate) tutorial_paused: bool,
    pub(crate) termination: Option<admin_views::Termination>,
    pub(crate) events: Vec<admin_views::RoomEvent>,
    pub(crate) stop: watch::Sender<bool>,
    pub(crate) settled: watch::Sender<bool>,
    pub(crate) generation: u64,
    pub(crate) last_active: Instant,
    pub(crate) phase_start: Instant,
    pub(crate) last_roster: Instant,
    pub(crate) last_readiness: Instant,
}

impl Room {
    pub(crate) fn event(&mut self, kind: EventKind, message: &str, detail: EventDetail) {
        match &detail {
            EventDetail::Connection {
                channel,
                generation,
                opcode,
                ..
            } => {
                tracing::debug!(room=%self.id,?kind,message,?channel,generation,?opcode,"room event")
            }
            EventDetail::Action { opcode, .. } => {
                tracing::debug!(room=%self.id,?kind,message,?opcode,"room event")
            }
            _ => tracing::debug!(room=%self.id,?kind,message,"room event"),
        }
        self.events.push(admin_views::RoomEvent {
            seq: self.events.len() + 1,
            kind,
            message: message.into(),
            at: now(),
            detail,
        });
    }

    pub(crate) fn phase(&mut self, phase: RoomPhase) {
        if self.phase != phase {
            self.phase = phase;
            self.phase_start = Instant::now();
            if phase == RoomPhase::Loading {
                self.last_readiness = self.phase_start;
            }
            self.since = Utc::now();
            self.event(
                EventKind::PhaseChanged,
                phase.as_str(),
                EventDetail::Phase {},
            );
        }
    }

    pub(crate) fn view(&self, detail: bool) -> RoomSummary {
        let participants = detail.then(|| {
            (0..self.picks.len())
                .map(|slot| {
                    let s = self.seats.get(slot);
                    RoomParticipant {
                        slot,
                        team: self.world.entities[slot].team,
                        player_id: self.players.get(slot).copied(),
                        home_instance_id: self
                            .federation
                            .as_ref()
                            .and_then(|f| f.homes.get(slot))
                            .copied(),
                        bot_profile: s.is_none().then_some("lane-v1"),
                        display_name: if s.is_some() {
                            self.picks[slot].handle.clone()
                        } else {
                            self.picks[slot].bot_name(true)
                        },
                        hero: self.picks[slot].name.clone(),
                        locked: s.is_none_or(|s| s.locked),
                        control_connected: s.is_some_and(|s| s.peers[0].is_some()),
                        game_connected: (!self.legacy_aral() || self.phase == RoomPhase::Running)
                            && s.is_some_and(|s| s.gameplay_peer().is_some()),
                        last_event_at: s.and_then(|s| s.last).map(|x| x.to_rfc3339()),
                    }
                })
                .collect()
        });
        RoomSummary {
            id: self.id,
            queue: self.queue.clone(),
            phase: self.phase,
            created_at: self.created.to_rfc3339(),
            phase_since: self.since.to_rfc3339(),
            ended_at: self.ended.map(|x| x.to_rfc3339()),
            end_reason: self.reason.map(RoomEndReason::as_str),
            human_players: self.players.len(),
            bot_players: self.picks.len() - self.players.len(),
            pool_id: self.federation.as_ref().map(|f| f.pool),
            tick_latency: self.latency.report(),
            difficulty: self.difficulty,
            participants,
        }
    }

    pub(crate) fn legacy_aral(&self) -> bool {
        self.known_queue == Some(KnownQueue::CasualAral)
    }

    pub(crate) fn solo_scene(&self) -> bool {
        self.players.len() == 1 && self.known_queue.is_some_and(KnownQueue::is_single_human)
    }

    /// CE supports playing on the original authenticated stream or opening a
    /// separate data stream. Decide before draft, even if Rise is installed
    /// only after the last player locks a hero.
    pub(crate) fn shared_rise_scene(&self) -> bool {
        self.known_queue.is_some_and(|q| {
            matches!(
                q.mode(),
                halcyon_types::NativeMode::CasualFive
                    | halcyon_types::NativeMode::RankedFive
                    | halcyon_types::NativeMode::CoopBots
                    | halcyon_types::NativeMode::Private
                    | halcyon_types::NativeMode::PrivateBots
                    | halcyon_types::NativeMode::PrivateDraft
                    | halcyon_types::NativeMode::OneForAll
                    | halcyon_types::NativeMode::Aram
                    | halcyon_types::NativeMode::Bravery
            )
        })
    }

    pub(crate) fn shared_scene(&self) -> bool {
        self.shared_rise_scene() || (!self.solo_scene() && fold_blitz::is_managed(self.known_queue))
    }

    /// Ranked drafts broadcast their own transition. Blind Fold and Blitz
    /// both stay on the post-lock roster until the loading countdown expires.
    pub(crate) fn shared_countdown(&self) -> bool {
        self.draft_5v5.is_none() && self.shared_scene()
    }

    pub(crate) fn pvp_blitz_scene(&self) -> bool {
        !self.solo_scene() && fold_blitz::is_blitz(self.known_queue)
    }

    pub(crate) fn standard_blitz_pvp(&self) -> bool {
        self.pvp_blitz_scene() && self.is_standard_blitz()
    }

    pub(crate) fn is_standard_blitz(&self) -> bool {
        self.world
            .blitz_state()
            .is_some_and(|blitz| blitz.variant == halcyon_sim::map_blitz::BlitzVariant::Standard)
    }

    pub(crate) fn allows_talents(&self) -> bool {
        self.known_queue != Some(KnownQueue::BlitzPvpPure)
    }

    pub(crate) fn talent_mode_enabled(&self) -> bool {
        self.allows_talents()
            && (fold_blitz::is_blitz(self.known_queue)
                || self.legacy_aral()
                || matches!(
                    self.known_queue,
                    Some(KnownQueue::BattleRoyaleBotsSolo | KnownQueue::Practice)
                ))
    }

    pub(crate) fn is_practice_or_tutorial(&self) -> bool {
        if self.known_queue.is_some_and(|q| {
            matches!(
                q.mode(),
                halcyon_types::NativeMode::Practice | halcyon_types::NativeMode::Tutorial
            )
        }) {
            return true;
        }
        let lower = self.queue.to_ascii_lowercase();
        lower.contains("tutorial") || lower.contains("practice")
    }

    pub(crate) fn tracks_absences(&self) -> bool {
        self.players.len() > 1 && !self.is_practice_or_tutorial()
    }

    /// Rewind a Rise declaration to the bars its live stream has reached. The
    /// reader still receives the release debit and the entire next 1 Hz credit,
    /// including ticks from before the snapshot.
    pub(crate) fn adjust_5v5_snapshot_bars(
        &self,
        actor: ActorView<'_>,
        body: &mut halcyon_protocol::HeroSpawnBody,
    ) {
        if !self.world.is_5v5_enabled()
            && !self
                .known_queue
                .is_some_and(|queue| queue.mode().is_halcyon_fold())
        {
            return;
        }
        let entities = &self.world.entities;
        let Some(index) = entities.gameplay_index(actor.id) else {
            return;
        };
        if actor.hp() > 0. {
            body.hp = (body.hp - entities.pending_hp_regen(index)).max(0.01_f32.min(body.hp));
        }
        body.energy = (body.energy
            + self.ability_wire.deferred_energy(actor.id)
            + self.world.pending_cast_energy(actor.id)
            - entities.pending_energy_regen(index))
        .clamp(0., actor.max_energy());
    }

    pub(crate) fn hero_slot(&self, actor: &halcyon_sim::Entity) -> Option<u8> {
        if self.legacy_aral() || self.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo) {
            point_move::aral_slot(actor)
        } else if fold_blitz::is_managed(self.known_queue) {
            fold_blitz::hero_slot(actor)
        } else {
            self.solo_slots.fixed(actor)
        }
    }
}
