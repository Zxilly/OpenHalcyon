//! Deterministic, zero-allocation Layer 4 threat & influence map evaluation.

use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::VisionDeviceKind;
use crate::ecs::rules::Layout;

fn nearest_on_field(probe: Position, start: Position, end: Position) -> Position {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-6 {
        return start;
    }
    let along = (((probe.x - start.x) * dx + (probe.y - start.y) * dy) / len_sq).clamp(0., 1.);
    Position {
        x: start.x + dx * along,
        y: start.y + dy * along,
    }
}

/// Normalized influence and danger assessment around an actor or probe point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThreatAssessment {
    pub probe: Position,
    pub in_enemy_turret_range: bool,
    pub allied_minion_tanking_turret: bool,
    pub targeted_by_enemy_turret: bool,
    pub enemy_hero_under_turret: bool,
    pub undefended_turret_threat: f32,
    pub nearest_turret_id: Option<u32>,
    pub nearest_turret_pos: Position,
    pub nearest_turret_range: f32,
    pub hero_burst_threat: f32,
    pub hazard_threat: f32,
    pub allied_turret_cover: bool,
    pub allied_minion_cover: u8,
    pub nearby_allied_heroes: u8,
    pub nearby_enemy_heroes: u8,
    pub enemy_heroes_in_attack_range: u8,
    pub lowest_ally_id: Option<u32>,
    pub lowest_ally_hp_ratio: f32,
    pub bush_concealed: bool,
    pub fog_ambush_risk: f32,
    pub threat_centroid: Position,
    pub hazard_repulsion: Position,
    pub strongest_threat_id: Option<u32>,
    pub total_threat: f32,
}

impl ThreatAssessment {
    pub(super) fn needs_dodge(&self, threshold: f32) -> bool {
        self.hazard_threat >= threshold
            && (self.hazard_repulsion.x != 0.0 || self.hazard_repulsion.y != 0.0)
    }
}

impl Default for ThreatAssessment {
    fn default() -> Self {
        Self {
            probe: Position::default(),
            in_enemy_turret_range: false,
            allied_minion_tanking_turret: false,
            targeted_by_enemy_turret: false,
            enemy_hero_under_turret: false,
            undefended_turret_threat: 0.0,
            nearest_turret_id: None,
            nearest_turret_pos: Position::default(),
            nearest_turret_range: 0.0,
            hero_burst_threat: 0.0,
            hazard_threat: 0.0,
            allied_turret_cover: false,
            allied_minion_cover: 0,
            nearby_allied_heroes: 0,
            nearby_enemy_heroes: 0,
            enemy_heroes_in_attack_range: 0,
            lowest_ally_id: None,
            lowest_ally_hp_ratio: 1.0,
            bush_concealed: false,
            fog_ambush_risk: 0.0,
            threat_centroid: Position::default(),
            hazard_repulsion: Position::default(),
            strongest_threat_id: None,
            total_threat: 0.0,
        }
    }
}

impl Room<'_> {
    /// Returns `true` when `p` is valid movement ground in the active layout or navmesh.
    pub(crate) fn is_position_walkable(&self, p: Position) -> bool {
        if !p.x.is_finite() || !p.y.is_finite() {
            return false;
        }
        if self.native_navigation.is_none()
            && matches!(
                self.layout,
                Layout::HalcyonFold { .. } | Layout::Blitz { .. }
            )
        {
            return crate::nav::fold_mesh::can_project(p)
                && (crate::nav::fold_mesh::has_ground(p)
                    || crate::nav::fold_mesh::nearest_ground(p, 1.25).is_some());
        }
        self.layout.walkable(p)
            || (self.map_5v5.is_some() && crate::maps::sovereigns_5v5::in_5v5_bounds(p))
            || self
                .native_navigation
                .as_ref()
                .is_some_and(|map| map.can_project(p))
    }

    /// Returns `true` when a hero at `from` can legally path toward `to`.
    pub(crate) fn is_position_reachable(&self, from: Position, to: Position) -> bool {
        if !self.is_position_walkable(to) {
            return false;
        }
        if let Some(nav) = self.native_navigation.as_ref() {
            return nav.can_route(from, to);
        }
        if self.map_5v5.is_some() {
            return true;
        }
        match self.layout {
            Layout::SoloMid { .. } => crate::maps::solo_side::steer(from, to).is_some(),
            Layout::HalcyonFold { .. } | Layout::Blitz { .. } => {
                crate::nav::fold_mesh::can_project(to)
                    && crate::nav::fold_mesh::route(from, to).is_some()
            }
            Layout::Validation | Layout::Aral { .. } => true,
        }
    }

    /// Evaluates deterministic threat & influence around hero `hero_idx` at its live position.
    pub fn evaluate_threat(&self, hero_idx: usize) -> ThreatAssessment {
        let probe = self.entities.position(hero_idx);
        self.evaluate_threat_at(hero_idx, probe)
    }

    /// Evaluates deterministic threat & influence for hero `hero_idx` at candidate `probe`.
    /// Performs zero heap allocations and breaks all ties deterministically by `entity.id`.
    pub fn evaluate_threat_at(&self, hero_idx: usize, probe: Position) -> ThreatAssessment {
        use halcyon_data::BotDifficultyExt;

        let hero = &self.entities[hero_idx];
        let hero_pos = self.entities.position(hero_idx);
        let profile = self.effective_bot_difficulty(hero_idx).behavior_profile();
        let mut out = ThreatAssessment {
            probe,
            ..ThreatAssessment::default()
        };
        let hero_vitals = self.entities.vitals(hero_idx);
        let hero_max_hp = hero_vitals.max_hp.max(1.0);
        let enemy_team = 1 - hero.team;

        // 1. Scan actors in deterministic ActorMetadata order (ties broken by entity.id).
        let mut nearest_turret_rank: Option<(f32, u32)> = None;
        let mut strongest_threat_rank: Option<(f32, u32)> = None;
        let mut lowest_ally_rank: Option<(f32, u32)> = None;
        let mut weighted_threat_x = 0.0_f32;
        let mut weighted_threat_y = 0.0_f32;
        let mut threat_weight_sum = 0.0_f32;

        for (actor_idx, actor) in self.entities.iter().enumerate() {
            let actor_vitals = self.entities.vitals(actor_idx);
            if actor_vitals.hp <= 0.0 {
                continue;
            }
            let actor_pos = self.entities.position(actor_idx);
            let d = probe.dist(actor_pos);
            if actor.team == hero.team {
                match actor.kind {
                    Kind::Minion if d <= 7.5 => {
                        out.allied_minion_cover = out.allied_minion_cover.saturating_add(1);
                    }
                    Kind::Tower if actor.stats.range > 0.0 && d <= actor.stats.range + 1.5 => {
                        out.allied_turret_cover = true;
                    }
                    Kind::Hero if actor.id != hero.id && d <= 12.0 => {
                        out.nearby_allied_heroes = out.nearby_allied_heroes.saturating_add(1);
                        let ratio =
                            (actor_vitals.hp / actor_vitals.max_hp.max(1.0)).clamp(0.0, 1.0);
                        let better = lowest_ally_rank
                            .is_none_or(|(best_r, best_id)| (ratio, actor.id) < (best_r, best_id));
                        if better {
                            lowest_ally_rank = Some((ratio, actor.id));
                            out.lowest_ally_id = Some(actor.id);
                            out.lowest_ally_hp_ratio = ratio;
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if actor.kind == Kind::Tower {
                let range = actor.stats.range.max(1.0);
                let visible_or_near = d <= range + 4.5 || self.visible_index(hero.team, actor_idx);
                if visible_or_near {
                    let rank = (d, actor.id);
                    if nearest_turret_rank.is_none_or(|best| rank < best) {
                        nearest_turret_rank = Some(rank);
                        out.nearest_turret_id = Some(actor.id);
                        out.nearest_turret_pos = actor_pos;
                        out.nearest_turret_range = range;
                    }
                    let targeting_hero = probe == hero_pos
                        && (self.entities.order(actor_idx) == crate::Command::Attack(hero.id)
                            || self.entities.combat_clock(actor_idx).turret_hero_aggro
                                == Some(hero.id));
                    if targeting_hero && d <= range + 1.5 {
                        out.targeted_by_enemy_turret = true;
                    }
                    if d <= range + 0.5 {
                        out.in_enemy_turret_range = true;
                        let tanked = self.entities.iter().enumerate().any(|(ai, ally)| {
                            ally.team == hero.team
                                && ally.kind == Kind::Minion
                                && self.entities.hp(ai) > 0.0
                                && self.entities.position(ai).dist(actor_pos) <= range
                        });
                        if tanked {
                            out.allied_minion_tanking_turret = true;
                        }
                        if targeting_hero {
                            let depth = ((range + 0.5 - d) / range).clamp(0.25, 1.0);
                            out.undefended_turret_threat = ((out.undefended_turret_threat
                                + (1.25 + 0.35 * depth) * profile.turret_caution)
                                .min(2.0))
                            .clamp(0.0, 2.0);
                        } else if !tanked {
                            let depth = ((range + 0.5 - d) / range).clamp(0.25, 1.0);
                            out.undefended_turret_threat = ((out.undefended_turret_threat
                                + (0.75 + 0.35 * depth) * profile.turret_caution)
                                .min(1.5 * profile.turret_caution))
                            .clamp(0.0, 2.0);
                        }
                        if self.entities.iter().enumerate().any(|(ei, eh)| {
                            eh.team != hero.team
                                && eh.kind == Kind::Hero
                                && self.entities.hp(ei) > 0.0
                                && self.visible_index(hero.team, ei)
                                && self.entities.position(ei).dist(actor_pos) <= range + 1.0
                        }) {
                            out.enemy_hero_under_turret = true;
                        }
                    }
                }
                continue;
            }

            if actor.kind == Kind::Hero {
                let eff_range = actor.stats.range.max(2.0);
                let threat_horizon = eff_range + 5.0;
                if d <= threat_horizon && self.hero_sees(hero_idx, actor_idx, d) {
                    out.nearby_enemy_heroes = out.nearby_enemy_heroes.saturating_add(1);
                    if d <= eff_range + 0.75 {
                        out.enemy_heroes_in_attack_range =
                            out.enemy_heroes_in_attack_range.saturating_add(1);
                    }
                    let offensive_power = actor.stats.weapon
                        + 0.55 * actor.item_stats.crystal
                        + 18.0 * f32::from(self.entities.level(actor_idx));
                    let proximity = ((threat_horizon - d) / threat_horizon).clamp(0.12, 1.0);
                    let hp_factor =
                        (actor_vitals.hp / actor_vitals.max_hp.max(1.0)).clamp(0.25, 1.0);
                    let single_threat =
                        (offensive_power / (hero_max_hp * 0.48)) * proximity * hp_factor;
                    out.hero_burst_threat += single_threat;
                    weighted_threat_x += actor_pos.x * single_threat;
                    weighted_threat_y += actor_pos.y * single_threat;
                    threat_weight_sum += single_threat;
                    // Higher threat sorts first; lower actor.id breaks exact ties.
                    let rank = (-single_threat, actor.id);
                    if strongest_threat_rank.is_none_or(|best| rank < best) {
                        strongest_threat_rank = Some(rank);
                        out.strongest_threat_id = Some(actor.id);
                    }
                }
            }
        }

        // 2. Evaluate active spell hazard zones & visible/detonating traps.
        let mut repulse_x = 0.0_f32;
        let mut repulse_y = 0.0_f32;
        let mut add_hazard = |pos: Position, radius: f32, weight: f32| {
            let d = probe.dist(pos);
            if d <= radius + 1.5 {
                let intensity = ((radius + 1.5 - d) / (radius + 1.5)).clamp(0.1, 1.0)
                    * weight
                    * profile.hazard_awareness;
                out.hazard_threat += intensity;
                let dx = probe.x - pos.x;
                let dy = probe.y - pos.y;
                let norm = dx.hypot(dy).max(0.001);
                repulse_x += (dx / norm) * intensity;
                repulse_y += (dy / norm) * intensity;
            }
        };

        for field in self
            .entities
            .spells::<crate::heroes::native::sigil::Field>()
            .filter(|field| field.active(self.tick))
        {
            let (team, center, radius) = field.hazard_circle();
            if team != hero.team && self.sees_position(hero.team, center) {
                add_hazard(center, radius, 0.35);
            }
        }
        for field in self
            .entities
            .spells::<crate::heroes::native::bulwark::Field>()
        {
            let (team, center, radius) = field.hazard_circle(self);
            if team != hero.team && self.sees_position(hero.team, center) {
                add_hazard(center, radius, 0.40);
            }
        }
        for water in self
            .entities
            .spells::<crate::heroes::native::lorelai::Water>()
        {
            if let Some((team, pos, radius)) = water.hazard_circle()
                && team != hero.team
                && self.sees_position(hero.team, pos)
            {
                add_hazard(pos, radius, 0.35);
            }
        }
        // These fields keep dealing damage after their caster dies. Judge
        // the visible footprint, including the ends of a line volley.
        use crate::heroes::engine::{KitEffect, KitEffectKind, effects::TRIPWIRE_HIT_RADIUS};
        for effect in self.entities.spells::<KitEffect>() {
            if effect.team == hero.team {
                continue;
            }
            let center = effect.position;
            let (nearest, radius) = match &effect.kind {
                KitEffectKind::SkaarfGoop(pool)
                    if pool.burning && (pool.arrives..pool.end_tick).contains(&self.tick) =>
                {
                    (center, crate::heroes::kits::skaarf::RADIUS)
                }
                // Silvernail can silence a hero again every second.
                KitEffectKind::SegmentBarrier {
                    is_ring_arena: false,
                    armed_at,
                    end_tick,
                    end_pos,
                    ..
                } if (*armed_at..*end_tick).contains(&self.tick) => (
                    nearest_on_field(probe, center, *end_pos),
                    TRIPWIRE_HIT_RADIUS,
                ),
                // The missile pattern is visible at cast. Waiting for the
                // first stun before dodging leaves no time to escape.
                KitEffectKind::SkyeVolley {
                    shape, end_tick, ..
                } if self.tick <= *end_tick => {
                    let reach = crate::ecs::world::basic_attack_collision_radius(hero);
                    match *shape {
                        crate::SkyeVolleyShape::Cluster => (center, 2. + reach),
                        crate::SkyeVolleyShape::Line { forward: [x, z] } => {
                            let a = Position {
                                x: center.x - 4. * z,
                                y: center.y + 4. * x,
                            };
                            let b = Position {
                                x: center.x + 4. * z,
                                y: center.y - 4. * x,
                            };
                            (nearest_on_field(probe, a, b), 1. + reach)
                        }
                    }
                }
                _ => continue,
            };
            if self.sees_position(hero.team, nearest) {
                add_hazard(nearest, radius, 0.70);
            }
        }
        for device in self.vision_devices() {
            if device.team != hero.team && device.kind == VisionDeviceKind::ScoutTrap {
                // Only react to traps that are visibly exposed or triggered/detonating.
                if self.sees_position(hero.team, device.point) {
                    add_hazard(device.point, 3.2, 0.45);
                }
            }
        }

        // Active status impairments on the hero itself increase immediate danger.
        let hero_status = self.entities.status(hero_idx);
        if probe == hero_pos {
            if hero_status.root.active(self.tick) || hero_status.silence.active(self.tick) {
                out.hazard_threat += 0.30;
            }
            if hero_status.active_slow_remaining(self.tick) > 0 {
                out.hazard_threat += 0.15;
            }
        }

        // 3. Bush safety & fog ambush risk.
        out.bush_concealed =
            if self.native_navigation.is_some() || hero_vitals.hp < hero_max_hp * 0.35 {
                !self.sees_position(enemy_team, probe)
            } else {
                out.nearby_enemy_heroes == 0 && !out.in_enemy_turret_range
            };
        if let Some((_, last_pos, at)) = self.entities.last_seen(hero_idx)
            && self.tick.saturating_sub(at) <= 3 * TICK_HZ
            && !self.sees_position(hero.team, last_pos)
        {
            let d = probe.dist(last_pos);
            if d <= 10.0 {
                out.fog_ambush_risk = ((10.0 - d) / 10.0) * 0.25 * profile.fog_ambush_awareness;
            }
        }

        if threat_weight_sum > 0.0001 {
            out.threat_centroid = Position {
                x: weighted_threat_x / threat_weight_sum,
                y: weighted_threat_y / threat_weight_sum,
            };
        } else if let Some(tid) = out.nearest_turret_id
            && out.in_enemy_turret_range
        {
            let _ = tid;
            out.threat_centroid = out.nearest_turret_pos;
        } else {
            out.threat_centroid = probe;
        }
        out.hazard_repulsion = Position {
            x: repulse_x,
            y: repulse_y,
        };

        // 4. Combine raw danger minus allied cover & bush concealment.
        let outnumbered_under_own_tower = out.allied_turret_cover
            && out.nearby_enemy_heroes >= out.nearby_allied_heroes.saturating_add(2);
        let cover_mitigation = f32::from(out.allied_minion_cover.min(4)) * 0.05
            + f32::from(out.nearby_allied_heroes.min(3)) * 0.12
            + if out.allied_turret_cover {
                if outnumbered_under_own_tower {
                    0.10
                } else {
                    0.28
                }
            } else {
                0.0
            }
            + if out.bush_concealed { 0.18 } else { 0.0 };
        let turret_danger = out.undefended_turret_threat
            + if out.targeted_by_enemy_turret {
                0.65 * profile.turret_caution
            } else {
                0.0
            }
            + if out.in_enemy_turret_range && out.enemy_hero_under_turret {
                0.45 * profile.turret_caution
            } else {
                0.0
            };
        let raw = turret_danger + out.hero_burst_threat + out.hazard_threat + out.fog_ambush_risk;
        out.total_threat = (raw - cover_mitigation.min(raw * 0.65)).max(0.0);
        out
    }

    /// Computes a deterministic, walkable retreat waypoint outside an enemy turret's range.
    pub(crate) fn safe_turret_exit_point(
        &self,
        hero_idx: usize,
        turret_pos: Position,
        turret_range: f32,
        targeted: bool,
        home: Position,
    ) -> Position {
        let hero = &self.entities[hero_idx];
        let hero_pos = self.entities.position(hero_idx);
        let mut preferred = turret_pos;
        preferred.x += (if hero.team == 0 { -1.0 } else { 1.0 }) * (turret_range + 1.5);
        // Rise has cross-lane routes. Behind a tower, step out on the
        // near flank before turning home. A lateral exit on a single
        // lane can strand the bot on the far side of the same tower.
        let dx = hero_pos.x - turret_pos.x;
        let dy = hero_pos.y - turret_pos.y;
        if self.map_5v5.is_some() && targeted && dx * (preferred.x - turret_pos.x) < 0. {
            let flank = Position {
                x: hero_pos.x,
                y: turret_pos.y + dy.signum() * (turret_range + 1.5),
            };
            if self.is_position_walkable(flank)
                && !self.point_inside_enemy_turret_range(hero.team, flank)
            {
                return flank;
            }
        }
        if self.is_position_walkable(preferred)
            && (self.map_5v5.is_some() || self.layout.clear(hero_pos, preferred))
        {
            return preferred;
        }
        let radial = turret_pos.advance(home, turret_range + 1.5);
        if self.is_position_walkable(radial)
            && (self.map_5v5.is_some() || self.layout.clear(hero_pos, radial))
        {
            return radial;
        }
        self.retreat_step(hero_idx, home)
    }

    /// Computes a deterministic, walkable kite step away from threats/hazards toward `home`.
    pub(crate) fn safe_kite_point(
        &self,
        hero_idx: usize,
        threat: &ThreatAssessment,
        home: Position,
    ) -> Position {
        let hero = &self.entities[hero_idx];
        let hero_pos = self.entities.position(hero_idx);
        if threat.hazard_threat > 0.0
            && (threat.hazard_repulsion.x != 0.0 || threat.hazard_repulsion.y != 0.0)
        {
            let rx = threat.hazard_repulsion.x;
            let ry = threat.hazard_repulsion.y;
            let mag = rx.hypot(ry);
            if mag > 0.01 {
                for step in [3.0_f32, 1.5] {
                    let candidate = Position {
                        x: hero_pos.x + (rx / mag) * step,
                        y: hero_pos.y + (ry / mag) * step,
                    };
                    if self.is_position_walkable(candidate)
                        && (self.map_5v5.is_some() || self.layout.clear(hero_pos, candidate))
                        && !self.point_inside_undefended_enemy_turret(hero.team, candidate)
                    {
                        return candidate;
                    }
                }
            }
        }
        self.retreat_step(hero_idx, home)
    }

    /// Returns `true` if `point` lies inside any living enemy turret's attack range.
    pub(crate) fn point_inside_enemy_turret_range(&self, team: u8, point: Position) -> bool {
        self.entities.iter().enumerate().any(|(ti, t)| {
            let t_pos = self.entities.position(ti);
            t.team != team
                && t.kind == Kind::Tower
                && self.entities.hp(ti) > 0.0
                && point.dist(t_pos) <= t.stats.range + 0.5
        })
    }

    /// Returns `true` if `point` lies inside an enemy turret's range with no allied minion cover.
    pub(crate) fn point_inside_undefended_enemy_turret(&self, team: u8, point: Position) -> bool {
        self.turret_without_cover(team, point, false)
    }

    /// A melee chase needs time to get in and back out. A lone minion
    /// already under fire must cover the current shot and the next one.
    pub(super) fn turret_without_cover(
        &self,
        team: u8,
        point: Position,
        melee_chase: bool,
    ) -> bool {
        self.entities.iter().enumerate().any(|(ti, t)| {
            let t_pos = self.entities.position(ti);
            t.team != team
                && t.kind == Kind::Tower
                && self.entities.hp(ti) > 0.0
                && point.dist(t_pos) <= t.stats.range + 0.5
                && !self.entities.iter().enumerate().any(|(ai, ally)| {
                    ally.team == team
                        && ally.kind == Kind::Minion
                        && self.entities.hp(ai) > 0.
                        && self.entities.position(ai).dist(t_pos) <= t.stats.range
                        && (!melee_chase
                            || self.entities.order(ti) != crate::Command::Attack(ally.id)
                            || self.entities.hp(ai) > 2. * t.stats.weapon)
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::Command;
    use crate::World;
    use halcyon_data::GameData;

    #[test]
    fn a_targeted_hero_behind_the_turret_exits_without_crossing_its_center() {
        let mut w = World::new(3, 10);
        w.use_sovereigns_rise_5v5(None).unwrap();
        let tower = Position {
            x: 49.24,
            y: -37.84,
        };
        let hero = Position {
            x: 53.96,
            y: -34.98,
        };
        w.entities.set_position(0, hero);
        let home = Position { x: -60., y: -60. };
        let exit = w.safe_turret_exit_point(0, tower, 9., true, home);
        assert!(exit.dist(tower) > 9.);
        assert!(hero.advance(exit, 1.).dist(tower) > hero.dist(tower));
        assert!(exit.dist(hero) < 9.);
    }

    #[test]
    fn melee_chase_needs_cover_after_the_next_turret_shot() {
        let mut w = World::new(3, 0);
        let point = Position { x: 45., y: 0. };
        let minion = w.entities.len();
        w.spawn(0, Kind::Minion, 4, point, false);
        let tower = w
            .entities
            .iter()
            .position(|t| t.kind == Kind::Tower && t.team != 0)
            .unwrap();
        w.entities
            .set_order(tower, Command::Attack(w.entities[minion].id));
        w.entities
            .set_hp(minion, w.entities[tower].stats.weapon + 1.);
        assert!(!w.point_inside_undefended_enemy_turret(0, point));
        assert!(w.turret_without_cover(0, point, true));
        w.entities.set_hp(minion, 1000.);
        assert!(!w.turret_without_cover(0, point, true));
        w.entities.set_hp(minion, 1.);
        w.spawn(0, Kind::Minion, 4, point, false);
        assert!(!w.turret_without_cover(0, point, true));
    }

    #[test]
    fn threat_map_kites_undefended_turret_and_engages_when_minions_tank() {
        let mut w = World::new(3, 0);
        w.set_modern_ai(true);
        // Team 0 hero inside Team 1 outer turret at (48, 0), range 9.0, no allied minions.
        w.entities.set_position(0, Position { x: 43.0, y: 0.0 });
        let threat = w.evaluate_threat(0);
        assert!(threat.in_enemy_turret_range);
        assert!(!threat.allied_minion_tanking_turret);
        assert!(threat.undefended_turret_threat > 0.7);

        let cmd = w.decide(0);
        let Command::MoveTo(exit) = cmd else {
            panic!("expected turret exit move, got {cmd:?}");
        };
        assert!(exit.x < 48.0 - 9.0, "exit={exit:?}");

        // Spawn an allied minion inside turret range -> tanked, hero pushes tower!
        w.spawn(0, Kind::Minion, 4, Position { x: 45.0, y: 0.0 }, false);
        let tanked_threat = w.evaluate_threat(0);
        assert!(tanked_threat.in_enemy_turret_range);
        assert!(tanked_threat.allied_minion_tanking_turret);
        assert_eq!(tanked_threat.undefended_turret_threat, 0.0);
        assert!(matches!(w.decide(0), Command::Attack(_)));
    }

    #[test]
    fn skye_line_remains_dangerous_at_the_outer_missile_after_owner_death() {
        use crate::heroes::engine::{KitEffect, KitEffectKind};
        let mut w = World::new(5, 0);
        w.set_modern_ai(true);
        w.entities[0].team = 0;
        w.entities.set_hp(1, 0.);
        w.entities.set_position(0, Position { x: 20., y: 0.4 });
        let center = Position { x: 16., y: 0. };
        w.entities.spawn_spell(KitEffect {
            child: None,
            projectile: None,
            owner_id: 2,
            team: 1,
            position: center,
            goal: center,
            kind: KitEffectKind::SkyeVolley {
                shape: crate::SkyeVolleyShape::Line { forward: [0., 1.] },
                active_tick: 10,
                end_tick: 50,
                interval: 2,
                damage: 50.,
                slow: 0.3,
                stun_ticks: 10,
            },
        });
        assert!(w.evaluate_threat(0).hazard_repulsion.y > 0.);
        w.tick = 50;
        assert!(w.evaluate_threat(0).hazard_repulsion.y > 0.);
        w.tick += 1;
        assert_eq!(w.evaluate_threat(0).hazard_threat, 0.);
    }

    #[test]
    fn hostile_tripwire_repels_from_the_segment_only_while_armed() {
        use crate::heroes::engine::{KitEffect, KitEffectKind};
        let mut w = World::new(5, 0);
        w.set_modern_ai(true);
        w.entities[0].team = 0;
        w.entities.set_position(0, Position { x: 20., y: 0.4 });
        let goal = Position { x: 24., y: 0. };
        w.entities.spawn_spell(KitEffect {
            child: None,
            projectile: None,
            owner_id: 2,
            team: 1,
            position: Position { x: 16., y: 0. },
            goal,
            kind: KitEffectKind::segment_barrier(
                0,
                goal,
                4.,
                80.,
                crate::ecs::score::DamageSchool::Crystal,
                (10, 10, 40),
            ),
        });
        assert_eq!(w.evaluate_threat(0).hazard_threat, 0.);
        w.tick = 10;
        let danger = w.evaluate_threat(0);
        assert!(danger.hazard_threat > 0.);
        assert!(danger.hazard_repulsion.y > 0.);
        assert_eq!(danger.hazard_repulsion.x, 0.);
        w.entities[0].team = 1;
        assert_eq!(w.evaluate_threat(0).hazard_threat, 0.);
        w.entities[0].team = 0;
        w.tick = 40;
        assert_eq!(w.evaluate_threat(0).hazard_threat, 0.);
    }

    #[test]
    fn threat_map_detects_hazard_zones_and_breaks_ties_by_entity_id() {
        let mut w = World::new(5, 0);
        w.set_modern_ai(true);
        w.entities.truncate(4);
        // Hero 0 at (20, 0); two identical enemy heroes (id=2 and id=4) at exact equal distance.
        w.entities[0].team = 0;
        w.entities.set_position(0, Position { x: 20.0, y: 0.0 });
        w.entities[1].team = 1;
        w.entities[1].id = 4;
        w.entities.set_position(1, Position { x: 24.0, y: 0.0 });
        w.entities[2].team = 1;
        w.entities[2].id = 2;
        w.entities.set_position(2, Position { x: 24.0, y: 0.0 });
        w.entities[3].team = 0;
        w.entities.set_hp(3, 0.0);
        w.entities.sort_unstable_by_key(|e| e.id);

        let idx0 = w.index(1).unwrap();
        let threat = w.evaluate_threat(idx0);
        assert_eq!(threat.nearby_enemy_heroes, 2);
        assert_eq!(threat.strongest_threat_id, Some(2));

        // Deploy a hostile water hazard next to hero 0 and verify repulsion.
        w.entities[idx0].team = 0;
        let mut enemy = w.entities[0].clone();
        enemy.id = 99;
        enemy.team = 1;
        let enemy_idx = w.entities.len();
        let vitals = w.entities.vitals(0);
        let progression = w.entities.progression(0);
        w.entities.push(enemy);
        w.entities.set_vitals(enemy_idx, vitals);
        w.entities.set_progression(enemy_idx, progression);
        w.entities
            .set_position(enemy_idx, Position { x: 21.0, y: 1.0 });
        w.entities
            .spawn_spell(crate::heroes::native::lorelai::Water::test_hazard_at(
                1,
                Position { x: 21.5, y: 0.0 },
            ));
        let hazard_threat = w.evaluate_threat(w.index(1).unwrap());
        assert!(hazard_threat.hazard_threat > 0.15);
        assert!(hazard_threat.hazard_repulsion.x < 0.0);
    }

    #[test]
    fn threat_map_bush_concealment_reduces_threat_on_native_map() {
        let data = GameData::builtin();
        let mut w = World::from_data(0, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.install_map_data(data).unwrap();
        for idx in 2..w.entities.len() {
            w.entities.set_hp(idx, 0.0);
        }
        // Place hero 0 inside ARAL brush (-22.94, -5.37) while enemy is outside at (-22.0, 1.0).
        w.entities.set_position(
            0,
            Position {
                x: -22.94,
                y: -5.37,
            },
        );
        w.entities.set_position(1, Position { x: -22.0, y: 1.0 });
        let concealed = w.evaluate_threat(0);
        assert!(concealed.bush_concealed);

        // Step outside brush into enemy sight -> bush_concealed flips false.
        w.entities.set_position(0, Position { x: -22.0, y: -1.0 });
        let exposed = w.evaluate_threat(0);
        assert!(!exposed.bush_concealed);
        assert!(exposed.total_threat > concealed.total_threat);
    }
}
