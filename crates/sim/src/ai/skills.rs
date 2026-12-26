//! Layer 4 skill intent selection combining data-driven 61-hero utility scoring
//! with preserved hero-specific tactical mechanics.

use super::macro_bt::{MacroBlackboard, MacroMode};
use super::threat::ThreatAssessment;
use super::utility::{
    AbilityRole, ClassifiedAbility, TargetPattern, UtilityContext, score_classified_ability,
};
use crate::AbilitySlot;
use crate::CastTarget;
use crate::Command;
use crate::Kind;
use crate::Position;
use crate::Room;
use halcyon_data::EntityTemplate;

impl Room<'_> {
    /// Once More reloads at release and always travels its full range.
    /// Only take the dash when it fits the chosen walk and saves reload time.
    pub(super) fn caine_reload_move(&self, caster: usize, goal: Position) -> Option<Command> {
        use halcyon_data::ability_profiles::{CAINE_DASH_RANGE, CAINE_DASH_SECONDS};
        let actor = &self.entities[caster];
        if actor.type_id != EntityTemplate::Caine.as_raw() {
            return None;
        }
        let clip = self.caine_magazine(actor.id)?;
        let travel = crate::heroes::engine::seconds_to_ticks(CAINE_DASH_SECONDS);
        if clip.remaining != 0 || clip.control?.until <= self.tick + travel {
            return None;
        }
        let origin = self.entities.position(caster);
        let distance = origin.dist(goal);
        if distance < CAINE_DASH_RANGE {
            return None;
        }
        let fraction = CAINE_DASH_RANGE / distance;
        let landing = Position {
            x: origin.x + (goal.x - origin.x) * fraction,
            y: origin.y + (goal.y - origin.y) * fraction,
        };
        let slot = AbilitySlot::B;
        let target = CastTarget::Point(landing);
        (self.can_cast(caster, slot, target)
            && !self.point_inside_undefended_enemy_turret(actor.team, landing)
            && !self.bulwark_blocks_leap(caster, landing)
            && self.spell_motion_clear(origin, landing))
        .then_some(Command::Cast { slot, target })
    }

    /// Set up the next ranged hit without spending a form charge or
    /// consuming a spell mark that the returning disc still needs.
    pub(super) fn mage_basic_setup(&self, caster: usize, target: usize) -> Option<Command> {
        use crate::heroes::engine::{KitEffect, KitEffectKind, ProjectileImpact};
        let actor = &self.entities[caster];
        let victim = &self.entities[target];
        let template = EntityTemplate::from_raw(actor.type_id)?;
        if !matches!(
            template,
            EntityTemplate::Malene | EntityTemplate::Magnus | EntityTemplate::Karas
        ) || (victim.kind == Kind::Hero && self.entities.hp(target) <= actor.stats.weapon)
            || !self.bot_can_target(actor.team, target)
        {
            return None;
        }
        if template == EntityTemplate::Malene {
            // Both forms grant a single empowered basic. The self-cast
            // radius is unrelated to the range of that attack.
            let charged = self
                .entities
                .hero_kit(caster)
                .is_some_and(|kit| kit.empowered_attacks > 0 && self.tick < kit.empowered_until);
            return (victim.kind == Kind::Hero
                && !charged
                && self.entities.combat_clock(caster).next_attack <= self.tick
                && !self.attack_requires_chase(caster, target)
                && self.can_cast(caster, AbilitySlot::C, CastTarget::SelfCast))
            .then_some(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            });
        }
        // Binding marks on the way out and stuns a marked enemy on
        // the way back. Keep the return line even outside basic range:
        // a chase can turn into an attack before the next policy update.
        let position = self.entities.position(target);
        self.entities
            .spells::<KitEffect>()
            .any(|effect| {
                if effect.owner_id != actor.id {
                    return false;
                }
                let KitEffectKind::Projectile {
                    impact,
                    ability_slot,
                    returning,
                    radius,
                    hit_actors,
                    ..
                } = &effect.kind
                else {
                    return false;
                };
                let (from, to) = match impact {
                    // Gust pierces. Let its slow land before committing
                    // to a chase, but don't wait for the rest of the flight.
                    _ if template == EntityTemplate::Karas
                        && usize::from(*ability_slot) == AbilitySlot::A.idx()
                        && !hit_actors.contains(&victim.id) =>
                    {
                        (effect.position, effect.goal)
                    }
                    // Let the primary missile mark the target (or finish a
                    // last hit) before spending the next basic on it.
                    ProjectileImpact::MagnusMissile => (effect.position, effect.goal),
                    ProjectileImpact::MagnusBinding if victim.kind == Kind::Hero => {
                        if *returning && hit_actors.contains(&victim.id) {
                            return false;
                        }
                        (
                            self.entities.position(caster),
                            if *returning {
                                effect.position
                            } else {
                                effect.goal
                            },
                        )
                    }
                    _ => return false,
                };
                // Rise uses the ordinary projectile contact test in
                // heroes::engine::effects, including unit padding.
                const PROJECTILE_HIT_PADDING: f32 = 0.55;
                crate::combat::line_distance(position, from, to) <= *radius + PROJECTILE_HIT_PADDING
            })
            .then_some(Command::Stop)
    }

    fn ai_active_zone(&self, owner: u32, kind: u8) -> Option<(Position, f32, u64)> {
        use crate::heroes::engine::{KitEffect, KitEffectKind};

        self.entities.spells::<KitEffect>().find_map(|effect| {
            if effect.owner_id == owner
                && let KitEffectKind::GroundZone {
                    zone_kind,
                    radius,
                    end_tick,
                    ..
                } = effect.kind
                && zone_kind == kind
                && self.tick < end_tick
            {
                Some((effect.position, radius, end_tick))
            } else {
                None
            }
        })
    }

    fn ai_detonation_order(
        &self,
        caster: usize,
        slot: AbilitySlot,
        enemy: Option<usize>,
    ) -> Option<Command> {
        let hero = &self.entities[caster];
        let sigil = slot == AbilitySlot::A;
        let (center, radius, end) = if sigil {
            self.active_sigil_area(hero.id)?
        } else {
            self.ai_active_zone(hero.id, crate::heroes::kits::WARHAWK_GRENADE_ZONE)?
        };
        let inside = |i| self.entities.position(i).dist(center) <= radius;
        let rescue = sigil
            && self
                .lowest_ally(caster, inside)
                .is_some_and(|i| self.entities.hp(i) < self.entities.max_hp(i) * 0.45);
        // Match the native sigil's final three seconds. Early detonation
        // trades its sustained healing and vision for a burst.
        let hit = enemy.is_some_and(|ei| {
            inside(ei)
                && self.bot_can_target(hero.team, ei)
                && (!sigil
                    || end - self.tick <= 3 * crate::TICK_HZ
                    || self.entities.hp(ei) < self.entities.max_hp(ei) * 0.18)
        });
        let target = CastTarget::SelfCast;
        ((rescue || hit) && self.can_cast(caster, slot, target))
            .then_some(Command::Cast { slot, target })
    }

    pub(super) fn ai_waiting_for_charge(&self, caster: usize, slot: AbilitySlot) -> bool {
        self.entities.hero_kit(caster).is_some_and(|k| {
            k.step_stage[slot.idx()] == 1
                && self.tick < k.recast_until[slot.idx()]
                && self.tick < k.timers[0]
                && matches!(
                    (
                        EntityTemplate::from_raw(self.entities[caster].type_id),
                        slot
                    ),
                    (Some(EntityTemplate::Amael), AbilitySlot::A)
                        | (Some(EntityTemplate::Varya), AbilitySlot::B)
                )
        })
    }

    /// Charge Shot can stun after the windup. Wait only if the target is
    /// likely to stay in range and there is no immediate finishing shot.
    pub(super) fn wait_for_ylva_stun(&self, caster: usize, target: usize) -> bool {
        use crate::heroes::engine::marks;
        let actor = &self.entities[caster];
        if actor.type_id != EntityTemplate::Ylva.as_raw()
            || self.entities[target].kind != Kind::Hero
            || self.kit_mark_stacks(actor.id, marks::YLVA_CHARGING) == 0
            || self.attack_requires_chase(caster, target)
            || self.entities.status(target).blocks_debuffs(self.tick)
            || self
                .entities
                .hero_kit(target)
                .is_some_and(|k| k.unstoppable_until > self.tick)
        {
            return false;
        }
        let Some(windup) = self
            .entities
            .hero_kit(caster)
            .and_then(|k| k.marks.get(&marks::YLVA_WINDUP))
            .filter(|m| self.tick < m.until)
        else {
            return false;
        };
        let victim = self.entities.view(target);
        let hp = self.predicted_hp_for(victim.id, victim.hp(), windup.until);
        if hp <= (victim.max_hp() * 0.18).max(actor.stats.weapon) {
            return false;
        }
        let here = self.entities.position(caster);
        let distance = here.dist(victim.position());
        let walked = victim
            .walk_origin(self.tick)
            .or_else(|| victim.walk_origin(self.tick.saturating_sub(1)));
        let outward_step = walked.map_or(0., |p| (distance - here.dist(p)).max(0.));
        let projected = distance + outward_step * (windup.until - self.tick) as f32;
        projected
            <= self.entity_attack_range(caster)
                + self.basic_attack_collision_allowance(actor, &self.entities[target])
    }

    /// Vanguard moves Ardan to the recipient. Judge the ally's exposure at
    /// that landing point, even when Ardan has no current attack target.
    pub(super) fn ardan_vanguard_rescue(&self, caster: usize, mode: MacroMode) -> Option<Command> {
        let slot = AbilitySlot::A;
        if mode == MacroMode::Retreat
            || self.entities.is_rebooting(caster)
            || self.entities.status(caster).stun.active(self.tick)
            || self.entities.hp(caster) < self.entities.max_hp(caster) * 0.30
            || !self.can_cast(caster, slot, CastTarget::SelfCast)
        {
            return None;
        }
        let origin = self.entities.position(caster);
        let team = self.entities[caster].team;
        // c65272bb #37921..38013: Vanguard also accelerates a teammate
        // leaving the fountain after a recall. The ally buff gives twice
        // the speed of a self cast. Keep the opening Homeguard separate.
        let leaving_base = self.is_5v5_enabled()
            && self.tick > crate::maps::sovereigns_5v5::HOMEGUARD_MATCH_START_TICKS
            && self.in_spawn_stage(team, origin);
        let ally = self.lowest_ally(caster, |i| {
            let id = self.entities[i].id;
            let status = self.entities.status(i);
            let health = self.entities.hp(i) / self.entities.max_hp(i).max(1.0);
            if i == caster
                || (status.barrier_until > self.tick && status.barrier > 0.)
                || self.entities.is_rebooting(i)
                || !self.can_cast(caster, slot, CastTarget::Entity(id))
            {
                return false;
            }
            let landing = self.entities.position(i);
            if self.point_inside_undefended_enemy_turret(team, landing)
                || self.bulwark_blocks_leap(caster, landing)
                || !self.spell_motion_clear(origin, landing)
            {
                return false;
            }
            let danger = self.evaluate_threat(i);
            if leaving_base && self.in_spawn_stage(team, landing) {
                let objective = self.layout.objective(1 - team);
                return health >= 0.80
                    && danger.nearby_enemy_heroes == 0
                    && landing.dist(objective) < origin.dist(objective)
                    && self.entities.route_goal(i).is_some_and(|goal| {
                        !self.in_spawn_stage(team, goal)
                            && goal.dist(objective) < landing.dist(objective)
                    });
            }
            // A visible windup is evidence of an incoming hit. A nearby
            // enemy alone is not a reason to shield a healthy ally.
            if health > 0.80 {
                return danger.targeted_by_enemy_turret
                    || (danger.enemy_heroes_in_attack_range > 0
                        && self.entities.iter().enumerate().any(|(j, enemy)| {
                            enemy.kind == Kind::Hero
                                && enemy.team != team
                                && self
                                    .entities
                                    .combat_clock(j)
                                    .winding
                                    .is_some_and(|(at, target)| at >= self.tick && target == id)
                                && self.bot_can_target(team, j)
                        }));
            }
            let hit_recently = self.entities.hero_kit(i).is_some_and(|k| {
                k.last_damaged_tick > 0
                    && self.tick.saturating_sub(k.last_damaged_tick) <= 2 * crate::TICK_HZ
            });
            danger.enemy_heroes_in_attack_range > 0
                || danger.targeted_by_enemy_turret
                || (health < 0.55 && (hit_recently || danger.nearby_enemy_heroes > 0))
        })?;
        Some(Command::Cast {
            slot,
            target: CastTarget::Entity(self.entities[ally].id),
        })
    }

    fn mooncloak_rescue(&self, caster: usize) -> Option<Command> {
        use crate::heroes::engine::effects::MOONCLOAK_RADIUS;

        let slot = AbilitySlot::C;
        let target = CastTarget::SelfCast;
        if !self.can_cast(caster, slot, target) {
            return None;
        }
        // Mooncloak takes a full second to start. Give a focused teammate
        // more lead time than one retreating from a single attacker.
        let origin = self.entities.position(caster);
        self.lowest_ally(caster, |ally| {
            let health = self.entities.hp(ally) / self.entities.max_hp(ally).max(1.);
            if health > 0.65
                || self.entities.is_rebooting(ally)
                || origin.dist(self.entities.position(ally)) > MOONCLOAK_RADIUS
                || self
                    .entities
                    .hero_kit(ally)
                    .is_some_and(|k| k.stealth_until > self.tick)
            {
                return false;
            }
            let pressure = self.evaluate_threat(ally).enemy_heroes_in_attack_range;
            pressure >= 2 || (pressure == 1 && health <= 0.45)
        })?;
        Some(Command::Cast { slot, target })
    }

    pub(crate) fn fleeting_song_response(&self, caster: usize) -> Option<Command> {
        let slot = AbilitySlot::C;
        let target = CastTarget::SelfCast;
        (self.fleeting_song_prepared(caster) && self.can_cast(caster, slot, target))
            .then_some(Command::Cast { slot, target })
    }

    fn useful_stake(&self, caster: usize, point: Position) -> bool {
        use crate::heroes::engine::{KitEffect, KitEffectKind, effects::TRIPWIRE_HIT_RADIUS};

        // Only heroes trigger tripwires. Don't spend a second stake inside
        // the first one's footprint, or the last charge on an isolated post.
        let owner = self.entities[caster].id;
        let mut connects = false;
        for effect in self.entities.spells::<KitEffect>() {
            if effect.owner_id == owner
                && let KitEffectKind::SegmentBarrier {
                    is_ring_arena: false,
                    end_tick,
                    radius,
                    ..
                } = effect.kind
                && end_tick > self.tick
            {
                let distance = effect.position.dist(point);
                if distance <= 2. * TRIPWIRE_HIT_RADIUS {
                    return false;
                }
                connects |= distance <= radius * 2.;
            }
        }
        connects || self.kit_ammo_charges(caster, AbilitySlot::A) > 1
    }

    fn useful_note(
        &self,
        caster: usize,
        slot: AbilitySlot,
        recipient: Option<usize>,
        enemy_kind: Kind,
        threat: &ThreatAssessment,
    ) -> bool {
        use crate::heroes::engine::MusicalNote::Discord;
        use AbilitySlot::{A, B, C};

        // Harmony shields Viola at the origin as well as the chosen ally.
        // A distant injured ally must not cause her to discard a ready song.
        if slot == A
            && [Some(caster), recipient].into_iter().flatten().any(|i| {
                let status = self.entities.status(i);
                (status.barrier_until <= self.tick || status.barrier <= 0.)
                    && ((i == caster && threat.targeted_by_enemy_turret)
                        || self.entities.hp(i) <= 0.35 * self.entities.max_hp(i))
            })
        {
            return true;
        }
        let remaining = self.entities.cooldown(caster)[C.idx()].saturating_sub(self.tick);
        // Start composing within one recharge of Power Ballad. Earlier,
        // keep the charges available for a rescue or a change of target.
        if remaining > 0
            && let Some(seconds) =
                self.kit_cooldown_seconds(caster, slot, &self.kit_bonus_stats(caster))
            && remaining > self.cooldown_clock(caster, slot).ticks(seconds)
        {
            return false;
        }
        if self.viola_song_selector(self.entities[caster].id).is_none() {
            return true;
        }
        // A fourth note displaces the oldest. Only spend spare Discord
        // against a hero if it preserves the prepared Lullaby.
        slot == B
            && remaining > 0
            && enemy_kind == Kind::Hero
            && self.kit_ammo_charges(caster, B) > 1
            && self
                .entities
                .hero_kit(caster)
                .is_some_and(|k| k.count_notes(Discord) == 3)
    }

    /// A fourth note replaces the oldest. Evaluate the current Power Ballad
    /// before scoring another Harmony or Discord that would change the song.
    fn viola_song_order(
        &self,
        caster: usize,
        mode: MacroMode,
        threat: &ThreatAssessment,
    ) -> Option<Command> {
        use crate::heroes::engine::{MusicalNote, marks};

        let slot = AbilitySlot::C;
        let target = CastTarget::SelfCast;
        let kit = self.entities.hero_kit(caster)?;
        if !self.can_cast(caster, slot, target) {
            return None;
        }
        let team = self.entities[caster].team;
        let center = self.entities.position(caster);
        let radius = self.ai_effective_cast_range(caster, slot, None);
        let discord = kit.count_notes(MusicalNote::Discord);
        let useful = self.entities.iter().enumerate().any(|(i, actor)| {
            if actor.kind != Kind::Hero {
                return false;
            }
            if discord >= 2 {
                if !self.bot_can_target(team, i)
                    || self.entities.is_rebooting(i)
                    || center.dist(self.entities.position(i)) > radius
                {
                    return false;
                }
                // Dissonance still deals damage through CC immunity.
                // It also draws turret fire even when a minion is tanking.
                // Don't trade the retreat for a nonlethal area hit.
                if discord == 2 && threat.in_enemy_turret_range {
                    return self.can_finish_under_turret(caster, i, threat);
                }
                return discord == 2
                    || (!self.entities.status(i).blocks_debuffs(self.tick)
                        && !self.entities.hero_kit(i).is_some_and(|k| {
                            k.unstoppable_until > self.tick
                                || k.marks
                                    .get(&marks::VIOLA_LULLABY_IMMUNITY)
                                    .is_some_and(|m| m.until > self.tick && m.stacks > 0)
                        }));
            }
            if actor.team != team
                || self.entities.is_rebooting(i)
                || self.entities.hp(i) <= 0.
                || center.dist(self.entities.position(i)) > radius
            {
                return false;
            }
            let status = self.entities.status(i);
            if discord == 0 {
                return (mode == MacroMode::Retreat && threat.nearby_enemy_heroes > 0)
                    || status.stun.active(self.tick)
                    || status.root.active(self.tick)
                    || status.active_slow_remaining(self.tick) > 0
                    || status.silence.active(self.tick)
                    || self.entities.hero_kit(i).is_some_and(|k| {
                        k.fear_until > self.tick
                            || k.sleep_until > self.tick
                            || k.taunt_until > self.tick
                    });
            }
            // Tempo benefits allies inside the aura, even when their
            // opponent is outside Viola's own range.
            if mode == MacroMode::Retreat || status.stun.active(self.tick) {
                return false;
            }
            let victim = match self.entities.order(i) {
                Command::Attack(id) => id,
                _ => {
                    let Some(k) = self.entities.hero_kit(i).filter(|k| {
                        k.last_attack_tick != 0
                            && self.tick.saturating_sub(k.last_attack_tick) <= crate::TICK_HZ
                    }) else {
                        return false;
                    };
                    k.lock_target_id
                }
            };
            self.index(victim).is_some_and(|j| {
                self.entities[j].kind == Kind::Hero
                    && self.bot_can_target(team, j)
                    && !self.attack_requires_chase(i, j)
            })
        });
        useful.then_some(Command::Cast { slot, target })
    }

    fn jawbreaker_active(&self, caster: usize) -> bool {
        self.entities.hero_kit(caster).is_some_and(|k| {
            k.marks
                .get(&crate::heroes::engine::marks::TONY_A_BOOST)
                .is_some_and(|m| self.tick < m.until)
        })
    }

    // Both Rise junglers in c65272bb spend Jawbreaker on camps. Keep
    // other abilities available for fighting heroes and escaping.
    pub(super) fn rise_camp_cast(
        &self,
        caster: usize,
        enemy: usize,
        threat: &ThreatAssessment,
    ) -> Option<Command> {
        let hero = &self.entities[caster];
        let monster = &self.entities[enemy];
        if hero.type_id != EntityTemplate::Tony.as_raw()
            || monster.kind != Kind::Neutral
            || threat.nearby_enemy_heroes > 0
            || threat.in_enemy_turret_range
            || self.rise_jungler(hero.team) != Some(caster)
            || !self.bot_can_target(hero.team, enemy)
            || self.entities.combat_clock(caster).swinging()
            || self.jawbreaker_active(caster)
            || self.entities.hp(enemy) <= hero.stats.weapon
        {
            return None;
        }
        let reach = self.entity_attack_range(caster)
            + halcyon_data::ability_profiles::TONY_JAWBREAKER_RANGE_BONUS
            + self.basic_attack_collision_allowance(hero, monster);
        let slot = AbilitySlot::A;
        let target = CastTarget::SelfCast;
        (self
            .entities
            .position(caster)
            .dist(self.entities.position(enemy))
            <= reach
            && self.can_cast(caster, slot, target))
        .then_some(Command::Cast { slot, target })
    }

    /// Evaluates support/escape/combat abilities using Layer 4 response-curve utility
    /// while preserving all modeled hero-specific triggers.
    pub(crate) fn hero_utility_cast_order(
        &self,
        caster: usize,
        enemy: Option<usize>,
        threat: &ThreatAssessment,
        bb: &MacroBlackboard,
    ) -> Option<Command> {
        use AbilitySlot::{A, B, C};
        use CastTarget::SelfCast;
        use halcyon_data::BotDifficultyExt;

        let hero = &self.entities[caster];
        let hero_pos = self.entities.position(caster);
        let hero_vitals = self.entities.vitals(caster);
        let hero_ranks = self.entities.ability_ranks(caster);
        if self.entities.is_rebooting(caster) || self.has_active_channel_beam(hero.id) {
            return None;
        }
        if self.entities.status(caster).silence.active(self.tick)
            || (hero.type_id == EntityTemplate::Viola.as_raw()
                && self.entities.status(caster).stun.active(self.tick))
        {
            return self.fleeting_song_response(caster);
        }
        let profile = self.effective_bot_difficulty(caster).behavior_profile();
        let hero_kit = self.entities.hero_kit(caster);
        let recast =
            |slot: AbilitySlot| hero_kit.filter(|k| self.tick < k.recast_until[slot.idx()]);
        let template = EntityTemplate::from_raw(hero.type_id);
        // Commit a ready Jawbreaker hit before spending its limited window
        // on another cast. Movement, retreat and turret safety still run.
        if template == Some(EntityTemplate::Tony)
            && bb.mode != MacroMode::Retreat
            && self.jawbreaker_active(caster)
            && let Some(ei) = enemy
            && self.bot_can_target(hero.team, ei)
            && (self.entities.combat_clock(caster).swinging()
                || (self.entities.combat_clock(caster).next_attack <= self.tick
                    && hero_pos.dist(self.entities.position(ei))
                        <= self.entity_attack_range(caster)
                            + self.basic_attack_collision_allowance(hero, &self.entities[ei])))
        {
            return None;
        }
        let detonate = match template {
            Some(EntityTemplate::Lyra) => Some(A),
            Some(EntityTemplate::Warhawk) => Some(B),
            _ => None,
        }
        .filter(|&slot| self.actor_ability_recast_stage(hero.id, slot).is_some());
        if let Some(slot) = detonate
            && let Some(order) = self.ai_detonation_order(caster, slot, enemy)
        {
            return Some(order);
        }
        // Both A and B also interrupt Red Mist. Keep spinning while the
        // current victim is in its damage zone, unless withdrawing.
        if template == Some(EntityTemplate::Rona)
            && recast(C).is_some()
            && bb.mode != MacroMode::Retreat
            && let Some(ei) = enemy
            && let Some((_, radius, _)) =
                self.ai_active_zone(hero.id, crate::heroes::engine::RONA_WHIRLWIND_ZONE)
            && hero_pos.dist(self.entities.position(ei)) <= radius
        {
            return None;
        }

        // 1. High-priority modeled hero support/signature triggers (e.g. Adagio heal, Lorelai veil).
        if template == Some(EntityTemplate::Viola)
            && let Some(song) = self.viola_song_order(caster, bb.mode, threat)
        {
            return Some(song);
        }
        if template == Some(EntityTemplate::Flicker)
            && let Some(rescue) = self.mooncloak_rescue(caster)
        {
            return Some(rescue);
        }
        if hero.type_id == EntityTemplate::Adagio.as_raw()
            && let Some(heal) = self.adagio_heal_order(caster)
        {
            return Some(heal);
        }
        if let Some(enemy_idx) = enemy {
            if let Some(specific) = self.modeled_hero_specific_cast(
                caster,
                enemy_idx,
                bb.mode,
                profile.skillshot_lead_factor,
            ) {
                return Some(specific);
            }
        } else if bb.mode == MacroMode::Retreat
            && hero.type_id == EntityTemplate::Lorelai.as_raw()
            && hero_vitals.hp < 0.45 * hero_vitals.max_hp
            && self.can_cast(caster, C, CastTarget::Entity(hero.id))
        {
            return Some(Command::Cast {
                slot: C,
                target: CastTarget::Entity(hero.id),
            });
        }

        // Use the same CFF0 form that the kit executor will release.
        let kit = self.classified_kit_for(hero.type_id, hero.stats.range);
        let slots = if self.entities.hero_kit(caster).is_some_and(|k| k.form == 1) {
            kit.alternate.as_ref().unwrap_or(&kit.primary)
        } else {
            &kit.primary
        };
        let hero_hp_ratio = (hero_vitals.hp / hero_vitals.max_hp.max(1.0)).clamp(0.0, 1.0);
        let hero_energy_ratio = if hero_vitals.max_energy > 0.0 {
            (hero_vitals.energy / hero_vitals.max_energy).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let (enemy_kind, enemy_dist, enemy_hp_ratio, enemy_cluster_count) = match enemy {
            Some(ei) => {
                let e = &self.entities[ei];
                let e_pos = self.entities.position(ei);
                let e_vitals = self.entities.vitals(ei);
                (
                    e.kind,
                    hero_pos.dist(e_pos),
                    (e_vitals.hp / e_vitals.max_hp.max(1.0)).clamp(0.0, 1.0),
                    self.count_enemies_near(hero.team, e_pos, 4.0),
                )
            }
            None => (Kind::Minion, f32::INFINITY, 1.0, 0),
        };

        let ctx = UtilityContext {
            hero_hp_ratio,
            hero_energy_ratio,
            hero_attack_range: hero.stats.range,
            macro_mode: bb.mode,
            threat: *threat,
            enemy_kind,
            enemy_dist,
            enemy_hp_ratio,
            enemy_cluster_count,
            lowest_ally_hp_ratio: hero_hp_ratio,
            lowest_ally_dist: 0.0,
        };

        let mut best_cast: Option<(f32, u8, Command)> = None;
        for mut classified in slots.iter().copied() {
            let slot = classified.slot;
            if detonate == Some(slot) || (slot == C && template == Some(EntityTemplate::Viola)) {
                continue;
            }
            let kit_recast = recast(slot);
            if let Some(k) = kit_recast {
                match (template, slot) {
                    // Legal second presses that only end the active skill.
                    (Some(EntityTemplate::Skye | EntityTemplate::Ylva), A)
                    | (Some(EntityTemplate::Rona), C) => continue,
                    // Release at full range (Amael) or unlock the second dash (Varya).
                    _ if bb.mode != MacroMode::Retreat
                        && self.ai_waiting_for_charge(caster, slot) =>
                    {
                        continue;
                    }
                    // Anka blinks to the original victim regardless of the aim point.
                    // Inara can leap to any enemy marked by her kick.
                    (Some(EntityTemplate::Anka), A) | (Some(EntityTemplate::Inara), B) => {
                        let Some(ei) = enemy else { continue };
                        // Score the intended victim. Admission verifies ownership,
                        // expiry and stacks for every player and bot.
                        if !self.bot_can_target(hero.team, ei)
                            || (slot == A && self.entities[ei].id != k.recast_target[slot.idx()])
                        {
                            continue;
                        }
                        classified.primary_role = AbilityRole::Engage;
                        classified.roles = classified.roles.with(AbilityRole::Engage);
                    }
                    (Some(EntityTemplate::Amael), A)
                    | (Some(EntityTemplate::Miho | EntityTemplate::Varya), B)
                    | (Some(EntityTemplate::Inara), C) => {
                        classified.primary_role = AbilityRole::Engage;
                        classified.roles = classified.roles.with(AbilityRole::Engage);
                    }
                    _ => {}
                }
            }
            let allow_lvl1_ult = slot == AbilitySlot::C
                && self.hero_kit_enabled()
                && crate::heroes::kits::kit_spec(hero.type_id)
                    .is_some_and(|s| s.ult_from_level_one);
            if (hero_ranks[slot.idx()] == 0 && !allow_lvl1_ult)
                || (self.entities.cooldown(caster)[slot.idx()] > self.tick && kit_recast.is_none())
            {
                continue;
            }
            // Divine Intervention locks Grace in place. A minion about
            // to die to the current volley cannot cover the channel.
            if template == Some(EntityTemplate::Grace)
                && slot == C
                && threat.in_enemy_turret_range
                && (threat.targeted_by_enemy_turret
                    || self.turret_without_cover(hero.team, hero_pos, true))
            {
                continue;
            }
            // Benediction grants a guard, but it also moves Grace all the
            // way to her victim. Apply dive safety before scoring the guard.
            let closes_gap = classified.primary_role == AbilityRole::Engage
                || (template == Some(EntityTemplate::Grace) && slot == A);
            if closes_gap && let Some(ei) = enemy {
                let target_pos = self.entities.position(ei);
                let in_undefended =
                    self.point_inside_undefended_enemy_turret(hero.team, target_pos);
                let in_any_turret =
                    in_undefended || self.point_inside_enemy_turret_range(hero.team, target_pos);
                let safe_execute = !in_undefended
                    && enemy_kind == Kind::Hero
                    && enemy_hp_ratio < 0.18
                    && hero_hp_ratio > 0.55;
                if in_any_turret && !safe_execute {
                    continue;
                }
            }
            // The classifier's first-rank estimate can differ from the active rank,
            // form and talent. Resolve the reach once for both aiming and scoring.
            let range = self.ai_effective_cast_range(caster, slot, Some(&classified));
            let eff_range = enemy.map_or(range, |ei| self.bot_cast_reach(caster, slot, ei, range));
            classified.estimated_range = eff_range;
            let allow_out_of_range = matches!(
                classified.primary_role,
                AbilityRole::Heal | AbilityRole::Barrier
            ) || (classified.primary_role == AbilityRole::Escape
                && bb.mode == MacroMode::Retreat);
            if !allow_out_of_range && eff_range < 180.0 && enemy_dist > eff_range + 0.5 {
                continue;
            }
            let Some(target) =
                self.resolve_cast_target(caster, &classified, enemy, profile.skillshot_lead_factor)
            else {
                continue;
            };
            if template == Some(EntityTemplate::Silvernail)
                && slot == A
                && let CastTarget::Point(point) = target
                && (enemy_kind != Kind::Hero || !self.useful_stake(caster, point))
            {
                continue;
            }
            let mut ctx = ctx;
            let recipient = match target {
                CastTarget::Entity(id) => self
                    .index(id)
                    .filter(|&i| self.entities[i].team == hero.team),
                _ => None,
            };
            if template == Some(EntityTemplate::Viola)
                && hero_ranks[C.idx()] > 0
                && !self.useful_note(caster, slot, recipient, enemy_kind, threat)
            {
                continue;
            }
            let ally = if recipient.is_some() {
                classified.targeting = TargetPattern::AllyHeroOrSelf;
                recipient
            } else if classified.primary_role == AbilityRole::Peel {
                self.lowest_ally(caster, |i| {
                    hero_pos.dist(self.entities.position(i)) <= eff_range
                })
            } else {
                None
            };
            if let Some(i) = ally {
                let vitals = self.entities.vitals(i);
                ctx.lowest_ally_hp_ratio = (vitals.hp / vitals.max_hp.max(1.0)).clamp(0.0, 1.0);
                ctx.lowest_ally_dist = hero_pos.dist(self.entities.position(i));
            }
            let mut score = score_classified_ability(&classified, &ctx);
            if enemy.is_none()
                && !classified.roles.contains(AbilityRole::Heal)
                && !classified.roles.contains(AbilityRole::Barrier)
                && !classified.roles.contains(AbilityRole::Escape)
            {
                score = 0.0;
            } else if profile.combo_chain_bonus > 0.0
                && (classified.roles.contains(AbilityRole::Burst)
                    || classified.roles.contains(AbilityRole::CrowdControl)
                    || classified.roles.contains(AbilityRole::Poke)
                    || classified.roles.contains(AbilityRole::Engage))
            {
                let chaining_cooldown = self
                    .entities
                    .cooldown(caster)
                    .iter()
                    .enumerate()
                    .any(|(idx, &cd)| idx != slot.idx() && cd > self.tick);
                let enemy_cc = enemy
                    .map(|idx| self.entities.status(idx))
                    .is_some_and(|st| {
                        st.stun.active(self.tick)
                            || st.root.active(self.tick)
                            || st.active_slow_remaining(self.tick) > 0
                    });
                if chaining_cooldown || enemy_cc {
                    score = (score + profile.combo_chain_bonus).clamp(0.0, 1.25);
                }
            }
            // Fallback synergy for basic Ringo-style generic kits when no GameData was loaded.
            if enemy.is_some()
                && self.ability_intents.is_empty()
                && slot == C
                && enemy_hp_ratio < 0.35
                && enemy_dist > hero.stats.range
            {
                score = score.max(0.82);
            }
            let base_threshold = if enemy.is_none() {
                0.55
            } else if slot == C {
                0.42
            } else {
                0.28
            };
            let min_threshold =
                (base_threshold + profile.ability_cast_threshold_offset).clamp(0.10, 0.90);
            if score < min_threshold {
                continue;
            }
            let slot_tie = slot.idx() as u8;
            let better = best_cast.is_none_or(|(best_s, best_slot, _)| {
                score
                    .total_cmp(&best_s)
                    .reverse()
                    .then_with(|| slot_tie.cmp(&best_slot))
                    == std::cmp::Ordering::Less
            });
            if better {
                best_cast = Some((score, slot_tie, Command::Cast { slot, target }));
            }
        }
        if let Some((_, _, cmd)) = best_cast {
            return Some(cmd);
        }

        // Generic orders must never override a classified skill's turret veto or score.
        if self.ability_intents.kit_for(hero.type_id).is_none()
            && let Some(ei) = enemy
        {
            let enemy_entity = &self.entities[ei];
            let enemy_vitals = self.entities.vitals(ei);
            let distance = hero_pos.dist(self.entities.position(ei));
            let target = CastTarget::Entity(enemy_entity.id);
            let cast = |eligible, slot, t| {
                (eligible && recast(slot).is_none() && self.can_cast(caster, slot, t))
                    .then_some(Command::Cast { slot, target: t })
            };
            if bb.mode != MacroMode::Retreat {
                let in_range = |slot: AbilitySlot| {
                    let r = self.ai_effective_cast_range(caster, slot, None);
                    r >= 180.0 || distance <= self.bot_cast_reach(caster, slot, ei, r) + 0.5
                };
                return cast(
                    template != Some(EntityTemplate::Viola)
                        && enemy_entity.kind == Kind::Hero
                        && enemy_vitals.hp < enemy_vitals.max_hp * 0.35
                        && distance > hero.stats.range
                        && in_range(C),
                    C,
                    target,
                )
                .or_else(|| {
                    cast(
                        enemy_entity.kind == Kind::Hero
                            && in_range(A)
                            && !self.skye_barrage_blocked(caster, ei, self.entities.position(ei)),
                        A,
                        target,
                    )
                })
                .or_else(|| {
                    cast(
                        enemy_entity.kind == Kind::Hero && distance <= hero.stats.range,
                        B,
                        SelfCast,
                    )
                });
            }
        }
        None
    }

    fn skye_barrage_blocked(&self, caster: usize, target: usize, aim: Position) -> bool {
        use crate::heroes::engine::effects::skye_barrage_contact;
        use crate::heroes::talents::{TalentSpecial, find_talent};

        let hero = &self.entities[caster];
        if hero.type_id != EntityTemplate::Skye.as_raw()
            || !self.hero_kit_enabled()
            || self
                .entities
                .hero_kit(caster)
                .and_then(|kit| kit.talent.as_ref())
                .and_then(|talent| find_talent(&talent.id))
                .is_some_and(|talent| talent.special == TalentSpecial::SkyePiercingBarrage)
        {
            return false;
        }
        // Use the proposed lead point for the intended victim. Hidden units
        // still absorb real shots but cannot influence the bot's aim.
        let origin = self.entities.position(caster);
        let intended = skye_barrage_contact(origin, aim, aim);
        self.entities.iter().enumerate().any(|(i, actor)| {
            if i == target
                || !matches!(actor.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                || !self.bot_can_target(hero.team, i)
            {
                return false;
            }
            let hit = skye_barrage_contact(origin, aim, self.entities.position(i));
            hit.total_cmp(&intended)
                .then_with(|| actor.id.cmp(&self.entities[target].id))
                .is_lt()
        })
    }

    fn predict_skillshot_position(
        &self,
        caster: usize,
        target_idx: usize,
        lead_factor: f32,
    ) -> Position {
        let target = &self.entities[target_idx];
        let target_pos = self.entities.position(target_idx);
        let target_order = self.entities.order(target_idx);
        if lead_factor <= 0.01 || target.stats.speed <= 0.0 {
            return target_pos;
        }
        let hero = &self.entities[caster];
        let hero_pos = self.entities.position(caster);
        let [vx, vy] = self
            .entities
            .meta
            .steering
            .velocity_of(target.id)
            .filter(|v| v[0] * v[0] + v[1] * v[1] > 0.01)
            .unwrap_or_else(|| {
                if let Command::MoveTo(dest) = target_order {
                    let dx = dest.x - target_pos.x;
                    let dy = dest.y - target_pos.y;
                    let d = dx.hypot(dy);
                    if d > 0.05 {
                        return [(dx / d) * target.stats.speed, (dy / d) * target.stats.speed];
                    }
                }
                [0.0, 0.0]
            });
        if vx == 0.0 && vy == 0.0 {
            return target_pos;
        }
        let dist = hero_pos.dist(target_pos);
        let lead_time = (dist / 16.0).clamp(0.05, 0.65) * lead_factor;
        let predicted = Position {
            x: target_pos.x + vx * lead_time,
            y: target_pos.y + vy * lead_time,
        };
        if self.is_position_walkable(predicted)
            && hero_pos.dist(predicted) <= hero.stats.range + 12.0
        {
            predicted
        } else {
            target_pos
        }
    }

    /// Gate attempts on the enemy's position. A moving enemy near maximum
    /// range can still be aimed at along its predicted ray.
    fn tactical_shot(
        &self,
        caster: usize,
        enemy_distance: f32,
        slot: AbilitySlot,
        aims: impl IntoIterator<Item = Position>,
    ) -> Option<Command> {
        let range = self.ai_effective_cast_range(caster, slot, None);
        if range < 180. && enemy_distance > range + 0.5 {
            return None;
        }
        aims.into_iter().find_map(|p| {
            let target = self.project_bot_target(caster, slot, CastTarget::Point(p), range);
            self.can_cast(caster, slot, target)
                .then_some(Command::Cast { slot, target })
        })
    }

    /// Preserves exact hero-specific combat cast rules for the 9 bespoke modeled heroes.
    fn modeled_hero_specific_cast(
        &self,
        caster: usize,
        enemy_idx: usize,
        mode: MacroMode,
        lead_factor: f32,
    ) -> Option<Command> {
        use AbilitySlot::{A, B, C};
        use CastTarget::SelfCast;

        let enemy = &self.entities[enemy_idx];
        let enemy_pos = self.entities.position(enemy_idx);
        if enemy.kind != Kind::Hero && !matches!(mode, MacroMode::ObjectiveContest) {
            return None;
        }
        let hero = &self.entities[caster];
        let hero_pos = self.entities.position(caster);
        let distance = hero_pos.dist(enemy_pos);
        let aim_pos = self.predict_skillshot_position(caster, enemy_idx, lead_factor);
        let cast = |eligible, slot, target| {
            (eligible && self.can_cast(caster, slot, target))
                .then_some(Command::Cast { slot, target })
        };
        let shot = |slot| self.tactical_shot(caster, distance, slot, [aim_pos, enemy_pos]);

        // In Retreat mode, avoid diving forward with aggressive non-escape hero signatures.
        if mode == MacroMode::Retreat {
            return match EntityTemplate::from_raw(hero.type_id) {
                Some(EntityTemplate::Catherine) => cast(
                    distance <= enemy.stats.range.max(hero.stats.range) + 1.0,
                    B,
                    SelfCast,
                ),
                Some(EntityTemplate::Gwen) => cast(true, B, SelfCast),
                Some(EntityTemplate::Lorelai) => self
                    .lorelai_action(caster, aim_pos)
                    .or_else(|| self.lorelai_action(caster, enemy_pos)),
                _ => None,
            };
        }

        match EntityTemplate::from_raw(hero.type_id) {
            Some(EntityTemplate::Adagio) => {
                cast(self.verse_reaches(caster, enemy_pos), C, SelfCast)
            }
            Some(EntityTemplate::Lyra) if self.actor_ability_recast_stage(hero.id, A).is_some() => {
                cast(self.bulwark_reaches(caster, enemy_pos), B, SelfCast)
            }
            Some(EntityTemplate::Lyra) => self
                .sigil_order(caster, enemy_idx)
                .or_else(|| cast(self.bulwark_reaches(caster, enemy_pos), B, SelfCast)),
            Some(EntityTemplate::Amael) => self.amael_kick_order(caster, enemy_idx),
            Some(EntityTemplate::Karas) if self.abilities.twister.is_some() => shot(B),
            Some(EntityTemplate::Catherine) => {
                cast(self.pursuit_reaches(caster, enemy_pos), A, SelfCast)
                    .or_else(|| {
                        cast(
                            distance <= enemy.stats.range.max(hero.stats.range) + 1.0,
                            B,
                            SelfCast,
                        )
                    })
                    .or_else(|| shot(C))
            }
            Some(EntityTemplate::Yates) => {
                cast(self.overwhelm_reaches(caster, enemy_pos), B, SelfCast)
                    .or_else(|| shot(A))
                    .or_else(|| shot(C))
            }
            Some(EntityTemplate::Lorelai) => self
                .lorelai_action(caster, aim_pos)
                .or_else(|| self.lorelai_action(caster, enemy_pos)),
            Some(EntityTemplate::Reim) => cast(
                self.chill_winds_radius(caster)
                    .is_some_and(|radius| distance <= radius),
                B,
                SelfCast,
            )
            .or_else(|| shot(A)),
            Some(EntityTemplate::Idris) => shot(B),
            _ => None,
        }
    }

    fn ai_effective_cast_range(
        &self,
        caster: usize,
        slot: AbilitySlot,
        classified: Option<&ClassifiedAbility>,
    ) -> f32 {
        let hero = &self.entities[caster];
        if self.has_modeled_skill(hero.type_id, slot)
            && let Some(range) = self.effective_cast_range(hero.id, slot)
        {
            return range;
        }
        if let Some(ab) = self.active_ability_spec(caster, slot) {
            let resolved = if ab.targeting == crate::heroes::engine::CastTargeting::InstantSelf {
                self.kit_instant_self_radius(caster, slot)
            } else {
                self.kit_effective_range(caster, slot)
            };
            if let Some(range) = resolved {
                return range;
            }
        }
        classified.map_or(hero.stats.range, |c| {
            if c.targeting == TargetPattern::SelfOnly && c.estimated_radius > 0.0 {
                c.estimated_radius
            } else {
                c.estimated_range
            }
        })
    }

    fn resolve_cast_target(
        &self,
        caster: usize,
        classified: &ClassifiedAbility,
        enemy: Option<usize>,
        lead_factor: f32,
    ) -> Option<CastTarget> {
        let slot = classified.slot;
        let hero_pos = self.entities.position(caster);
        let eff_range = classified.estimated_range;
        let project = |target| self.project_bot_target(caster, slot, target, eff_range);
        let ally_target = || {
            self.lowest_ally(caster, |i| {
                self.can_cast(caster, slot, CastTarget::Entity(self.entities[i].id))
            })
            .map(|i| CastTarget::Entity(self.entities[i].id))
        };
        let enemy_in_range = |ei: usize| {
            eff_range >= 180.0 || hero_pos.dist(self.entities.position(ei)) <= eff_range + 0.5
        };
        if let Some(ab) = self.active_ability_spec(caster, slot) {
            use crate::heroes::engine::CastTargeting;
            match ab.targeting {
                CastTargeting::InstantSelf => {
                    let defensive = matches!(
                        classified.primary_role,
                        AbilityRole::Heal | AbilityRole::Barrier | AbilityRole::Escape
                    );
                    if !defensive && !enemy.is_some_and(enemy_in_range) {
                        return None;
                    }
                    return self
                        .can_cast(caster, slot, CastTarget::SelfCast)
                        .then_some(CastTarget::SelfCast);
                }
                CastTargeting::GroundPoint | CastTargeting::Directional => {
                    let ei = enemy?;
                    if !enemy_in_range(ei) {
                        return None;
                    }
                    let epos = self.entities.position(ei);
                    let led = self.predict_skillshot_position(caster, ei, lead_factor);
                    for aim in [led, epos] {
                        let cand = project(CastTarget::Point(aim));
                        if self.can_cast(caster, slot, cand)
                            && !(slot == AbilitySlot::A
                                && self.skye_barrage_blocked(caster, ei, aim))
                        {
                            return Some(cand);
                        }
                    }
                    return None;
                }
                CastTargeting::TargetEnemy | CastTargeting::TargetEnemyHero => {
                    let ei = enemy?;
                    let cand = CastTarget::Entity(self.entities[ei].id);
                    return self.can_cast(caster, slot, cand).then_some(cand);
                }
                CastTargeting::TargetAlly | CastTargeting::TargetAllyOrSelf => {
                    if self.entities[caster].type_id == EntityTemplate::Viola.as_raw()
                        && slot == AbilitySlot::A
                    {
                        // Harmony already shields Viola at the origin. Aim through
                        // an ally who can still gain barrier, even at low self HP.
                        let rank = self.entities.ability_ranks(caster)[slot.idx()];
                        let shield = crate::heroes::kits::viola_harmony(self, caster, rank);
                        let ally = self.lowest_ally(caster, |i| {
                            i != caster
                                && !self.entities.is_rebooting(i)
                                && shield.remaining_capacity(self, i) > 0.
                                && self.can_cast(
                                    caster,
                                    slot,
                                    CastTarget::Entity(self.entities[i].id),
                                )
                        });
                        if let Some(ally) = ally {
                            return Some(CastTarget::Entity(self.entities[ally].id));
                        }
                        if shield.remaining_capacity(self, caster) <= 0. {
                            return None;
                        }
                        let target = CastTarget::Entity(self.entities[caster].id);
                        return self.can_cast(caster, slot, target).then_some(target);
                    }
                    // Ally leaps have already passed through the landing safety
                    // check. The generic combat score may still justify self A.
                    if self.entities[caster].type_id == EntityTemplate::Ardan.as_raw()
                        && slot == AbilitySlot::A
                    {
                        let target = CastTarget::Entity(self.entities[caster].id);
                        return self.can_cast(caster, slot, target).then_some(target);
                    }
                    return ally_target();
                }
                CastTargeting::TargetAnyHero => {
                    if let Some(ei) = enemy
                        && enemy_in_range(ei)
                    {
                        let cand = CastTarget::Entity(self.entities[ei].id);
                        if self.can_cast(caster, slot, cand) {
                            return Some(cand);
                        }
                    }
                    return ally_target();
                }
                CastTargeting::TargetLocationOrEntity => {}
            }
        }
        match classified.targeting {
            TargetPattern::AllyHeroOrSelf => ally_target().or_else(|| {
                self.can_cast(caster, slot, CastTarget::SelfCast)
                    .then_some(CastTarget::SelfCast)
            }),
            TargetPattern::SelfOnly => {
                let defensive = matches!(
                    classified.primary_role,
                    AbilityRole::Heal | AbilityRole::Barrier | AbilityRole::Escape
                );
                if !defensive && !enemy.is_some_and(enemy_in_range) {
                    return None;
                }
                if self.can_cast(caster, slot, CastTarget::SelfCast) {
                    return Some(CastTarget::SelfCast);
                }
                None
            }
            TargetPattern::EnemyEntity => {
                let ei = enemy?;
                if !enemy_in_range(ei) {
                    return None;
                }
                let eid = self.entities[ei].id;
                let epos = self.entities.position(ei);
                for cand in [CastTarget::Entity(eid), project(CastTarget::Point(epos))] {
                    if self.can_cast(caster, slot, cand) {
                        return Some(cand);
                    }
                }
                None
            }
            TargetPattern::PointOrDirection => {
                let ei = enemy?;
                if !enemy_in_range(ei) {
                    return None;
                }
                let eid = self.entities[ei].id;
                let epos = self.entities.position(ei);
                let led = self.predict_skillshot_position(caster, ei, lead_factor);
                for cand in [
                    project(CastTarget::Point(led)),
                    project(CastTarget::Point(epos)),
                    CastTarget::Entity(eid),
                ] {
                    if self.can_cast(caster, slot, cand) {
                        return Some(cand);
                    }
                }
                None
            }
        }
    }

    fn lowest_ally(&self, caster: usize, eligible: impl Fn(usize) -> bool) -> Option<usize> {
        let hero = &self.entities[caster];
        let mut best: Option<(f32, u32, usize)> = None;
        for (ai, ally) in self.entities.iter().enumerate() {
            if ally.kind != Kind::Hero || ally.team != hero.team {
                continue;
            }
            let ally_vitals = self.entities.vitals(ai);
            if ally_vitals.hp <= 0.0 {
                continue;
            }
            let ratio = (ally_vitals.hp / ally_vitals.max_hp.max(1.0)).clamp(0.0, 1.0);
            let better = best.is_none_or(|(br, bid, _)| {
                ratio.total_cmp(&br).then_with(|| ally.id.cmp(&bid)) == std::cmp::Ordering::Less
            });
            if better && eligible(ai) {
                best = Some((ratio, ally.id, ai));
            }
        }
        best.map(|(_, _, i)| i)
    }

    fn count_enemies_near(&self, my_team: u8, center: Position, radius: f32) -> u8 {
        let mut count = 0_u8;
        for (idx, e) in self.entities.iter().enumerate() {
            if e.kind == Kind::Hero
                && e.team != my_team
                && self.entities.hp(idx) > 0.0
                && self.visible_index(my_team, idx)
                && center.dist(self.entities.position(idx)) <= radius
            {
                count = count.saturating_add(1);
            }
        }
        count
    }

    /// Legacy hero combat order retained for `Layout::Validation` baseline parity.
    pub(crate) fn hero_combat_order_legacy(
        &self,
        caster: usize,
        enemy_idx: usize,
    ) -> Option<Command> {
        use AbilitySlot::{A, B, C};
        use CastTarget::SelfCast;
        let hero = &self.entities[caster];
        if self.has_active_channel_beam(hero.id) {
            return None;
        }
        let hero_pos = self.entities.position(caster);
        let enemy = &self.entities[enemy_idx];
        let enemy_pos = self.entities.position(enemy_idx);
        let enemy_vitals = self.entities.vitals(enemy_idx);
        let distance = hero_pos.dist(enemy_pos);
        let point = CastTarget::Point(enemy_pos);
        let target = CastTarget::Entity(enemy.id);
        let cast = |eligible: bool, slot, target| {
            if !eligible {
                return None;
            }
            if self.is_aral_lane()
                && let CastTarget::Point(p) = target
            {
                return self.tactical_shot(caster, distance, slot, [p]);
            }
            self.can_cast(caster, slot, target)
                .then_some(Command::Cast { slot, target })
        };
        let specific = match EntityTemplate::from_raw(hero.type_id) {
            Some(EntityTemplate::Adagio) => {
                cast(self.verse_reaches(caster, enemy_pos), C, SelfCast)
            }
            Some(EntityTemplate::Lyra) => self
                .sigil_order(caster, enemy_idx)
                .or_else(|| cast(self.bulwark_reaches(caster, enemy_pos), B, SelfCast)),
            Some(EntityTemplate::Amael) => self.amael_kick_order(caster, enemy_idx),
            Some(EntityTemplate::Karas) => cast(self.abilities.twister.is_some(), B, point),
            Some(EntityTemplate::Catherine) => {
                cast(self.pursuit_reaches(caster, enemy_pos), A, SelfCast)
                    .or_else(|| {
                        cast(
                            distance <= enemy.stats.range.max(hero.stats.range) + 1.,
                            B,
                            SelfCast,
                        )
                    })
                    .or_else(|| cast(true, C, point))
            }
            Some(EntityTemplate::Yates) => {
                cast(self.overwhelm_reaches(caster, enemy_pos), B, SelfCast)
                    .or_else(|| cast(true, A, point))
                    .or_else(|| cast(true, C, point))
            }
            Some(EntityTemplate::Lorelai) => self.lorelai_action(caster, enemy_pos),
            Some(EntityTemplate::Reim) => cast(
                self.chill_winds_radius(caster)
                    .is_some_and(|radius| distance <= radius),
                B,
                SelfCast,
            )
            .or_else(|| cast(true, A, point)),
            Some(EntityTemplate::Idris) => cast(true, B, point),
            _ => None,
        };
        specific
            .or_else(|| {
                cast(
                    enemy_vitals.hp < enemy_vitals.max_hp * 0.35 && distance > hero.stats.range,
                    C,
                    target,
                )
            })
            .or_else(|| {
                cast(
                    !self.skye_barrage_blocked(caster, enemy_idx, enemy_pos),
                    A,
                    target,
                )
            })
            .or_else(|| cast(distance <= hero.stats.range, B, SelfCast))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::World;

    fn ready_hero(name: &str, slot: AbilitySlot) -> World {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(37, 1, data).unwrap();
        world.select_hero(0, name, data).unwrap();
        world.enable_builtin_hero_kits();
        world.set_modern_ai(true);
        world.entities.set_level(0, 9);
        world.command(1, Command::Learn(slot)).unwrap();
        world.entities[0].bot = true;
        world.entities.set_position(0, Position { x: 25.0, y: 0.0 });
        world.tick = 100;
        world
    }

    fn choose(world: &World, enemy: Option<usize>) -> Option<Command> {
        let threat = ThreatAssessment::default();
        let mut bb = world.evaluate_macro_bt_readonly(0, &threat);
        bb.mode = MacroMode::LanePush;
        world.hero_utility_cast_order(0, enemy, &threat, &bb)
    }

    #[test]
    fn aral_targeted_bot_orders_reach_the_same_actor_edges_as_human_casts() {
        use crate::ecs::world::basic_attack_collision_radius as radius;

        let data = halcyon_data::GameData::builtin();
        for (name, slot, distance) in [
            ("Ringo", AbilitySlot::A, 8.88),
            ("Ylva", AbilitySlot::B, 6.59),
        ] {
            let mut w = World::from_data(37, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.select_hero(0, name, data).unwrap();
            w.select_hero(1, "Gwen", data).unwrap();
            w.enable_builtin_hero_kits();
            w.use_aral_lane().unwrap();
            w.set_external_bot_driver(true);
            w.entities[0].bot = true;
            w.tick = 30 * crate::TICK_HZ;
            w.entities.set_position(0, Position { x: 0., y: 4. });
            let mut ranks = [0; 3];
            ranks[slot.idx()] = 1;
            w.entities.set_ability_ranks(0, ranks);
            let hero = &w.entities[0];
            let mut ab = w.classified_kit_for(hero.type_id, hero.stats.range).primary[slot.idx()];
            ab.estimated_range = w.ai_effective_cast_range(0, slot, Some(&ab));
            let edge = ab.estimated_range + radius(hero) + radius(&w.entities[1]);
            let target = CastTarget::Entity(w.entities[1].id);
            for (x, legal) in [(distance, true), (edge, true), (edge + 0.01, false)] {
                w.entities.set_position(1, Position { x, y: 4. });
                assert_eq!(w.preview_cast(1, slot, target).is_ok(), legal, "{name} {x}");
                assert_eq!(
                    w.resolve_cast_target(0, &ab, Some(1), 1.),
                    legal.then_some(target),
                    "{name} {x}"
                );
                assert_eq!(
                    choose(&w, Some(1)),
                    legal.then_some(Command::Cast { slot, target }),
                    "{name} {x}"
                );
            }
        }
    }

    #[test]
    fn aral_projected_aim_survives_bot_admission_release_and_native_launch() {
        use crate::{CombatEvent, Event, HeroAbilityEvent, TICK_HZ};

        let data = halcyon_data::GameData::builtin();
        for (name, slot, distance, radius) in [
            ("Idris", AbilitySlot::B, 9.75, 9.5),
            ("Reim", AbilitySlot::A, 6.25, 6.),
            ("Lance", AbilitySlot::A, 3., 4.5),
        ] {
            let mut w = World::from_data(37, 6, data).unwrap();
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.select_hero(0, name, data).unwrap();
            w.enable_builtin_hero_kits();
            w.use_aral_lane().unwrap();
            w.set_external_bot_driver(true);
            w.entities[0].bot = true;
            w.tick = 30 * TICK_HZ;
            w.entities.set_position(0, Position { x: 0., y: 4. });
            w.entities.set_position(1, Position { x: distance, y: 4. });
            let mut ranks = [0; 3];
            ranks[slot.idx()] = 1;
            w.entities.set_ability_ranks(0, ranks);

            let expected = Position { x: radius, y: 4. };
            let target = CastTarget::Point(expected);
            let command = Command::Cast { slot, target };
            let [x, _, y] = w
                .project_cast_point(1, slot, Some(0.), [distance, 0., 4.])
                .unwrap();
            assert_eq!(Position { x, y }, expected);
            if name == "Lance" {
                let hero = &w.entities[0];
                let kit = w.classified_kit_for(hero.type_id, hero.stats.range);
                let mut ab = kit.primary[slot.idx()];
                ab.estimated_range = w.ai_effective_cast_range(0, slot, Some(&ab));
                assert_eq!(w.resolve_cast_target(0, &ab, Some(1), 1.), Some(target));
            } else {
                assert_eq!(
                    w.modeled_hero_specific_cast(0, 1, MacroMode::LanePush, 1.),
                    Some(command)
                );
                assert_eq!(w.hero_combat_order_legacy(0, 1), Some(command));
                w.entities.set_position(1, Position { x: 24., y: 4. });
                assert_eq!(
                    w.modeled_hero_specific_cast(0, 1, MacroMode::LanePush, 1.),
                    None
                );
                assert_eq!(w.hero_combat_order_legacy(0, 1), None);
            }
            assert_eq!(w.preview_cast(1, slot, target).unwrap().target, target);
            w.command(1, command).unwrap();
            let events: Vec<_> = (0..TICK_HZ).flat_map(|_| w.step()).collect();
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::CastStarted { source: 1, target: t, .. }) if *t == target
            )), "{name}");
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::CastReleased { source: 1, target: t, .. }) if *t == target
            )), "{name}");
            if name == "Idris" {
                assert!(events.iter().any(|event| matches!(event,
                    Event::HeroAbility(HeroAbilityEvent::ChakramLaunch { source: 1, aim, .. }) if *aim == expected
                )));
            }
        }
    }

    #[test]
    fn caine_reloads_along_a_full_walk_only_while_empty() {
        use crate::heroes::engine::HeroKitContext;
        let mut w = ready_hero("Caine", AbilitySlot::B);
        let goal = Position { x: 32., y: 0. };
        let mut events = vec![];
        let target = w.entities[1].id;
        for _ in 0..6 {
            assert_eq!(w.caine_reload_move(0, goal), None);
            assert!(crate::heroes::kits::caine_fire_basic(
                &mut HeroKitContext::new(&mut w, &mut events, 0),
                target
            ));
        }
        assert_eq!(w.caine_reload_move(0, Position { x: 26., y: 0. }), None);
        assert!(matches!(w.caine_reload_move(0, goal),
            Some(Command::Cast { slot: AbilitySlot::B, target: CastTarget::Point(p) })
                if p.x > 25. && p.x < goal.x && p.y == 0.));
        w.tick = w
            .caine_magazine(w.entities[0].id)
            .unwrap()
            .control
            .unwrap()
            .until
            - 1;
        assert_eq!(w.caine_reload_move(0, goal), None);
    }

    #[test]
    fn karas_waits_for_gust_to_slow_the_target_before_chasing() {
        let mut w = ready_hero("Karas", AbilitySlot::A);
        let goal = Position { x: 31., y: 0. };
        w.entities.set_position(1, goal);
        w.kit_execute_release(0, AbilitySlot::A, 1, CastTarget::Point(goal), &mut vec![])
            .unwrap();
        assert_eq!(w.mage_basic_setup(0, 1), Some(Command::Stop));
        w.entities.set_position(1, Position { x: 25., y: 4. });
        assert_eq!(w.mage_basic_setup(0, 1), None);
    }

    #[test]
    fn magnus_waits_for_a_pending_primary_mark_only_on_the_missile_path() {
        let mut w = ready_hero("Magnus", AbilitySlot::A);
        let goal = Position { x: 29., y: 0. };
        w.entities.set_position(1, goal);
        w.kit_execute_release(0, AbilitySlot::A, 1, CastTarget::Point(goal), &mut vec![])
            .unwrap();
        assert_eq!(w.mage_basic_setup(0, 1), Some(Command::Stop));
        // A glancing hit outside the visual radius still applies the mark.
        w.entities.set_position(1, Position { x: 29., y: 1.3 });
        assert_eq!(w.mage_basic_setup(0, 1), Some(Command::Stop));
        w.entities.set_position(1, Position { x: 29., y: 3. });
        assert_eq!(w.mage_basic_setup(0, 1), None);
    }

    #[test]
    fn malene_primes_one_attack_at_weapon_range_and_magnus_keeps_the_return_line() {
        let mut w = ready_hero("Malene", AbilitySlot::A);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        w.entities.set_ability_ranks(0, [1, 1, 1]);
        assert_eq!(
            w.mage_basic_setup(0, 1),
            Some(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            })
        );
        w.kit_execute_release(0, AbilitySlot::C, 1, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        assert_eq!(w.mage_basic_setup(0, 1), None);

        let mut w = ready_hero("Magnus", AbilitySlot::B);
        let goal = Position { x: 29., y: 0. };
        w.entities.set_position(1, goal);
        assert_eq!(w.mage_basic_setup(0, 1), None);
        w.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(goal), &mut vec![])
            .unwrap();
        assert_eq!(w.mage_basic_setup(0, 1), Some(Command::Stop));
        w.entities.set_position(1, Position { x: 33., y: 0. });
        assert!(w.attack_requires_chase(0, 1));
        assert_eq!(w.mage_basic_setup(0, 1), Some(Command::Stop));
        w.entities.set_hp(1, 1.);
        assert_eq!(w.mage_basic_setup(0, 1), None);
        w.entities.set_hp(1, 600.);
        w.entities.set_position(1, Position { x: 25., y: 4. });
        assert_eq!(w.mage_basic_setup(0, 1), None);
    }

    #[test]
    fn tony_prioritizes_a_ready_punch_only_while_jawbreaker_is_live() {
        let mut w = ready_hero("Tony", AbilitySlot::B);
        w.entities.set_position(1, Position { x: 26., y: 0. });
        let cast = choose(&w, Some(1));
        assert!(matches!(
            cast,
            Some(Command::Cast {
                slot: AbilitySlot::B,
                ..
            })
        ));
        w.kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        assert_eq!(choose(&w, Some(1)), None);
        w.entities.set_position(1, Position { x: 31., y: 0. });
        assert!(choose(&w, Some(1)).is_some());
        w.tick += 4 * crate::TICK_HZ;
        w.entities.set_position(1, Position { x: 26., y: 0. });
        assert_eq!(choose(&w, Some(1)), cast);
    }

    #[test]
    fn alpha_waits_for_reboot_recovery_before_planning_commands() {
        use crate::heroes::native::reboot::Phase;

        let mut w = ready_hero("Alpha", AbilitySlot::A);
        w.tick = 104; // Actor 1 has a decision due.
        w.entities.set_position(1, Position { x: 28.0, y: 0.0 });
        w.entities.set_reboot(
            0,
            Some(Phase::Rebooting {
                until: 110,
                instance: 42,
            }),
        );
        assert!(w.entities.hp(0) > 0.0);
        assert_eq!(w.command(1, Command::Stop), Err("hero is rebooting"));
        assert!(w.plan_virtual_player_commands(1).is_empty());
        assert_eq!(choose(&w, Some(1)), None);

        w.entities.set_reboot(
            0,
            Some(Phase::Recharging {
                started: 0,
                until: 1500,
                reason: crate::heroes::native::reboot::Recharge::Recovered(43),
            }),
        );
        assert!(!w.plan_virtual_player_commands(1).is_empty());
    }

    #[test]
    fn skye_barrage_only_avoids_visible_blockers_but_hits_hidden_ones() {
        use crate::heroes::engine::KitEffect;
        use crate::heroes::talents::ActiveTalentState;
        use crate::{CombatEvent, Event};
        use std::num::NonZeroU8;

        let setup = |kind| {
            let mut w = ready_hero("Skye", AbilitySlot::A);
            w.entities.set_position(1, Position { x: 30., y: 0. });
            w.entities[2].team = if kind == Kind::Neutral {
                crate::maps::native_camps::NEUTRAL_TEAM
            } else {
                w.entities[1].team
            };
            w.entities[2].kind = kind;
            w.entities.set_position(2, Position { x: 28., y: 0. });
            w
        };
        let shot = |mut w: World| {
            let aim = CastTarget::Point(w.entities.position(1));
            let mut events = Vec::new();
            w.kit_execute_release(0, AbilitySlot::A, 1, aim, &mut events)
                .unwrap();
            // Advance just the first bullet, without moving actors or emitting the next shot.
            for _ in 0..crate::TICK_HZ {
                w.tick += 1;
                w.advance_spell_family::<KitEffect>(&mut events);
            }
            events
                .into_iter()
                .filter_map(|event| match event {
                    Event::Combat(CombatEvent::Damage {
                        source: 1, target, ..
                    }) => Some(target),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        for kind in [Kind::Minion, Kind::Neutral] {
            let w = setup(kind);
            let blocker = w.entities[2].id;
            let target = w.entities[1].id;
            assert!(w.visible_index(w.entities[0].team, 2));
            assert_eq!(choose(&w, Some(1)), None);
            assert_eq!(shot(w), [blocker]);

            let mut w = setup(kind);
            let mut flags = w.entities.visibility_state(2);
            flags.stealthed = true;
            w.entities.set_visibility_state(2, flags);
            assert!(!w.visible_index(w.entities[0].team, 2));
            assert!(choose(&w, Some(1)).is_some());
            assert_eq!(shot(w), [blocker]);

            let mut w = setup(kind);
            w.entities[2].team = w.entities[0].team;
            assert!(choose(&w, Some(1)).is_some());
            assert_eq!(shot(w), [target]);

            let mut w = setup(kind);
            let mut flags = w.entities.visibility_state(2);
            flags.untargetable = true;
            w.entities.set_visibility_state(2, flags);
            assert!(choose(&w, Some(1)).is_some());
            assert_eq!(shot(w), [target]);

            let mut w = setup(kind);
            w.entities.hero_kit_or_insert(0).talent = Some(ActiveTalentState {
                id: "Talent_Skye_PiercingBarrage".to_owned(),
                level: NonZeroU8::new(1).unwrap(),
            });
            assert!(choose(&w, Some(1)).is_some());
            assert_eq!(shot(w), [blocker, target]);
        }

        // Both entities overlap one step of the bullet. The nearer contact wins
        // even though the hero is earlier in the entity list.
        let mut w = setup(Kind::Minion);
        w.entities.set_position(2, Position { x: 29.8, y: 0. });
        let blocker = w.entities[2].id;
        assert_eq!(shot(w), [blocker]);

        // In the same step, the minion's center is closer but the edge
        // of its collision circle is reached after the hero's.
        let mut w = setup(Kind::Minion);
        w.entities.set_position(2, Position { x: 29.6, y: 1.2 });
        let target = w.entities[1].id;
        assert!(choose(&w, Some(1)).is_some());
        assert_eq!(shot(w), [target]);

        // A simultaneous contact must select the same actor in planning and play.
        let mut w = setup(Kind::Minion);
        w.entities.set_position(2, Position { x: 30., y: 0. });
        let first = w.entities[1].id.min(w.entities[2].id);
        assert_eq!(choose(&w, Some(1)).is_some(), first == w.entities[1].id);
        assert_eq!(shot(w), [first]);
    }

    #[test]
    fn skye_does_not_score_barrage_cancellation_as_another_attack() {
        let mut w = ready_hero("Skye", AbilitySlot::A);
        w.entities.set_position(1, Position { x: 30.0, y: 0.0 });
        let cast = choose(&w, Some(1)).expect("Forward Barrage");
        assert!(matches!(
            cast,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(_)
            }
        ));
        w.entities[0].bot = false;
        w.entities[1].bot = false;
        w.command(1, cast).unwrap();
        for _ in 0..crate::TICK_HZ {
            w.step();
            if w.entities
                .hero_kit(0)
                .is_some_and(|k| k.recast_until[0] > w.tick)
            {
                break;
            }
        }
        let end = w.entities.hero_kit(0).unwrap().recast_until[0];
        assert!(end > w.tick);
        for _ in w.tick..end {
            assert!(w.can_cast(0, AbilitySlot::A, CastTarget::SelfCast));
            assert_eq!(choose(&w, Some(1)), None);
            w.step();
        }
        assert!(!w.can_cast(0, AbilitySlot::A, CastTarget::SelfCast));
    }

    #[test]
    fn ylva_waits_for_a_stun_but_releases_for_an_execute_or_an_immune_target() {
        let mut w = ready_hero("Ylva", AbilitySlot::A);
        w.entities.set_position(1, Position { x: 27., y: 0. });
        w.kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        assert!(w.wait_for_ylva_stun(0, 1));
        let hp = w.entities.hp(1);
        w.entities.set_hp(1, 1.);
        assert!(!w.wait_for_ylva_stun(0, 1));
        w.entities.set_hp(1, hp);
        w.entities.hero_kit_or_insert(1).unstoppable_until = w.tick + 2 * crate::TICK_HZ;
        assert!(!w.wait_for_ylva_stun(0, 1));
        w.entities.hero_kit_mut(1).unwrap().unstoppable_until = 0;
        w.entities.set_position(1, Position { x: 38., y: 0. });
        assert!(!w.wait_for_ylva_stun(0, 1));
        w.entities.set_position(1, Position { x: 27., y: 0. });
        assert!(w.wait_for_ylva_stun(0, 1));
        w.tick += 2 * crate::TICK_HZ;
        assert!(!w.wait_for_ylva_stun(0, 1));
    }

    #[test]
    fn ylva_and_rona_keep_their_charge_and_whirlwind_active() {
        for (name, slot) in [("Ylva", AbilitySlot::A), ("Hero016", AbilitySlot::C)] {
            let mut w = ready_hero(name, slot);
            w.entities.set_position(1, Position { x: 26.0, y: 0.0 });
            if slot == AbilitySlot::C {
                // Rona's other two abilities can also stop the whirlwind.
                w.entities.set_ability_ranks(0, [1, 1, 1]);
            }
            let k = w.entities.hero_kit_or_insert(0);
            k.resource_initialized = true;
            k.resource = 100.0;
            let cast = Command::Cast {
                slot,
                target: CastTarget::SelfCast,
            };
            w.entities[0].bot = false;
            w.entities[1].bot = false;
            w.command(1, cast).unwrap();
            for _ in 0..crate::TICK_HZ {
                if w.entities.hero_kit(0).unwrap().recast_until[slot.idx()] > w.tick {
                    break;
                }
                w.step();
            }
            assert!(
                w.entities.hero_kit(0).unwrap().recast_until[slot.idx()] > w.tick,
                "{name}"
            );
            assert!(w.can_cast(0, slot, CastTarget::SelfCast), "{name}");
            assert_eq!(choose(&w, Some(1)), None, "{name}");
        }
    }

    #[test]
    fn lyra_and_warhawk_only_detonate_their_existing_zone() {
        for (name, slot) in [("Lyra", AbilitySlot::A), ("Warhawk", AbilitySlot::B)] {
            let mut w = ready_hero(name, slot);
            // Solo uses the same sigil field as ARAL through HeroKit recasts.
            w.tick = 0;
            w.use_solo_mid_lane().unwrap();
            w.tick = 350;
            w.entities.set_position(0, Position { x: 25.0, y: 0.0 });
            w.entities[0].bot = false;
            w.entities[1].bot = false;
            let center = Position { x: 30.0, y: 0.0 };
            w.entities.set_position(1, Position { x: 26.0, y: 0.0 });
            w.command(
                1,
                Command::Cast {
                    slot,
                    target: CastTarget::Point(center),
                },
            )
            .unwrap();
            for _ in 0..crate::TICK_HZ {
                if name == "Lyra" && w.active_sigil_area(1).is_none() {
                    assert!(!w.can_cast(0, slot, CastTarget::SelfCast));
                    assert!(
                        w.entities
                            .hero_kit(0)
                            .is_none_or(|k| k.recast_until[slot.idx()] == 0)
                    );
                }
                if w.entities
                    .hero_kit(0)
                    .is_some_and(|k| k.recast_until[slot.idx()] > w.tick)
                {
                    break;
                }
                w.step();
            }
            assert!(
                w.entities.hero_kit(0).unwrap().recast_until[slot.idx()] > w.tick,
                "{name}"
            );
            assert!(w.can_cast(0, slot, CastTarget::SelfCast), "{name}");
            assert_eq!(choose(&w, Some(1)), None, "{name}");
            w.entities.set_position(1, center);
            if slot == AbilitySlot::A {
                assert_eq!(choose(&w, Some(1)), None);
                w.entities.set_position(2, center);
                w.entities.set_hp(2, w.entities.max_hp(2) * 0.25);
            }
            assert_eq!(
                choose(&w, Some(1)),
                Some(Command::Cast {
                    slot,
                    target: CastTarget::SelfCast
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn aral_lyra_uses_the_live_field_for_rescue_even_without_an_enemy() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(37, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Lyra", data).unwrap();
        w.enable_builtin_hero_kits();
        w.use_aral_lane().unwrap();
        w.set_external_bot_driver(true);
        w.entities[0].bot = true;
        w.tick = 30 * crate::TICK_HZ;
        w.entities.set_position(0, Position { x: 0., y: 4. });
        let center = Position { x: 4., y: 4. };
        w.entities.set_position(2, center);
        w.entities.set_ability_ranks(0, [1, 0, 0]);
        let slot = AbilitySlot::A;
        w.command(
            1,
            Command::Cast {
                slot,
                target: CastTarget::Point(center),
            },
        )
        .unwrap();
        for _ in 0..crate::TICK_HZ {
            if w.actor_ability_recast_stage(1, slot).is_some() {
                break;
            }
            assert_eq!(choose(&w, None), None);
            w.step();
        }
        assert!(w.active_sigil_area(1).is_some());
        assert!(
            w.entities
                .hero_kit(0)
                .is_none_or(|k| k.recast_until[slot.idx()] == 0)
        );
        assert_eq!(choose(&w, None), None);
        let hp = w.entities.max_hp(2) * 0.25;
        w.entities.set_hp(2, hp);
        let detonate = Command::Cast {
            slot,
            target: CastTarget::SelfCast,
        };
        assert_eq!(choose(&w, None), Some(detonate));
        w.command(1, detonate).unwrap();
        assert_eq!(choose(&w, None), None);
        w.step();
        assert!(w.active_sigil_area(1).is_none());
        assert!(w.entities.hp(2) > hp);
        assert_eq!(choose(&w, None), None);
    }

    #[test]
    fn anka_and_inara_only_recast_onto_their_marked_target() {
        use crate::heroes::engine::{HeroKitContext, marks};

        for (name, slot, mark) in [
            ("Anka", AbilitySlot::A, marks::ANKA_MARKED),
            ("Inara", AbilitySlot::B, marks::BANISHING_MARK),
        ] {
            let mut w = ready_hero(name, slot);
            let pos = Position { x: 29.0, y: 0.0 };
            w.entities.set_position(1, pos);
            w.entities.set_position(3, pos);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            ctx.open_recast(slot, 1, 2, 3.0);
            ctx.add_mark(1, mark, 1, 1, 3.0);
            let target = if slot == AbilitySlot::A {
                CastTarget::Point(pos)
            } else {
                CastTarget::Entity(2)
            };
            assert_eq!(
                choose(&w, Some(1)),
                Some(Command::Cast { slot, target }),
                "{name}"
            );
            assert_eq!(choose(&w, Some(3)), None, "{name}");
            // Inara can mark several victims, Anka's recast is fixed to one id.
            HeroKitContext::new(&mut w, &mut events, 0).add_mark(3, mark, 1, 1, 3.0);
            assert_eq!(choose(&w, Some(3)).is_some(), slot == AbilitySlot::B);
            let other = CastTarget::Entity(w.entities[3].id);
            assert_eq!(
                w.preview_cast(1, slot, other).is_ok(),
                slot == AbilitySlot::B
            );
            HeroKitContext::new(&mut w, &mut events, 0).consume_mark(1, mark);
            assert_eq!(choose(&w, Some(1)), None, "{name}");
            HeroKitContext::new(&mut w, &mut events, 2).add_mark(1, mark, 1, 1, 3.0);
            assert_eq!(choose(&w, Some(1)), None, "{name} foreign mark");
            for source in [2, 0] {
                if source == 0 {
                    HeroKitContext::new(&mut w, &mut events, 0).add_mark_ticks(1, mark, 1, 1, 1);
                    w.tick += 1;
                    assert_eq!(choose(&w, Some(1)), None, "{name} expired mark");
                }
                let before = w.state_digest();
                let err = w.preview_cast(1, slot, target).unwrap_err();
                assert_eq!(w.command(1, Command::Cast { slot, target }), Err(err));
                assert_eq!(w.state_digest(), before, "{name} source {source}");
            }
        }
    }

    #[test]
    fn amael_and_varya_wait_for_their_actual_charge_timer() {
        for (name, slot) in [("Amael", AbilitySlot::A), ("Varya", AbilitySlot::B)] {
            let mut w = ready_hero(name, slot);
            let pos = Position { x: 28.0, y: 0.0 };
            w.entities.set_position(1, pos);
            let mut events = Vec::new();
            let target = CastTarget::Point(pos);
            w.kit_execute_release(0, slot, 1, CastTarget::SelfCast, &mut events)
                .unwrap();
            let charged_at = w.entities.hero_kit(0).unwrap().timers[0];
            assert!(charged_at > w.tick, "{name}");
            w.tick = charged_at - 1;
            assert!(w.can_cast(0, slot, target), "{name}");
            assert_eq!(choose(&w, Some(1)), None, "{name}");
            w.tick = charged_at;
            assert_eq!(
                choose(&w, Some(1)),
                Some(Command::Cast { slot, target }),
                "{name}"
            );
            w.kit_execute_release(0, slot, 1, target, &mut events)
                .unwrap();
            let stage = w.entities.hero_kit(0).unwrap().step_stage[slot.idx()];
            assert_eq!(stage, if slot == AbilitySlot::B { 2 } else { 0 }, "{name}");
        }
    }

    #[test]
    fn silvernail_saves_the_last_stake_until_it_can_connect() {
        let slot = AbilitySlot::A;
        let mut w = ready_hero("Silvernail", slot);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        assert!(matches!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                ..
            })
        ));
        let kit = w.entities.hero_kit_or_insert(0);
        kit.charges_initialized[slot.idx()] = true;
        kit.charges[slot.idx()] = 1;
        assert_eq!(choose(&w, Some(1)), None);
        w.kit_execute_release(
            0,
            slot,
            1,
            CastTarget::Point(Position { x: 27., y: 0. }),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                ..
            })
        ));
        w.entities.set_position(1, Position { x: 27., y: 0. });
        assert_eq!(choose(&w, Some(1)), None);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        w.tick += 10 * crate::TICK_HZ;
        assert_eq!(choose(&w, Some(1)), None);
    }

    #[test]
    fn viola_aims_harmony_through_an_ally_even_when_she_is_lowest() {
        let mut w = ready_hero("Viola", AbilitySlot::A);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        w.entities.set_hp(0, w.entities.max_hp(0) * 0.1);
        for (i, x, fraction) in [(2, 30., 0.2), (4, 32., 0.4)] {
            w.entities.set_position(i, Position { x, y: 0. });
            w.entities.set_hp(i, w.entities.max_hp(i) * fraction);
        }
        let harmony = |id| {
            Some(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(id),
            })
        };
        assert_eq!(choose(&w, Some(1)), harmony(w.entities[2].id));
        let tick = w.tick;
        let status = w.entities.status_mut(2);
        status.barrier = 2000.;
        status.barrier_until = tick + 1;
        assert_eq!(choose(&w, Some(1)), harmony(w.entities[4].id));
        w.entities.set_position(4, Position { x: 37., y: 0. });
        assert_eq!(choose(&w, Some(1)), harmony(w.entities[0].id));
        let status = w.entities.status_mut(0);
        status.barrier = 2000.;
        status.barrier_until = tick + 1;
        assert_eq!(choose(&w, Some(1)), None);
        w.tick += 1;
        w.entities.set_ability_ranks(0, [5, 0, 0]);
        *w.entities.bonus_hp_mut(0) = 400.;
        let Some(Command::Cast { slot, target }) = choose(&w, Some(1)) else {
            panic!("expected Harmony after the other barrier expires");
        };
        assert_eq!(slot, AbilitySlot::A);
        assert_eq!(target, CastTarget::Entity(w.entities[2].id));
        w.kit_execute_release(0, slot, 5, target, &mut Vec::new())
            .unwrap();
        for i in [0, 2] {
            assert_eq!(w.entities.status(i).barrier, 225. + 400. * 0.07);
        }
    }

    #[test]
    fn viola_holds_notes_during_ballad_cooldown_except_for_an_unshielded_recipient() {
        let mut w = ready_hero("Viola", AbilitySlot::C);
        w.entities.set_ability_ranks(0, [1, 1, 1]);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = w.tick + 20 * crate::TICK_HZ;
        assert_eq!(choose(&w, Some(1)), None);
        let ally = 4;
        w.entities.set_position(ally, Position { x: 28., y: 0. });
        w.entities.set_hp(ally, w.entities.max_hp(ally) * 0.25);
        assert_eq!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(w.entities[ally].id),
            })
        );
        w.entities.status_mut(ally).barrier = 10.;
        w.entities.status_mut(ally).barrier_until = w.tick + 1;
        assert_eq!(choose(&w, Some(1)), None);
        w.tick += 1;
        w.entities.set_position(ally, Position { x: 37., y: 0. });
        assert_eq!(choose(&w, Some(1)), None);
    }

    #[test]
    fn viola_keeps_a_prepared_cleanse_until_someone_needs_help() {
        use crate::heroes::engine::MusicalNote::Harmony;
        let mut w = ready_hero("Viola", AbilitySlot::C);
        w.entities.set_ability_ranks(0, [1, 1, 1]);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        let kit = w.entities.hero_kit_or_insert(0);
        kit.musical_notes = [Some(Harmony); 3];
        kit.musical_note_count = 3;
        assert_eq!(choose(&w, Some(1)), None);
        w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = w.tick + 1;
        assert_eq!(choose(&w, Some(1)), None);
        w.tick += 1;
        w.entities.set_hp(0, w.entities.max_hp(0) * 0.25);
        assert!(matches!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                ..
            })
        ));
        let until = w.tick + crate::TICK_HZ;
        w.entities.status_mut(0).root.set_unattributed(until);
        assert!(matches!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::C,
                ..
            })
        ));
    }

    #[test]
    fn viola_saves_energy_for_a_prepared_ballad_instead_of_repeating_discord() {
        use crate::heroes::engine::MusicalNote::Discord;

        let mut w = ready_hero("Viola", AbilitySlot::C);
        w.entities.set_ability_ranks(0, [0, 1, 1]);
        w.entities.set_position(1, Position { x: 29., y: 0. });
        let kit = w.entities.hero_kit_or_insert(0);
        kit.musical_notes = [Some(Discord); 3];
        kit.musical_note_count = 3;
        let song = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        };
        let cost = w
            .preview_cast(w.entities[0].id, AbilitySlot::C, CastTarget::SelfCast)
            .unwrap()
            .cost;
        w.entities.set_energy(0, cost - 1.);
        w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = w.tick + 1;
        assert!(matches!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::B,
                ..
            })
        ));
        w.tick += 1;
        assert_eq!(choose(&w, Some(1)), None);
        w.entities.set_energy(0, cost);
        assert_eq!(choose(&w, Some(1)), Some(song));
    }

    #[test]
    fn viola_uses_tempo_before_replacing_the_chord_in_an_allied_fight() {
        use crate::heroes::engine::MusicalNote::{Discord, Harmony};
        let mut w = ready_hero("Viola", AbilitySlot::C);
        w.entities.set_ability_ranks(0, [1, 1, 1]);
        let song = Some(Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        });
        // The attacking ally is inside the aura, its enemy is outside.
        w.entities.set_position(2, Position { x: 31., y: 0. });
        w.entities.set_position(1, Position { x: 32., y: 0. });
        let victim = w.entities[1].id;
        w.entities.set_order(2, Command::Attack(victim));
        let kit = w.entities.hero_kit_or_insert(0);
        kit.musical_notes = [Some(Harmony), Some(Harmony), None];
        kit.musical_note_count = 2;
        assert_ne!(choose(&w, Some(1)), song);
        let kit = w.entities.hero_kit_or_insert(0);
        kit.musical_notes[2] = Some(Discord);
        kit.musical_note_count = 3;
        assert_eq!(w.viola_song_selector(w.entities[0].id), Some(4));
        assert_eq!(choose(&w, Some(1)), song);
        assert_eq!(choose(&w, None), song);
        let until = w.tick + crate::TICK_HZ;
        w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = until;
        assert_ne!(choose(&w, None), song);
        w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = 0;
        w.entities.set_position(2, Position { x: 32., y: 0. });
        assert_ne!(choose(&w, Some(1)), song);
        w.entities.set_position(2, Position { x: 31., y: 0. });
        w.entities.hero_kit_or_insert(1).stealth_until = until;
        w.entities.sync_visibility_flags(1, w.tick);
        assert!(!w.visible_index(w.entities[0].team, 1));
        assert_ne!(choose(&w, None), song);
    }

    #[test]
    fn viola_fleeting_song_works_during_stun_or_silence_for_players_and_bots() {
        use crate::heroes::engine::MusicalNote::Harmony;
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Driver {
            Player,
            Virtual,
            Bot,
        }
        let song = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        };
        for stun in [true, false] {
            for driver in [Driver::Player, Driver::Virtual, Driver::Bot] {
                let mut w = ready_hero("Viola", AbilitySlot::C);
                let id = w.entities[0].id;
                w.entities[0].bot = driver != Driver::Player;
                w.set_external_bot_driver(driver == Driver::Virtual);
                w.entities.set_position(2, Position { x: 29., y: 0. });
                w.entities.set_position(4, Position { x: 33., y: 0. });
                let k = w.entities.hero_kit_or_insert(0);
                k.musical_notes = [Some(Harmony); 3];
                k.musical_note_count = 3;
                let until = w.tick + 2 * crate::TICK_HZ;
                if stun {
                    w.entities.status_mut(0).stun.set_unattributed(until);
                } else {
                    w.entities.status_mut(0).silence.set_unattributed(until);
                }
                w.entities.status_mut(2).root.set_unattributed(until);
                w.entities.status_mut(4).root.set_unattributed(until);
                assert_eq!(choose(&w, None), Some(song));
                let before = w.entities.energy(0);
                let mut events = Vec::new();
                if driver == Driver::Player {
                    w.command(id, song).unwrap();
                } else if driver == Driver::Virtual {
                    while !(w.tick + u64::from(id))
                        .is_multiple_of(w.decision_interval(&w.entities[0]))
                    {
                        assert!(w.plan_virtual_player_actions(id).is_empty());
                        events.extend(w.step());
                    }
                    assert_eq!(w.plan_virtual_player_actions(id), [song]);
                    w.command(id, song).unwrap();
                }
                for _ in 0..=w.decision_interval(&w.entities[0]) {
                    events.extend(w.step());
                    if w.viola_song_selector(id).is_none() {
                        break;
                    }
                }
                assert!(w.tick < until);
                assert_eq!(w.viola_song_selector(id), None, "{driver:?}, stun={stun}");
                assert!(w.entities.energy(0) < before);
                assert!(w.entities.cooldown(0)[AbilitySlot::C.idx()] > w.tick);
                assert_eq!(w.entities.status(0).stun.until(), 0);
                assert_eq!(w.entities.status(0).silence.until(), 0);
                assert_eq!(w.entities.status(2).root.until(), 0);
                assert_eq!(w.entities.status(4).root.until(), until);
                assert_eq!(events.iter().filter(|e| matches!(e,
                    crate::Event::Combat(crate::CombatEvent::CastReleased { source, slot: AbilitySlot::C, .. }) if *source == id
                )).count(), 1);
            }
        }
    }

    #[test]
    fn viola_control_exception_requires_only_harmony_and_respects_other_locks() {
        use crate::heroes::engine::MusicalNote::{Discord, Harmony};
        let mut w = ready_hero("Viola", AbilitySlot::C);
        let id = w.entities[0].id;
        w.entities.set_ability_ranks(0, [1, 1, 1]);
        w.tick = 104;
        let until = w.tick + crate::TICK_HZ;
        let song = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        };
        for stun in [true, false] {
            w.entities
                .status_mut(0)
                .stun
                .set_unattributed(if stun { until } else { 0 });
            w.entities
                .status_mut(0)
                .silence
                .set_unattributed(if stun { 0 } else { until });
            for notes in [
                [Some(Harmony), Some(Harmony), None],
                [Some(Harmony), Some(Harmony), Some(Discord)],
                [Some(Harmony), Some(Discord), Some(Discord)],
                [Some(Discord); 3],
            ] {
                let kit = w.entities.hero_kit_or_insert(0);
                kit.musical_note_count = notes.iter().flatten().count() as u8;
                kit.musical_notes = notes;
                assert!(w.command(id, song).is_err());
                assert_ne!(choose(&w, None), Some(song));
                if stun {
                    assert!(w.plan_virtual_player_actions(id).is_empty());
                }
            }
            w.entities.hero_kit_or_insert(0).musical_notes = [Some(Harmony); 3];
            assert!(
                w.command(
                    id,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::SelfCast
                    }
                )
                .is_err()
            );
            w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = until;
            assert!(w.command(id, song).is_err());
            assert_ne!(choose(&w, None), Some(song));
            w.entities.cooldown_mut(0)[AbilitySlot::C.idx()] = 0;
            let energy = w.entities.energy(0);
            w.entities.set_energy(0, 0.);
            assert!(w.command(id, song).is_err());
            assert_ne!(choose(&w, None), Some(song));
            w.entities.set_energy(0, energy);
        }
        w.entities.status_mut(0).stun.set_unattributed(until);
        assert_eq!(w.virtual_player_progression(id), (None, None));
        w.entities.hero_kit_or_insert(0).forced_move_lock_until = until;
        assert!(w.plan_virtual_player_actions(id).is_empty());
        w.entities.hero_kit_or_insert(0).forced_move_lock_until = 0;
        assert_eq!(w.plan_virtual_player_actions(id), [song]);
        assert!(w.command(id, Command::Attack(w.entities[1].id)).is_err());
        assert!(
            w.command(id, Command::MoveTo(Position { x: 26., y: 0. }))
                .is_err()
        );
        for (fear, sleep, taunt) in [(until, 0, 0), (0, until, 0), (0, 0, until)] {
            let kit = w.entities.hero_kit_or_insert(0);
            kit.fear_until = fear;
            kit.sleep_until = sleep;
            kit.taunt_until = taunt;
            assert!(w.command(id, song).is_err());
            assert!(w.plan_virtual_player_actions(id).is_empty());
            assert_ne!(choose(&w, None), Some(song));
        }
        assert_eq!(w.viola_song_selector(id), Some(3));
    }

    #[test]
    fn viola_does_not_draw_turret_fire_with_dissonance_for_poke() {
        use crate::heroes::engine::MusicalNote::{Discord, Harmony};
        let mut w = ready_hero("Viola", AbilitySlot::C);
        w.entities.set_position(1, Position { x: 28., y: 0. });
        let kit = w.entities.hero_kit_or_insert(0);
        kit.musical_note_count = 3;
        kit.musical_notes = [Some(Discord), Some(Discord), Some(Harmony)];
        let threat = ThreatAssessment {
            in_enemy_turret_range: true,
            allied_minion_tanking_turret: true,
            ..ThreatAssessment::default()
        };
        assert!(
            w.viola_song_order(0, MacroMode::LanePush, &threat)
                .is_none()
        );
        w.entities.set_hp(1, 1.);
        assert!(
            w.viola_song_order(0, MacroMode::LanePush, &threat)
                .is_some()
        );
    }

    #[test]
    fn viola_checks_cleanse_and_lullaby_recipients_before_spending_notes() {
        use crate::heroes::engine::MusicalNote::{Discord, Harmony};
        let mut w = ready_hero("Viola", AbilitySlot::C);
        let song = Some(Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        });
        w.entities.set_position(2, Position { x: 29., y: 0. });
        w.entities.set_position(1, Position { x: 30., y: 0. });
        let kit = w.entities.hero_kit_or_insert(0);
        kit.musical_notes = [Some(Harmony); 3];
        kit.musical_note_count = 3;
        assert_ne!(choose(&w, Some(1)), song);
        let until = w.tick + crate::TICK_HZ;
        w.entities.status_mut(2).root.set_unattributed(until);
        assert_eq!(choose(&w, None), song);
        w.entities.hero_kit_or_insert(0).musical_notes = [Some(Discord); 3];
        assert_eq!(choose(&w, Some(1)), song);
        w.entities.hero_kit_or_insert(1).unstoppable_until = w.tick + crate::TICK_HZ;
        assert_ne!(choose(&w, Some(1)), song);
        w.entities.hero_kit_or_insert(0).musical_notes[0] = Some(Harmony);
        assert_eq!(choose(&w, Some(1)), song);
    }

    #[test]
    fn flicker_cloaks_a_threatened_ally_before_focus_fire_becomes_lethal() {
        let mut w = ready_hero("Flicker", AbilitySlot::C);
        let rescue = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        };
        w.entities.set_position(2, Position { x: 45., y: 0. });
        w.entities.set_hp(2, w.entities.max_hp(2) * 0.6);
        w.entities.set_position(1, Position { x: 46., y: 0. });
        w.entities.set_position(3, Position { x: 65., y: 0. });
        assert_eq!(choose(&w, None), None);
        w.entities.set_position(3, Position { x: 44., y: 0. });
        assert_eq!(choose(&w, None), Some(rescue));
        w.entities.set_position(3, Position { x: 65., y: 0. });
        w.entities.set_hp(2, w.entities.max_hp(2) * 0.4);
        assert_eq!(choose(&w, None), Some(rescue));
        w.entities.hero_kit_or_insert(2).stealth_until = w.tick + 20;
        assert_eq!(choose(&w, None), None);
        w.entities.hero_kit_or_insert(2).stealth_until = 0;
        w.entities.set_position(1, Position { x: 65., y: 0. });
        assert_eq!(choose(&w, None), None);
        w.entities.set_position(1, Position { x: 46., y: 0. });
        w.entities.set_energy(0, 0.);
        assert_eq!(choose(&w, None), None);
    }

    #[test]
    fn vanguard_can_help_a_recovered_ally_walk_out_of_the_fountain() {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(12, 10, data).unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1, 0, 1, 0, 1]).unwrap();
        w.use_sovereigns_rise_5v5(Some(data)).unwrap();
        w.select_hero(0, "Ardan", data).unwrap();
        w.select_hero(2, "Varya", data).unwrap();
        w.enable_builtin_hero_kits();
        w.set_modern_ai(true);
        w.set_external_bot_driver(true);
        w.entities.set_level(0, 9);
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        w.tick = crate::maps::sovereigns_5v5::HOMEGUARD_MATCH_START_TICKS + 1;
        w.entities.set_position(0, Position { x: -97., y: 0. });
        w.entities.set_position(2, Position { x: -94., y: 0. });
        assert_eq!(w.ardan_vanguard_rescue(0, MacroMode::LanePush), None);
        w.command(3, Command::MoveTo(Position { x: 0., y: 0. }))
            .unwrap();
        w.step();
        assert_eq!(
            w.ardan_vanguard_rescue(0, MacroMode::LanePush),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(3),
            })
        );
        assert_eq!(w.ardan_vanguard_rescue(0, MacroMode::Retreat), None);
        w.entities.set_position(0, Position { x: -90., y: 0. });
        assert_eq!(w.ardan_vanguard_rescue(0, MacroMode::LanePush), None);
    }

    #[test]
    fn ardan_protects_the_reachable_threatened_ally_without_an_attack_target() {
        let mut w = ready_hero("Ardan", AbilitySlot::A);
        // The lower-health ally is outside Vanguard's reach. The other one
        // is under attack, even when Ardan is not currently targeting anyone.
        w.entities.set_position(2, Position { x: 40., y: 0. });
        w.entities.set_hp(2, w.entities.max_hp(2) * 0.10);
        w.entities.set_position(4, Position { x: 29., y: 0. });
        w.entities.set_hp(4, w.entities.max_hp(4) * 0.45);
        w.entities.set_position(1, Position { x: 30., y: 0. });
        let target = w.entities[4].id;
        let rescue = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(target),
        };
        assert_eq!(
            w.ardan_vanguard_rescue(0, MacroMode::LanePush),
            Some(rescue)
        );
        assert_eq!(w.decide(0), rescue);
        assert_eq!(w.ardan_vanguard_rescue(0, MacroMode::Retreat), None);
        let until = w.tick + 10;
        let status = w.entities.status_mut(4);
        status.barrier = 150.;
        status.barrier_until = until;
        assert_ne!(w.decide(0), rescue);
        w.entities.status_mut(4).barrier = 0.;
        w.entities.set_position(1, Position { x: 60., y: 0. });
        assert_eq!(w.ardan_vanguard_rescue(0, MacroMode::LanePush), None);
        let tick = w.tick;
        w.entities.hero_kit_or_insert(4).last_damaged_tick = tick;
        assert_eq!(w.decide(0), rescue);
        w.entities.set_hp(4, 0.);
        assert_eq!(w.ardan_vanguard_rescue(0, MacroMode::LanePush), None);
    }

    #[test]
    fn ardan_shields_before_farming_and_requires_a_real_threat_to_a_healthy_ally() {
        let mut w = ready_hero("Ardan", AbilitySlot::A);
        w.set_bot_difficulty(Some(halcyon_data::BotDifficulty::VeryEasy));
        let ally = w.entities[4].id;
        let rescue = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(ally),
        };
        w.entities.set_position(4, Position { x: 29., y: 0. });
        w.entities.set_position(1, Position { x: 30., y: 0. });
        assert_ne!(w.decide(0), rescue);
        w.entities.combat_clock_mut(1).winding = Some((w.tick + 2, ally));
        assert_eq!(w.decide(0), rescue);
        w.entities.combat_clock_mut(1).winding = Some((w.tick + 2, w.entities[0].id));
        assert_ne!(w.decide(0), rescue);

        w.entities.combat_clock_mut(1).winding = None;
        w.entities.set_position(1, Position { x: 60., y: 0. });
        let minion = w.spawn(1, Kind::Minion, 4, Position { x: 26., y: 0. }, false);
        assert_eq!(w.decide(0), Command::Attack(minion));
        w.entities.set_hp(4, w.entities.max_hp(4) * 0.42);
        let tick = w.tick;
        w.entities.hero_kit_or_insert(4).last_damaged_tick = tick;
        assert_eq!(w.decide(0), rescue);
        w.entities.status_mut(0).stun.set_unattributed(tick + 1);
        assert_ne!(w.decide(0), rescue);
    }

    #[test]
    fn grace_will_not_channel_a_heal_without_cover_under_a_turret() {
        let mut w = ready_hero("Grace", AbilitySlot::C);
        w.entities.set_position(0, Position { x: 45., y: 0. });
        w.entities.set_position(2, Position { x: 43., y: 0. });
        w.entities.set_hp(2, w.entities.max_hp(2) * 0.2);
        assert!(matches!(
            choose(&w, None),
            Some(Command::Cast {
                slot: AbilitySlot::C,
                ..
            })
        ));
        let threat = w.evaluate_threat(0);
        assert!(threat.in_enemy_turret_range);
        let bb = w.evaluate_macro_bt_readonly(0, &threat);
        assert_eq!(w.hero_utility_cast_order(0, None, &threat, &bb), None);
    }

    #[test]
    fn grace_scores_the_lowest_castable_ally_at_actual_ultimate_range() {
        let mut w = ready_hero("Grace", AbilitySlot::C);
        // Grace C reaches 9 units. Its generic ally-target estimate is only 7.
        w.entities.set_position(2, Position { x: 40.0, y: 0.0 });
        w.entities.set_position(4, Position { x: 33.5, y: 0.0 });
        w.entities.set_hp(2, w.entities.max_hp(2) * 0.05);
        w.entities.set_hp(4, w.entities.max_hp(4) * 0.2);
        assert!(!w.can_cast(0, AbilitySlot::C, CastTarget::Entity(3)));
        assert!(w.can_cast(0, AbilitySlot::C, CastTarget::Entity(5)));
        assert_eq!(
            choose(&w, None),
            Some(Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(5),
            })
        );
        // A remote injury alone must not trigger an ultimate on the healthy caster.
        w.entities.set_hp(4, w.entities.max_hp(4));
        assert_eq!(choose(&w, None), None);
    }

    #[test]
    fn malene_scores_shadow_b_as_a_ground_cast_instead_of_light_barrier() {
        let mut w = ready_hero("Malene", AbilitySlot::B);
        let position = Position { x: 30.0, y: 0.0 };
        w.entities.set_position(1, position);
        assert_eq!(choose(&w, Some(1)), None);
        w.entities.hero_kit_or_insert(0).form = 1;
        assert_eq!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(position),
            })
        );
    }

    #[test]
    fn blackfeather_waits_for_rose_offensive_to_land_before_planning_again() {
        use crate::{CombatEvent, Event};
        let mut world = ready_hero("Blackfeather", AbilitySlot::C);
        world.set_external_bot_driver(true);
        world.tick = 104; // Actor 1 has decisions due at 104, 109, 114 and 119.
        assert_eq!(world.virtual_player_action_due(1), Some(0));
        let aim = Position { x: 19.8, y: 0. };
        let goal = Position { x: 19., y: 0. };
        let mut events = vec![];
        world
            .kit_execute_release(0, AbilitySlot::C, 1, CastTarget::Point(aim), &mut events)
            .unwrap();
        let duration = events
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    destination,
                    duration_seconds,
                    ..
                }) if *destination == goal => Some(*duration_seconds),
                _ => None,
            })
            .unwrap();
        let landing = world.tick + (duration * crate::TICK_HZ as f32).round() as u64;
        assert_eq!(landing, 118);
        assert_eq!(world.entities.hero_kit(0).unwrap().fortified_health, 75.);
        while world.tick < landing {
            assert_eq!(world.virtual_player_action_due(1), None);
            assert!(world.plan_virtual_player_actions(1).is_empty());
            world.step();
        }
        assert!(world.entities.position(0).dist(goal) < 1e-4);
        assert_eq!(world.virtual_player_action_due(1), None);
        world.step();
        assert_eq!(world.virtual_player_action_due(1), Some(0));
    }

    #[test]
    fn blackfeather_does_not_add_a_bot_lock_to_zero_distance_or_player_casts() {
        for (bot, x) in [(true, 25.), (false, 19.8)] {
            let mut world = ready_hero("Blackfeather", AbilitySlot::C);
            world.entities[0].bot = bot;
            world
                .kit_execute_release(
                    0,
                    AbilitySlot::C,
                    1,
                    CastTarget::Point(Position { x, y: 0. }),
                    &mut vec![],
                )
                .unwrap();
            assert_eq!(
                world
                    .entities
                    .hero_kit(0)
                    .map_or(0, |kit| kit.forced_move_lock_until),
                0
            );
        }
    }

    #[test]
    fn grace_does_not_dash_back_under_a_tower_for_benedictions_guard() {
        let mut w = ready_hero("Grace", AbilitySlot::A);
        // Make the defensive score high enough to choose the cast in open ground.
        w.entities.set_hp(0, 0.4 * w.entities.max_hp(0));
        w.entities.set_position(0, Position { x: 36., y: 0. });
        w.entities.set_position(1, Position { x: 42., y: 0. });
        let target = CastTarget::Entity(w.entities[1].id);
        assert!(w.point_inside_undefended_enemy_turret(0, w.entities.position(1)));
        assert!(w.can_cast(0, AbilitySlot::A, target));
        assert_eq!(choose(&w, Some(1)), None);

        w.entities.set_position(1, Position { x: 30., y: 0. });
        assert_eq!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                target,
            })
        );
    }

    #[test]
    fn generic_fallback_cannot_reissue_a_vetoed_dive() {
        let mut w = ready_hero("Blackfeather", AbilitySlot::A);
        w.entities.set_position(0, Position { x: 37.0, y: 0.0 });
        w.entities.set_position(1, Position { x: 42.0, y: 0.0 });
        assert!(w.point_inside_undefended_enemy_turret(0, w.entities.position(1)));
        assert!(w.can_cast(0, AbilitySlot::A, CastTarget::Entity(2)));
        assert_eq!(choose(&w, Some(1)), None);
        w.entities.set_position(1, Position { x: 32.0, y: 0.0 });
        assert_eq!(
            choose(&w, Some(1)),
            Some(Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(2),
            })
        );
    }
}
