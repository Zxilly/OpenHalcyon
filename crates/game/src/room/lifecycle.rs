use super::actions::surrender;
use super::state::{Peer, Room, Seat, Sink};
use crate::host::admin_views::{self, Channel, EventDetail, EventKind, RoomEndReason, RoomPhase};
use crate::modes::{aral, draft_5v5::DraftTimeoutOutcome, fold_blitz, scene};
use crate::replication::{
    self,
    messages::{self, snapshot},
    result_frames,
    slots::{actor_slots, point_move},
};
use crate::transport::{self, reconnect};
use chrono::Utc;
use halcyon_protocol::{Message, Opcode, ce::KnownQueue};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use uuid::Uuid;

const LOADING_COUNTDOWN: Duration = Duration::from_secs(7);
const READINESS_INTERVAL: Duration = Duration::from_secs(1);
// A matched_partners reply may be the last state CE sees before its
// allocation poll. Bound the wait for seats which never connect.
const INITIAL_DRAFT_GRACE: Duration = Duration::from_secs(80);

impl Room {
    /// A native control stream waits for the post-lock countdown. A seat
    /// which has already opened a data channel has its own scene header.
    pub(super) fn advance_control_loading(&mut self) {
        if self.phase != RoomPhase::Loading
            || self.phase_start.elapsed() < LOADING_COUNTDOWN
            || !self.seats.iter().any(Seat::waiting_for_control_loading)
        {
            return;
        }
        let opening = scene::begin_loading(self);
        for seat in &mut self.seats {
            if seat.waiting_for_control_loading()
                && let Some(peer) = &seat.peers[0]
            {
                peer.send(transport::Delivery::Private(opening.clone()));
                seat.loading_roster_sent = true;
            }
        }
    }

    pub(crate) fn aral_remaining(&self) -> f32 {
        (aral::DRAFT_SECONDS - self.phase_start.elapsed().as_secs_f32()).max(0.)
    }

    pub(super) fn start_control_world(&mut self) {
        if self.phase != RoomPhase::Loading
            || !self
                .seats
                .iter()
                .all(|seat| seat.preamble.confirmed() && seat.peers[0].is_some())
        {
            return;
        }
        // Every control stream has completed the same pristine ARAL opening.
        // Mark only currently visible actors to retain normal team visibility.
        for (team, visible) in self.visible.iter_mut().enumerate() {
            visible.extend(self.world.entities.iter_views().filter_map(|actor| {
                (actor.hp() > 0.0 && self.world.visible(team as u8, &actor)).then_some(actor.id)
            }));
        }
        let mut records = self.recommended_paths(None);
        records.push(messages::world_clock(self.world.tick));
        aral::inventory::append_starters(self, &mut records);
        records.push(halcyon_protocol::StartMatchBody.encode());
        if self.legacy_aral() {
            let loading = aral::shop::loading_ticks(self);
            self.world.set_aral_income_phase(loading);
            let start = records.len();
            aral::match_started(&mut self.world, &mut records);
            for view in &mut self.scene_views {
                for message in &records[start..] {
                    crate::replication::caine::observe_empty(view, message);
                }
                view.mirror
                    .observe_batch(&records[start..], self.world.tick);
            }
        }
        let marker = transport::TeamBatch::new(records);
        for peer in self.seats.iter().filter_map(Seat::gameplay_peer) {
            peer.send(transport::Delivery::Team(marker.clone()));
        }
        self.phase(RoomPhase::Running);
    }

    pub(super) fn start_shared_world(&mut self, echo_seat: Option<usize>) -> Vec<Message> {
        if !self.shared_scene()
            || self.phase != RoomPhase::Loading
            || !self.seats.iter().all(|seat| seat.gameplay_peer().is_some())
        {
            return Vec::new();
        }
        let mut records = Vec::new();
        if echo_seat.is_none() {
            // A second socket completed this mixed room. Its data header
            // replaces the final control-channel 046D for that seat.
            let dismiss = Message::known(crate::Opcode::SceneLoadedDismiss, [0]);
            records.extend([
                dismiss.clone(),
                messages::world_clock(self.world.tick),
                dismiss,
            ]);
        }
        aral::inventory::append_starters(self, &mut records);
        records.push(halcyon_protocol::StartMatchBody.encode());
        scene::hero_passives::match_started(self, &mut records);
        let marker = transport::TeamBatch::new(records.clone());
        for (index, seat) in self.seats.iter().enumerate() {
            if echo_seat != Some(index)
                && seat.control_world
                && let Some(peer) = seat.gameplay_peer()
            {
                peer.send(transport::Delivery::Team(marker.clone()));
            }
        }
        self.phase(RoomPhase::Running);
        records
    }

    fn publish_aral_readiness(&mut self) {
        if self.last_readiness.elapsed() < READINESS_INTERVAL {
            return;
        }
        self.last_readiness = Instant::now();
        let table = transport::TeamBatch::new(vec![scene::readiness_table(self)]);
        for seat in &self.seats {
            if seat.preamble.scene_requested()
                && let Some(peer) = &seat.peers[0]
            {
                peer.send(transport::Delivery::Team(table.clone()));
            }
        }
    }

    pub(super) fn aral_progress(&mut self) {
        let all_connected = self.seats.iter().all(|seat| seat.peers[0].is_some());
        match self.phase {
            RoomPhase::HeroSelect if all_connected && self.aral_remaining() <= 0. => {
                for (seat, pick) in self.seats.iter_mut().zip(&mut self.picks) {
                    seat.locked = true;
                    pick.selected = true;
                    pick.locked = true;
                }
                let mut opening = vec![aral::roster(self, 0., false)];
                opening.extend(scene::begin_loading(self));
                let opening = transport::TeamBatch::new(opening);
                for seat in &mut self.seats {
                    if let Some(peer) = &seat.peers[0] {
                        peer.send(transport::Delivery::Team(opening.clone()));
                        seat.loading_roster_sent = true;
                    }
                }
                self.phase(RoomPhase::Loading);
            }
            RoomPhase::Loading => {
                if all_connected {
                    aral::shop::refresh_loading(self);
                    self.start_control_world();
                }
                if self.phase == RoomPhase::Loading {
                    self.publish_aral_readiness();
                }
            }
            _ => {}
        }
    }

    pub(crate) fn attach(
        &mut self,
        uuid: Uuid,
        tx: Sink,
        stalled: watch::Sender<bool>,
    ) -> Option<(usize, usize, u64, replication::Batch)> {
        let idx = self.players.iter().position(|p| *p == uuid)?;
        if matches!(self.phase, RoomPhase::Ending | RoomPhase::Ended) || self.events.len() >= 4096 {
            return None;
        }
        // A locked seat can open its data connection while other humans are still selecting.
        let legacy_aral = self.legacy_aral();
        let game = !legacy_aral
            && !self.seats[idx].control_world
            && self.seats[idx].locked
            && self.seats[idx].peers[1]
                .as_ref()
                .is_none_or(Peer::unavailable)
            && (self.seats[idx].peers[0].is_some() || self.phase == RoomPhase::Running);
        let ch = usize::from(game);
        if let Some(existing) = &self.seats[idx].peers[ch] {
            if existing.unavailable() {
                let generation = existing.generation;
                self.detach(idx, ch, generation);
            } else {
                return None;
            }
        }
        self.last_active = Instant::now();
        self.generation += 1;
        if game {
            let _ = fold_blitz::prepare_world(self);
            // The reconnect snapshot represents precisely this simulation tick.
            let team = self.world.entities[idx].team;
            let visible = &mut self.visible[usize::from(team)];
            visible.clear();
            visible.extend(
                self.world
                    .entities
                    .iter_views()
                    .filter(|e| e.hp() > 0. && self.world.visible(team, e))
                    .map(|e| e.id),
            );
        } else {
            self.seats[idx].loading_roster_sent = false;
            self.seats[idx].scene_written = false;
            self.seats[idx].rejoin = None;
            self.seats[idx].world_actor_written = false;
            self.seats[idx].aral_reorder_view = None;
            // A committed action can finish after reconnect, but a private
            // confirmation belongs to the connection that requested it.
            self.seats[idx].native_abilities.catalog_cast = None;
            // Observed shop visits can outlive the connection that saw them.
            let respawns = std::mem::take(&mut self.scene_views[idx].rise_shop_respawns);
            let shop_visits = std::mem::take(&mut self.scene_views[idx].rise_shop_refresh);
            let aral_shop = std::mem::take(&mut self.scene_views[idx].aral_shop);
            self.scene_views[idx] = Default::default();
            self.scene_views[idx].rise_shop_respawns = respawns;
            self.scene_views[idx].rise_shop_refresh = shop_visits;
            self.scene_views[idx].aral_shop = aral_shop;
            self.seats[idx].draft_sync_sent = false;
            self.seats[idx].draft_refreshed = false;
            self.seats[idx].preamble = Default::default();
        }
        self.seats[idx].seen[ch].clear();
        self.seats[idx].peers[ch] = Some(Peer {
            generation: self.generation,
            tx,
            stalled,
            wire_buffs: self.wire_buff_instances.clone(),
        });
        let first_registration = self.seats[idx].last.is_none();
        self.seats[idx].last = Some(Utc::now());
        if self.phase == RoomPhase::Allocated {
            self.phase(RoomPhase::HeroSelect);
            if let Some(d) = &mut self.draft_5v5 {
                d.step_started = self.phase_start;
            }
        }
        // Only the initial turn shares the phase clock. Starting a new
        // turn or reattaching a seat must never reset a running clock.
        if first_registration
            && self.phase == RoomPhase::HeroSelect
            && self.seats.iter().all(|seat| seat.last.is_some())
            && let Some(draft) = self.draft_5v5.as_mut()
            && draft.step_started == self.phase_start
        {
            draft.step_started = Instant::now();
        }
        self.event(
            EventKind::Connection,
            "Authenticated",
            EventDetail::Connection {
                player_id: uuid,
                channel: Channel::for_game(game),
                generation: Some(self.generation),
                opcode: None,
            },
        );
        let control_rejoin = reconnect::is_control_rejoin(self, idx, game);
        let mut batch = if control_rejoin {
            // A fresh control stream has never received the seat and world mode.
            self.seats[idx].loading_roster_sent = true;
            reconnect::control_rejoin_batch(self, idx)
        } else if legacy_aral {
            aral::setup(
                self,
                idx,
                if self.phase == RoomPhase::Running {
                    0.
                } else {
                    self.aral_remaining()
                },
            )
        } else if game {
            let mut header = messages::world_header_at(
                &self.world,
                &self.players,
                &self.picks,
                &self.queue,
                idx,
                self.difficulty,
            );
            reconnect::populate_world_header(
                &mut header,
                &self.world.entities.view(idx),
                &self.picks[idx],
            );
            header
        } else {
            let mut out = messages::setup_with_difficulty(
                &self.world,
                &self.players,
                &self.catalog,
                idx,
                &self.queue,
                &self.picks,
                self.difficulty,
            );
            if let Some(d) = self.draft_5v5.as_ref().filter(|d| d.is_ranked()) {
                out.push(d.ranked_packet(&self.world, &self.picks).encode());
            }
            out
        };
        if !game
            && !control_rejoin
            && !self.solo_scene()
            && matches!(self.phase, RoomPhase::Loading | RoomPhase::Running)
            && (legacy_aral
                || self.draft_5v5.is_some()
                || self.shared_countdown()
                    && (self.phase == RoomPhase::Running
                        || self.phase_start.elapsed() >= LOADING_COUNTDOWN))
        {
            self.seats[idx].loading_roster_sent = true;
            batch.extend(scene::begin_loading(self));
        }
        if game {
            let team = self.world.entities[idx].team;
            if fold_blitz::is_managed(self.known_queue) {
                let declared = fold_blitz::append_opening(self, Some(team), false, &mut batch);
                if self.is_standard_blitz() && self.phase == RoomPhase::Loading {
                    // The dual data connection receives its opening in one batch.
                    aral::inventory::append_starters(self, &mut batch);
                }
                scene::spawn_common::sync_opening_visibility(
                    self,
                    team,
                    Some(&declared),
                    &mut batch,
                );
            } else if self.shared_rise_scene() && self.world.is_5v5_enabled() {
                batch = scene::rise_declarations(self, idx, batch);
            } else {
                batch.extend(self.spawn_view(Some(team)));
            }
            if self.world.tick > 0 || self.phase == RoomPhase::Running {
                crate::abilities::cooldowns::resume_starters(&self.world, idx, &mut batch);
                self.ability_wire
                    .append_reconnect_frames(&self.world, team, &mut batch);
            } else {
                // The data header replaces the control stream's StartMatch.
                scene::hero_passives::match_started(self, &mut batch);
            }
            self.scene_views[idx] = crate::replication::slots::tower_aggro::View::default();
            self.scene_views[idx].restore_scene(&self.world, &batch);
            if self.world.tick > 0 && self.legacy_aral() {
                self.scene_views[idx].mirror.mask_aral_roster(team);
            }
            for (actor_idx, actor) in self.world.entities.iter_views().enumerate() {
                if actor.kind != halcyon_sim::Kind::Hero
                    || !self.scene_views[idx].knows(actor.id)
                    || !self.visible[usize::from(team)].contains(&actor.id)
                {
                    continue;
                }
                replication::append_special_hero_visibility(
                    &mut batch,
                    &self.world,
                    actor_idx,
                    actor,
                    team,
                );
            }
            let ready_for_5v5 =
                self.world.is_5v5_enabled()
                    && self.phase == RoomPhase::Loading
                    && self.seats.iter().enumerate().all(|(seat_idx, s)| {
                        self.world.entities[seat_idx].bot || s.peers[1].is_some()
                    });
            if self.seats.iter().all(|s| s.peers[1].is_some()) || ready_for_5v5 {
                self.phase(RoomPhase::Running);
            } else {
                self.start_shared_world(None);
            }
        }
        if legacy_aral && first_registration && self.phase == RoomPhase::HeroSelect {
            scene::announce_aral_registration(self, idx);
        }
        Some((idx, ch, self.generation, batch))
    }

    pub(crate) fn spawn_view(&self, team: Option<u8>) -> replication::Batch {
        let (mut out, statuses) = self.spawn_declarations(team);
        statuses.append(&self.world, &self.ability_wire, &mut out);
        out
    }

    /// Observer scenes assign their own slots before restoring statuses.
    pub(crate) fn spawn_declarations(
        &self,
        team: Option<u8>,
    ) -> (replication::Batch, replication::mirror::StatusSnapshot) {
        let mut statuses = crate::replication::mirror::StatusSnapshot::default();
        if fold_blitz::is_managed(self.known_queue) {
            let mut out = Vec::new();
            fold_blitz::append_opening_snapshot(self, team, false, &mut out);
            return (out, statuses);
        }
        let mut out = vec![];
        let reconnect = self.world.tick > 0;
        let deferred_status = reconnect && self.legacy_aral();
        for e in self.world.entities.iter_views() {
            let is_hero = e.kind == halcyon_sim::Kind::Hero;
            let visible = e.hp() > 0.0 && team.is_none_or(|t| self.world.visible(t, &e));
            if deferred_status
                && matches!(
                    e.kind,
                    halcyon_sim::Kind::Tower | halcyon_sim::Kind::Crystal
                )
            {
                if let Some(declaration) = aral::spawn::structure(&self.world, e) {
                    out.push(declaration);
                    if visible {
                        statuses.declare(e.id);
                    }
                }
                continue;
            }
            if !(visible || reconnect && is_hero) {
                continue;
            }
            let decl = if reconnect && is_hero && self.legacy_aral() {
                let hidden = team.is_some_and(|side| side != e.team && !visible);
                let Some(body) = aral::spawn::roster_hero(self, e, hidden) else {
                    continue;
                };
                body.encode()
            } else {
                let mut body = point_move::full_spawn_body(
                    &self.world,
                    e,
                    &self.picks,
                    self.data.as_deref(),
                    self.legacy_aral(),
                );
                crate::room::populate_hero_spawn_body(self, e, &mut body);
                if reconnect && is_hero {
                    self.adjust_5v5_snapshot_bars(e, &mut body);
                    body.set_team_visibility();
                }
                body.encode()
            };
            out.push(decl);
            if deferred_status && !visible && team.is_some_and(|t| t != e.team) {
                messages::append_hero_snapshot_for(
                    &mut out,
                    &self.world,
                    e,
                    messages::HeroSnapshot::MaskedAralClient,
                );
            } else {
                messages::append_hero_snapshot(&mut out, &self.world, e);
            }
            if deferred_status && visible {
                statuses.declare(e.id);
            }
            if is_hero {
                if !reconnect {
                    let before = out.len();
                    crate::abilities::cooldowns::opening(
                        &mut out,
                        &e,
                        halcyon_protocol::ce::NativeMode::SoloBots,
                    );
                    if out.len() == before {
                        crate::abilities::cooldowns::opening(
                            &mut out,
                            &e,
                            halcyon_protocol::ce::NativeMode::Aral,
                        );
                    }
                }
                if self.legacy_aral() {
                    scene::hero_passives::aral(&self.world, e, &mut out);
                } else {
                    scene::hero_passives::append(&self.world, e, &mut out);
                }
                if e.hp() <= 0.0 {
                    statuses.declare_dead_hero(e.id);
                    messages::append_dead_hero_reconnect_state(&mut out, &self.world, e.id);
                } else {
                    if visible {
                        scene::spawn_stage::opening(self, e.id, &mut out);
                    }
                    if reconnect {
                        scene::spawn_stage::opening_rise_mid_match_speed(
                            self, e.id, team, visible, &mut out,
                        );
                    }
                    if visible {
                        if reconnect && !deferred_status {
                            crate::replication::mirror::append_active_sim_buffs_snapshot(
                                &self.world,
                                &self.ability_wire,
                                e.id,
                                &mut out,
                            );
                        }
                        crate::abilities::hero_wire::rona_whirlwind_opening_from_state(
                            &self.world,
                            &self.ability_wire,
                            e.id,
                            &mut out,
                        );
                    }
                }
            } else if reconnect && !deferred_status {
                crate::replication::mirror::append_active_sim_buffs_snapshot(
                    &self.world,
                    &self.ability_wire,
                    e.id,
                    &mut out,
                );
            }
            if visible
                && let Some(viewer_team) = team
                && replication::uses_visibility_toggle(viewer_team, &e)
            {
                out.push(replication::actor_visibility_message(
                    e.id,
                    viewer_team,
                    true,
                ));
            }
        }
        if self.world.is_5v5_enabled() {
            crate::replication::rise_map::restore_hero_effects(&self.world, &mut out);
            crate::replication::structure_effects::append_turret_effects(&mut out, &self.world);
        }
        out.extend(self.recommended_paths(team));
        out.extend(aral::talent_snapshot(self));
        self.camp_markers
            .append_opening(&mut out, &self.world, team.map_or(0, |t| t + 1));
        (out, statuses)
    }

    pub(crate) fn detach(&mut self, i: usize, ch: usize, generation: u64) {
        if self.seats[i].peers[ch]
            .as_ref()
            .is_some_and(|p| p.generation == generation)
        {
            self.seats[i].peers[ch] = None;
            self.world_disconnected(i, ch);
            // The empty-room grace starts when the last current connection leaves.
            // A connected player may have received updates without sending input.
            self.last_active = Instant::now();
            if ch == 0 {
                self.seats[i].aral_reorder_view = None;
            }
            self.seats[i].last = Some(Utc::now());
            self.event(
                EventKind::Connection,
                "Disconnected",
                EventDetail::Connection {
                    player_id: self.players[i],
                    channel: Channel::for_game(ch != 0),
                    generation: Some(generation),
                    opcode: None,
                },
            );
        }
    }

    pub(crate) fn roster_update(&self, except: Option<usize>) -> Message {
        self.roster_with_echo(except, None)
    }

    pub(crate) fn roster_with_echo(
        &self,
        except: Option<usize>,
        echo: Option<&Message>,
    ) -> Message {
        self.roster_with_echo_and_ranked(except, echo).0
    }

    pub(crate) fn roster_with_echo_and_ranked(
        &self,
        except: Option<usize>,
        echo: Option<&Message>,
    ) -> (Message, Option<Message>) {
        let legacy = self.legacy_aral();
        let roster = if legacy {
            aral::roster(self, self.aral_remaining(), false)
        } else if self.phase == RoomPhase::HeroSelect {
            let (started, seconds) = self
                .draft_5v5
                .as_ref()
                .filter(|draft| !draft.is_ranked())
                .map_or((self.phase_start, 300.), |draft| {
                    (draft.step_started, draft.phase_seconds())
                });
            messages::snapshot_with_timers(
                &self.world,
                &self.players,
                &self.picks,
                (seconds - started.elapsed().as_secs_f32()).max(0.),
                seconds,
            )
        } else if self.phase == RoomPhase::Loading {
            messages::snapshot_with_timers(
                &self.world,
                &self.players,
                &self.picks,
                LOADING_COUNTDOWN
                    .saturating_sub(self.phase_start.elapsed())
                    .as_secs_f32(),
                LOADING_COUNTDOWN.as_secs_f32(),
            )
        } else {
            snapshot(&self.world, &self.players, &self.picks)
        };
        let ranked_045b = (!legacy)
            .then(|| {
                self.draft_5v5
                    .as_ref()
                    .filter(|d| d.is_ranked())
                    .map(|d| d.ranked_packet(&self.world, &self.picks).encode())
            })
            .flatten();
        for (i, s) in self.seats.iter().enumerate() {
            if except != Some(i)
                && (!echo.is_some_and(|m| m.is(Opcode::DraftRefreshRequest)) || s.draft_refreshed)
                && let Some(p) = &s.peers[0]
            {
                let mut batch = vec![roster.clone()];
                if let Some(pkt) = &ranked_045b {
                    batch.push(pkt.clone());
                }
                batch.extend(echo.cloned());
                p.send(transport::Delivery::Private(batch));
            }
        }
        (roster, ranked_045b)
    }

    pub(crate) fn enter_5v5_loading_broadcast(
        &mut self,
        except_actor_seat: Option<usize>,
    ) -> Vec<Message> {
        if fold_blitz::is_managed(self.known_queue) {
            let _ = fold_blitz::prepare_world(self);
        }
        if !self.world.is_5v5_enabled()
            && !self.solo_scene()
            && !self.legacy_aral()
            && !halcyon_data::three_per_side(&self.queue)
            && self.world.tick == 0
        {
            if let Err(err) = self.world.use_sovereigns_rise_5v5(self.data.as_deref()) {
                tracing::warn!(%err, "failed to install 5v5 Sovereign's Rise state");
            } else {
                self.solo_slots = actor_slots::ActorSlots::from_roster(&self.world.entities);
            }
        }
        if self.world.is_5v5_enabled() {
            use halcyon_protocol::draft::DraftPosition;
            for (seat, pick) in self.picks.iter().enumerate() {
                if let Some(position) = DraftPosition::from_wire(pick.preferences.position_raw()) {
                    self.world
                        .set_5v5_jungle_assignment(seat, position == DraftPosition::Jungle);
                }
            }
        }
        self.phase(RoomPhase::Loading);
        let loading_batch = scene::begin_loading(self);
        for (idx, seat) in self.seats.iter_mut().enumerate() {
            if seat.peers[0].is_some() {
                seat.loading_roster_sent = true;
            }
            if except_actor_seat != Some(idx)
                && let Some(peer) = &seat.peers[0]
            {
                peer.send(transport::Delivery::Private(loading_batch.clone()));
            }
        }
        loading_batch
    }

    pub(super) fn enter_5v5_loading(&mut self, actor_seat: usize, out: &mut Vec<Message>) {
        out.extend(self.enter_5v5_loading_broadcast(Some(actor_seat)));
    }

    pub(crate) fn advance_draft_5v5_timeout(&mut self) {
        if self
            .draft_5v5
            .as_ref()
            .is_some_and(|draft| draft.step_started == self.phase_start)
            && self.phase_start.elapsed() < INITIAL_DRAFT_GRACE
            && self.seats.iter().any(|seat| seat.last.is_none())
        {
            return;
        }
        let Some(mut draft) = self.draft_5v5.take() else {
            return;
        };
        let outcome = draft.advance_timeout(
            &mut self.world,
            &mut self.seats,
            &mut self.picks,
            self.data.as_deref(),
        );
        self.draft_5v5 = Some(draft);
        match outcome {
            DraftTimeoutOutcome::None => {}
            DraftTimeoutOutcome::Updated => {
                let _ = self.roster_update(None);
                self.last_roster = Instant::now();
            }
            DraftTimeoutOutcome::StartLoading => {
                let _ = self.roster_update(None);
                self.enter_5v5_loading_broadcast(None);
            }
            DraftTimeoutOutcome::Dodged { dodger_seats } => {
                self.end_for_dodge(&dodger_seats);
            }
        }
    }

    pub(crate) fn end_for_dodge(&mut self, dodger_seats: &[usize]) {
        if *self.stop.borrow() {
            return;
        }
        self.dodgers.clear();
        for &seat in dodger_seats {
            if let Some(&player_id) = self.players.get(seat)
                && !self.dodgers.contains(&player_id)
            {
                self.dodgers.push(player_id);
            }
        }
        self.reason = Some(RoomEndReason::Dodged);
        self.phase(RoomPhase::Ending);
        let end_frame = halcyon_protocol::EndMatchBody {
            team_word: 0,
            reason: halcyon_protocol::EndMatchReason::DraftSync,
        }
        .encode_padded();
        let batch = vec![end_frame];
        self.publish_observers(&batch);
        let team_batch = transport::TeamBatch::new(batch.clone());
        for seat in &self.seats {
            if let Some(peer) = &seat.peers[1] {
                peer.send(transport::Delivery::Team(team_batch.clone()));
            } else if let Some(peer) = &seat.peers[0] {
                peer.send(transport::Delivery::Private(batch.clone()));
            }
        }
        self.stop.send_replace(true);
    }

    pub(crate) fn result_report(&self, end: RoomEndReason) -> admin_views::ResultReport<'_> {
        let mut deserters = Vec::new();
        let players = self
            .players
            .iter()
            .enumerate()
            .map(|(seat, id)| {
                let actor = self.world.entities.view(seat);
                let combat = &self.combat[(actor.id - 1) as usize];
                let score = self
                    .world
                    .player_score(actor.id)
                    .expect("reserved hero actor");
                let dodged = self.dodgers.contains(id);
                let afk = self
                    .seats
                    .get(seat)
                    .is_some_and(|s| s.presence.is_deserter());
                if afk {
                    deserters.push(*id);
                }
                (
                    *id,
                    admin_views::PlayerResult {
                        score,
                        combat,
                        team: actor.team,
                        victory: self.world.winner.map(|w| actor.team == w),
                        dodged,
                        afk,
                        hero: &self.picks[seat].name,
                        gold: actor.gold(),
                        item_templates: actor
                            .inventory
                            .iter()
                            .map(|held| held.kind.template())
                            .collect(),
                        level: actor.level(),
                        xp: actor.xp(),
                    },
                )
            })
            .collect();
        admin_views::ResultReport {
            reason: end.as_str(),
            surrendered_team: self.surrender.iter().position(surrender::Ballot::passed),
            winner: self.world.winner,
            ticks: self.world.tick,
            dodgers: self.dodgers.clone(),
            deserters,
            players,
            teams: self.world.team_scores(),
        }
    }

    pub(super) fn validated_skin(&self, hero: &str, requested: u32) -> u32 {
        if let Some(skin) = self
            .data
            .as_ref()
            .and_then(|data| data.indexed_skin(hero, Some(requested)))
        {
            return skin;
        }
        let default = halcyon_data::skins::default_skin_hash(hero);
        if requested == default {
            return default;
        }
        let prefix = format!("{hero}_");
        let valid = self.data.as_ref().is_some_and(|data| {
            data.skin_names.iter().any(|name| {
                name.starts_with(&prefix) && halcyon_protocol::skin_hash(name) == requested
            })
        });
        if valid { requested } else { default }
    }

    pub(crate) fn finish_world(&mut self) {
        if *self.stop.borrow() {
            return;
        }
        self.world.finish_blitz_surrender();
        self.world.finish_aral_settlement();
        let ended = self.world.finish_projectiles();
        self.trace_projectiles(&ended);
        if !ended.is_empty() {
            let mut end_frames =
                vec![crate::replication::SeatTickFrame::default(); self.seats.len()];
            let ability_frames = crate::abilities::collect_tick_frames(
                &self.world,
                &mut self.ability_wire,
                &self.seats,
                &self.scene_views,
                &ended,
            );
            self.route_ability_tick_frames(ability_frames, &mut end_frames);
            self.flush_seat_frames(end_frames);
        }
        let surrender = self.surrender.iter().position(surrender::Ballot::passed);
        let result = match surrender {
            Some(loser) => Message::aral_surrender_result(2 - loser as u8).ok(),
            None => result_frames::crystal_end(&self.queue, &self.world)
                .or_else(|| result_frames::score_or_time_end(&self.queue, &self.world)),
        };
        if let Some(result) = result {
            let mut final_batch = Vec::with_capacity(2);
            fold_blitz::append_blitz_settlement_scores(&mut final_batch, &self.world);
            match result_frames::statistics_snapshot(&self.world) {
                Ok(report) => final_batch.push(report),
                Err(error) => {
                    tracing::error!(room=%self.id, %error, "cannot encode final match statistics");
                }
            }
            final_batch.push(result);
            // Only the ARAL TCP captures have a post-result fanout. Other
            // queues and replays use EndMatch as their terminal packet.
            if surrender.is_none()
                && self.known_queue.map(halcyon_protocol::ce::KnownQueue::mode)
                    == Some(halcyon_protocol::ce::NativeMode::Aral)
                && result_frames::lost_crystal(&self.world).is_some()
            {
                aral::announcements::append_game_over(&self.world, &mut final_batch);
            }
            self.publish_observers(&final_batch);
            let delivery = transport::TeamBatch::new(final_batch);
            for (seat, state) in self.seats.iter().enumerate() {
                // A late Blitz reconnect can already have a scene, but the
                // client has not yet confirmed it for live updates or input.
                // Deliver the public result on that same authenticated stream.
                let peer = state.gameplay_peer().or_else(|| {
                    if self.known_queue == Some(KnownQueue::BlitzBotsSolo) && state.scene_written {
                        state.peers[0].as_ref()
                    } else {
                        None
                    }
                });
                let Some(peer) = peer else {
                    continue;
                };
                let mut missing = fold_blitz::solo_settlement_roster(self, seat);
                if missing.is_empty() {
                    peer.send(transport::Delivery::Team(delivery.clone()));
                } else {
                    missing.extend_from_slice(delivery.messages());
                    peer.send(transport::Delivery::Private(missing));
                }
            }
        }
        self.stop.send_replace(true);
    }
}
