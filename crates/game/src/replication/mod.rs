use halcyon_sim::{CombatEvent, HeroAbilityEvent, ItemEvent, LifecycleEvent, ProgressionEvent};
pub(crate) mod compact;
pub(crate) mod hero_progress;
pub(crate) mod messages;
pub(crate) mod npc_attack;
pub(crate) mod npc_projectile;
pub(crate) mod result_frames;
pub(crate) mod slots;
pub(crate) mod structure_effects;

use crate::abilities::legacy::ringo;
use crate::modes::{aral, fold_blitz};
use crate::room::Room;
use crate::transport;
use halcyon_protocol::{Message, ce::KnownQueue};
use halcyon_sim::{ActorDeltaBatch, ActorIdentity, Entity, Event};
use messages::{snapshot, wire_id};
use std::collections::HashSet;

pub(crate) type Batch = Vec<Message>;

const VISIBILITY_STATE_NORMAL: u8 = 1;
const VISIBILITY_MASK_HIDDEN: u8 = 0;
const VISIBILITY_MASK_VISIBLE: u8 = 15;
const VISIBILITY_HOLD_TICKS: u64 = 10;

/// Closed replication mode vocabulary derived once per tick from queue and control state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplicationMode {
    /// Legacy dual-stream ARAL (`casual_aral` with Ringo facing, guard links, and respawn timers).
    AralLegacy,
    /// Single-player ARAL bots mode (`BattleRoyaleBotsSolo`) on solo dynamic slots.
    AralSolo,
    /// 3v3 Halcyon Fold or Blitz on solo control stream or dual-stream PvP.
    FoldBlitz,
    /// 5v5 Sovereign's Rise (native solo control stream or dual-stream PvP / Practice).
    FiveVFive,
}

/// Per-tick replication capabilities selected by [`ReplicationMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReplicationModeProfile {
    pub(crate) mode: ReplicationMode,
    pub(crate) control_stream: bool,
    pub(crate) uses_solo_slots: bool,
    pub(crate) native_solo_bot_paths: bool,
}

impl ReplicationModeProfile {
    /// Computes the active [`ReplicationModeProfile`] for `room` for the current tick.
    pub(crate) fn for_room(room: &Room) -> Self {
        let native_solo = room.solo_scene() && room.seats[0].control_world;
        if room.legacy_aral() {
            Self {
                mode: ReplicationMode::AralLegacy,
                control_stream: true,
                uses_solo_slots: false,
                native_solo_bot_paths: false,
            }
        } else if room.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo) {
            Self {
                mode: ReplicationMode::AralSolo,
                control_stream: native_solo,
                uses_solo_slots: true,
                native_solo_bot_paths: native_solo,
            }
        } else if fold_blitz::is_managed(room.known_queue) {
            Self {
                mode: ReplicationMode::FoldBlitz,
                control_stream: native_solo,
                uses_solo_slots: true,
                native_solo_bot_paths: native_solo,
            }
        } else {
            Self {
                mode: ReplicationMode::FiveVFive,
                control_stream: native_solo,
                uses_solo_slots: room.solo_scene(),
                native_solo_bot_paths: native_solo,
            }
        }
    }

    const fn uses_legacy_aral(self) -> bool {
        matches!(self.mode, ReplicationMode::AralLegacy)
    }
}

/// Returns true for non-own-team mobile and neutral actors whose client visibility
/// is toggled via `0x042B` (`Opcode::ModifyVisibility`). Own-team units and static
/// lane structures (`Tower`, `Crystal`, `Armory`) remain visible via their spawn masks.
pub(crate) fn uses_visibility_toggle(viewer_team: u8, entity: &Entity) -> bool {
    entity.team != viewer_team
        && matches!(
            entity.kind,
            halcyon_sim::Kind::Hero | halcyon_sim::Kind::Minion | halcyon_sim::Kind::Neutral
        )
}

pub(crate) fn actor_visibility_message(actor_id: u32, viewer_team: u8, visible: bool) -> Message {
    let mask = if visible {
        VISIBILITY_MASK_VISIBLE
    } else {
        VISIBILITY_MASK_HIDDEN
    };
    Message::actor_visibility(
        u32::from(wire_id(actor_id)),
        viewer_team + 1,
        VISIBILITY_STATE_NORMAL,
        [mask, 0],
    )
}

/// Official `0x043E ApplyBuffCompact` `Buff_Revealed` (`id=61`, `duration=0x4066 ≈ 2.2s`) frame.
pub(crate) fn attack_reveal_buff_message(actor_id: u32, instance: u32) -> Option<Message> {
    let wire = wire_id(actor_id);
    if wire == u16::MAX {
        return None;
    }
    let actor = u32::from(wire);
    halcyon_protocol::BuffApplication {
        prefix: halcyon_protocol::BuffPrefix {
            target: actor,
            source: actor,
            duration_bits: halcyon_sim::ATTACK_REVEAL_DURATION_BITS,
            instance,
            definition: halcyon_protocol::BuffDefinition::Revealed.as_raw(),
        },
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .ok()
}

struct ReplicationFrame<'a> {
    profile: ReplicationModeProfile,
    deltas: &'a ActorDeltaBatch,
    events: &'a [Event],
    attack_parities: &'a [bool],
    attack_reveals: &'a [(u32, u32)],
    fallen: HashSet<u32>,
    postgame: Option<u32>,
    facing_targets: [Option<u32>; aral::SEATS],
}

impl ReplicationFrame<'_> {
    fn is_born(&self, id: u32) -> bool {
        self.deltas.added.contains(&id)
    }

    fn was_moved(&self, id: u32) -> bool {
        if !self.deltas.moved.is_empty() {
            self.deltas.moved.contains(&id)
        } else {
            self.events
                .iter()
                .any(|ev| matches!(ev, Event::Lifecycle(LifecycleEvent::Move { id: moved, .. }) if *moved == id))
        }
    }
}

impl Room {
    /// Allocates an initial entity spawn declaration driven by `profile`.
    pub(crate) fn allocate_declaration_for_profile(
        &mut self,
        profile: ReplicationModeProfile,
        index: usize,
        team: u8,
        born: bool,
    ) -> Option<Message> {
        match profile.mode {
            ReplicationMode::FoldBlitz => {
                fold_blitz::allocate_declaration(self, index, profile.native_solo_bot_paths)
            }
            ReplicationMode::AralSolo => fold_blitz::allocate_aral_solo_declaration(self, index),
            ReplicationMode::AralLegacy => {
                let e = self.world.entities.view(index);
                self.aral_slots
                    .declaration(
                        &self.world,
                        e,
                        &self.picks,
                        self.data.as_deref(),
                        team,
                        born,
                    )
                    .map(|msg| crate::room::populate_hero_spawn(self, e, msg))
            }
            ReplicationMode::FiveVFive => {
                let e = self.world.entities.view(index);
                let decl = if profile.control_stream {
                    self.solo_slots.declaration_at(
                        &self.world,
                        e,
                        &self.picks,
                        self.data.as_deref(),
                        born,
                    )
                } else {
                    Some(
                        messages::hero_spawn_body(
                            Some(&self.world),
                            e,
                            &self.picks,
                            self.data.as_deref(),
                        )
                        .encode(),
                    )
                };
                decl.map(|msg| crate::room::populate_hero_spawn(self, e, msg))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn allocate_entity_declaration(
        &mut self,
        index: usize,
        team: u8,
        native_solo: bool,
        legacy_aral: bool,
        born: bool,
    ) -> Option<Message> {
        let mut profile = ReplicationModeProfile::for_room(self);
        if legacy_aral {
            profile.mode = ReplicationMode::AralLegacy;
            profile.control_stream = true;
        } else if matches!(profile.mode, ReplicationMode::FiveVFive) {
            profile.control_stream = native_solo;
            profile.native_solo_bot_paths = native_solo;
        } else {
            profile.native_solo_bot_paths = native_solo;
        }
        self.allocate_declaration_for_profile(profile, index, team, born)
    }

    pub(crate) fn drain_5v5_camp_messages(&mut self) -> (Batch, [Batch; 2]) {
        let mut obs = Vec::new();
        let mut teams: [Batch; 2] = [Vec::new(), Vec::new()];
        if !self.world.is_5v5_enabled() {
            return (obs, teams);
        }
        for t in self.world.take_5v5_camp_transitions() {
            let msg = Message::camp_visibility(
                t.actor_id,
                t.viewer_index,
                halcyon_protocol::CampVisibilityState::from_wire(t.state as u8),
            );
            match t.viewer_index {
                0 => obs.push(msg),
                1 => teams[0].push(msg),
                2 => teams[1].push(msg),
                _ => {}
            }
        }
        (obs, teams)
    }

    pub(crate) fn next_attack_parities(&mut self, events: &[Event]) -> Vec<bool> {
        let mut parities = Vec::with_capacity(events.len());
        for ev in events {
            let alt = match *ev {
                Event::Combat(CombatEvent::Attack { source, .. }) => {
                    let entry = self.attack_swing_parity.entry(source).or_insert(false);
                    let current = *entry;
                    *entry = !current;
                    current
                }
                _ => false,
            };
            parities.push(alt);
        }
        parities
    }

    pub(crate) fn next_attack_reveals(&mut self) -> Vec<(u32, u32)> {
        let mut reveals = Vec::new();
        for idx in 0..self.world.entities.len() {
            let e = self.world.entities.view(idx);
            if e.hp() > 0.0
                && self.world.attack_revealed_this_tick(idx)
                && wire_id(e.id) != u16::MAX
            {
                let instance = self.next_attack_reveal_buff_instance;
                self.next_attack_reveal_buff_instance =
                    if self.next_attack_reveal_buff_instance >= 1_000_000 {
                        100_000
                    } else {
                        self.next_attack_reveal_buff_instance + 1
                    };
                reveals.push((e.id, instance));
            }
        }
        reveals
    }

    #[cfg(test)]
    pub(crate) fn replicate(&mut self, events: &[Event]) {
        let _ = self.world.take_actor_deltas();
        let empty = ActorDeltaBatch::default();
        self.replicate_with_camps(events, &empty, &[Vec::new(), Vec::new()]);
    }

    #[cfg(test)]
    pub(crate) fn replicate_with_camps(
        &mut self,
        events: &[Event],
        actor_deltas: &ActorDeltaBatch,
        team_camps: &[Batch; 2],
    ) {
        let parities = self.next_attack_parities(events);
        let reveals = self.next_attack_reveals();
        self.replicate_with_camps_and_parities(
            events,
            actor_deltas,
            team_camps,
            &parities,
            &reveals,
        );
    }

    pub(crate) fn replicate_with_camps_and_parities(
        &mut self,
        events: &[Event],
        actor_deltas: &ActorDeltaBatch,
        team_camps: &[Batch; 2],
        attack_parities: &[bool],
        attack_reveals: &[(u32, u32)],
    ) {
        let fallen: HashSet<u32> = events
            .iter()
            .filter_map(|event| match event {
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) => Some(*id),
                _ => None,
            })
            .collect();
        let profile = ReplicationModeProfile::for_room(self);
        let postgame = result_frames::aral_lost_crystal(profile.uses_legacy_aral(), &self.world);
        let facing_targets = if profile.uses_legacy_aral() {
            self.ringo_attacks.observe(events, &self.world)
        } else {
            [None; aral::SEATS]
        };
        let frame = ReplicationFrame {
            profile,
            deltas: actor_deltas,
            events,
            attack_parities,
            attack_reveals,
            fallen,
            postgame,
            facing_targets,
        };
        for (team, camps) in team_camps.iter().enumerate() {
            self.replicate_team(team, &frame, camps);
        }
        if frame.profile.uses_solo_slots {
            for &id in &actor_deltas.removed {
                self.solo_slots.released(id);
            }
            for ev in events {
                if let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *ev {
                    self.solo_slots.released(id);
                }
            }
        }
    }

    fn replicate_team(&mut self, team: usize, frame: &ReplicationFrame<'_>, team_camps: &Batch) {
        let has_peers = self
            .seats
            .iter()
            .zip(&self.world.entities)
            .any(|(seat, actor)| usize::from(actor.team) == team && seat.gameplay_peer().is_some());
        if !has_peers {
            return;
        }
        let legacy_aral = frame.profile.uses_legacy_aral();
        let control_seats: Vec<usize> = if frame.profile.control_stream {
            self.seats
                .iter()
                .zip(&self.world.entities)
                .enumerate()
                .filter(|(_, (seat, actor))| {
                    usize::from(actor.team) == team
                        && seat.gameplay_peer().is_some()
                        && seat.peers[1].is_none()
                        && seat.preamble.confirmed()
                })
                .map(|(i, _)| i)
                .collect()
        } else {
            Vec::new()
        };
        let mut out = vec![];
        let mut per_seat_decls: Vec<(usize, Batch)> = control_seats
            .iter()
            .map(|&seat| (seat, Vec::new()))
            .collect();
        let mut newly_declared = HashSet::new();
        let mut guard_deaths = Vec::new();
        // Compute new team visibility into `self.next_visible[team]` without aliasing `self`.
        let mut current = std::mem::take(&mut self.next_visible[team]);
        current.clear();
        for idx in 0..self.world.entities.len() {
            let (id, hp, mut is_visible) = {
                let e = self.world.entities.view(idx);
                (
                    e.id,
                    e.hp(),
                    e.hp() > 0. && self.world.visible(team as u8, &e),
                )
            };
            if hp <= 0. {
                self.visibility_hold_until[team].remove(&id);
                continue;
            }
            if is_visible {
                self.visibility_hold_until[team].remove(&id);
            } else if self.visible[team].contains(&id)
                && uses_visibility_toggle(team as u8, &self.world.entities.view(idx))
            {
                let e = self.world.entities.view(idx);
                let stealthed = self.world.is_stealthed(idx);
                let hold_eligible = !stealthed
                    && !self.world.in_brush(e.position())
                    && self.world.any_ally_within_sight(team as u8, e.position());
                if hold_eligible {
                    let until = *self.visibility_hold_until[team]
                        .entry(id)
                        .or_insert(self.world.tick + VISIBILITY_HOLD_TICKS);
                    if self.world.tick < until {
                        is_visible = true;
                    }
                } else {
                    self.visibility_hold_until[team].remove(&id);
                }
            } else {
                self.visibility_hold_until[team].remove(&id);
            }
            if !is_visible {
                continue;
            }
            if !control_seats.is_empty() {
                let missing = control_seats
                    .iter()
                    .filter(|&&seat| !self.scene_views[seat].knows(id))
                    .count();
                if missing == 0 {
                    current.insert(id);
                    continue;
                }
                let Some(message) = self.allocate_declaration_for_profile(
                    frame.profile,
                    idx,
                    team as u8,
                    frame.is_born(id),
                ) else {
                    continue;
                };
                current.insert(id);
                let e = self.world.entities.view(idx);
                if missing == control_seats.len() {
                    newly_declared.insert(id);
                    out.push(message);
                    messages::append_inventory(&mut out, &self.world, e);
                } else {
                    for (seat, decls) in &mut per_seat_decls {
                        if !self.scene_views[*seat].knows(id) {
                            decls.push(message.clone());
                            messages::append_inventory(decls, &self.world, e);
                            if uses_visibility_toggle(team as u8, &e)
                                && self.visible[team].contains(&id)
                            {
                                decls.push(actor_visibility_message(id, team as u8, true));
                            }
                        }
                    }
                }
            } else {
                if !self.visible[team].contains(&id) {
                    let Some(message) = self.allocate_declaration_for_profile(
                        frame.profile,
                        idx,
                        team as u8,
                        frame.is_born(id),
                    ) else {
                        continue;
                    };
                    newly_declared.insert(id);
                    out.push(message);
                    messages::append_inventory(
                        &mut out,
                        &self.world,
                        self.world.entities.view(idx),
                    );
                }
                current.insert(id);
            }
        }
        self.solo_structure_snapshot.append(&mut out);
        for (seat, decls) in &mut per_seat_decls {
            if !decls.is_empty() {
                self.solo_structure_snapshot.append(decls);
                self.scene_views[*seat].declarations(decls);
            }
        }
        if !out.is_empty() {
            if !control_seats.is_empty() {
                for &seat in &control_seats {
                    self.scene_views[seat].declarations(&out);
                }
            } else {
                for (seat, (seat_state, actor)) in
                    self.seats.iter().zip(&self.world.entities).enumerate()
                {
                    if usize::from(actor.team) == team && seat_state.gameplay_peer().is_some() {
                        self.scene_views[seat].declarations(&out);
                    }
                }
            }
        }
        if frame.profile.native_solo_bot_paths
            && usize::from(self.world.entities[0].team) == team
            && self.seats[0].world_actor_written
            && self.seats[0].preamble.confirmed()
            && self.seats[0].peers[1].is_none()
        {
            self.scene_views[0].append_solo_bot_paths(
                &self.world,
                &self.world.entities.view(0),
                &current,
                frame.events,
                &mut out,
            );
        }
        let previous = &mut self.visible[team];
        let viewer_team = team as u8;
        for e in self.world.entities.iter_views() {
            if !uses_visibility_toggle(viewer_team, &e) {
                continue;
            }
            let was_visible = previous.contains(&e.id);
            let now_visible = current.contains(&e.id);
            let alive = e.lifecycle().alive;
            if !was_visible && now_visible {
                out.push(actor_visibility_message(e.id, viewer_team, true));
                if !newly_declared.contains(&e.id) && !frame.was_moved(e.id) {
                    let pos = e.position();
                    out.push(Message::position(wire_id(e.id), pos.x, pos.y));
                }
            } else if was_visible
                && !now_visible
                && alive
                && !frame.fallen.contains(&e.id)
                && !frame.deltas.removed.contains(&e.id)
            {
                out.push(actor_visibility_message(e.id, viewer_team, false));
            }
        }
        let use_delta_moved = !frame.deltas.moved.is_empty();
        if use_delta_moved {
            for &id in &frame.deltas.moved {
                if current.contains(&id)
                    && let Ok(idx) = self.world.entities.binary_search_by_key(&id, |e| e.id)
                {
                    let pos = self.world.entities.position(idx);
                    out.push(Message::position(wire_id(id), pos.x, pos.y));
                }
            }
        }
        let mut has_attack_release = false;
        for (ev_idx, ev) in frame.events.iter().enumerate() {
            if legacy_aral
                && ringo::append(&mut out, ev, |id| {
                    current.contains(&id) || frame.fallen.contains(&id) && previous.contains(&id)
                })
            {
                has_attack_release = true;
                continue;
            }
            let double_down_aral = legacy_aral
                && matches!(*ev, Event::Combat(CombatEvent::Attack { source, target }) if frame.events.iter().any(|e| {
                    matches!(e, Event::HeroAbility(HeroAbilityEvent::DoubleDown { source: s, attack_target: Some(t), .. }) if *s == source && *t == target)
                }));
            if !double_down_aral
                && let Some(m) = npc_attack::release(
                    &self.world,
                    ev,
                    frame.attack_parities.get(ev_idx).copied().unwrap_or(false),
                    |id| {
                        current.contains(&id)
                            || frame.fallen.contains(&id) && previous.contains(&id)
                    },
                )
            {
                out.push(m);
                has_attack_release = true;
                continue;
            }
            result_frames::append_postgame(&mut out, ev, frame.postgame);
            if hero_progress::append(&self.world, &mut out, ev, |id| {
                !newly_declared.contains(&id)
                    && (current.contains(&id)
                        || (frame.fallen.contains(&id) && previous.contains(&id)))
            }) {
                continue;
            }
            if let Event::Item(ItemEvent::Purchase(receipt)) = ev {
                if legacy_aral && newly_declared.contains(&receipt.actor) {
                    continue;
                }
                if current.contains(&receipt.actor)
                    || frame.fallen.contains(&receipt.actor) && previous.contains(&receipt.actor)
                {
                    messages::append_purchase(
                        &mut out,
                        &self.world,
                        receipt,
                        !newly_declared.contains(&receipt.actor),
                    );
                }
                continue;
            }
            if let Event::Progression(ProgressionEvent::GoldAward { id, amount }) = ev {
                if legacy_aral && newly_declared.contains(id) {
                    continue;
                }
                if current.contains(id) || frame.fallen.contains(id) && previous.contains(id) {
                    out.push(Message::entity_stat(wire_id(*id), *amount as f32, 6));
                }
                continue;
            }
            if let Event::Lifecycle(LifecycleEvent::Move { id, position }) = ev {
                if !use_delta_moved && current.contains(id) {
                    out.push(Message::position(wire_id(*id), position.x, position.y));
                }
            } else {
                let before = out.len();
                messages::append_combat(&mut out, ev, |actor| {
                    current.contains(&actor)
                        || (frame.fallen.contains(&actor) && previous.contains(&actor))
                });
                if legacy_aral && let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = ev {
                    let death_sent = out.len() != before;
                    if death_sent {
                        guard_deaths.extend(self.world.aral_structure_slot(*id));
                        aral::death::witness(
                            &mut self.dead_actors,
                            *id,
                            team as u8,
                            &self.seats,
                            &self.world,
                        );
                    }
                    let known_ally = previous.contains(id)
                        && self
                            .world
                            .entities
                            .binary_search_by_key(id, |actor| actor.id)
                            .ok()
                            .is_some_and(|idx| {
                                let actor = self.world.entities.view(idx);
                                let (kind, actor_team) = self
                                    .world
                                    .entities
                                    .component::<ActorIdentity>(idx)
                                    .map_or((actor.kind, actor.team), |ident| {
                                        (ident.kind, ident.team)
                                    });
                                kind == halcyon_sim::Kind::Hero && usize::from(actor_team) == team
                            });
                    if death_sent || known_ally {
                        messages::append_respawn_timer(&mut out, &self.world, *id);
                    }
                }
            }
        }
        for &(actor_id, instance) in frame.attack_reveals {
            if current.contains(&actor_id)
                && let Some(msg) = attack_reveal_buff_message(actor_id, instance)
            {
                out.push(msg);
            }
        }
        *previous = current;
        self.next_visible[team] = HashSet::new();
        if frame.profile.control_stream {
            if self.world.tick.is_multiple_of(10 * halcyon_sim::TICK_HZ) {
                out.push(messages::world_clock(self.world.tick));
            }
        } else if self.world.tick.is_multiple_of(20) {
            out.push(snapshot(&self.world, &self.players, &self.picks));
        }
        out.extend(team_camps.iter().cloned());
        for (seat, decls) in per_seat_decls {
            if !decls.is_empty()
                && let Some(peer) = self.seats[seat].gameplay_peer()
            {
                peer.send(transport::Delivery::Private(decls));
            }
        }
        if out.is_empty() {
            return;
        }
        let mut peers = self
            .seats
            .iter()
            .zip(&self.world.entities)
            .filter(|(_, actor)| usize::from(actor.team) == team)
            .filter_map(|(seat, _)| seat.gameplay_peer())
            .peekable();
        let Some(first) = peers.next() else {
            return;
        };
        if has_attack_release {
            npc_attack::deliver(
                out,
                &self.seats,
                &self.world,
                &mut self.scene_views,
                team,
                &frame.facing_targets,
            );
        } else if peers.peek().is_none() {
            first.send(transport::Delivery::Private(out));
        } else {
            let batch = transport::TeamBatch::new(out);
            for peer in std::iter::once(first).chain(peers) {
                peer.send(transport::Delivery::Team(batch.clone()));
            }
        }
        if !guard_deaths.is_empty() {
            for ((seat, hero), view) in self
                .seats
                .iter()
                .zip(&self.world.entities)
                .zip(&mut self.scene_views)
            {
                if usize::from(hero.team) != team
                    || !seat.world_actor_written
                    || !seat.preamble.confirmed()
                    || seat.peers[1].is_some()
                {
                    continue;
                }
                let Some(peer) = seat.gameplay_peer() else {
                    continue;
                };
                let mut updates = Batch::new();
                for &slot in &guard_deaths {
                    view.guard_death(slot, &mut updates);
                }
                if !updates.is_empty() {
                    peer.send(transport::Delivery::Private(updates));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Peer, host::manager::Rooms, transport::Delivery};
    use halcyon_sim::{Command, Kind, Position};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[tokio::test]
    async fn replication_mode_profile_and_multi_team_actor_delta_batch_survive_team0_early_exit() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 2, None);
        let id = Uuid::new_v4();
        let players: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                talent_levels: Vec::new(),
                match_id: id,
                players,
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: "3v3_pvp_casual".into(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_halcyon_fold().unwrap();
        let profile = ReplicationModeProfile::for_room(&room);
        assert_eq!(profile.mode, ReplicationMode::FoldBlitz);
        assert!(!profile.control_stream);
        assert!(profile.uses_solo_slots);

        let team1_seat = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        let team1_id = room.world.entities[team1_seat].id;
        let team1_wire = u32::from(wire_id(team1_id));

        // Attach a peer ONLY on team 1 so replicate_team(0, ..) hits !has_peers early exit.
        let (tx1, mut rx1) = mpsc::channel(64);
        room.seats[team1_seat].peers[1] = Some(Peer {
            generation: 1,
            tx: tx1,
            stalled: watch::channel(false).0,
        });

        let events0 = room.world.step();
        let deltas0 = room.world.take_actor_deltas();
        assert!(!deltas0.added.is_empty());
        room.replicate_with_camps(&events0, &deltas0, &[Vec::new(), Vec::new()]);
        let Delivery::Private(initial_t1) = rx1.try_recv().unwrap() else {
            panic!("expected single team-1 peer batch");
        };
        assert!(initial_t1.iter().any(|m| {
            m.is(crate::Opcode::HeroSpawn)
                && u32::from_be_bytes(m.body[8..12].try_into().unwrap()) == team1_wire
        }));

        // Step until wave spawns (added) and command team 1 hero to move (moved).
        for _ in 0..800 {
            if room
                .world
                .entities
                .iter_views()
                .any(|e| e.kind == Kind::Minion && e.team == 0)
            {
                break;
            }
            let ev = room.world.step();
            let d = room.world.take_actor_deltas();
            room.replicate_with_camps(&ev, &d, &[Vec::new(), Vec::new()]);
            while rx1.try_recv().is_ok() {}
        }
        let target_pos = {
            let hero = room.world.entities.view(team1_seat);
            Position {
                x: hero.position().x + 2.0,
                y: hero.position().y,
            }
        };
        room.world
            .command(team1_id, Command::MoveTo(target_pos))
            .unwrap();
        let move_events = room.world.step();
        let move_deltas = room.world.take_actor_deltas();
        assert!(
            move_deltas.moved.contains(&team1_id),
            "expected moved ActorDeltaBatch for team 1 hero"
        );
        room.replicate_with_camps(&move_events, &move_deltas, &[Vec::new(), Vec::new()]);
        let moved_batch: Vec<_> = std::iter::from_fn(|| rx1.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        assert!(
            moved_batch.iter().any(|m| {
                m.is(crate::Opcode::MoveToCorrection)
                    && u32::from_be_bytes(m.body[..4].try_into().unwrap()) == team1_wire
            }),
            "team 0 early exit must not drop ActorDeltaBatch::moved for team 1"
        );

        // Kill a declared dynamic minion near team 1 hero and verify removed delta frees solo_slots.
        let minion_idx = room
            .world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Minion && e.team == 0)
            .unwrap();
        let minion_id = room.world.entities[minion_idx].id;
        let position = room.world.entities.position(team1_seat);
        room.world.entities.set_position(minion_idx, position);
        room.world.entities.set_hp(minion_idx, 1.0);
        let reveal_ev = room.world.step();
        let reveal_deltas = room.world.take_actor_deltas();
        room.replicate_with_camps(&reveal_ev, &reveal_deltas, &[Vec::new(), Vec::new()]);
        assert!(room.solo_slots.assigned_dynamic(minion_id).is_some());

        room.world
            .command(team1_id, Command::Attack(minion_id))
            .unwrap();
        let mut saw_removed = false;
        for _ in 0..40 {
            let step_ev = room.world.step();
            let step_deltas = room.world.take_actor_deltas();
            if step_deltas.removed.contains(&minion_id) {
                saw_removed = true;
                room.replicate_with_camps(&step_ev, &step_deltas, &[Vec::new(), Vec::new()]);
                break;
            }
            room.replicate_with_camps(&step_ev, &step_deltas, &[Vec::new(), Vec::new()]);
        }
        assert!(
            saw_removed,
            "expected ActorDeltaBatch::removed for defeated minion"
        );
        assert_eq!(
            room.solo_slots.assigned_dynamic(minion_id),
            None,
            "removed ActorDeltaBatch must release solo_slots allocation even with team 0 early-exit"
        );
    }
}
