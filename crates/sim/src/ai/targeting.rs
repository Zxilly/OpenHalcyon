//! Layer 4 deterministic target selection integrated with Layer 3 macro modes.

use super::macro_bt::MacroMode;
use super::threat::ThreatAssessment;
use crate::Command;
use crate::Kind;
use crate::Room;
use crate::TICK_HZ;
use halcyon_data::EntityTemplate::{self, LeadMinion, RangedMinion, TankMinion};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Priority {
    TurretHeroAggro,
    Preferred,
    AlliedHeroAttacker,
    LaneMinion,
    Hero,
    Minion,
    Structure,
    Crystal,
}

impl Room<'_> {
    pub(super) fn bot_can_target(&self, team: u8, index: usize) -> bool {
        let target = &self.entities[index];
        target.team != team
            && self.entities.hp(index) > 0.0
            && !self.is_untargetable(index)
            && !self.structure_protected(target)
            && self.visible_index(team, index)
    }

    pub(crate) fn attack_requires_chase(&self, caster: usize, target: usize) -> bool {
        let t = &self.entities[target];
        let range = self.entity_attack_range(caster)
            + self.armed_pursuit(caster, t.kind).map_or(0., |p| p.range);
        let distance = self
            .entities
            .position(caster)
            .dist(self.entities.position(target));
        self.basic_attack_needs_approach(caster, t, distance, range)
    }

    pub(super) fn can_finish_under_turret(
        &self,
        caster: usize,
        target: usize,
        threat: &ThreatAssessment,
    ) -> bool {
        self.entities[target].kind == Kind::Hero
            && !threat.targeted_by_enemy_turret
            && self.entities.hp(target) < self.entities.max_hp(target) * 0.18
            && self.entities.hp(caster) > self.entities.max_hp(caster) * 0.45
            && self.entities.combat_clock(caster).next_attack <= self.tick
            && !self.attack_requires_chase(caster, target)
    }

    pub(crate) fn opening_ranged_march(&self, actor: usize) -> bool {
        self.entities.combat_clock(actor).lane_march_start.is_some()
            && matches!(
                EntityTemplate::from_raw(self.entities[actor].type_id),
                Some(LeadMinion | RangedMinion)
            )
    }

    /// Deterministic baseline target selector (used by non-hero actors, legacy validation,
    /// and direct baseline tests).
    pub(crate) fn choose_target(&self, caster: usize) -> Option<usize> {
        let e = &self.entities[caster];
        let e_pos = self.entities.position(caster);
        let e_order = self.entities.order(caster);
        let sensor = if matches!(e.kind, Kind::Tower | Kind::Crystal) {
            e.stats.range.min(e.stats.sight())
        } else {
            e.stats.sight()
        };
        let blitz_lane = e.kind == Kind::Minion
            && self
                .blitz_state()
                .is_some_and(|mode| mode.variant == crate::maps::blitz::BlitzVariant::Standard);
        // In c65272bb, 8446 switches from hero 1519 to the arriving
        // opposing minion 8409 at 47.86s while 1519 keeps firing at it.
        let rise_lane = matches!(self.layout, crate::ecs::rules::Layout::SoloMid { .. })
            && crate::maps::rise_lane::lane_template(e).is_some();
        let clock = self.entities.combat_clock(caster);
        let assisted_attacker = clock
            .lane_assist
            .filter(|aid| (blitz_lane || rise_lane) && self.tick < aid.until)
            .map(|aid| aid.attacker);
        let turret_hero_aggro = (e.kind == Kind::Tower
            && !matches!(self.layout, crate::ecs::rules::Layout::Validation))
        .then_some(clock.turret_hero_aggro)
        .flatten();
        let opening_ranged_lane = blitz_lane
            && clock.next_attack == 0
            && matches!(
                EntityTemplate::from_raw(e.type_id),
                Some(LeadMinion | RangedMinion)
            );
        let mut candidate = None;
        let mut best = None;
        // The final stable actor ID in the rank resolves equal-distance targets.
        self.entities.for_each_unordered(|(t, t_tf, t_vitals)| {
            if t_vitals.hp <= 0. || t.team == e.team {
                return;
            }
            let d = e_pos.dist(t_tf.position);
            let sensor_edge = if assisted_attacker == Some(t.id) {
                crate::ecs::world::basic_attack_collision_radius(t)
            } else if opening_ranged_lane
                && (clock.lane_march_start.is_some() || e_order == Command::Attack(t.id))
                && t.type_id == TankMinion.as_raw()
            {
                // The locked tank keeps the same contact envelope after the march order ends.
                crate::ecs::world::basic_attack_collision_radius(e)
                    + crate::ecs::world::basic_attack_collision_radius(t)
            } else {
                0.
            };
            if d > sensor + sensor_edge
                // The Rise mesh includes the lane shoulders. A minion
                // pushed onto one can still see and fight its neighbours.
                || (self.map_5v5.is_none() && !self.layout.clear(e_pos, t_tf.position))
                || !self
                    .index(t.id)
                    .is_some_and(|j| self.bot_can_target(e.team, j))
            {
                return;
            }
            let hit_tick = self.tick + 3 + (d * TICK_HZ as f32 / 18.).ceil() as u64;
            let predicted = if t.kind == Kind::Minion && e.kind == Kind::Hero {
                self.predicted_hp_for(t.id, t_vitals.hp, hit_tick)
            } else {
                t_vitals.hp
            };
            if predicted <= 0. {
                return;
            }
            let priority = match t.kind {
                Kind::Hero if turret_hero_aggro == Some(t.id) => Priority::TurretHeroAggro,
                Kind::Minion if e.kind == Kind::Hero && predicted <= e.stats.weapon => {
                    Priority::Preferred
                }
                Kind::Minion if e.kind == Kind::Tower => Priority::Preferred,
                Kind::Tower | Kind::Crystal if e.kind == Kind::Minion => Priority::Preferred,
                Kind::Minion
                    if blitz_lane
                        || (rise_lane && crate::maps::rise_lane::lane_template(t).is_some()) =>
                {
                    Priority::LaneMinion
                }
                Kind::Hero if assisted_attacker == Some(t.id) => Priority::AlliedHeroAttacker,
                Kind::Hero => Priority::Hero,
                Kind::Minion => Priority::Minion,
                Kind::Tower | Kind::Armory => Priority::Structure,
                Kind::Crystal => Priority::Crystal,
                Kind::Neutral => return,
            };
            let tank_peer = blitz_lane
                && e.type_id == halcyon_data::EntityTemplate::TankMinion.as_raw()
                && t.kind == Kind::Minion;
            let stick = if e_order == Command::Attack(t.id) && !tank_peer {
                0.6
            } else {
                0.
            };
            let rank = (
                priority,
                d - stick,
                tank_peer && e_order != Command::Attack(t.id),
                t.id,
            );
            if best.is_none_or(|current| rank < current) {
                best = Some(rank);
                candidate = Some(t.id);
            }
        });
        candidate.and_then(|id| self.index(id))
    }

    /// Tank peers can stay on the original opponent for another attack after
    /// a closer peer arrives. The public observations bound the delay, but
    /// do not expose the internal target scan.
    pub(crate) fn confirm_blitz_peer(&mut self, source: usize, proposed: Command) -> Command {
        if self.entities[source].type_id != halcyon_data::EntityTemplate::TankMinion.as_raw()
            || !self
                .blitz_state()
                .is_some_and(|m| m.variant == crate::maps::blitz::BlitzVariant::Standard)
        {
            return proposed;
        }
        let previous = self.entities.order(source);
        if let (Command::Attack(old), Command::Attack(new)) = (previous, proposed)
            && old != new
            && let (Some(i), Some(j)) = (self.index(old), self.index(new))
            && self.entities[i].kind == Kind::Minion
            && self.entities[j].kind == Kind::Minion
            && self.entities.hp(i) > 0.
            && self.visible_index(self.entities[source].team, i)
            && !self.is_untargetable(i)
            && self
                .entities
                .position(source)
                .dist(self.entities.position(i))
                <= self.entities[source].stats.sight()
            && self
                .layout
                .clear(self.entities.position(source), self.entities.position(i))
        {
            let tick = self.tick;
            let clock = self.entities.combat_clock_mut(source);
            let challenger = clock.lane_peer_challenger.get_or_insert((old, new, tick));
            if (challenger.0, challenger.1) != (old, new) {
                *challenger = (old, new, tick);
            }
            // Two seconds plus the target scan and swing windup falls
            // between the retained and changed attacks in the six-seat runs.
            const PEER_CONFIRM_TICKS: u64 = 2 * TICK_HZ;
            if tick - challenger.2 < PEER_CONFIRM_TICKS {
                return previous;
            }
        }
        self.entities.combat_clock_mut(source).lane_peer_challenger = None;
        proposed
    }

    /// Prefer a reachable lane kill before choosing another farming target. Keep combat,
    /// objectives, escape and utility actions in their own decision paths.
    pub(crate) fn safe_lane_last_hit(
        &self,
        caster: usize,
        mode: MacroMode,
        threat: &ThreatAssessment,
    ) -> Option<u32> {
        use crate::ecs::rules::Layout;
        use crate::ecs::world::{
            BASIC_ATTACK_WINDUP_TICKS, basic_attack_collision_radius, basic_attack_travel_ticks,
        };
        use halcyon_data::EntityTemplate;

        if !matches!(
            self.layout,
            Layout::HalcyonFold { .. } | Layout::Blitz { .. } | Layout::SoloMid { .. }
        ) || !matches!(mode, MacroMode::LanePush | MacroMode::Teamfight)
            || threat.nearby_enemy_heroes > 0
            || threat.in_enemy_turret_range
            || threat.hazard_threat > 0.0
        {
            return None;
        }
        let actor = &self.entities[caster];
        let clock = self.entities.combat_clock(caster);
        let status = self.entities.status(caster);
        if actor.kind != Kind::Hero
            || !actor.bot
            || self.entities.hp(caster) <= 0.0
            || clock.next_attack > self.tick
            || clock.winding.is_some()
            || status.stun.active(self.tick)
            || status.channel_until >= self.tick
            || self.entities.cast(caster).is_some()
            || self.entities.hero_kit(caster).is_some_and(|kit| {
                [kit.sleep_until, kit.fear_until, kit.taunt_until]
                    .into_iter()
                    .any(|until| until > self.tick)
            })
        {
            return None;
        }

        let position = self.entities.position(caster);
        let range = self.entity_attack_range(caster);
        let kit = self.kit_bonus_stats(caster);
        let perk = self
            .hero_kit_enabled()
            .then(|| crate::heroes::kits::kit_spec(actor.type_id))
            .flatten()
            .map(|spec| &spec.perk);
        let basic = self.abilities.crystal_basic_attack(actor.type_id);
        let crystal = basic.is_some() || perk.is_some_and(|perk| perk.basic_attack_is_crystal);
        let base = (actor.stats.weapon + kit.weapon_flat)
            * (1.0 + kit.weapon_pct)
            * perk.map_or(1.0, |perk| perk.basic_attack_damage_mult)
            + basic.map_or(0.0, |attack| {
                attack.at(self.entities.level(caster), actor.item_stats.crystal)
            });
        self.entities
            .iter_views()
            .enumerate()
            .filter_map(|(index, view)| {
                let target = view.entity();
                if target.team == actor.team
                    || target.kind != Kind::Minion
                    || view.hp() <= 0.0
                    || !EntityTemplate::from_raw(target.type_id).is_some_and(|template| {
                        template.is_aral_lane_minion() || template.is_solo_lane_minion()
                    })
                {
                    return None;
                }
                let distance = position.dist(view.position());
                if distance - basic_attack_collision_radius(target) > range
                    || !self.visible_index(actor.team, index)
                    || self.is_untargetable(index)
                    || !self.combat_clear(actor.kind, position, target.kind, view.position())
                {
                    return None;
                }
                let travel = if actor.stats.range >= 4.0 {
                    basic_attack_travel_ticks(distance)
                } else {
                    0
                };
                let impact = self.tick + BASIC_ATTACK_WINDUP_TICKS + travel;
                let hp = self.predicted_hp_for(target.id, view.hp(), impact);
                let defenses = self.entities.shield_state(index);
                let (raw, defense, pierce) = if actor.type_id == EntityTemplate::Lorelai.as_raw() {
                    (
                        base + 10.0,
                        target.stats.shield,
                        actor.item_stats.shield_pierce + kit.shield_pierce,
                    )
                } else if crystal {
                    (
                        base,
                        target.stats.shield,
                        actor.item_stats.shield_pierce + kit.shield_pierce,
                    )
                } else {
                    (
                        base,
                        target.stats.armor,
                        actor.item_stats.armor_pierce + kit.armor_pierce,
                    )
                };
                // Use ordinary damage only. Crits, procs and extra damage can still improve a shot.
                let damage =
                    crate::items::shop::mitigated(raw * (1.0 + kit.damage_amp), defense, pierce);
                (hp > 0.0 && hp + defenses.barrier + defenses.fortified_health <= damage)
                    .then_some((impact, view.hp(), target.id))
            })
            .min_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.total_cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            })
            .map(|(_, _, target)| target)
    }

    /// Macro-mode and threat-aware target selection for Layer 3 + Layer 4 hero bots.
    /// Guarantees deterministic `entity.id` tie-breaking across all candidate targets.
    pub(crate) fn choose_target_modern(
        &self,
        caster: usize,
        mode: MacroMode,
        focus_entity: Option<u32>,
        threat: &ThreatAssessment,
    ) -> Option<usize> {
        use halcyon_data::BotDifficultyExt;

        let e = &self.entities[caster];
        let e_pos = self.entities.position(caster);
        let e_order = self.entities.order(caster);
        let profile = self.effective_bot_difficulty(caster).behavior_profile();
        let last_hit_cutoff = e.stats.weapon * profile.last_hit_threshold_mult;
        let sensor = e.stats.sight();
        let mut candidate = None;
        let mut best: Option<(u8, f32, u32)> = None;

        self.entities.for_each_unordered(|(t, t_tf, t_vitals)| {
            // A scout destination has no target. During the Rise opening
            // clear, a neighbouring camp must not pull us off our route.
            if mode == MacroMode::JungleFarm
                && self.rise_opening_active()
                && t.kind == Kind::Neutral
                && focus_entity != Some(t.id)
            {
                return;
            }
            if t_vitals.hp <= 0. || t.team == e.team {
                return;
            }
            let is_focus = focus_entity == Some(t.id);
            let is_objective = Self::classify_objective(t.type_id).is_some();
            if mode == MacroMode::LanePush && t.kind == Kind::Neutral && !is_objective {
                return;
            }
            let d = e_pos.dist(t_tf.position);
            let effective_sensor = if is_focus { sensor.max(18.0) } else { sensor };
            if d > effective_sensor || !self.combat_clear(e.kind, e_pos, t.kind, t_tf.position) {
                return;
            }
            let Some(target) = self.index(t.id) else {
                return;
            };
            if !self.bot_can_target(e.team, target) {
                return;
            }

            let flight_ticks =
                3.0 + (d * TICK_HZ as f32 / 18.0) * profile.last_hit_prediction_scale;
            let hit_tick = self.tick + flight_ticks.ceil() as u64;
            let predicted = if t.kind == Kind::Minion {
                self.predicted_hp_for(t.id, t_vitals.hp, hit_tick)
            } else {
                t_vitals.hp
            };
            if predicted <= 0. {
                return;
            }
            let near_soon_lethal = profile.last_hit_hold_fire
                && t.kind == Kind::Minion
                && predicted > last_hit_cutoff
                && self.predicted_hp_for(t.id, t_vitals.hp, self.tick + 12) <= e.stats.weapon;
            let hero_in_undefended_turret = t.kind == Kind::Hero
                && self.point_inside_undefended_enemy_turret(e.team, t_tf.position);
            let hero_in_any_enemy_turret = hero_in_undefended_turret
                || (t.kind == Kind::Hero
                    && self.point_inside_enemy_turret_range(e.team, t_tf.position));
            let hero_in_tanked_enemy_turret =
                hero_in_any_enemy_turret && !hero_in_undefended_turret;
            let safe_execute_under_turret =
                hero_in_any_enemy_turret && self.can_finish_under_turret(caster, target, threat);
            if matches!(mode, MacroMode::Teamfight | MacroMode::LanePush)
                && hero_in_any_enemy_turret
                && !safe_execute_under_turret
                && threat.targeted_by_enemy_turret
            {
                return;
            }

            let tier: u8 = match mode {
                MacroMode::Retreat => {
                    // Only finish an immediate lethal hero target while escaping if safe.
                    if t.kind == Kind::Hero
                        && !self.attack_requires_chase(caster, target)
                        && t_vitals.hp <= e.stats.weapon * 1.5
                        && !threat.in_enemy_turret_range
                        && !threat.targeted_by_enemy_turret
                    {
                        0
                    } else {
                        return;
                    }
                }
                MacroMode::BaseDefense => {
                    if is_focus {
                        0
                    } else if is_objective {
                        1
                    } else if t.kind == Kind::Hero {
                        2
                    } else if t.kind == Kind::Minion {
                        3
                    } else {
                        return;
                    }
                }
                MacroMode::ObjectiveContest => {
                    if t.kind == Kind::Hero && t_vitals.hp < t_vitals.max_hp * 0.45 {
                        0
                    } else if is_focus || is_objective {
                        1
                    } else if t.kind == Kind::Hero {
                        2
                    } else {
                        return;
                    }
                }
                MacroMode::Teamfight => match t.kind {
                    Kind::Hero if hero_in_tanked_enemy_turret && !safe_execute_under_turret => 5,
                    Kind::Hero if is_focus => 0,
                    Kind::Hero => 1,
                    Kind::Minion
                        if predicted <= last_hit_cutoff && threat.lowest_ally_hp_ratio >= 0.45 =>
                    {
                        2
                    }
                    Kind::Minion => 3,
                    Kind::Tower | Kind::Armory => 4,
                    Kind::Crystal => 5,
                    Kind::Neutral => return,
                },
                MacroMode::JungleFarm => {
                    if t.kind == Kind::Hero {
                        0
                    } else if is_focus || (t.kind == Kind::Neutral && !is_objective) {
                        1
                    } else {
                        return;
                    }
                }
                MacroMode::LanePush => match t.kind {
                    Kind::Minion if predicted <= last_hit_cutoff => 0,
                    Kind::Hero if hero_in_tanked_enemy_turret && !safe_execute_under_turret => 5,
                    Kind::Hero => 1,
                    Kind::Minion if near_soon_lethal => 4,
                    Kind::Minion => 2,
                    Kind::Tower | Kind::Armory => 3,
                    Kind::Crystal => 4,
                    Kind::Neutral if is_objective => 5,
                    Kind::Neutral => return,
                },
            };

            let stick = if e_order == Command::Attack(t.id) {
                0.6
            } else {
                0.0
            };
            let focus_shift = if is_focus {
                (profile.target_focus_weight - 1.0) * 1.5
            } else {
                0.0
            };
            let hp_bias = if t.kind == Kind::Hero {
                (t_vitals.hp / t_vitals.max_hp.max(1.0)) * 2.0 * profile.target_focus_weight
                    - focus_shift
            } else {
                0.0
            };
            let score = d - stick + hp_bias;
            let better = best.is_none_or(|(best_tier, best_score, best_id)| {
                tier.cmp(&best_tier)
                    .then_with(|| score.total_cmp(&best_score))
                    .then_with(|| t.id.cmp(&best_id))
                    == std::cmp::Ordering::Less
            });
            if better {
                best = Some((tier, score, t.id));
                candidate = Some(t.id);
            }
        });
        candidate.and_then(|id| self.index(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Position;
    use crate::World;
    #[derive(bevy_ecs::component::Component)]
    struct TestTag;
    #[derive(bevy_ecs::component::Component)]
    #[component(storage = "SparseSet")]
    struct SparseBotMemory;

    #[test]
    fn an_untargetable_focus_cannot_mask_a_legal_attack() {
        let mut world = World::new(2, 0);
        world.entities.truncate(3);
        world.set_modern_ai(true);
        for i in 0..3 {
            world.entities[i].team = u8::from(i != 0);
            world
                .entities
                .set_position(i, Position { x: i as f32, y: 0. });
        }
        let focus = world.entities[1].id;
        let other = world.entities[2].id;
        let mut visibility = world.entities.visibility_state(1);
        visibility.untargetable = true;
        world.entities.set_visibility_state(1, visibility);
        assert!(world.visible_index(0, 1));
        assert_eq!(
            world.command(1, Command::Attack(focus)),
            Err("invalid target")
        );
        let threat = world.evaluate_threat(0);
        assert_eq!(
            world.choose_target_modern(0, MacroMode::Teamfight, Some(focus), &threat),
            Some(2)
        );
        assert_eq!(world.choose_target(0), Some(2));
        world.command(1, Command::Attack(other)).unwrap();
        visibility.untargetable = false;
        world.entities.set_visibility_state(1, visibility);
        assert_eq!(
            world.choose_target_modern(0, MacroMode::Teamfight, Some(focus), &threat),
            Some(1)
        );
    }

    #[test]
    fn a_ready_hit_on_the_collision_edge_does_not_reverse_a_committed_heading() {
        let mut world = World::new(5, 0);
        world.use_solo_mid_lane().unwrap();
        world.entities.truncate(2);
        world.tick = 600;
        world.entities[0].stats.range = 6.0;
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world.entities.set_position(1, Position { x: -6.6, y: 0. });
        world.entities.set_hp(1, 1.);
        let threat = world.evaluate_threat(0);
        world.step_bot_macro_bt(0, &threat);
        let until = world.tick + 10;
        let bb = world.bot_brains.blackboard_mut(1).unwrap();
        bb.last_move_heading = Some((1., 0.));
        bb.heading_locked_until = until;
        assert!(world.can_finish_under_turret(0, 1, &threat));
        assert_eq!(world.modern_hero_policy_order(0).0, Command::Attack(2));
        world.entities.combat_clock_mut(0).next_attack = until;
        assert!(!world.can_finish_under_turret(0, 1, &threat));
        world.entities.set_position(1, Position { x: -7.5, y: 0. });
        assert!(world.attack_requires_chase(0, 1));
    }

    #[test]
    fn rise_minion_switches_from_hero_to_arriving_peer_and_assists_on_hero_damage() {
        let mut world = World::new(5, 10);
        world.use_solo_mid_lane().unwrap();
        world.tick = 42 * TICK_HZ;
        world.first_wave = u64::MAX;
        let mine = world.spawn(0, Kind::Minion, 4, Position { x: -1., y: 0. }, false);
        let i = world.index(mine).unwrap();
        world.entities.set_position(0, Position { x: -2., y: 1. });
        world.entities.set_position(1, Position { x: 0., y: 0. });
        let hero = world.entities[1].id;
        assert_eq!(world.choose_target(i), Some(1));
        world.order(i, Command::Attack(hero)).unwrap();
        let enemy = world.spawn(1, Kind::Minion, 4, Position { x: 1., y: 0. }, false);
        assert_eq!(world.choose_target(i), world.index(enemy));
        let own = world.entities[0].id;
        world.command(hero, Command::Attack(own)).unwrap();
        for _ in 0..2 * TICK_HZ {
            if world.step().iter().any(|event| matches!(event, crate::Event::Combat(crate::CombatEvent::Damage { source, target, .. }) if (*source,*target) == (hero,own))) {
                assert_eq!(world.choose_target(i), Some(1));
                let until = world.entities.combat_clock(i).lane_assist.unwrap().until;
                world.tick = until;
                assert_eq!(world.choose_target(i), world.index(enemy));
                return;
            }
        }
        panic!("missing hero impact");
    }

    #[test]
    fn standard_blitz_lane_minion_defends_a_nearby_hero_after_enemy_basic_impact() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.select_hero(1, "Gwen", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..25 * crate::TICK_HZ {
            world.step();
        }
        let lane = |world: &World, team| {
            world
                .entities
                .iter()
                .position(|e| e.team == team && e.kind == crate::Kind::Minion)
                .unwrap()
        };
        let mine = lane(&world, 0);
        let enemy = lane(&world, 1);
        for (index, x, y) in [
            (0, 0., 4.5),
            (1, 3., 4.5),
            (mine, -2., 4.5),
            (enemy, -0.5, 4.5),
        ] {
            world.entities.set_position(index, Position { x, y });
        }
        world.step();
        let own = world.entities[0].id;
        let attacker = world.entities[1].id;
        assert_eq!(world.choose_target(mine), Some(enemy));
        world
            .command(attacker, crate::Command::Attack(own))
            .unwrap();
        for _ in 0..crate::TICK_HZ {
            let events = world.step();
            if events.iter().any(|event| {
                matches!(event, crate::Event::Combat(crate::CombatEvent::Attack { source, target, .. }) if (*source,*target) == (attacker,own))
            }) {
                assert_eq!(world.choose_target(mine), Some(enemy));
                world.command(attacker, crate::Command::Stop).unwrap();
            }
            if events.iter().any(|event| {
                matches!(event, crate::Event::Combat(crate::CombatEvent::Damage { source, target, .. }) if (*source,*target) == (attacker,own))
            }) {
                assert_eq!(world.choose_target(mine), Some(1));
                let expires = world.entities.combat_clock(mine).lane_assist.unwrap().until;
                let second = world.entities[3].id;
                world.entities.set_position(3, Position { x: 4., y: 4.5 });
                world.step();
                world.apply_damage(
                    second,
                    1,
                    0,
                    1.0,
                    (crate::DamageSchool::Crystal, crate::ImpactEffect::Standard),
                    &mut Vec::new(),
                );
                assert_eq!(world.choose_target(mine), Some(3));
                // A second victim in the same blast can be outside assistance range.
                world.entities.set_position(2, Position { x: 30., y: 4.5 });
                world.apply_damage(
                    second,
                    1,
                    2,
                    1.0,
                    (crate::DamageSchool::Crystal, crate::ImpactEffect::Standard),
                    &mut Vec::new(),
                );
                assert_eq!(world.choose_target(mine), Some(3));
                let expires = expires.max(world.entities.combat_clock(mine).lane_assist.unwrap().until);
                // Keep actors fixed while advancing the assistance clock so
                // normal lane movement cannot replace the reference peer.
                world.tick = expires;
                assert_eq!(world.choose_target(mine), Some(enemy));
                return;
            }
        }
        panic!("the scripted basic attack never landed");
    }

    #[test]
    fn equal_rank_uses_gameplay_id_after_archetype_move_and_reads_live_position() {
        let mut world = World::new(2, 4);
        world.entities.truncate(3);
        for i in 0..3 {
            world.entities[i].team = u8::from(i != 0);
            world.entities.set_position(
                i,
                Position {
                    x: i.min(1) as f32,
                    y: 0.,
                },
            );
        }
        let low = world.entities[1].id;
        let high = world.entities[2].id;
        let handle = world
            .entities
            .ecs
            .query::<(bevy_ecs::entity::Entity, &crate::Entity)>()
            .iter(&world.entities.ecs)
            .find(|(_, e)| e.id == low)
            .unwrap()
            .0;
        world
            .entities
            .ecs
            .entity_mut(handle)
            .insert((TestTag, SparseBotMemory));
        // Refresh the query cache after the new archetype; the lower ID is now
        // physically visited after the higher ID in the actor-only table.
        let mut unrelated = world.entities[0].clone();
        unrelated.id = high + 1;
        world.entities.push(unrelated);
        assert_eq!(
            world.choose_target(0).map(|i| world.entities[i].id),
            Some(low)
        );
        world.entities.set_position(1, Position { x: 1000., y: 0. });
        assert_eq!(
            world.choose_target(0).map(|i| world.entities[i].id),
            Some(high)
        );
        assert!(!world.visible_index(0, 1));
        world.entities.set_position(1, Position { x: 1., y: 0. });
        assert!(world.visible_index(0, 1));
    }
}

#[cfg(test)]
mod last_hit_tests {
    use super::*;
    use crate::{
        DamageSchool, Position, World, ai::macro_bt::MacroBlackboard, combat::SpellEffect,
    };
    use halcyon_data::{EntityTemplate, GameData};

    #[test]
    fn safe_lane_last_hit_preempts_a_healthier_minion_only_when_the_attack_can_land() {
        let data = GameData::builtin();
        let mut world = World::from_data(27, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_halcyon_fold().unwrap();
        world.install_map_data(data).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.entities[0].bot = true;
        world.entities[0].stats.weapon = 156.0;
        world.tick = 10_504;
        let origin = Position { x: -18.0, y: 7.0 };
        world.entities.set_position(0, origin);
        let low = world.spawn(1, Kind::Minion, 4, Position { x: -16.4, y: 7.0 }, false);
        let other = world.spawn(1, Kind::Minion, 4, Position { x: -17.0, y: 7.0 }, false);
        let low_index = world.index(low).unwrap();
        let other_index = world.index(other).unwrap();
        world.entities[low_index].type_id = EntityTemplate::RangedMinion.as_raw();
        world.entities[other_index].type_id = EntityTemplate::RangedMinion.as_raw();
        world.entities.set_hp(low_index, 36.5);
        world.entities.set_hp(other_index, 543.5);
        assert!(world.visible_index(0, low_index));

        let threat = ThreatAssessment {
            probe: origin,
            lowest_ally_hp_ratio: 0.0763,
            ..ThreatAssessment::default()
        };
        let blackboard = MacroBlackboard {
            mode: MacroMode::Teamfight,
            focus_entity: None,
            anchor: origin,
            mode_entered_tick: 10_500,
            recall_started_tick: None,
            retreat_committed: false,
            last_step_tick: 10_504,
            turret_exit_until: 0,
            motion_hold_until: 0,
            last_motion_was_kite: false,
            last_move_heading: None,
            heading_locked_until: 0,
        };
        assert_eq!(
            world.choose_target_modern(0, blackboard.mode, None, &threat),
            Some(other_index),
            "old teamfight ranking prefers the nearer healthy minion when an ally is hurt"
        );
        assert_eq!(
            world.decide_with_context(0, &blackboard, &threat),
            Command::Attack(low)
        );

        let enemy_threat = ThreatAssessment {
            nearby_enemy_heroes: 1,
            ..threat
        };
        let tower_threat = ThreatAssessment {
            in_enemy_turret_range: true,
            ..threat
        };
        for unsafe_context in [enemy_threat, tower_threat] {
            assert_eq!(
                world.safe_lane_last_hit(0, blackboard.mode, &unsafe_context),
                None
            );
        }
        assert_eq!(
            world.safe_lane_last_hit(0, MacroMode::ObjectiveContest, &threat),
            None
        );
        world.entities.combat_clock_mut(0).next_attack = 10_505;
        assert_eq!(world.safe_lane_last_hit(0, blackboard.mode, &threat), None);
        world.entities.combat_clock_mut(0).next_attack = 0;
        world.entities.status_mut(0).stun.set_unattributed(10_505);
        assert_eq!(world.safe_lane_last_hit(0, blackboard.mode, &threat), None);
        world.entities.status_mut(0).stun.clear();
        world
            .entities
            .set_position(low_index, Position { x: -10.0, y: 7.0 });
        assert_eq!(world.safe_lane_last_hit(0, blackboard.mode, &threat), None);
        world
            .entities
            .set_position(low_index, Position { x: -16.4, y: 7.0 });
        world.entities.spawn_spell(SpellEffect::impact(
            10_512,
            3,
            0,
            low,
            50.0,
            DamageSchool::Weapon,
        ));
        assert_eq!(
            world.safe_lane_last_hit(0, blackboard.mode, &threat),
            Some(low)
        );
        world.entities.spawn_spell(SpellEffect::impact(
            10_508,
            3,
            0,
            low,
            50.0,
            DamageSchool::Weapon,
        ));
        assert_eq!(world.safe_lane_last_hit(0, blackboard.mode, &threat), None);
    }
}
