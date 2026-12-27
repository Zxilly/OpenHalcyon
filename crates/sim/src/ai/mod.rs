use crate::Command;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use halcyon_data::EntityTemplate;

pub(crate) mod bot_diagnostics;
pub mod hero_policy;
pub mod macro_bt;
mod rise_jungle;
mod skills;
mod targeting;
pub mod threat;
pub mod utility;

pub use bot_diagnostics::{BotDiagnostics, BotHeroDiagnostics};
pub use hero_policy::HeroPolicyDecision;
pub(crate) use macro_bt::{BotBrains, MacroBlackboard};
pub use macro_bt::{MacroMode, ObjectiveInfo, ObjectiveKind};
pub use threat::ThreatAssessment;
pub use utility::{
    AbilityRole, ActiveItemCategory, ActiveItemIntent, ClassifiedAbility, HeroIntentCatalog,
    HeroKitIntent, TargetPattern,
};

/// Side lanes bend around the jungle. Crossing the front minion's
/// distance from base can still leave a long walk to the lane. Keep an
/// existing rally to a stationary front through that crossing instead of
/// turning back to spawn. A moving wave still needs to be ahead to follow.
fn rally_to_wave(
    side: i8,
    home: Position,
    hero: Position,
    front: Position,
    order: Command,
) -> bool {
    let wave_radius = front.dist(home);
    let hero_radius = hero.dist(home);
    wave_radius > hero_radius + 1.0
        || (side != 0
            && wave_radius >= hero_radius - 1.0
            && hero.dist(front) > 1.8
            && matches!(order, Command::MoveTo(prev) if prev == front))
}

impl Room<'_> {
    pub(crate) fn update_rally(&mut self) {
        self.rally = [None; 2];
        for (i, e) in self.entities.iter().enumerate() {
            if e.kind != Kind::Minion || self.entities.hp(i) <= 0. {
                continue;
            }
            let pos = self.entities.position(i);
            let home = self.state.layout.home(e.id, e.team, e.kind);
            let p = &mut self.state.rally[e.team as usize];
            if p.is_none_or(|old| old.dist(home) < pos.dist(home)) {
                *p = Some(pos)
            }
        }
    }

    pub(crate) fn effective_bot_difficulty(&self, caster: usize) -> halcyon_data::BotDifficulty {
        if self.entities[caster].bot {
            self.bot_difficulty
                .unwrap_or(halcyon_data::BotDifficulty::Medium)
        } else {
            halcyon_data::BotDifficulty::Medium
        }
    }

    fn nav_move_to(&self, actor_pos: Position, goal: Position) -> Command {
        if self.native_navigation.is_none()
            && matches!(
                self.layout,
                Layout::HalcyonFold { .. } | Layout::Blitz { .. }
            )
        {
            return Command::MoveTo(
                crate::nav::fold_mesh::next_waypoint(actor_pos, goal).unwrap_or(goal),
            );
        }
        Command::MoveTo(goal)
    }

    fn retreat_step(&self, hero_idx: usize, home: Position) -> Position {
        let pos = self.entities.position(hero_idx);
        let waypoint = if self.map_5v5.is_none() && matches!(self.layout, Layout::SoloMid { .. }) {
            crate::maps::solo_side::steer(pos, home).unwrap_or(pos)
        } else if self.native_navigation.is_none()
            && matches!(
                self.layout,
                Layout::HalcyonFold { .. } | Layout::Blitz { .. }
            )
        {
            crate::nav::fold_mesh::next_waypoint(pos, home).unwrap_or(home)
        } else {
            home
        };
        if matches!(self.layout, Layout::Validation) {
            return pos.advance(waypoint, 1.);
        }
        for step in [3.2_f32, 2.0, 1.0] {
            let candidate = pos.advance(waypoint, step);
            if self.is_position_walkable(candidate)
                && (self.map_5v5.is_some() || self.layout.clear(pos, candidate))
            {
                return candidate;
            }
        }
        pos.advance(waypoint, 1.)
    }

    /// Steps outside an undefended enemy turret's perimeter, or holds steady (`Command::Stop`)
    /// once safely outside (`dist >= range + 1.1u`) instead of twitching 0.5u back and forth.
    fn turret_exit_order(
        &self,
        hero_idx: usize,
        turret_pos: Position,
        turret_range: f32,
        targeted: bool,
        home: Position,
    ) -> Command {
        let pos = self.entities.position(hero_idx);
        if pos.dist(turret_pos) >= turret_range + 1.1 {
            return Command::Stop;
        }
        let exit = self.safe_turret_exit_point(hero_idx, turret_pos, turret_range, targeted, home);
        if pos.dist(exit) < 0.8 && pos.dist(turret_pos) > turret_range + 0.5 {
            return Command::Stop;
        }
        self.stabilized_move_to(hero_idx, exit)
    }

    /// Reuses the active `Command::MoveTo` goal when the newly computed goal is almost
    /// identical (`<= 1.8u`) and not yet reached (`> 0.8u`), preventing short-interval
    /// micro-repathing jitter (`<= 0.35s` `0x042E` snaps).
    fn stabilized_move_to(&self, hero_idx: usize, goal: Position) -> Command {
        if let Command::MoveTo(prev) = self.entities.order(hero_idx) {
            let pos = self.entities.position(hero_idx);
            if prev.dist(goal) <= 1.8 && pos.dist(prev) > 0.8 {
                return Command::MoveTo(prev);
            }
        }
        Command::MoveTo(goal)
    }

    /// Like [`Self::stabilized_move_to`], also suppressing sharp `>= 110°` non-urgent
    /// direction reversals while `bb.motion_hold_until` is active (`0.75s` dwell).
    fn stabilized_move_to_with_hold(
        &self,
        hero_idx: usize,
        goal: Position,
        bb: &MacroBlackboard,
    ) -> Command {
        if let Command::MoveTo(prev) = self.entities.order(hero_idx) {
            let pos = self.entities.position(hero_idx);
            let dist_prev = pos.dist(prev);
            if prev.dist(goal) <= 1.8 && dist_prev > 0.8 {
                return Command::MoveTo(prev);
            }
            if self.tick < bb.motion_hold_until && dist_prev > 1.2 {
                let px = prev.x - pos.x;
                let py = prev.y - pos.y;
                let gx = goal.x - pos.x;
                let gy = goal.y - pos.y;
                let g_len = gx.hypot(gy);
                if g_len > 0.25 {
                    let dot = (px * gx + py * gy) / (dist_prev * g_len);
                    if dot < -0.35 && self.is_position_walkable(prev) {
                        return Command::MoveTo(prev);
                    }
                }
            }
        }
        Command::MoveTo(goal)
    }

    pub(crate) fn decide(&self, i: usize) -> Command {
        if self.entities[i].kind == Kind::Hero && self.blitz_prep_active() {
            return Command::Stop;
        }
        if !self.uses_modern_ai() || self.entities[i].kind != Kind::Hero {
            return self.decide_legacy(i);
        }
        let threat = self.evaluate_threat(i);
        let bb = self.evaluate_macro_bt_readonly(i, &threat);
        self.decide_with_context(i, &bb, &threat)
    }

    pub(crate) fn decide_with_context(
        &self,
        i: usize,
        bb: &MacroBlackboard,
        threat: &ThreatAssessment,
    ) -> Command {
        use halcyon_data::BotDifficultyExt;

        let e = &self.entities[i];
        let e_pos = self.entities.position(i);
        let e_vitals = self.entities.vitals(i);
        if e.kind == Kind::Hero
            && (self.blitz_prep_active() || self.has_active_locked_channel_beam(e.id))
        {
            return Command::Stop;
        }
        if self.entities.cast(i).is_some() {
            return Command::Stop;
        }
        let profile = self.effective_bot_difficulty(i).behavior_profile();
        let home = self.layout.home(e.id, e.team, e.kind);
        let enemy_goal = if matches!(
            self.layout,
            Layout::Aral { .. } | Layout::HalcyonFold { .. } | Layout::Blitz { .. }
        ) {
            self.aral_march_goal(i)
        } else {
            self.layout.objective(1 - e.team)
        };

        // Always allow high-priority support healing (e.g. Adagio A) before movement.
        if e.type_id == EntityTemplate::Adagio.as_raw()
            && let Some(heal) = self.adagio_heal_order(i)
        {
            return heal;
        }

        if bb.mode == MacroMode::Retreat {
            if self.map_5v5.is_some()
                && !threat.in_enemy_turret_range
                && threat.nearby_enemy_heroes == 0
            {
                if self
                    .hero_5v5_status(e.id)
                    .is_some_and(|s| s.recalling_until.is_some())
                {
                    return Command::Stop;
                }
                if bb.recall_started_tick.is_some()
                    && !self.entities.status(i).stun.active(self.tick)
                    && !self.entities.status(i).root.active(self.tick)
                    && !self.entities.status(i).silence.active(self.tick)
                {
                    return Command::Recall;
                }
            }
            if let Some(ti) = self.choose_target_modern(i, bb.mode, bb.focus_entity, threat)
                && let Some(cast) = self.hero_utility_cast_order(i, Some(ti), threat, bb)
            {
                return cast;
            }
            if let Some(escape_cast) = self.hero_utility_cast_order(i, None, threat, bb) {
                return escape_cast;
            }
            if threat.targeted_by_enemy_turret
                || (threat.in_enemy_turret_range && !threat.allied_minion_tanking_turret)
            {
                return self.turret_exit_order(
                    i,
                    threat.nearest_turret_pos,
                    threat.nearest_turret_range,
                    threat.targeted_by_enemy_turret,
                    home,
                );
            }
            return match self.nav_move_to(e_pos, home) {
                Command::MoveTo(goal) => self.stabilized_move_to(i, goal),
                other => other,
            };
        }

        // Committed turret-exit hysteresis: finish backing outside turret perimeter (+1.25u)
        // before re-engaging to prevent 10Hz boundary ping-pong.
        if (threat.targeted_by_enemy_turret
            || (self.tick < bb.turret_exit_until
                && threat.nearest_turret_id.is_some()
                && e_pos.dist(threat.nearest_turret_pos) <= threat.nearest_turret_range + 1.25))
            && threat.nearest_turret_id.is_some()
        {
            return self.turret_exit_order(
                i,
                threat.nearest_turret_pos,
                threat.nearest_turret_range,
                threat.targeted_by_enemy_turret,
                home,
            );
        }

        // Decisive crystal finish: when an enemy Vain Crystal is exposed and close, focus it down.
        if e_vitals.hp > e_vitals.max_hp * 0.22
            && let Some((_, crystal)) = self.entities.iter().enumerate().find(|&(ci, c)| {
                c.kind == Kind::Crystal
                    && e_pos.dist(self.entities.position(ci)) <= 14.0
                    && self.bot_can_target(e.team, ci)
            })
        {
            return Command::Attack(crystal.id);
        }

        // Vanguard can save an ally even if the best attack target is a
        // minion or a camp. Decide before committing to a farming action.
        if e.type_id == EntityTemplate::Ardan.as_raw()
            && let Some(rescue) = self.ardan_vanguard_rescue(i, bb.mode)
        {
            return rescue;
        }

        if let Some(target) = self.safe_lane_last_hit(i, bb.mode, threat) {
            return Command::Attack(target);
        }

        // On ARAL, step into a nearby unwarded lane brush when holding a VisionTotem charge so
        // Scout Cams are placed inside brush like human play instead of spammed on open ground.
        const ARAL_BRUSH_WARD_MIN_HP_RATIO: f32 = 0.45;
        const ARAL_BRUSH_WARD_SKIRMISH_DIST: f32 = 10.5;
        if bb.mode != MacroMode::BaseDefense
            && !threat.targeted_by_enemy_turret
            && !threat.in_enemy_turret_range
            && threat.nearby_enemy_heroes <= 2
            && e_vitals.hp >= e_vitals.max_hp * ARAL_BRUSH_WARD_MIN_HP_RATIO
            && let Some(brush_goal) = self.aral_brush_ward_target(i)
            && (threat.nearby_enemy_heroes == 0
                || e_pos.dist(brush_goal) <= ARAL_BRUSH_WARD_SKIRMISH_DIST)
        {
            return match self.nav_move_to(e_pos, brush_goal) {
                Command::MoveTo(goal) => self.stabilized_move_to_with_hold(i, goal, bb),
                other => other,
            };
        }

        let turret_hp_caution = (0.55 * profile.turret_caution).clamp(0.20, 0.58);
        if let Some(ti) = self.choose_target_modern(i, bb.mode, bb.focus_entity, threat) {
            let t = &self.entities[ti];
            let t_pos = self.entities.position(ti);
            let t_vitals = self.entities.vitals(ti);
            if t.kind == Kind::Tower
                && !self.entities.iter().enumerate().any(|(ai, a)| {
                    a.team == e.team
                        && a.kind == Kind::Minion
                        && self.entities.hp(ai) > 0.
                        && self.entities.position(ai).dist(t_pos) <= t.stats.range
                })
            {
                return self.turret_exit_order(i, t_pos, t.stats.range, false, home);
            }
            let immediate_safe_execute = self.can_finish_under_turret(i, ti, threat);
            // If actively targeted by an enemy turret, immediately exit regardless of HP.
            if threat.targeted_by_enemy_turret {
                return self.turret_exit_order(
                    i,
                    threat.nearest_turret_pos,
                    threat.nearest_turret_range,
                    threat.targeted_by_enemy_turret,
                    home,
                );
            }
            // Allow non-Engage utility/poke casts when not yet targeted by the turret
            // (and either safely outside turret range or healthy enough to trade one cast).
            if (t.kind == Kind::Hero || bb.mode == MacroMode::ObjectiveContest)
                && (!threat.in_enemy_turret_range
                    || threat.allied_minion_tanking_turret
                    || e_vitals.hp >= e_vitals.max_hp * turret_hp_caution
                    || immediate_safe_execute)
                && let Some(cast) = self.hero_utility_cast_order(i, Some(ti), threat, bb)
            {
                return cast;
            }
            // Never linger inside an undefended enemy turret or walk into one to basic-attack.
            let chase_into_undefended_turret = t.kind == Kind::Hero
                && !immediate_safe_execute
                && self.attack_requires_chase(i, ti)
                && self.turret_without_cover(e.team, t_pos, e.stats.range < 4.);
            if ((threat.in_enemy_turret_range && !threat.allied_minion_tanking_turret)
                || chase_into_undefended_turret)
                && !immediate_safe_execute
            {
                if threat.nearest_turret_id.is_some() {
                    return self.turret_exit_order(
                        i,
                        threat.nearest_turret_pos,
                        threat.nearest_turret_range,
                        threat.targeted_by_enemy_turret,
                        home,
                    );
                }
                return self.stabilized_move_to(i, self.retreat_step(i, home));
            }
            // Even when minions are tanking, avoid walking into a turret to poke a healthy hero
            // (which triggers turret call-for-help aggro) if our own HP is below 60%.
            if t.kind == Kind::Hero
                && !immediate_safe_execute
                && e_vitals.hp < e_vitals.max_hp * 0.60
                && self.point_inside_enemy_turret_range(e.team, t_pos)
            {
                return self.stabilized_move_to(i, self.retreat_step(i, home));
            }
            let should_dodge_hazard = threat.needs_dodge(profile.hazard_dodge_threshold)
                && !(t.kind == Kind::Hero && t_vitals.hp < t_vitals.max_hp * 0.18);
            // Only ranged heroes (`range >= 4.0`) orb-walk kite between auto-attacks, and only
            // when the enemy encroaches inside 65% of attack range (avoiding 3.2u ping-pong at max range).
            let is_ranged_hero = e.stats.range >= 4.0;
            // VeryEasy disables kiting with a u64::MAX margin.
            let attack_cooling = self
                .entities
                .combat_clock(i)
                .next_attack
                .saturating_sub(self.tick)
                > profile.kite_cooldown_margin;
            let hold_active = self.tick < bb.motion_hold_until;
            let kite_ratio = profile.kite_range_ratio.min(0.65);
            let should_kite = is_ranged_hero
                && profile.kite_cooldown_margin < u64::MAX
                && t.kind == Kind::Hero
                && !self.entities.combat_clock(i).swinging()
                && if hold_active {
                    bb.last_motion_was_kite && self.entities.combat_clock(i).next_attack > self.tick
                } else {
                    attack_cooling && e_pos.dist(t_pos) < e.stats.range * kite_ratio
                };
            if should_dodge_hazard || should_kite {
                return self.stabilized_move_to(i, self.safe_kite_point(i, threat, home));
            }
            if bb.mode == MacroMode::JungleFarm
                && bb.focus_entity == Some(t.id)
                && let Some(cast) = self.rise_camp_cast(i, ti, threat)
            {
                return cast;
            }
            return Command::Attack(t.id);
        }

        if (threat.targeted_by_enemy_turret
            || (threat.in_enemy_turret_range && !threat.allied_minion_tanking_turret))
            && threat.nearest_turret_id.is_some()
        {
            return self.turret_exit_order(
                i,
                threat.nearest_turret_pos,
                threat.nearest_turret_range,
                threat.targeted_by_enemy_turret,
                home,
            );
        }

        if let Some(support_cast) = self.hero_utility_cast_order(i, None, threat, bb) {
            return support_cast;
        }

        if threat.needs_dodge(profile.hazard_dodge_threshold) {
            return self.stabilized_move_to(i, self.safe_kite_point(i, threat, home));
        }

        // If Layer 3 directed us to base defense, objective contest, teamfight, or camp farm, move to anchor.
        if matches!(
            bb.mode,
            MacroMode::BaseDefense
                | MacroMode::ObjectiveContest
                | MacroMode::Teamfight
                | MacroMode::JungleFarm
        ) && e_pos.dist(bb.anchor) > 1.0
            && self.is_position_walkable(bb.anchor)
            && !self.point_inside_undefended_enemy_turret(e.team, bb.anchor)
        {
            return match self.nav_move_to(e_pos, bb.anchor) {
                Command::MoveTo(goal) => self.stabilized_move_to_with_hold(i, goal, bb),
                other => other,
            };
        }

        // Reaching a public camp marker before the opening spawn is a
        // successful arrival. Don't immediately wander back toward lane.
        if bb.mode == MacroMode::JungleFarm && bb.focus_entity.is_none() {
            return Command::Stop;
        }

        if let Some((_, point, at)) = self.entities.last_seen(i)
            && self.tick.saturating_sub(at) <= 2 * TICK_HZ
            && e_pos.dist(point) > 1.
            && self.is_position_walkable(point)
            && !self.point_inside_undefended_enemy_turret(e.team, point)
        {
            return match self.nav_move_to(e_pos, point) {
                Command::MoveTo(goal) => self.stabilized_move_to_with_hold(i, goal, bb),
                other => other,
            };
        }

        if matches!(self.layout, Layout::SoloMid { .. }) {
            let side = self.rise_lane_side(i);
            let lane_goal = if side == 0 {
                enemy_goal
            } else {
                crate::maps::solo_side::anchor(e.team, side)
            };
            if let Some((fi, _)) = self
                .entities
                .iter()
                .enumerate()
                .filter(|&(ai, ally)| {
                    ally.kind == Kind::Minion
                        && ally.team == e.team
                        && self.entities.hp(ai) > 0.
                        && self.entities.solo_side(ai) == side
                })
                .max_by(|(ai, a), (bi, b)| {
                    self.entities
                        .position(*ai)
                        .dist(home)
                        .total_cmp(&self.entities.position(*bi).dist(home))
                        .then_with(|| a.id.cmp(&b.id))
                })
            {
                let minion_pos = self.entities.position(fi);
                if rally_to_wave(side, home, e_pos, minion_pos, self.entities.order(i)) {
                    return self.stabilized_move_to_with_hold(i, minion_pos, bb);
                }
            }
            return self.stabilized_move_to_with_hold(i, lane_goal, bb);
        }

        if let Some(front) = self.rally[e.team as usize] {
            let dir = if e.team == 0 { 1.0 } else { -1.0 };
            let forward_rally = !matches!(
                self.layout,
                Layout::Aral { .. } | Layout::HalcyonFold { .. } | Layout::Blitz { .. }
            ) || (dir * front.x >= dir * e_pos.x - 6.0
                && front.dist(home) > 25.0);
            let candidate = front.advance(home, 1.5);
            if forward_rally && self.is_position_walkable(candidate) {
                let ahead_of_rally = dir * e_pos.x >= dir * candidate.x - 1.5;
                if ahead_of_rally {
                    if !self.point_inside_undefended_enemy_turret(e.team, enemy_goal) {
                        return self.stabilized_move_to_with_hold(i, enemy_goal, bb);
                    }
                    // Hold steady outside an undefended enemy turret without ping-ponging 4u behind minions.
                    if e_pos.dist(candidate) <= 2.5 {
                        return Command::Stop;
                    }
                }
                return self.stabilized_move_to_with_hold(i, candidate, bb);
            }
        }

        if e.stats.speed > 0. {
            self.stabilized_move_to_with_hold(i, enemy_goal, bb)
        } else {
            Command::Stop
        }
    }

    fn decide_legacy(&self, i: usize) -> Command {
        let e = &self.entities[i];
        let e_pos = self.entities.position(i);
        let e_vitals = self.entities.vitals(i);
        if e.kind == Kind::Hero
            && (self.blitz_prep_active() || self.has_active_locked_channel_beam(e.id))
        {
            return Command::Stop;
        }
        let home = self.layout.home(e.id, e.team, e.kind);
        let enemy = if matches!(
            self.layout,
            Layout::Aral { .. } | Layout::HalcyonFold { .. } | Layout::Blitz { .. }
        ) {
            self.aral_march_goal(i)
        } else {
            self.layout.objective(1 - e.team)
        };
        if e.type_id == EntityTemplate::Adagio.as_raw()
            && let Some(heal) = self.adagio_heal_order(i)
        {
            return heal;
        }
        if e.kind == Kind::Hero && e_vitals.hp < e_vitals.max_hp * 0.23 {
            return Command::MoveTo(home);
        }
        if let Some(ti) = self.choose_target(i) {
            let t = &self.entities[ti];
            let t_pos = self.entities.position(ti);
            if e.kind == Kind::Hero
                && t.kind == Kind::Tower
                && !self.entities.iter().enumerate().any(|(ai, a)| {
                    a.team == e.team
                        && a.kind == Kind::Minion
                        && self.entities.hp(ai) > 0.
                        && self.entities.position(ai).dist(t_pos) <= t.stats.range
                })
            {
                let mut p = t_pos;
                p.x += (if e.team == 0 { -1. } else { 1. }) * (t.stats.range + 1.);
                if matches!(self.layout, Layout::SoloMid { .. }) && !self.layout.walkable(p) {
                    p = self.retreat_step(i, home);
                }
                return Command::MoveTo(p);
            }
            if e.kind == Kind::Hero
                && t.kind == Kind::Hero
                && let Some(cast) = self.hero_combat_order_legacy(i, ti)
            {
                return cast;
            }
            if e.kind == Kind::Hero
                && t.kind == Kind::Hero
                && !self.entities.combat_clock(i).swinging()
                && self.entities.combat_clock(i).next_attack > self.tick + 4
                && e_pos.dist(t_pos) < 4.
            {
                return Command::MoveTo(self.retreat_step(i, home));
            }
            return Command::Attack(t.id);
        }
        if e.kind == Kind::Hero {
            if let Some((_, point, at)) = self.entities.last_seen(i)
                && self.tick.saturating_sub(at) <= 2 * TICK_HZ
                && e_pos.dist(point) > 1.
            {
                return Command::MoveTo(point);
            }
            if matches!(self.layout, Layout::SoloMid { .. }) {
                let side = self.entities.solo_side(i);
                if let Some((fi, _)) = self
                    .entities
                    .iter()
                    .enumerate()
                    .filter(|&(ai, ally)| {
                        ally.kind == Kind::Minion
                            && ally.team == e.team
                            && self.entities.hp(ai) > 0.
                            && self.entities.solo_side(ai) == side
                    })
                    .max_by(|(ai, _), (bi, _)| {
                        self.entities
                            .position(*ai)
                            .dist(home)
                            .total_cmp(&self.entities.position(*bi).dist(home))
                    })
                {
                    return Command::MoveTo(self.entities.position(fi));
                }
                return Command::MoveTo(if side == 0 {
                    enemy
                } else {
                    crate::maps::solo_side::anchor(e.team, side)
                });
            }
            if let Some(front) = self.rally[e.team as usize] {
                return Command::MoveTo(front.advance(home, 1.5));
            }
        }
        if e.stats.speed > 0. {
            Command::MoveTo(enemy)
        } else {
            Command::Stop
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, ItemEvent, LifecycleEvent};

    use super::*;
    use crate::BasicItem;
    use crate::Event;
    use crate::World;
    use halcyon_data::BotDifficulty;

    #[test]
    fn side_lane_rally_survives_crossing_the_wave_radius_but_does_not_start_behind() {
        let home = Position { x: 0., y: 0. };
        let front = Position { x: 0., y: 40. };
        let rally = Command::MoveTo(front);
        for side in [-1, 1] {
            for x in [39.2, 39.8, 40.3] {
                let pos = Position { x, y: 0. };
                assert!(rally_to_wave(side, home, pos, front, rally));
                assert!(!rally_to_wave(
                    side,
                    home,
                    pos,
                    front,
                    Command::MoveTo(home)
                ));
                assert!(!rally_to_wave(0, home, pos, front, rally));
                assert!(!rally_to_wave(
                    side,
                    home,
                    pos,
                    front,
                    Command::MoveTo(Position { x: 0., y: 39.9 })
                ));
            }
            assert!(!rally_to_wave(side, home, front, front, rally));
            assert!(!rally_to_wave(
                side,
                home,
                Position { x: 42., y: 0. },
                front,
                rally
            ));
            assert!(rally_to_wave(side, home, home, front, Command::Stop));
        }
    }

    #[test]
    fn aral_bot_commits_to_a_melee_target_only_while_in_reach() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(1, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.select_hero(0, "Reza", data).unwrap();
        world.tick = 30 * TICK_HZ;
        for (i, x) in [(0, 0.), (3, 1.), (4, 1.5)] {
            world.entities[i].team = u8::from(i != 0);
            world.entities.set_position(i, Position { x, y: 0. });
            world.entities[i].bot = false;
        }
        world.entities.set_ability_ranks(0, [0; 3]);
        world.entities.set_hp(3, 1.);
        world.step();
        let first = world.entities[4].id;
        let next = world.entities[3].id;
        world.entities.set_order(0, Command::Attack(first));
        assert_eq!(world.modern_hero_policy_order(0).0, Command::Attack(next));
        let played = world.tick;
        world.entities.combat_clock_mut(0).attempt = Some(crate::combat::Attempt::Melee { played });
        assert_eq!(world.modern_hero_policy_order(0).0, Command::Attack(first));
        world.entities.set_position(4, Position { x: 10., y: 0. });
        assert_eq!(world.modern_hero_policy_order(0).0, Command::Attack(next));
    }

    #[test]
    fn rise_bot_finishes_a_live_melee_swing_before_retargeting() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(1, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        world.select_hero(0, "Grumpjaw", data).unwrap();
        world.tick = 30 * TICK_HZ;
        for (i, x) in [(0, 0.), (1, 2.), (2, 1.)] {
            world.entities[i].team = u8::from(i != 0);
            world.entities.set_position(i, Position { x, y: 0. });
            world.entities[i].bot = false;
        }
        world.entities.set_ability_ranks(0, [0; 3]);
        world.entities[2].kind = Kind::Minion;
        world.entities.set_hp(2, 1.);
        world.step();
        let first = world.entities[1].id;
        let next = world.entities[2].id;
        world.entities.set_order(0, Command::Attack(first));
        let played = world.tick;
        world.entities.combat_clock_mut(0).attempt = Some(crate::combat::Attempt::Melee { played });
        assert_eq!(world.modern_hero_policy_order(0).0, Command::Attack(first));
        world.entities.combat_clock_mut(0).interrupt_attack();
        assert_eq!(world.modern_hero_policy_order(0).0, Command::Attack(next));
    }

    #[test]
    fn bot_drivers_do_not_start_combat_during_native_prep() {
        let data = halcyon_data::GameData::builtin();
        let mut fold = World::from_data(3, 6, data).unwrap();
        fold.use_six_human_roster().unwrap();
        fold.use_halcyon_fold().unwrap();
        let mut aral = World::from_data(4, 6, data).unwrap();
        aral.use_six_human_roster().unwrap();
        aral.use_aral_lane().unwrap();
        let mut solo = World::from_data(5, 10, data).unwrap();
        solo.use_sovereigns_rise_5v5(Some(data)).unwrap();
        for mut world in [fold, aral, solo] {
            world.entities[0].bot = true;
            let prep = world.match_prep_ticks().unwrap();
            let start = world.entities.position(0);
            while world.tick < prep - 1 {
                let decision = world.plan_virtual_player_commands(1);
                assert!(
                    decision
                        .iter()
                        .all(|cmd| matches!(cmd, Command::Buy(_) | Command::Learn(_)))
                );
                world.step();
                assert_eq!(world.entities.position(0), start);
                assert_eq!(world.bot_bt_tick_count(1), None);
            }
            let evaluation = world.evaluate_hero_policy(1).unwrap();
            assert_eq!(evaluation.order, Command::Stop);
            assert!(evaluation.active_item.is_none());
            for _ in 0..=world.decision_interval(&world.entities[0]) {
                world.step();
            }
            assert!(world.bot_bt_tick_count(1).is_some());
        }
    }

    #[test]
    fn modern_ai_zero_divergence_state_digest_across_solomid_aral_and_opted_in_validation() {
        // 1. SoloMid with Hard difficulty (3-tick BT cadence)
        let mut s1 = World::new(11, 0);
        let mut s2 = World::new(11, 0);
        s1.use_solo_mid_lane().unwrap();
        s2.use_solo_mid_lane().unwrap();
        s1.set_bot_difficulty(Some(BotDifficulty::Hard));
        s2.set_bot_difficulty(Some(BotDifficulty::Hard));
        for tick in 1..=1_500 {
            assert_eq!(s1.step(), s2.step(), "solomid events at tick {tick}");
            if tick % 250 == 0 {
                assert_eq!(
                    s1.state_digest(),
                    s2.state_digest(),
                    "solomid digest at {tick}"
                );
            }
        }
        assert_eq!(s1.state_digest(), s2.state_digest());

        // 2. ARAL with VeryHard difficulty (2-tick BT cadence)
        let mut a1 = World::new(19, 6);
        let mut a2 = World::new(19, 6);
        a1.use_six_human_roster().unwrap();
        a2.use_six_human_roster().unwrap();
        for w in [&mut a1, &mut a2] {
            for idx in 0..w.entities.len() {
                if w.entities[idx].kind == Kind::Hero {
                    w.entities[idx].bot = true;
                }
            }
            w.use_aral_lane().unwrap();
            w.set_bot_difficulty(Some(BotDifficulty::VeryHard));
        }
        for tick in 1..=1_500 {
            assert_eq!(a1.step(), a2.step(), "aral events at tick {tick}");
            if tick % 250 == 0 {
                assert_eq!(
                    a1.state_digest(),
                    a2.state_digest(),
                    "aral digest at {tick}"
                );
            }
        }
        assert_eq!(a1.state_digest(), a2.state_digest());

        // 3. Opted-in Validation with Medium difficulty (5-tick BT cadence)
        let mut v1 = World::new(5, 0);
        let mut v2 = World::new(5, 0);
        for w in [&mut v1, &mut v2] {
            w.set_modern_ai(true);
            w.set_bot_difficulty(Some(BotDifficulty::Medium));
        }
        for tick in 1..=1_500 {
            assert_eq!(v1.step(), v2.step(), "validation events at tick {tick}");
        }
        assert_eq!(v1.state_digest(), v2.state_digest());
    }

    #[test]
    fn modern_ai_performance_sanity_with_bot_diagnostics() {
        let mut w = World::new(23, 0);
        w.use_solo_mid_lane().unwrap();
        w.tick = w.match_prep_ticks().unwrap();
        w.set_bot_difficulty(Some(BotDifficulty::VeryHard));
        let mut diag = BotDiagnostics::new(&w);
        let started = std::time::Instant::now();
        for _ in 0..1_000 {
            w.step_diagnosed(&mut diag);
        }
        let elapsed = started.elapsed();
        assert_eq!(diag.heroes().len(), 10);
        for row in diag.heroes().values() {
            assert!(row.decisions >= 400);
            assert!(
                row.rejected_orders.is_empty(),
                "unexpected rejected orders: {:?}",
                row.rejected_orders
            );
        }
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "1000 VeryHard SoloMid ticks took {elapsed:?}"
        );
    }

    #[test]
    fn cross_feature_61_hero_kits_active_items_5v5_recall_and_objectives_work_deterministically() {
        // 1. Batch B HeroKit (61-hero kit + level-1 C) + AI utility + Command::ActivateItem (`Aegis`).
        let run_hero_and_item = || {
            let mut w = World::new(31, 0);
            w.use_solo_mid_lane().unwrap();
            w.tick = w.match_prep_ticks().unwrap();
            w.set_bot_difficulty(Some(BotDifficulty::VeryHard));
            w.enable_builtin_hero_kits();

            w.entities[0].type_id = EntityTemplate::Malene.as_raw();
            w.entities.set_ability_ranks(0, [1, 1, 0]);
            let mut v0 = w.entities.vitals(0);
            v0.energy = 400.0;
            v0.max_energy = 400.0;
            let unequipped_max_hp = v0.max_hp;
            w.entities.set_vitals(0, v0);
            let tick = w.tick;
            w.entities.status_mut(0).slow_from(2, 0.75, tick + 50, tick);
            w.entities.set_gold(0, 5000);
            w.shop.enable_all_store_for_test();
            w.purchase(1, BasicItem::Aegis).unwrap();
            // Buying keeps the filled share, and at exactly half health the bot
            // retreats. Wound it afterwards by half of its unequipped health.
            let wounded_hp = w.entities.max_hp(0) - unequipped_max_hp * 0.50;
            w.entities.set_hp(0, wounded_hp);
            w.entities.set_position(0, Position { x: 17.0, y: 0.0 });
            w.entities.set_position(1, Position { x: 20.0, y: 0.0 });
            // Place a second enemy hero close by to guarantee high teamfight threat for Aegis.
            w.entities.set_position(3, Position { x: 20.5, y: 0.5 });

            let mut saw_cast = false;
            let mut saw_item = false;
            for _ in 0..20 {
                for ev in w.step() {
                    if matches!(ev, Event::Combat(CombatEvent::Cast { source: 1, .. })) {
                        saw_cast = true;
                    }
                    if matches!(
                        ev,
                        Event::Item(ItemEvent::ItemActivated {
                            actor: 1,
                            kind: BasicItem::Aegis,
                            ..
                        })
                    ) {
                        saw_item = true;
                    }
                }
            }
            (saw_cast, saw_item, w.state_digest())
        };
        let (cast_a, item_a, dig_a) = run_hero_and_item();
        let (cast_b, item_b, dig_b) = run_hero_and_item();
        assert!(cast_a, "expected AI + HeroKit cast for Batch B hero");
        assert!(item_a, "expected AI + item_actives Aegis activation");
        assert_eq!((cast_a, item_a, dig_a), (cast_b, item_b, dig_b));

        // 2. 5v5 free-roam AI bounds (Blackclaw/Ghostwing pits) + safe Recall channel completion.
        let mut w5 = World::new(37, 0);
        w5.use_sovereigns_rise_5v5(None).unwrap();
        w5.tick = w5.match_prep_ticks().unwrap();
        w5.set_bot_difficulty(Some(BotDifficulty::VeryHard));
        assert!(w5.is_position_walkable(Position { x: 2.85, y: -29.77 }));
        assert!(w5.is_position_reachable(w5.entities.position(0), Position { x: -2.85, y: 29.77 }));
        w5.entities.set_position(0, Position { x: -2.85, y: 29.77 });
        w5.entities.set_hp(0, w5.entities.max_hp(0) * 0.20);
        let mut recall_started = false;
        let mut recall_completed = false;
        for _ in 0..200 {
            let events = w5.step();
            if w5
                .hero_5v5_status(1)
                .is_some_and(|st| st.recalling_until.is_some())
            {
                recall_started = true;
            }
            if events.iter().any(|ev| {
                matches!(
                    ev,
                    Event::Lifecycle(LifecycleEvent::RecallComplete { id: 1, .. })
                )
            }) {
                recall_completed = true;
                break;
            }
        }
        assert!(
            recall_started,
            "expected 5v5 bot to initiate Command::Recall"
        );
        assert!(
            recall_completed,
            "expected 5v5 bot to complete Command::Recall"
        );
        assert!(w5.hero_5v5_status(1).unwrap().homeguard_active);

        // 3. Mode-agnostic objective template classification across 5v5, 3v3, and Blitz.
        assert_eq!(
            World::classify_objective(332),
            Some(ObjectiveKind::Blackclaw)
        );
        assert_eq!(
            World::classify_objective(331),
            Some(ObjectiveKind::Ghostwing)
        );
        assert_eq!(World::classify_objective(363), Some(ObjectiveKind::Kraken));
        assert_eq!(
            World::classify_objective(362),
            Some(ObjectiveKind::GoldMine)
        );
        assert_eq!(
            World::classify_objective(361),
            Some(ObjectiveKind::MinionMine)
        );
        assert_eq!(World::classify_objective(311), Some(ObjectiveKind::Sentry));
    }

    #[test]
    fn difficulty_tiers_produce_measurable_combat_farming_kiting_skillshot_item_and_objective_differences()
     {
        use crate::{AbilitySlot, BasicItem, CastTarget};

        // 1. Last-hit threshold & hold-fire vs premature auto-attacks in LanePush.
        let make_lasthit_world = |diff| {
            let mut w = World::new(41, 0);
            w.use_solo_mid_lane().unwrap();
            w.set_bot_difficulty(Some(diff));
            for idx in 0..w.entities.len() {
                if matches!(w.entities[idx].kind, Kind::Hero | Kind::Minion) {
                    w.entities.set_hp(idx, 0.0);
                }
            }
            w.entities.set_hp(0, w.entities.max_hp(0));
            w.entities.set_position(0, Position { x: -4.0, y: 0.0 });
            w.entities[0].stats.weapon = 60.0;
            // Enemy hero at edge of range + enemy minion at 1.5x weapon HP (90 HP) with lethal focus hero choice.
            w.entities.set_hp(1, w.entities.max_hp(1));
            w.entities.set_position(1, Position { x: 0.0, y: 0.5 });
            w.next_id = 9001;
            let mid = w.spawn(1, Kind::Minion, 4, Position { x: -1.0, y: 0.0 }, false);
            assert_eq!(mid, 9001);
            let m_idx = w.index(mid).unwrap();
            w.entities[m_idx].type_id = 215;
            let mut m_vitals = w.entities.vitals(m_idx);
            m_vitals.hp = 90.0;
            m_vitals.max_hp = 300.0;
            w.entities.set_vitals(m_idx, m_vitals);
            w
        };
        let w_ve_lh = make_lasthit_world(BotDifficulty::VeryEasy);
        let w_vh_lh = make_lasthit_world(BotDifficulty::VeryHard);
        // VeryEasy prematurely treats 90 HP minion (1.5x weapon) as Tier 0 last-hit over enemy hero,
        // whereas VeryHard (1.0x lethal threshold) focuses the enemy hero instead of wasting an auto early.
        assert_eq!(w_ve_lh.decide(0), Command::Attack(9001));
        assert_eq!(w_vh_lh.decide(0), Command::Attack(w_vh_lh.entities[1].id));

        // 2. Skillshot lead prediction on a perpendicularly moving enemy hero.
        let make_skillshot_world = |diff| {
            let mut w = World::new(42, 0);
            w.use_solo_mid_lane().unwrap();
            w.enable_builtin_hero_kits();
            w.set_bot_difficulty(Some(diff));
            for idx in 2..w.entities.len() {
                if matches!(w.entities[idx].kind, Kind::Hero | Kind::Minion) {
                    w.entities.set_hp(idx, 0.0);
                }
            }
            w.entities[0].type_id = EntityTemplate::Yates.as_raw();
            w.entities.set_ability_ranks(0, [1, 0, 0]);
            let mut v0 = w.entities.vitals(0);
            v0.energy = 400.0;
            v0.max_energy = 400.0;
            w.entities.set_vitals(0, v0);
            w.entities.set_position(0, Position { x: -10.0, y: 0.0 });
            w.entities.set_position(1, Position { x: -4.0, y: 0.0 });
            w.entities[1].stats.speed = 4.2;
            w.entities
                .set_order(1, Command::MoveTo(Position { x: -4.0, y: 12.0 }));
            w
        };
        let w_ve_sk = make_skillshot_world(BotDifficulty::VeryEasy);
        let w_vh_sk = make_skillshot_world(BotDifficulty::VeryHard);
        match (w_ve_sk.decide(0), w_vh_sk.decide(0)) {
            (
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(ve_pt),
                },
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(vh_pt),
                },
            ) => {
                assert!(
                    ve_pt.y.abs() < 0.05,
                    "VeryEasy should aim at static position without leading: {ve_pt:?}"
                );
                assert!(
                    vh_pt.y > 0.5,
                    "VeryHard should lead moving target along +Y velocity: {vh_pt:?}"
                );
            }
            other => {
                panic!("expected directional Yates A casts for skillshot comparison, got {other:?}")
            }
        }

        // 3. Orb-walk kiting, hazard dodging, & retreat HP/Recall threshold differences.
        let make_kite_world = |diff| {
            let mut w = World::new(43, 0);
            w.use_solo_mid_lane().unwrap();
            w.tick = w.match_prep_ticks().unwrap();
            w.set_bot_difficulty(Some(diff));
            for idx in 2..w.entities.len() {
                if matches!(w.entities[idx].kind, Kind::Hero | Kind::Minion) {
                    w.entities.set_hp(idx, 0.0);
                }
            }
            w.entities.set_position(0, Position { x: -12.0, y: 0.0 });
            w.entities[0].stats.range = 6.0;
            w.entities.combat_clock_mut(0).next_attack = w.tick + 8;
            w.entities.set_position(1, Position { x: -8.5, y: 0.0 });
            w
        };
        let w_ve_kt = make_kite_world(BotDifficulty::VeryEasy);
        let w_vh_kt = make_kite_world(BotDifficulty::VeryHard);
        assert!(matches!(w_ve_kt.decide(0), Command::Attack(_)));
        assert!(matches!(w_vh_kt.decide(0), Command::MoveTo(_)));

        // Hazard dodging on Lorelai water pool when attack cooldown is ready (`next_attack == 0`).
        let make_hazard_world = |diff| {
            let mut w = World::new(48, 0);
            w.use_solo_mid_lane().unwrap();
            w.set_bot_difficulty(Some(diff));
            for idx in 2..w.entities.len() {
                if matches!(w.entities[idx].kind, Kind::Hero | Kind::Minion) {
                    w.entities.set_hp(idx, 0.0);
                }
            }
            w.entities.set_position(0, Position { x: -12.0, y: 0.0 });
            w.entities[0].stats.range = 6.0;
            w.entities.combat_clock_mut(0).next_attack = 0;
            w.entities.set_position(1, Position { x: -8.5, y: 0.0 });
            w.entities
                .spawn_spell(crate::heroes::native::lorelai::Water::test_hazard_at(
                    1,
                    Position { x: -11.0, y: 0.0 },
                ));
            w
        };
        assert!(matches!(
            make_hazard_world(BotDifficulty::VeryEasy).decide(0),
            Command::Attack(_)
        ));
        assert!(matches!(
            make_hazard_world(BotDifficulty::VeryHard).decide(0),
            Command::MoveTo(_)
        ));

        // Retreat & Recall trigger at 28% HP (concealed 5v5 jungle spot).
        let make_recall_world = |diff| {
            let mut w = World::new(44, 0);
            w.use_sovereigns_rise_5v5(None).unwrap();
            w.set_bot_difficulty(Some(diff));
            w.entities.set_position(0, Position { x: -2.85, y: 29.77 });
            w.entities.set_hp(0, w.entities.max_hp(0) * 0.28);
            let threat = w.evaluate_threat(0);
            (w.evaluate_macro_bt_readonly(0, &threat), w.decide(0))
        };
        let (bb_ve, cmd_ve) = make_recall_world(BotDifficulty::VeryEasy);
        let (bb_vh, cmd_vh) = make_recall_world(BotDifficulty::VeryHard);
        assert_ne!(bb_ve.mode, MacroMode::Retreat);
        assert_ne!(cmd_ve, Command::Recall);
        assert_eq!(bb_vh.mode, MacroMode::Retreat);
        assert_eq!(cmd_vh, Command::Recall);

        // 4. Objective rotation eagerness (`GoldMine` in 3v3 Halcyon Fold at 40% HP & ~22m range).
        let make_obj_world = |diff| {
            let mut w = World::new(45, 6);
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.use_halcyon_fold().unwrap();
            w.tick = crate::maps::fold_3v3::GOLD_MINE_FIRST_SPAWN_TICK - 1;
            w.step();
            w.set_bot_difficulty(Some(diff));
            // Seat 2 (second hero on team 0) is a jungler bot, not primary laner.
            w.entities[2].bot = true;
            w.entities.set_position(2, Position { x: 0.2, y: 17.5 });
            w.entities.set_hp(2, w.entities.max_hp(2) * 0.40);
            w.best_objective_for(2)
        };
        assert!(make_obj_world(BotDifficulty::VeryEasy).is_none());
        assert_eq!(
            make_obj_world(BotDifficulty::VeryHard).map(|o| o.kind),
            Some(ObjectiveKind::GoldMine)
        );

        // 5. Active item score threshold + usage probability gate.
        let run_active_items = |diff| {
            let mut w = World::new(46, 0);
            w.use_solo_mid_lane().unwrap();
            w.set_bot_difficulty(Some(diff));
            w.enable_builtin_hero_kits();
            w.shop.enable_all_store_for_test();
            w.entities.set_gold(0, 5000);
            w.purchase(1, BasicItem::HalcyonChargers).unwrap();
            w.entities.set_position(0, Position { x: -30.0, y: 0.0 });
            w.entities.set_position(1, Position { x: -24.0, y: 0.0 });
            let threat = w.evaluate_threat(0);
            let mut activations = 0u32;
            for _ in 0..25 {
                w.tick += 1;
                if w.best_executable_active_item(0, &threat, MacroMode::LanePush, 12.0)
                    .is_some()
                {
                    activations += 1;
                }
            }
            activations
        };
        assert_eq!(run_active_items(BotDifficulty::VeryEasy), 0);
        assert_eq!(run_active_items(BotDifficulty::VeryHard), 25);

        let run_aegis_triggers = |diff| {
            let mut w = World::new(47, 0);
            w.use_solo_mid_lane().unwrap();
            w.set_bot_difficulty(Some(diff));
            w.shop.enable_all_store_for_test();
            w.entities.set_gold(0, 5000);
            w.purchase(1, BasicItem::Aegis).unwrap();
            w.entities.set_hp(0, w.entities.max_hp(0) * 0.25);
            w.entities.status_mut(0).slow_from(2, 0.75, 200, 0);
            w.entities.set_position(0, Position { x: 17.0, y: 0.0 });
            w.entities.set_position(1, Position { x: 20.0, y: 0.0 });
            w.entities.set_position(3, Position { x: 20.5, y: 0.5 });
            let threat = w.evaluate_threat(0);
            let mut triggers = 0u32;
            for _ in 0..30 {
                w.tick += 1;
                if w.best_executable_active_item(0, &threat, MacroMode::Retreat, 15.0)
                    .is_some()
                {
                    triggers += 1;
                }
            }
            triggers
        };
        let ve_aegis_triggers = run_aegis_triggers(BotDifficulty::VeryEasy);
        let vh_aegis_triggers = run_aegis_triggers(BotDifficulty::VeryHard);
        assert!(
            ve_aegis_triggers < 20,
            "VeryEasy usage_pct should throttle Aegis: {ve_aegis_triggers}"
        );
        assert_eq!(vh_aegis_triggers, 30);
    }

    #[test]
    fn ai_respects_cast_range_for_self_aoe_and_targeted_skills() {
        use crate::{AbilitySlot, CastTarget};

        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(37, 2, data).unwrap();
        w.assign_teams(&[0, 1]).unwrap();
        w.select_hero(0, "Flicker", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_modern_ai(true);
        w.entities.set_level(0, 9);
        w.entities.set_skill_points(0, 9);
        w.entities.set_energy(0, w.entities.max_energy(0));
        // Learn only Flicker B (InstantSelf AoE, radius 4.0) while seat 0 is still human.
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.entities[0].bot = true;

        w.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 16.3, y: 0.0 });
        w.tick = 100;

        let bb = macro_bt::MacroBlackboard {
            mode: MacroMode::LanePush,
            focus_entity: None,
            anchor: Position { x: 0.0, y: 0.0 },
            mode_entered_tick: 0,
            recall_started_tick: None,
            retreat_committed: false,
            last_step_tick: 0,
            turret_exit_until: 0,
            motion_hold_until: 0,
            last_motion_was_kite: false,
            last_move_heading: None,
            heading_locked_until: 0,
        };

        // Flicker B must NOT be cast when enemy is 16.3 units away.
        let far_cmd = w.hero_utility_cast_order(0, Some(1), &w.evaluate_threat(0), &bb);
        assert!(
            !matches!(
                far_cmd,
                Some(Command::Cast {
                    slot: AbilitySlot::B,
                    ..
                })
            ),
            "Flicker B must not cast at 16.3 distance: {far_cmd:?}"
        );

        // kit_castable rejects out-of-range Point and invalid Entity target for InstantSelf.
        assert!(
            w.kit_castable(
                0,
                AbilitySlot::B,
                CastTarget::Point(Position { x: 16.3, y: 0.0 })
            )
            .is_err()
        );
        assert!(
            w.kit_castable(0, AbilitySlot::B, CastTarget::Entity(2))
                .is_err()
        );

        // Inside 4.0 AoE radius, Flicker B is cast with SelfCast.
        w.entities.set_position(1, Position { x: 3.0, y: 0.0 });
        let near_cmd = w.hero_utility_cast_order(0, Some(1), &w.evaluate_threat(0), &bb);
        assert_eq!(
            near_cmd,
            Some(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            })
        );

        // Also verify Flicker A (GroundPoint, range 8.0) rejects far Point, far Entity, and SelfCast.
        w.entities[0].bot = false;
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.entities.set_position(1, Position { x: 16.3, y: 0.0 });
        assert!(
            w.kit_castable(
                0,
                AbilitySlot::A,
                CastTarget::Point(Position { x: 16.3, y: 0.0 })
            )
            .is_err()
        );
        assert!(
            w.kit_castable(0, AbilitySlot::A, CastTarget::Entity(2))
                .is_err()
        );
        assert!(
            w.kit_castable(0, AbilitySlot::A, CastTarget::SelfCast)
                .is_err()
        );
    }
}
