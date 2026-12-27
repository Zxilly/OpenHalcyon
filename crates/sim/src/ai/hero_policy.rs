//! One shared composition of the built-in hero policy.
//!
//! The fixed tick and external operators (for example a test client that plays
//! a seat from its own observations) both evaluate the policy through these
//! functions, so an operator cannot drift into a hand-written approximation.

use crate::ecs::world::{Command, Kind, Room};
use crate::{AbilitySlot, BasicItem, MacroMode};
use halcyon_data::BotDifficultyExt;
use serde::Serialize;

/// Intentions produced by one evaluation of the built-in hero policy.
///
/// Nothing here has been executed. The fixed tick executes each intention
/// against the authoritative world; an external operator must encode it as a
/// client request and let the server decide.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct HeroPolicyDecision {
    /// Shop purchase the build planner wants next, if any.
    pub purchase: Option<BasicItem>,
    /// Ability rank the policy would learn next, if a point is available.
    pub learn: Option<AbilitySlot>,
    /// Movement, attack, cast or recall order.
    pub order: Command,
    /// Active item command chosen alongside the order, if any.
    pub active_item: Option<Command>,
    /// Macro behaviour-tree mode after this evaluation.
    pub macro_mode: Option<MacroMode>,
}

impl Room<'_> {
    /// The AI waits for the same match-start delay that the scene advertises.
    /// Rise bots also wait until this countdown ends before the first purchase.
    pub(crate) fn bot_prep_active(&self) -> bool {
        self.match_prep_ticks().is_some_and(|end| self.tick < end)
    }

    /// In the CE 5v5 Solo replay c65272bb every bot's first 0x043A is in
    /// the same batch at the end of the opening countdown.
    pub(crate) fn bot_learn_due(&self, offset: u64) -> bool {
        if self.is_5v5_enabled() {
            let end = crate::SOVEREIGNS_5V5_PREP_TICKS;
            return self.tick == end || (self.tick > end && offset.is_multiple_of(5));
        }
        offset.is_multiple_of(5)
    }

    /// Solo c65272bb: the first purchases coincide with the skill ranks and
    /// the next components arrive about 200 ms later.
    pub(crate) fn bot_shop_due(&self, offset: u64) -> bool {
        if self.is_5v5_enabled() {
            return self
                .tick
                .checked_sub(crate::SOVEREIGNS_5V5_PREP_TICKS)
                .is_some_and(|elapsed| elapsed.is_multiple_of(crate::TICK_HZ / 5));
        }
        offset.is_multiple_of(5)
    }

    /// Shop intention for an automated hero, honouring the bot shop deferral.
    pub(crate) fn bot_shop_intent(&self, i: usize) -> Option<BasicItem> {
        let shop_deferred = self.entities[i]
            .id
            .checked_sub(1)
            .and_then(|seat| self.bot_shop_deferred_until.get(seat as usize))
            .is_some_and(|&until| self.tick < until);
        if shop_deferred || (self.is_5v5_enabled() && self.bot_prep_active()) {
            None
        } else {
            self.bot_shop_purchase(i)
        }
    }

    /// First ability rank the automated hero can learn, in policy order.
    /// Virtual-player AI only spends points on slots that have executable combat
    /// behaviour (`modeled_skill` or `kit_can_learn`), leaving projection-only
    /// legacy slots untouched while keeping [`Room::can_learn`] identical for
    /// human and bot seats.
    pub(crate) fn bot_learn_intent(&self, i: usize) -> Option<AbilitySlot> {
        let type_id = self.entities[i].type_id;
        [AbilitySlot::C, AbilitySlot::A, AbilitySlot::B]
            .into_iter()
            .find(|&slot| {
                self.can_learn(i, slot)
                    && (self.has_modeled_skill(type_id, slot) || self.kit_can_learn(i, slot))
            })
    }

    /// Order and active item chosen by the modern hero policy.
    ///
    /// Advances the persisted macro behaviour-tree blackboard exactly once.
    pub(crate) fn modern_hero_policy_order(&mut self, i: usize) -> (Command, Option<Command>) {
        let threat = self.evaluate_threat(i);
        let bb = self.step_bot_macro_bt(i, &threat);
        let prev_order = self.entities.order(i);
        let hero_pos = self.entities.position(i);
        let hero_team = self.entities[i].team;
        let mut cmd = self.decide_with_context(i, &bb, &threat);
        let actor_id = self.entities[i].id;
        let now_tick = self.tick;
        let urgent_move = threat.targeted_by_enemy_turret
            || bb.mode == MacroMode::Retreat
            || threat.needs_dodge(
                self.effective_bot_difficulty(i)
                    .behavior_profile()
                    .hazard_dodge_threshold,
            )
            || (threat.in_enemy_turret_range && !threat.allied_minion_tanking_turret);

        // Varya's perk interprets a move order during B as an immediate dash.
        // Keep the charge unless a threat requires moving now.
        if !urgent_move
            && matches!(cmd, Command::MoveTo(_))
            && self.ai_waiting_for_charge(i, AbilitySlot::B)
        {
            cmd = Command::Stop;
        }

        // Suppress tiny <0.9u non-urgent standoff micro-steps into a clean Stop.
        if !urgent_move
            && threat.hazard_threat == 0.0
            && let Command::MoveTo(goal) = cmd
            && hero_pos.dist(goal) < 0.9
        {
            cmd = Command::Stop;
        }

        let order_heading = |room: &Self, order: Command| -> Option<(f32, f32)> {
            let dest = match order {
                Command::MoveTo(goal) if hero_pos.dist(goal) > 0.25 => goal,
                Command::Attack(tid) => {
                    let j = room.index(tid)?;
                    let t_pos = room.entities.position(j);
                    if room.attack_requires_chase(i, j) {
                        t_pos
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
            let dx = dest.x - hero_pos.x;
            let dy = dest.y - hero_pos.y;
            let len = dx.hypot(dy);
            (len > 0.25).then_some((dx / len, dy / len))
        };

        // Universal non-urgent reversal guard: suppress >=110 deg direction flips
        // within 16 ticks (0.80s) of a committed heading across MoveTo & Attack chases.
        if !urgent_move
            && now_tick < bb.heading_locked_until
            && let (Some(new_dir), Some(prev_dir)) =
                (order_heading(self, cmd), bb.last_move_heading)
            && (new_dir.0 * prev_dir.0 + new_dir.1 * prev_dir.1) < -0.35
        {
            cmd = match prev_order {
                Command::MoveTo(prev)
                    if hero_pos.dist(prev) > 0.9
                        && self.is_position_walkable(prev)
                        && !self.point_inside_undefended_enemy_turret(hero_team, prev) =>
                {
                    Command::MoveTo(prev)
                }
                Command::Attack(prev_id)
                    if self.index(prev_id).is_some_and(|j| {
                        self.bot_can_target(hero_team, j)
                            && !self.point_inside_undefended_enemy_turret(
                                hero_team,
                                self.entities.position(j),
                            )
                    }) =>
                {
                    Command::Attack(prev_id)
                }
                _ => Command::Stop,
            };
        }

        if !urgent_move
            && self.entities[i].type_id == halcyon_data::EntityTemplate::Ylva.as_raw()
            && let Command::Attack(id) = cmd
            && let Some(target) = self.index(id)
            && self.wait_for_ylva_stun(i, target)
        {
            cmd = Command::Stop;
        }

        // A last-hit opportunity on Rise or a new priority target in an
        // ARAL melee can appear during a swing. Don't revoke a committed
        // hit for another attack while the original target is still valid.
        if !urgent_move
            && self.entities.combat_clock(i).swinging()
            && let (Command::Attack(id), Command::Attack(next)) = (prev_order, cmd)
            && id != next
            && let (Some(target), Some(other)) = (self.index(id), self.index(next))
            && self.entities[target].kind == Kind::Hero
            && ((self.is_5v5_enabled() && self.entities[other].kind != Kind::Hero)
                || (self.is_aral_lane() && !self.attack_requires_chase(i, target)))
            && self.bot_can_target(hero_team, target)
            && !self.point_inside_undefended_enemy_turret(hero_team, self.entities.position(target))
        {
            cmd = prev_order;
        }

        if !urgent_move
            && self.is_5v5_enabled()
            && let Command::Attack(id) = cmd
            && let Some(target) = self.index(id)
            && let Some(setup) = self.mage_basic_setup(i, target)
        {
            cmd = setup;
        }

        if self.is_5v5_enabled()
            && let Command::MoveTo(goal) = cmd
            && let Some(reload) = self.caine_reload_move(i, goal)
        {
            cmd = reload;
        }

        let final_heading = order_heading(self, cmd);
        if let Some(live_bb) = self.state.bot_brains.blackboard_mut(actor_id) {
            if matches!(cmd, Command::MoveTo(_))
                && (threat.targeted_by_enemy_turret
                    || threat.in_enemy_turret_range
                    || threat.nearest_turret_id.is_some_and(|_| {
                        hero_pos.dist(threat.nearest_turret_pos)
                            <= threat.nearest_turret_range + 1.5
                            && !threat.allied_minion_tanking_turret
                    }))
            {
                live_bb.turret_exit_until = live_bb.turret_exit_until.max(now_tick + 16);
            }
            if let Some(dir) = final_heading {
                let turned = live_bb
                    .last_move_heading
                    .is_none_or(|prev| (prev.0 * dir.0 + prev.1 * dir.1) < 0.2);
                if turned {
                    live_bb.heading_locked_until = now_tick + 16;
                }
                live_bb.last_move_heading = Some(dir);
            }
            if bb.mode != MacroMode::Retreat {
                match cmd {
                    Command::MoveTo(goal) => {
                        let sharply_changed = match prev_order {
                            Command::MoveTo(prev) => {
                                let px = prev.x - hero_pos.x;
                                let py = prev.y - hero_pos.y;
                                let gx = goal.x - hero_pos.x;
                                let gy = goal.y - hero_pos.y;
                                let p_len = px.hypot(py);
                                let g_len = gx.hypot(gy);
                                p_len > 0.25
                                    && g_len > 0.25
                                    && (px * gx + py * gy) / (p_len * g_len) < 0.5
                            }
                            _ => true,
                        };
                        if !live_bb.last_motion_was_kite || sharply_changed {
                            live_bb.last_motion_was_kite = true;
                            live_bb.motion_hold_until = now_tick + 15;
                        }
                    }
                    Command::Attack(_) if live_bb.last_motion_was_kite => {
                        live_bb.last_motion_was_kite = false;
                        live_bb.motion_hold_until = now_tick + 15;
                    }
                    _ => {}
                }
            }
        }
        let move_goal_dist = match cmd {
            Command::MoveTo(goal) => self.entities.position(i).dist(goal),
            _ => 0.0,
        };
        let quiet_recall = matches!(cmd, Command::Recall)
            || self.entities.cast(i).is_some()
            || (self
                .hero_5v5_status(self.entities[i].id)
                .is_some_and(|s| s.recalling_until.is_some())
                && threat.nearby_enemy_heroes == 0);
        let active_item = if quiet_recall {
            None
        } else {
            self.best_executable_active_item(i, &threat, bb.mode, move_goal_dist)
        };
        (cmd, active_item)
    }

    fn ready_virtual_player(&self, actor_id: u32) -> Option<usize> {
        if self.winner.is_some() {
            return None;
        }
        let i = self.index(actor_id)?;
        let e = &self.entities[i];
        // Alpha has a positive reboot health pool but cannot accept any orders yet.
        if e.kind != Kind::Hero || self.entities.hp(i) <= 0.0 || self.entities.is_rebooting(i) {
            return None;
        }
        if self.entities.hero_kit(i).is_some_and(|k| {
            self.tick < k.fear_until || self.tick < k.sleep_until || self.tick < k.taunt_until
        }) {
            return None;
        }
        if self.entities.combat_clock(i).winding.is_some()
            || self.entities.cast(i).is_some()
            || self.entities.status(i).channel_until >= self.tick
            || self
                .entities
                .item_runtime(i)
                .is_some_and(|rt| rt.teleport_channel.is_some())
        {
            return None;
        }
        Some(i)
    }

    /// Apply these intentions before planning combat. A rank change can
    /// change both the reach and the energy cost on this very tick.
    pub fn virtual_player_progression(
        &self,
        actor_id: u32,
    ) -> (Option<BasicItem>, Option<AbilitySlot>) {
        let Some(i) = self.ready_virtual_player(actor_id) else {
            return (None, None);
        };
        if self.entities.status(i).stun.active(self.tick) {
            return (None, None);
        }
        let offset = self.tick + u64::from(actor_id);
        let purchase = self
            .bot_shop_due(offset)
            .then(|| self.bot_shop_intent(i))
            .flatten();
        let learn = self
            .bot_learn_due(offset)
            .then(|| self.bot_learn_intent(i))
            .flatten();
        (purchase, learn)
    }

    /// Single-snapshot preview for callers without a live command driver.
    /// Live rooms submit progression first, then evaluate actions once.
    pub fn plan_virtual_player_commands(&mut self, actor_id: u32) -> Vec<Command> {
        let (purchase, learn) = self.virtual_player_progression(actor_id);
        let mut out = Vec::new();
        out.extend(purchase.map(Command::Buy));
        out.extend(learn.map(Command::Learn));
        out.extend(self.plan_virtual_player_actions(actor_id));
        out
    }

    /// A stunned bot can check its one permitted response on the usual
    /// decision tick without evaluating the rest of the policy.
    pub(crate) fn virtual_player_action_due(&self, actor_id: u32) -> Option<usize> {
        let i = self.ready_virtual_player(actor_id)?;
        if self.bot_prep_active() {
            return None;
        }
        let offset = self.tick + u64::from(actor_id);
        let interval = self
            .bot_difficulty
            .map_or(5, halcyon_data::BotDifficulty::decision_ticks);
        if !offset.is_multiple_of(interval) {
            return None;
        }
        // AI controller abstains from issuing walking/re-cast orders mid-dash flight.
        if self.forced_motion_active(i) {
            return None;
        }
        Some(i)
    }

    /// Select active items and the main order at the updated rank.
    pub fn plan_virtual_player_actions(&mut self, actor_id: u32) -> Vec<Command> {
        let mut out = Vec::new();
        let Some(i) = self.virtual_player_action_due(actor_id) else {
            return out;
        };
        if self.entities.status(i).stun.active(self.tick) {
            out.extend(self.fleeting_song_response(i));
            return out;
        }
        if self.uses_modern_ai() {
            let (mut cmd, active_item) = self.modern_hero_policy_order(i);
            if let Some(item_cmd) = active_item {
                out.push(item_cmd);
            }
            // Pace Kensei A recast inside the AI controller (0.35s = 7 ticks) rather than
            // mutating core ability cooldown rules for bots.
            if matches!(
                cmd,
                Command::Cast {
                    slot: AbilitySlot::A,
                    ..
                }
            ) && self.entities[i].type_id == halcyon_data::EntityTemplate::Kensei.as_raw()
                && self.entities.hero_kit(i).is_some_and(|k| {
                    k.step_stage[0] > 0 && self.tick < k.recast_ready_at[0].saturating_add(5)
                })
            {
                cmd = self.entities.order(i);
            }
            out.push(cmd);
        } else {
            let vitals = self.entities.vitals(i);
            if vitals.hp < 0.3 * vitals.max_hp
                && self.flask_available(i)
                && let Some(instance) = self.flask_instance(i)
            {
                out.push(Command::ActivateHealingFlask { instance });
            }
            if self.tick >= self.entities[i].item_stats.sprint_ready
                && matches!(
                    self.entities.order(i),
                    Command::MoveTo(goal) if self.entities.position(i).dist(goal) > 8.
                )
                && let Some(boot) = self.entities[i]
                    .inventory
                    .iter()
                    .find(|item| item.kind == BasicItem::SprintBoots)
            {
                out.push(Command::ActivateSprintBoots {
                    instance: boot.instance,
                });
            }
            let proposed = self.decide(i);
            let cmd = self.confirm_blitz_peer(i, proposed);
            out.push(cmd);
        }
        out
    }

    /// Evaluates the built-in modern hero policy for `actor` once.
    ///
    /// This is the composition the fixed tick applies to an automated hero:
    /// shop intention, learn intention, then the behaviour-tree order and its
    /// active item. Only the policy's own memory (the macro blackboard) is
    /// advanced; no returned intention is executed.
    pub fn evaluate_hero_policy(&mut self, actor: u32) -> Result<HeroPolicyDecision, &'static str> {
        let i = self.index(actor).ok_or("unknown actor")?;
        if self.entities[i].kind != Kind::Hero {
            return Err("actor is not a hero");
        }
        if !self.uses_modern_ai() {
            return Err("layout uses the legacy policy");
        }
        let purchase = self.bot_shop_intent(i);
        let preparing = self.bot_prep_active();
        let learn = if preparing && self.is_5v5_enabled() {
            None
        } else {
            self.bot_learn_intent(i)
        };
        let (order, active_item) = if preparing {
            (Command::Stop, None)
        } else {
            self.modern_hero_policy_order(i)
        };
        Ok(HeroPolicyDecision {
            purchase,
            learn,
            order,
            active_item,
            macro_mode: self.bot_macro_mode(actor),
        })
    }

    /// Applies a purchase the server confirmed for `actor` to this world's
    /// inventory, leaving its gold unchanged.
    ///
    /// For worlds that mirror a remote match: gold is followed from the
    /// server's own resource updates, so the purchase must not spend it twice.
    pub fn apply_observed_purchase(
        &mut self,
        actor: u32,
        item: BasicItem,
    ) -> Result<(), &'static str> {
        let i = self.index(actor).ok_or("unknown actor")?;
        let gold = self.entities.gold(i);
        self.entities.set_gold_accounted(
            i,
            u32::MAX / 2,
            crate::ecs::actors::SilentProgressionReason::ObservedPurchaseMirror,
        );
        let result = self.buy(i, item).map(|_| ());
        self.entities.set_gold_accounted(
            i,
            gold,
            crate::ecs::actors::SilentProgressionReason::ObservedPurchaseMirror,
        );
        result
    }

    /// Applies an ability rank the server confirmed for `actor`.
    pub fn apply_observed_learn(
        &mut self,
        actor: u32,
        slot: AbilitySlot,
    ) -> Result<(), &'static str> {
        let i = self.index(actor).ok_or("unknown actor")?;
        self.learn(i, slot)
    }
}
