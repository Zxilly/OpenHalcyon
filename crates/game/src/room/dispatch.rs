use super::actions::commands;
use super::state::Room;
use crate::abilities;
use crate::host::admin_views::{Channel, EventDetail, EventKind, RoomPhase};
use crate::modes::{aral, draft_5v5, draft_preferences, fold_blitz, fun_modes, hud, scene};
use crate::replication::{
    Batch,
    messages::{self, wire_id},
    slots::point_move,
};
use halcyon_protocol::{
    AttributeChange, DowngradeAbilityBody, DraftAction, Fields, InvalidateTalentBody, LiveFields,
    Message, Opcode, PauseCommand, StaticAction, StaticValue, UnequipTalentBody, ce::KnownQueue,
    wire_opcode,
};
use halcyon_sim::{AbilitySlot, BlitzTalentSlot, Command, Kind, Position, native_learn_operand};
use std::time::{Duration, Instant};

/// `StatBlock.stat[29]` unspent skill points. The client's `0x043B` handler leaves the refund
/// to the server (`0xc01370` gates it on `IsServer()`), so it travels as its own `0x041C`.
const ATTRIBUTE_SKILL_POINTS: u8 = 29;
const ATTRIBUTE_BASE_LAYER: u8 = 0;
const SYSTEM_SOURCE: u32 = u32::MAX;
/// Voice lines reach every player who can see the hero, so each seat is held to the pace of
/// HUD messages. The two are counted separately: a ping does not silence a voice line.
const MIN_VOICE_LINE_INTERVAL: Duration = Duration::from_millis(300);

struct PreambleStep {
    scene_requested: bool,
    scene_confirmed: bool,
}

impl Room {
    pub(crate) fn receive(&mut self, i: usize, ch: usize, m: Message) -> std::io::Result<Batch> {
        self.last_active = Instant::now();
        let legacy = self.legacy_aral();
        let solo_scene = self.solo_scene()
            && self.seats[i].loading_roster_sent
            && self.seats[i].peers[1].is_none();
        let shared_control = self.shared_scene()
            && self.seats[i].loading_roster_sent
            && self.seats[i].peers[1].is_none();
        let preamble = self.observe_scene_preamble(i, ch, legacy, solo_scene || shared_control, &m);
        let game = self.accepts_gameplay_input()
            && (ch == 1
                || ((legacy || solo_scene || shared_control)
                    && ch == 0
                    && self.seats[i].preamble.confirmed()));
        let pending_world_input = solo_scene
            && ch == 0
            && self.seats[i].scene_written
            && self.seats[i].preamble.scene_requested()
            && !self.seats[i].preamble.confirmed();
        let mut accepted_world_input = false;
        let mut first_point_ack = None;
        let sync_after_pick = !legacy
            && !self.pvp_blitz_scene()
            && ch == 0
            && m.is(Opcode::DraftSelectHero)
            && !self.seats[i].draft_sync_sent;
        self.record_first_seen_opcode(i, ch, &m);
        if ch == 0
            && self.phase == RoomPhase::HeroSelect
            && !legacy
            && !solo_scene
            && self.seats[i].peers[0].is_some()
            && let Some(out) = self.try_handle_draft_5v5(i, &m, sync_after_pick)
        {
            return Ok(out);
        }
        let mut out = vec![];
        match m.fields()? {
            _ if game && m.is(Opcode::RequestCancelAbility) => {
                out = abilities::receive(self, i, ch, m);
            }
            Fields::Live(LiveFields::RecommendedBuildPath(path))
                if game
                    || pending_world_input
                    || (legacy
                        && ch == 0
                        && self.seats[i].preamble.scene_requested()
                        && matches!(self.phase, RoomPhase::Loading | RoomPhase::Running)) =>
            {
                out = self.set_recommended_path(i, path);
                accepted_world_input = pending_world_input;
            }
            Fields::Live(LiveFields::MovePoint { .. })
            | Fields::Movement { .. }
            | Fields::Outbound(halcyon_protocol::OutboundAction {
                operands: halcyon_protocol::OutboundOperands::MoveAlternate { .. },
                ..
            }) if game || pending_world_input => {
                if ch != 0 || self.seats[i].world_actor_written {
                    let (accepted, ack) = self.receive_movement(i, &m, ch == 0);
                    if pending_world_input {
                        accepted_world_input = accepted;
                        first_point_ack = ack;
                    } else if let Some(ack) = ack {
                        if legacy && ch == 0 && ack.is(Opcode::MoveTo) {
                            point_move::publish_aral(self, i, &ack);
                        }
                        out.push(ack);
                    }
                }
            }
            Fields::Clock(seconds) if pending_world_input => {
                accepted_world_input = halcyon_protocol::ClockSyncBody::read_with_padding(&m.body)
                    .is_ok_and(|(_, pad)| !pad.is_empty())
                    && seconds.is_finite()
                    && seconds >= 0.;
                out.push(m);
            }
            Fields::Live(LiveFields::Item(halcyon_protocol::ItemAction::Reorder {
                actor,
                slots,
            })) => aral::inventory::reorder(self, i, ch, actor, slots),
            Fields::Live(LiveFields::Item(halcyon_protocol::ItemAction::Sell {
                actor,
                instance,
                suffix,
            })) if game && suffix.iter().all(|&byte| byte == 0) => {
                out = aral::item_actions::sell(self, i, actor, instance);
            }
            Fields::Live(LiveFields::Item(halcyon_protocol::ItemAction::Activate {
                instance,
                suffix,
            })) if game && suffix.iter().all(|&byte| byte == 0) => {
                if !self.handle_item_activation(i, instance) {
                    return Ok(out);
                }
                if let Some(id) = self.world.entities.get(i).map(|e| e.id) {
                    self.practice.clear_cooldowns_on_cast(&mut self.world, id);
                }
            }
            Fields::Live(LiveFields::Item(halcyon_protocol::ItemAction::TargetRequest {
                arguments: [target_wire, instance],
                suffix,
            })) if game && suffix.iter().all(|&byte| byte == 0) => {
                if !self.handle_item_target_request(i, target_wire, instance) {
                    return Ok(out);
                }
                if let Some(id) = self.world.entities.get(i).map(|e| e.id) {
                    self.practice.clear_cooldowns_on_cast(&mut self.world, id);
                }
            }
            Fields::Live(LiveFields::Item(halcyon_protocol::ItemAction::VectorRequest {
                vector_bits,
                argument: instance,
                suffix,
            })) if game && suffix.iter().all(|&byte| byte == 0) => {
                self.handle_item_vector_request(i, vector_bits, instance);
                if let Some(id) = self.world.entities.get(i).map(|e| e.id) {
                    self.practice.clear_cooldowns_on_cast(&mut self.world, id);
                }
            }
            Fields::Live(LiveFields::TalentSelection(selection)) if self.allows_talents() => {
                out = if fold_blitz::is_blitz(self.known_queue) {
                    fold_blitz::talent_response(self, i, selection)
                } else {
                    aral::talent_response(self, i, ch, selection)
                };
            }
            Fields::Live(LiveFields::MovePoint { .. }) if ch == 0 && (legacy || solo_scene) => {}
            Fields::Live(
                LiveFields::LearnSelection(_)
                | LiveFields::AbilityPoint { .. }
                | LiveFields::AbilityTarget { .. },
            )
            | Fields::Outbound(halcyon_protocol::OutboundAction {
                operands: halcyon_protocol::OutboundOperands::AbilityAlternate { .. },
                ..
            }) if game => {
                out = abilities::receive(self, i, ch, m);
                if let Some(id) = self.world.entities.get(i).map(|e| e.id) {
                    self.practice.clear_cooldowns_on_cast(&mut self.world, id);
                }
            }
            Fields::Outbound(action)
                if (game || (self.solo_scene() && ch == 0))
                    && m.is(Opcode::RequestLevelLogicEvent) =>
            {
                if let halcyon_protocol::OutboundOperands::Word(event_id) = action.operands {
                    out = self.handle_level_logic_event(i, event_id);
                }
            }
            Fields::Live(LiveFields::SurrenderRequest(vote))
                if game
                    && (ch == 1 || self.seats[i].world_actor_written)
                    && halcyon_protocol::SurrenderRequestBody::read_with_padding(&m.body)
                        .is_ok_and(|(_, tail)| tail.iter().all(|&b| b == 0)) =>
            {
                self.vote_surrender(i, vote);
            }
            Fields::Live(request @ (LiveFields::MapPing(_) | LiveFields::HudQuickMessage(_)))
                if game && self.room_hud_connection(i, ch) =>
            {
                out = hud::submit(self, i, request);
            }
            Fields::Live(request) if game => {
                self.handle_live_command(i, ch, legacy, &m, request, &mut out);
            }
            Fields::ShopRequest { actor, item }
                if game
                    && actor == u32::from(wire_id(i as u32 + 1))
                    && fun_modes::allows_shop_purchase(self, i, item) =>
            {
                out = self.buy(i, actor, item);
            }
            Fields::ControlByte {
                value: 0,
                remaining,
            } if m.is(Opcode::DraftRerollHero)
                && ch == 0
                && remaining.iter().all(|&byte| byte == 0) =>
            {
                if self
                    .known_queue
                    .is_some_and(|q| q.mode() == halcyon_types::NativeMode::Aram)
                {
                    if fun_modes::AramState::reroll(self, i).is_ok() {
                        out.push(self.roster_update(Some(i)));
                        out.push(m);
                    }
                } else if fun_modes::allows_reroll_or_swap(self) {
                    out = aral::reroll(self, i);
                }
            }
            Fields::ControlByte {
                value: 0,
                remaining,
            } if ch == 0
                && self.pvp_blitz_scene()
                && self.phase == RoomPhase::HeroSelect
                && self.seats[i].peers[0].is_some()
                && m.is(Opcode::DraftReadyControl)
                && remaining.iter().all(|b| *b == 0) =>
            {
                let ready = DraftAction::ReadyControl { control: 0 }.encode();
                // 046B does not mutate the roster.
                for (seat, player) in self.seats.iter().enumerate() {
                    if seat != i
                        && let Some(peer) = &player.peers[0]
                    {
                        peer.send(crate::transport::Delivery::Private(vec![ready.clone()]));
                    }
                }
                out.push(ready);
            }
            Fields::ControlByte { value, remaining }
                if ch == 0
                    && self.phase == RoomPhase::HeroSelect
                    && self.seats[i].peers[0].is_some()
                    && remaining.iter().all(|b| *b == 0)
                    && let Some(choice) =
                        draft_preferences::Choice::parse(m.known_opcode(), value) =>
            {
                choice.apply(&mut self.picks[i].preferences);
                out.push(self.roster_with_echo(Some(i), Some(&m)));
                out.push(m);
            }
            Fields::ControlByte {
                value: 0,
                remaining: [0, 0, 0, 0, 0],
            } if m.is(Opcode::DraftRefreshRequest)
                && (legacy
                    || self.solo_scene()
                    || self.draft_5v5.is_some()
                    || fold_blitz::is_managed(self.known_queue))
                && ch == 0
                && self.phase == RoomPhase::HeroSelect
                && self.seats[i].peers[0].is_some() =>
            {
                out = if legacy {
                    aral::refresh(self, i)
                } else if self.pvp_blitz_scene() {
                    // The catalog was sent at attach. Later entrants only see
                    // refreshes from this point forward, paired with a roster.
                    self.seats[i].draft_refreshed = true;
                    vec![self.roster_with_echo(Some(i), Some(&m))]
                } else {
                    let mut batch = messages::draft_catalog(
                        &self.world,
                        &self.players,
                        &self.catalog,
                        &self.queue,
                        &self.picks,
                    );
                    if let Some(d) = self.draft_5v5.as_ref().filter(|d| d.is_ranked()) {
                        batch.push(d.ranked_packet(&self.world, &self.picks).encode());
                    }
                    batch
                };
                out.push(m);
            }
            Fields::HeroLock if ch == 0 && !legacy => {
                self.handle_hero_lock(i, m, &mut out);
            }
            Fields::HeroSelection { template, choice }
                if ch == 0 && !legacy && !self.seats[i].locked =>
            {
                if self
                    .known_queue
                    .is_some_and(|q| q.mode() == halcyon_types::NativeMode::Aram)
                {
                    if let Some(name) =
                        draft_5v5::hero_name_for_template(self.data.as_deref(), template)
                        && fun_modes::AramState::claim_from_pool(self, i, &name).is_ok()
                    {
                        out.push(self.roster_update(Some(i)));
                        out.push(m);
                    }
                } else if !fun_modes::locks_manual_hero_selection(self) {
                    self.handle_hero_selection(i, template, choice, m, &mut out);
                }
            }
            Fields::SkinSelection(skin)
                if ch == 0
                    && (!legacy || self.phase == RoomPhase::HeroSelect)
                    && !self.seats[i].loading_roster_sent =>
            {
                self.picks[i].skin = self.validated_skin(&self.picks[i].name, skin);
                out.push(self.roster_update(Some(i)));
                out.push(m);
            }
            Fields::Clock(_) | Fields::Heartbeat => out.push(m),
            Fields::StaticAction(action) => {
                out = self.handle_static_action(i, ch, game, &m, action);
            }
            _ if (legacy || solo_scene || shared_control)
                && matches!(
                    m.opcode,
                    wire_opcode::RequestSceneSnapshot
                        | wire_opcode::ConfirmSceneOwner
                        | wire_opcode::SceneReadyConfirm
                ) =>
            {
                out = self.handle_scene_preamble_message(
                    i,
                    solo_scene,
                    shared_control,
                    &preamble,
                    m,
                )?;
            }
            _ if [
                wire_opcode::DraftRefreshRequest,
                wire_opcode::DraftSelectHero,
                wire_opcode::DraftReadyControl,
                wire_opcode::DraftSelectSkin,
                wire_opcode::RequestSceneSnapshot,
                wire_opcode::ConfirmSceneOwner,
                wire_opcode::SceneReadyConfirm,
            ]
            .contains(&m.opcode) =>
            {
                out.push(m);
            }
            _ => {}
        }
        if accepted_world_input {
            self.seats[i].preamble.confirm_world_input();
            self.confirm_control_world(i, &mut out);
            out.extend(first_point_ack);
        }
        if sync_after_pick {
            // Android's first 0x045E response precedes this one-time draft message.
            out.push(
                halcyon_protocol::EndMatchBody {
                    team_word: 0,
                    reason: halcyon_protocol::EndMatchReason::DraftSync,
                }
                .encode_padded(),
            );
            self.seats[i].draft_sync_sent = true;
        }
        if ch == 0 && preamble.scene_requested {
            // The transport enqueues this snapshot before releasing the
            // room lock. Start streaming deltas on the very next tick.
            self.seats[i].rejoin =
                (self.phase == RoomPhase::Running).then_some(super::state::RejoinSnapshot {
                    tick: self.world.tick,
                    stream_updates: shared_control || legacy,
                });
            self.scene_views[i].restore_scene(&self.world, &out);
            if self.legacy_aral() {
                if self.phase == RoomPhase::Running {
                    self.scene_views[i]
                        .mirror
                        .mask_aral_roster(self.world.entities[i].team);
                }
                self.scene_views[i].accept_guard_links(&out);
            }
        }
        Ok(out)
    }

    fn observe_scene_preamble(
        &mut self,
        i: usize,
        ch: usize,
        legacy: bool,
        single_stream: bool,
        m: &Message,
    ) -> PreambleStep {
        let mut scene_requested = false;
        let mut scene_confirmed = false;
        if (legacy || single_stream)
            && ch == 0
            && matches!(self.phase, RoomPhase::Loading | RoomPhase::Running)
            && !self.seats[i].preamble.confirmed()
        {
            let preamble = &mut self.seats[i].preamble;
            let requested = preamble.scene_requested();
            preamble.observe(m, u32::from(wire_id(self.world.entities[i].id)));
            scene_requested = preamble.scene_requested() && !requested;
            scene_confirmed = preamble.confirmed();
            if single_stream && scene_requested {
                self.seats[i].control_world = true;
            }
        }
        PreambleStep {
            scene_requested,
            scene_confirmed,
        }
    }

    fn record_first_seen_opcode(&mut self, i: usize, ch: usize, m: &Message) {
        let seen = &mut self.seats[i].seen[ch];
        if !m.is(Opcode::DraftReadyAccept) && seen.len() < 32 && seen.insert(m.opcode) {
            let generation = self.seats[i].peers[ch].as_ref().map(|peer| peer.generation);
            // Only log closed queue names and frame dimensions. In particular
            // never include message contents or custom lobby identifiers.
            if let Some(queue) = self.known_queue {
                tracing::debug!(
                    target: "openhalcyon::client_message",
                    queue = queue.as_str(),
                    channel = ?Channel::for_game(ch != 0),
                    opcode = format_args!("0x{:04X}", m.opcode),
                    body_bytes = m.body.len(),
                    "first client message"
                );
            }
            self.event(
                EventKind::Protocol,
                "First client message of this type",
                EventDetail::Connection {
                    player_id: self.players[i],
                    channel: Channel::for_game(ch != 0),
                    generation,
                    opcode: Some(m.opcode.into()),
                },
            );
        }
    }

    fn try_handle_draft_5v5(
        &mut self,
        i: usize,
        m: &Message,
        sync_after_pick: bool,
    ) -> Option<Batch> {
        let action = halcyon_protocol::draft::DraftAction::decode(m)?;
        let selection = action.hero_selection();
        if let Some((hero_id, _)) = selection
            && self
                .known_queue
                .is_some_and(|q| q.mode() == halcyon_types::NativeMode::Aram)
        {
            if !self.seats[i].locked
                && let Some(name) = draft_5v5::hero_name_for_template(self.data.as_deref(), hero_id)
                && fun_modes::AramState::claim_from_pool(self, i, &name).is_ok()
            {
                return Some(vec![self.roster_update(Some(i)), m.clone()]);
            }
            return Some(Vec::new());
        }
        if fun_modes::locks_manual_hero_selection(self) && selection.is_some() {
            return Some(Vec::new());
        }
        if !fun_modes::allows_reroll_or_swap(self)
            && (selection.is_some()
                || matches!(
                    action,
                    halcyon_protocol::draft::DraftAction::SwapRequest { .. }
                        | halcyon_protocol::draft::DraftAction::SwapResponse { .. }
                ))
        {
            return Some(Vec::new());
        }
        if matches!(
            action,
            halcyon_protocol::draft::DraftAction::SelectPosition { .. }
                | halcyon_protocol::draft::DraftAction::SelectBuildPath { .. }
        ) && !matches!(
            m.fields(),
            Ok(Fields::ControlByte { remaining, .. }) if remaining.iter().all(|&b| b == 0)
        ) {
            return Some(Vec::new());
        }
        let mut draft = self.draft_5v5.take()?;
        if let halcyon_protocol::draft::DraftAction::SelectSkin { skin_id, .. } = action
            && !self.seats[i].loading_roster_sent
        {
            self.picks[i].skin = self.validated_skin(&self.picks[i].name, skin_id);
        }
        let outcome = draft.handle_action(
            i,
            action,
            &mut self.world,
            &mut self.seats,
            &mut self.picks,
            self.data.as_deref(),
        );
        self.draft_5v5 = Some(draft);
        let mut out = vec![];
        if let Ok(outcome) = outcome {
            if outcome.state_changed {
                let (roster, ranked_msg) =
                    self.roster_with_echo_and_ranked(Some(i), outcome.echo.then_some(m));
                out.push(roster);
                if let Some(pkt) = ranked_msg {
                    out.push(pkt);
                }
            }
            if outcome.echo {
                out.push(m.clone());
            }
            if outcome.start_loading {
                let _ = fun_modes::prepare_world(self);
                if self
                    .known_queue
                    .is_some_and(|q| q.mode() == halcyon_types::NativeMode::OneForAll)
                {
                    out.push(self.roster_update(None));
                }
                self.enter_5v5_loading(i, &mut out);
            }
            if sync_after_pick {
                out.push(
                    halcyon_protocol::EndMatchBody {
                        team_word: 0,
                        reason: halcyon_protocol::EndMatchReason::DraftSync,
                    }
                    .encode_padded(),
                );
                self.seats[i].draft_sync_sent = true;
            }
        }
        Some(out)
    }

    /// Unified hero command submission shared by authenticated human TCP requests,
    /// player action calls, and internal virtual bot players. Both human and AI seats
    /// pass through identical visibility-hold checks and `World::command` validation.
    pub(crate) fn submit_hero_command(
        &mut self,
        seat: usize,
        command: Command,
    ) -> Result<(), &'static str> {
        let Some(actor) = self
            .world
            .entities
            .get_view(seat)
            .filter(|e| e.kind == Kind::Hero)
            .map(|e| e.id)
        else {
            return Err("unknown hero seat");
        };
        match command {
            Command::Attack(target) => {
                let team = usize::from(self.world.entities[seat].team);
                let hold = self.visible[team]
                    .contains(&target)
                    .then(|| self.visibility_hold_until[team].get(&target).copied())
                    .flatten();
                match hold {
                    Some(until) => self
                        .world
                        .command_attack_with_visibility_hold(actor, target, until),
                    None => self.world.command(actor, Command::Attack(target)),
                }
            }
            other => self.world.command(actor, other),
        }
    }

    fn handle_item_activation(&mut self, i: usize, instance: u32) -> bool {
        use halcyon_sim::{AralStarter, BasicItem, ItemTarget};
        let hero = self.world.entities.view(i);
        let command = if instance == AralStarter::HealingFlask.grant().instance {
            Command::ActivateHealingFlask { instance }
        } else {
            match hero
                .inventory
                .iter()
                .find(|h| h.instance == instance)
                .map(|h| h.kind)
            {
                Some(BasicItem::WeaponInfusion | BasicItem::CrystalInfusion) => {
                    Command::ConsumeInfusion { instance }
                }
                Some(BasicItem::ReflexBlock) => Command::ActivateReflexBlock { instance },
                Some(BasicItem::SprintBoots) => Command::ActivateSprintBoots { instance },
                Some(BasicItem::ScoutTrap) => Command::DeployScoutTrap { instance },
                Some(_) => Command::ActivateItem {
                    instance,
                    target: ItemTarget::SelfCast,
                },
                None => return false,
            }
        };
        let _ = self.submit_hero_command(i, command);
        true
    }

    fn handle_item_target_request(&mut self, i: usize, target_wire: u32, instance: u32) -> bool {
        let target = if target_wire == u32::MAX {
            halcyon_sim::ItemTarget::SelfCast
        } else if let Some(actor_id) = target_wire
            .checked_sub(u32::from(wire_id(0)))
            .filter(|&id| id != 0)
        {
            halcyon_sim::ItemTarget::Entity(actor_id)
        } else {
            return false;
        };
        let _ = self.submit_hero_command(i, Command::ActivateItem { instance, target });
        true
    }

    fn handle_item_vector_request(&mut self, i: usize, vector_bits: [u32; 3], instance: u32) {
        let [x, height, y] = vector_bits.map(f32::from_bits);
        if x.is_finite() && y.is_finite() && height.is_finite() {
            let before = self.world.vision_devices().len();
            let point = self.world.native_item_point(i, instance, Position { x, y });
            let cmd = if instance == halcyon_sim::AralStarter::VisionTotem.grant().instance {
                Command::DeployVisionTotem { instance, point }
            } else {
                Command::ActivateItem {
                    instance,
                    target: halcyon_sim::ItemTarget::Point(point),
                }
            };
            if let Err(reason) = self.submit_hero_command(i, cmd) {
                tracing::debug!(seat = i, instance, reason, "point item activation rejected");
            } else if let Some(device) = self.world.vision_devices().nth(before)
                && device.owner == self.world.entities[i].id
                && device.point == point
            {
                self.seats[i]
                    .placement_requests
                    .push((device.id, vector_bits));
            }
        }
    }

    fn receive_movement(
        &mut self,
        seat: usize,
        message: &Message,
        require_padded: bool,
    ) -> (bool, Option<Message>) {
        // In ARAL 08 no hero route or stop follows the early inputs before
        // the shopping delay (255) is cancelled. Discard them before either
        // the simulator or joystick deduplication can remember the request.
        if self.legacy_aral() && self.world.tick < halcyon_sim::ARAL_PREP_TICKS {
            return (false, None);
        }
        let body = match halcyon_protocol::MovePointRequestBody::read_with_padding(&message.body) {
            Ok((body, tail))
                if body.x.is_finite()
                    && body.y.is_finite()
                    && (!require_padded || !tail.is_empty())
                    && tail.iter().all(|&byte| byte == 0) =>
            {
                body
            }
            _ => return (false, None),
        };
        let point = Position {
            x: body.x,
            y: body.y,
        };
        let actor = self.world.entities[seat].id;
        let slot = self.scene_views[seat]
            .slot(actor)
            .or_else(|| self.hero_slot(&self.world.entities[seat]));
        match self.submit_hero_command(seat, Command::MoveTo(point)) {
            Ok(()) => {
                let ack = slot
                    .filter(|_| {
                        self.scene_views[seat].movement.record_move_request(
                            actor,
                            point,
                            self.world.tick,
                            message.is(Opcode::RequestMoveJoystick),
                        )
                    })
                    .map(|slot| point_move::destination(slot, point));
                (true, ack)
            }
            Err("blitz prep active") => (
                false,
                Some(point_move::stop(
                    &self.world,
                    actor,
                    self.world.entities.position(seat),
                )),
            ),
            Err(_) => (false, None),
        }
    }

    fn handle_live_command(
        &mut self,
        i: usize,
        ch: usize,
        legacy: bool,
        m: &Message,
        request: LiveFields<'_>,
        out: &mut Batch,
    ) {
        let actor = self.world.entities[i].id;
        if commands::clears_attack(&request) {
            if self.world.entities.attack_target(i).is_some()
                && self.submit_hero_command(i, Command::Stop).is_ok()
            {
                out.push(abilities::modify_basic_attack_target_message(None));
            }
        } else {
            let flag = match &request {
                LiveFields::AttackTarget { flag, .. } => Some(*flag),
                _ => None,
            };
            let Some(command) = commands::from_live(request) else {
                return;
            };
            if let Command::Attack(target) = command {
                match self.submit_hero_command(i, command) {
                    Ok(()) if ch == 0 && self.pvp_blitz_scene() => {
                        // Six-seat pure Blitz echoes the accepted target request
                        // to the owner and witnesses before the first play.
                        abilities::witness(self, actor, Some(target), m, None);
                        out.push(m.clone());
                    }
                    Ok(()) if legacy && ch == 0 => out.push(m.clone()),
                    Ok(()) => out.push(abilities::modify_basic_attack_target_message(Some(target))),
                    Err(reason) => {
                        tracing::debug!(
                            actor,
                            target,
                            ?flag,
                            reason,
                            "basic attack target rejected"
                        );
                        out.push(abilities::modify_basic_attack_target_message(None));
                    }
                }
            } else {
                let _ = self.submit_hero_command(i, command);
            }
        }
    }

    fn blitz_solo_ally_pick_taken(&self, seat: usize, hero: &str) -> bool {
        self.known_queue == Some(KnownQueue::BlitzBotsSolo)
            && self.data.is_some()
            && self
                .picks
                .iter()
                .enumerate()
                .skip(self.players.len())
                .any(|(i, pick)| {
                    pick.locked
                        && pick.name == hero
                        && self.world.entities[i].team == self.world.entities[seat].team
                })
    }

    fn handle_hero_lock(&mut self, i: usize, m: Message, out: &mut Batch) {
        let op = m.opcode;
        if !self.seats[i].locked && self.blitz_solo_ally_pick_taken(i, &self.picks[i].name) {
            // ReadyAccept may arrive with a default selection that an ally bot already holds.
            // Preserve the bot roster shown in draft and choose an available starting hero.
            let Some(data) = self
                .data
                .as_ref()
                .filter(|_| op == wire_opcode::DraftReadyAccept)
            else {
                out.push(self.roster_update(Some(i)));
                return;
            };
            let fallback = std::iter::once("Ringo")
                .chain(data.hero_names.iter().map(String::as_str))
                .find(|name| !self.blitz_solo_ally_pick_taken(i, name))
                .map(str::to_owned);
            let Some(name) = fallback.filter(|name| self.world.select_hero(i, name, data).is_ok())
            else {
                out.push(self.roster_update(Some(i)));
                return;
            };
            self.picks[i].skin = self.validated_skin(&name, 0);
            self.picks[i].name = name;
        }
        let echo = if self.pvp_blitz_scene() && self.phase == RoomPhase::HeroSelect {
            match m.draft_action() {
                Some(lock @ DraftAction::LockHero { confirm: 0 | 1 }) => Some(lock.encode()),
                _ => None,
            }
        } else {
            None
        };
        out.push(m);
        if !self.seats[i].locked {
            self.seats[i].locked = true;
            self.picks[i].selected = true;
            self.picks[i].locked = true;
            self.event(
                EventKind::Protocol,
                "Hero locked",
                EventDetail::Action {
                    player_id: self.players[i],
                    opcode: op.into(),
                },
            );
            let all_locked = self.seats.iter().all(|s| s.locked);
            if all_locked && self.shared_countdown() {
                let _ = fold_blitz::prepare_world(self);
                self.phase(RoomPhase::Loading);
                self.last_roster = self.phase_start;
            }
            let roster = self.roster_with_echo(Some(i), echo.as_ref());
            if op == wire_opcode::DraftLockHero {
                out.insert(0, roster);
            } else {
                out.push(roster);
            }
            if all_locked && !self.shared_countdown() {
                let _ = fold_blitz::prepare_world(self);
                let _ = fun_modes::prepare_world(self);
                if self
                    .known_queue
                    .is_some_and(|q| q.mode() == halcyon_types::NativeMode::OneForAll)
                {
                    out.push(self.roster_update(None));
                }
                self.phase(RoomPhase::Loading);
            }
        }
    }

    fn handle_hero_selection(
        &mut self,
        i: usize,
        template: u32,
        choice: halcyon_protocol::DraftHeroChoice,
        m: Message,
        out: &mut Batch,
    ) {
        let name = draft_5v5::hero_name_for_template(self.data.as_deref(), template);
        if let Some(name) = name {
            if self.blitz_solo_ally_pick_taken(i, &name) {
                out.push(self.roster_update(Some(i)));
                return;
            }
            let valid = if let Some(d) = &self.data {
                self.world.select_hero(i, &name, d).is_ok()
            } else {
                name == "Ringo"
            };
            if valid {
                let requested = match choice {
                    halcyon_protocol::DraftHeroChoice::Skin(skin) => skin,
                    halcyon_protocol::DraftHeroChoice::Flags(_) if self.picks[i].name == name => {
                        self.picks[i].skin
                    }
                    halcyon_protocol::DraftHeroChoice::Flags(_) => 0,
                };
                let skin = self.validated_skin(&name, requested);
                self.picks[i].select(name, skin);
                let echo =
                    (self.pvp_blitz_scene() && self.phase == RoomPhase::HeroSelect).then(|| {
                        match choice {
                            halcyon_protocol::DraftHeroChoice::Flags(flags) => {
                                DraftAction::SelectHero {
                                    hero_id: template,
                                    flags,
                                }
                            }
                            halcyon_protocol::DraftHeroChoice::Skin(_) => {
                                DraftAction::SelectHeroWithSkin {
                                    hero_id: template,
                                    skin_id: skin,
                                    padding: Some([0; 6]),
                                }
                            }
                        }
                        .encode()
                    });
                out.push(self.roster_with_echo(Some(i), echo.as_ref()));
            }
        }
        out.push(m);
    }

    fn confirm_control_world(&mut self, seat: usize, out: &mut Batch) {
        let snapshot_tick = self.seats[seat].rejoin.map(|snapshot| snapshot.tick);
        let solo = self.solo_scene();
        if solo {
            self.phase(RoomPhase::Running);
        }
        out.push(messages::world_clock(self.world.tick));
        // 03EF starts a new preparation countdown even on an ARAL client
        // several minutes into a match. Running snapshots carry the clock.
        if snapshot_tick.is_none() || !(self.is_standard_blitz() || self.legacy_aral()) {
            out.push(halcyon_protocol::StartMatchBody.encode());
            if solo {
                scene::hero_passives::match_started(self, out);
            }
        }
        if let Some(tick) = snapshot_tick {
            abilities::hero_wire::resume_owner(&self.world, seat, tick, out);
        }
    }

    fn ready_for_shared_scene(&mut self, i: usize, ready: Message, out: &mut Batch) {
        // 0470 releases the local scene clock. Wait until the last seat
        // is ready so slower clients do not see extra time on their HUD.
        // ARAL capture 0, records 2699..2701, brackets the final 046D.
        if self.seats.iter().all(|seat| seat.gameplay_peer().is_some()) {
            let dismiss = Message::known(Opcode::SceneLoadedDismiss, [0]);
            out.extend([dismiss.clone(), ready, dismiss]);
        } else {
            out.push(ready);
        }
        let progress = crate::transport::TeamBatch::new(out.clone());
        for (other, seat) in self.seats.iter().enumerate() {
            if i != other
                && seat.preamble.scene_requested()
                && seat.peers[1].is_none()
                && let Some(peer) = &seat.peers[0]
            {
                peer.send(crate::transport::Delivery::Team(progress.clone()));
            }
        }
        if self.shared_scene() {
            out.extend(self.start_shared_world(Some(i)));
        }
    }

    fn handle_scene_preamble_message(
        &mut self,
        i: usize,
        solo_scene: bool,
        shared_control: bool,
        preamble: &PreambleStep,
        m: Message,
    ) -> std::io::Result<Batch> {
        let mut out = vec![];
        let late = self.seats[i].preamble.take_late_confirmation(&m);
        if preamble.scene_confirmed && !solo_scene && self.phase == RoomPhase::Loading {
            self.ready_for_shared_scene(i, m, &mut out);
        } else if preamble.scene_confirmed || late {
            let dismiss = Message::known(Opcode::SceneLoadedDismiss, [0]);
            out.extend([dismiss.clone(), m, dismiss]);
            if preamble.scene_confirmed {
                self.confirm_control_world(i, &mut out);
            }
        } else if preamble.scene_requested {
            let team = (self.phase == RoomPhase::Running).then_some(self.world.entities[i].team);
            out = if solo_scene {
                scene::solo_opening(self, i)?
            } else if shared_control && self.shared_rise_scene() {
                scene::rise_opening(self, i)?
            } else if shared_control {
                fold_blitz::control_opening(self, i)
            } else {
                scene::announce_control_entry(self, i, &m);
                let mut scene = aral::opening(self, i, team);
                if team.is_some() {
                    for message in scene.iter_mut().filter(|m| m.is(Opcode::HeroSpawn)) {
                        if let Ok(mut hero) =
                            halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&message.body)
                            && let Some(index) = self
                                .world
                                .entities
                                .iter()
                                .take(self.seats.len())
                                .position(|e| u32::from(wire_id(e.id)) == hero.actor)
                            && crate::replication::mirror::project_aral_charge(
                                &self.world,
                                index,
                                i,
                                &mut hero,
                            )
                        {
                            *message = hero.encode();
                        }
                    }
                }
                scene
            };
            if self.world.tick > 0 || self.phase == RoomPhase::Running {
                let viewer_team = self.world.entities[i].team;
                self.ability_wire
                    .append_reconnect_frames(&self.world, viewer_team, &mut out);
            }
            out.push(Message::known(Opcode::RequestSceneSnapshot, [0; 6]));
            if shared_control && self.phase == RoomPhase::Loading {
                scene::announce_control_entry(self, i, &m);
                for (other, seat) in self.seats.iter().enumerate() {
                    if other != i
                        && seat.control_world
                        && seat.preamble.scene_requested()
                        && seat.peers[0].is_some()
                    {
                        // Registration is public. World state remains team-filtered.
                        out.push(
                            halcyon_protocol::ConfirmSceneOwnerBody {
                                actor: u32::from(wire_id(self.world.entities[other].id)),
                                flag: 1,
                            }
                            .encode_padded(),
                        );
                    }
                }
            }
            out.push(m);
            if solo_scene {
                out.push(scene::solo_table(self));
            } else if self.phase == RoomPhase::Loading {
                // Progress for earlier loaders must follow the recipient's
                // scene and owner registration, even on a delayed socket.
                for seat in &self.seats {
                    if seat.preamble.confirmed()
                        && seat.peers[0].is_some()
                        && seat.peers[1].is_none()
                    {
                        out.push(Message::known(Opcode::SceneReadyConfirm, [0; 6]));
                    }
                }
            }
        }
        Ok(out)
    }

    fn handle_static_action(
        &mut self,
        i: usize,
        ch: usize,
        game: bool,
        m: &Message,
        action: StaticAction<'_>,
    ) -> Batch {
        let Some(actor_id) = self
            .world
            .entities
            .get_view(i)
            .filter(|e| e.kind == Kind::Hero && !e.bot)
            .map(|e| e.id)
        else {
            return Vec::new();
        };
        let wire_actor = u32::from(wire_id(actor_id));
        match m.known_opcode() {
            Some(Opcode::QuickBuyItem) if game => {
                let Some((_, StaticValue::Be32(target_or_slot))) = action.primitives().next()
                else {
                    return Vec::new();
                };
                if !fun_modes::allows_quick_buy(self, i, target_or_slot) {
                    return Vec::new();
                }
                let effective = if let fun_modes::FunModeState::Bravery(ref bravery) = self.fun_mode
                    && halcyon_sim::BasicItem::from_template(target_or_slot).is_none()
                    && let Some(loadout) = bravery.loadouts.get(i)
                    && let Some(actor_ent) = self.world.entities.get_view(i)
                {
                    match loadout
                        .target_items
                        .iter()
                        .find(|&&t| !actor_ent.inventory.iter().any(|h| h.kind == t))
                    {
                        Some(&next_item) => next_item.template(),
                        None => return Vec::new(),
                    }
                } else {
                    target_or_slot
                };
                self.quick_buy(i, effective)
            }
            Some(Opcode::DowngradeAbility) if game && self.is_practice_or_tutorial() => {
                let mut words = action.primitives().filter_map(|(_, v)| match v {
                    StaticValue::Be32(w) => Some(w),
                    _ => None,
                });
                let (Some(w0), Some(w1)) = (words.next(), words.next()) else {
                    return Vec::new();
                };
                let raw_slot = if w0 == wire_actor {
                    w1
                } else if w1 == 0 && w0 <= 5 {
                    w0
                } else {
                    return Vec::new();
                };
                let hero_type = self.world.entities[i].type_id;
                let slot = [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C]
                    .into_iter()
                    .find(|&slot| {
                        u32::from(slot as u8) == raw_slot
                            || native_learn_operand(hero_type, slot).map(u32::from)
                                == Some(raw_slot)
                    });
                let Some(slot) = slot else {
                    return Vec::new();
                };
                let slot_idx = slot as usize;
                let mut progression = self.world.entities.progression(i);
                if progression.ability_ranks[slot_idx] == 0 {
                    return Vec::new();
                }
                progression.ability_ranks[slot_idx] -= 1;
                progression.skill_points = progression.skill_points.saturating_add(1);
                self.world.entities.set_progression(i, progression);
                // A client dereferences its actor lookup unchecked (`0xc01370`), so never echo
                // the `(slot, 0)` request form, and skip seats that have not declared the hero.
                let ability_slot =
                    native_learn_operand(hero_type, slot).map_or(slot as u32, u32::from);
                let downgrade = DowngradeAbilityBody {
                    actor: wire_actor,
                    ability_slot,
                }
                .encode();
                let refund = AttributeChange::buff_modifier(
                    wire_actor,
                    SYSTEM_SOURCE,
                    ATTRIBUTE_SKILL_POINTS,
                    ATTRIBUTE_BASE_LAYER,
                    1.0,
                )
                .encode();
                let actor_id = self.world.entities[i].id;
                for (j, seat) in self.seats.iter().enumerate() {
                    if j != i
                        && self.scene_views.get(j).is_some_and(|v| v.knows(actor_id))
                        && let Some(peer) = seat.gameplay_peer()
                    {
                        peer.send(crate::transport::Delivery::Private(vec![downgrade.clone()]));
                    }
                }
                let out = vec![downgrade, refund];
                self.publish_observers(&out);
                out
            }
            Some(request @ (Opcode::UnequipTalent | Opcode::InvalidateTalent))
                if self.allows_talents()
                    && (fold_blitz::is_blitz(self.known_queue)
                        || self.legacy_aral()
                        || self.known_queue == Some(KnownQueue::BattleRoyaleBotsSolo))
                    && (game
                        || (ch == 0
                            && matches!(
                                self.phase,
                                RoomPhase::HeroSelect | RoomPhase::Loading | RoomPhase::Running
                            ))) =>
            {
                let Some((_, StaticValue::Be32(w0))) = action.primitives().next() else {
                    return Vec::new();
                };
                if w0 != 0 && w0 != wire_actor {
                    return Vec::new();
                }
                // The client looks up the echoed actor, so an actor-0 request must not be relayed
                // as is: no hero would match and the talent would stay active on screen.
                let mut out = if request == Opcode::InvalidateTalent {
                    let seat = &mut self.seats[i];
                    if seat.equipped_talent.is_none() || seat.talent_invalidated {
                        return Vec::new();
                    }
                    seat.talent_invalidated = true;
                    vec![InvalidateTalentBody { actor: wire_actor }.encode()]
                } else {
                    let seat = &mut self.seats[i];
                    seat.equipped_talent = None;
                    seat.talent_invalidated = false;
                    let cleared = halcyon_protocol::EquippedTalent {
                        actor: wire_actor,
                        selection: halcyon_protocol::TalentSelection::NoTalent,
                        level: 0,
                    };
                    let mut out = vec![UnequipTalentBody { actor: wire_actor }.encode()];
                    out.extend(cleared.message());
                    out
                };
                if self.world.blitz_state().is_some() {
                    let _ = self.world.equip_blitz_talent(
                        actor_id,
                        BlitzTalentSlot::NoTalent,
                        0,
                        self.data.as_deref(),
                    );
                }
                if let Some(data) = self.data.as_deref() {
                    let _ = self.world.set_named_talent(actor_id, None, data);
                }
                if let Some(hero_type_id) = self.world.entities.get(i).map(|e| e.type_id) {
                    crate::room::apply_talent_wire_effects(
                        self,
                        i,
                        hero_type_id,
                        wire_actor,
                        halcyon_protocol::TalentSelection::NoTalent,
                        0,
                        &mut out,
                    );
                }
                if matches!(self.phase, RoomPhase::Loading | RoomPhase::Running) {
                    let tick = self.world.tick;
                    if let Some(view) = self.scene_views.get_mut(i) {
                        view.mirror.observe_batch(&out, tick);
                    }
                    let shared = crate::transport::TeamBatch::new(out.clone());
                    for (j, other) in self.seats.iter().enumerate() {
                        if j != i
                            && let Some(peer) = other.gameplay_peer()
                        {
                            if let Some(view) = self.scene_views.get_mut(j) {
                                view.mirror.observe_batch(&out, tick);
                            }
                            peer.send(crate::transport::Delivery::Team(shared.clone()));
                        }
                    }
                } else {
                    for (j, other) in self.seats.iter().enumerate() {
                        if j != i
                            && let Some(peer) = &other.peers[0]
                        {
                            peer.send(crate::transport::Delivery::Private(out.clone()));
                        }
                    }
                }
                self.publish_observers(&out);
                out
            }
            Some(Opcode::PlayVoiceOver) if game || self.room_hud_connection(i, ch) => {
                let mut words = action.primitives().filter_map(|(_, v)| match v {
                    StaticValue::Be32(w) => Some(w),
                    _ => None,
                });
                let (Some(actor_word), Some(vo_id)) = (words.next(), words.next()) else {
                    return Vec::new();
                };
                if actor_word != wire_actor || vo_id == 0 {
                    return Vec::new();
                }
                let now = Instant::now();
                if self.seats[i]
                    .last_voice_line
                    .is_some_and(|at| now.duration_since(at) < MIN_VOICE_LINE_INTERVAL)
                {
                    return Vec::new();
                }
                self.seats[i].last_voice_line = Some(now);
                let sender_team = self.world.entities[i].team;
                let out = vec![m.clone()];
                let shared = crate::transport::TeamBatch::new(out.clone());
                for (j, other) in self.seats.iter().enumerate() {
                    if j != i
                        && (self.world.entities[j].team == sender_team
                            || self.world.visible_index(self.world.entities[j].team, i))
                        && let Some(peer) = other.gameplay_peer()
                    {
                        peer.send(crate::transport::Delivery::Team(shared.clone()));
                    }
                }
                self.publish_observers(&out);
                out
            }
            Some(Opcode::PauseTutorial) if game && self.is_practice_or_tutorial() => {
                let Some((_, StaticValue::Be32(flag))) = action.primitives().next() else {
                    return Vec::new();
                };
                self.tutorial_paused = match PauseCommand::from_wire(flag) {
                    PauseCommand::Resume => false,
                    PauseCommand::Pause => true,
                    PauseCommand::Unknown(_) => return Vec::new(),
                };
                fun_modes::on_tutorial_pause_changed(self);
                let out = vec![m.clone()];
                self.publish_observers(&out);
                out
            }
            _ => Vec::new(),
        }
    }
}
