use crate::Command;
use crate::Event;
use crate::ImpactEffect;
use crate::Kind;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use crate::ecs::score::{DamageSchool, HeroBounty};
use crate::ecs::world::RESPAWN;
use crate::{CombatEvent, DamagePresentation, HeroAbilityEvent, LifecycleEvent, ProgressionEvent};
use halcyon_data::EntityTemplate;

#[derive(Clone, Copy)]
pub(crate) struct AttackDamage {
    pub school: DamageSchool,
    pub effect: ImpactEffect,
    pub critical: bool,
    pub npc_source_kind: Option<Kind>,
    pub basic_projectile_release_tick: Option<u64>,
}

impl From<(DamageSchool, bool)> for AttackDamage {
    fn from((school, critical): (DamageSchool, bool)) -> Self {
        Self {
            school,
            effect: ImpactEffect::Standard,
            critical,
            npc_source_kind: None,
            basic_projectile_release_tick: None,
        }
    }
}

#[derive(Clone, Copy)]
struct DamageSpec {
    src: u32,
    team: u8,
    target_idx: usize,
    amount: f32,
    school: DamageSchool,
    effect: ImpactEffect,
    origin: crate::items::actives::DamageOrigin,
    critical: bool,
    npc_source_kind: Option<Kind>,
    basic_projectile_release_tick: Option<u64>,
    tether_share: bool,
}

impl Room<'_> {
    /// Magnitude shown in 041E and accumulated by 048D. The simulation
    /// still spends and leeches only the HP removed from the target.
    pub fn impact_damage(&self, damage: DamagePresentation, hp_lost: f32) -> f32 {
        let visible = if self.uses_standard_blitz_basic_attack_phases()
            || (self.is_aral_lane() && damage.source_kind.is_some())
        {
            damage.unclamped_hp_damage
        } else {
            hp_lost
        };
        visible + damage.absorbed
    }

    /// The measured XP threshold attribute in modeled native scene layouts.
    pub fn native_xp_required(&self, level: u8) -> Option<f32> {
        self.layout.native_xp_required(level)
    }

    /// Time until a fallen hero's authoritative respawn tick.
    pub fn respawn_seconds(&self, id: u32) -> Option<f32> {
        let index = self.index(id)?;
        let actor = &self.entities[index];
        let respawn = self.entities.respawn_tick(index);
        if actor.kind != Kind::Hero || self.entities.hp(index) > 0.0 || respawn <= self.tick {
            return None;
        }
        // Preserve the fractional timer in 0433. Only the actor's return
        // is quantized to the first simulation tick at or after expiry.
        if matches!(self.layout, Layout::Aral { .. })
            && let Some(start) = self.state.scores[index].aral_death_tick
            && start + crate::maps::aral::respawn_ticks(start) == respawn
        {
            return Some(
                crate::maps::aral::respawn_seconds(start)
                    - self.tick.saturating_sub(start) as f32 / TICK_HZ as f32,
            );
        }
        Some((respawn - self.tick) as f32 / TICK_HZ as f32)
    }

    pub(crate) fn award_xp(&mut self, i: usize, xp: f32, events: &mut Vec<Event>) {
        self.award_xp_from(i, xp, crate::RewardSource::Bounty, events);
    }

    pub(crate) fn award_xp_from(
        &mut self,
        i: usize,
        xp: f32,
        reward: crate::RewardSource,
        events: &mut Vec<Event>,
    ) {
        let initial_level = self.entities.level(i);
        let native = self.native_xp_required(initial_level).is_some();
        if self.entities[i].kind != Kind::Hero
            || (!native && initial_level >= 12)
            || !xp.is_finite()
            || xp <= 0.0
        {
            return;
        }
        if native {
            events.push(
                ProgressionEvent::XpGain {
                    id: self.entities[i].id,
                    amount: xp,
                    reward,
                }
                .into(),
            );
        }
        // All 102 observed hero levels follow a periodic payment. Eligibility
        // uses the balance *before* that payment, even when the last award was
        // a bounty. Explicit mode bonuses and other layouts still level now.
        let timed = (self.is_5v5_enabled() || matches!(self.layout, Layout::Aral { .. }))
            && reward != crate::RewardSource::Passive;
        if timed && reward == crate::RewardSource::PeriodicIncome {
            self.apply_earned_levels(i, events);
        }
        self.entities.set_xp(i, self.entities.xp(i) + xp);
        if !timed {
            self.apply_earned_levels(i, events);
        }
        if let Some(before) = self.state.scores[i].pulse_balance {
            let mut balance = f64::from((before + f64::from(xp)) as f32);
            for level in initial_level..self.entities.level(i) {
                if let Some(need) = self.native_xp_required(level) {
                    balance = f64::from((balance - f64::from(need)) as f32);
                }
            }
            self.state.scores[i].pulse_balance = Some(balance);
        }
    }

    pub(super) fn apply_earned_levels(&mut self, i: usize, events: &mut Vec<Event>) {
        let layout = &self.state.layout;
        let is_rebooting = self.entities.is_rebooting(i);
        let mut view = self.entities.mut_view(i);
        let id = view.entity().id;
        let mut prog = view.progression();
        let native = layout.native_xp_required(prog.level).is_some();
        while prog.level < 12 {
            let need = layout
                .native_xp_required(prog.level)
                .unwrap_or_else(|| 90. + 8. * f32::from(prog.level - 1));
            if prog.xp < need {
                break;
            }
            prog.xp -= need;
            prog.level += 1;
            prog.skill_points += 1;
            view.set_progression(prog);
            let was_dead = view.hp() <= 0.0;
            let reboot_hp = is_rebooting.then_some(view.hp());
            view.apply_growth(1);
            if let Some(hp) = reboot_hp {
                view.set_hp(hp);
            }
            if native && was_dead {
                view.set_hp(0.0);
            }
            events.push(
                ProgressionEvent::Level {
                    id,
                    level: prog.level,
                }
                .into(),
            );
        }
        if !native && prog.level == 12 {
            prog.xp = 0.;
        }
        view.set_progression(prog);
    }
    pub(crate) fn heal(&mut self, src: u32, i: usize, n: f32, events: &mut Vec<Event>) {
        self.heal_with_kind(src, i, n, crate::HealKind::Ability, events);
    }

    pub(crate) fn heal_with_kind(
        &mut self,
        src: u32,
        i: usize,
        n: f32,
        kind: crate::HealKind,
        events: &mut Vec<Event>,
    ) {
        self.apply_heal(
            src,
            i,
            n * self.entities.recovery_multiplier(i),
            kind,
            events,
        );
    }

    pub(crate) fn heal_regeneration(&mut self, i: usize, n: f32, events: &mut Vec<Event>) {
        self.apply_heal(
            self.entities[i].id,
            i,
            n,
            crate::HealKind::PassiveRegen,
            events,
        );
    }

    fn apply_heal(
        &mut self,
        src: u32,
        i: usize,
        n: f32,
        kind: crate::HealKind,
        events: &mut Vec<Event>,
    ) {
        if self.entities.hp(i) <= 0. || self.entities.is_rebooting(i) || n <= 0. {
            return;
        }
        let tick = self.state.tick;
        let rules = self.state.shop.effect_rules.active;
        let (src_idx, adjusted) =
            crate::items::actives::adjusted_heal_amount(&self.entities, src, i, n, tick, &rules);
        if adjusted <= 0. {
            return;
        }
        let target_id = self.entities[i].id;
        // The client displays the untruncated fragment heal. Combat metrics
        // and on-heal item procs still use only the HP actually restored.
        if kind == crate::HealKind::SoulFragment {
            self.record_soul(target_id, adjusted, events);
        } else if kind == crate::HealKind::ShimmerStrike {
            events.push(
                crate::HeroAbilityEvent::IdrisHeal {
                    source: src,
                    target: target_id,
                    amount: adjusted,
                }
                .into(),
            );
        }
        let mut vitals = self.entities.vitals(i);
        let was = vitals.hp;
        vitals.hp = (was + adjusted).min(vitals.max_hp);
        self.entities.set_vitals(i, vitals);
        if vitals.hp > was {
            events.push(
                CombatEvent::Heal {
                    source: src,
                    target: target_id,
                    amount: vitals.hp - was,
                    hp: vitals.hp,
                    kind,
                }
                .into(),
            );
            crate::items::actives::on_heal_or_barrier_applied(
                &mut self.entities,
                src_idx,
                i,
                tick,
                &rules,
            );
        }
    }
    pub(crate) fn hurt(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        school: DamageSchool,
        events: &mut Vec<Event>,
    ) {
        self.hurt_with_critical(src, team, i, n, (school, false), events);
    }

    pub(crate) fn hurt_with_critical(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        attack: impl Into<AttackDamage>,
        events: &mut Vec<Event>,
    ) {
        let AttackDamage {
            school,
            effect,
            critical,
            npc_source_kind,
            basic_projectile_release_tick,
        } = attack.into();
        self.hurt_with_origin(
            DamageSpec {
                src,
                team,
                target_idx: i,
                amount: n,
                school,
                effect,
                critical,
                npc_source_kind,
                basic_projectile_release_tick,
                tether_share: false,
                origin: crate::items::actives::DamageOrigin::Ability,
            },
            events,
        );
    }
    #[cfg(test)]
    pub(crate) fn hurt_basic(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        school: DamageSchool,
        events: &mut Vec<Event>,
    ) {
        self.hurt_basic_with_critical(src, team, i, n, (school, false), events);
    }

    pub(crate) fn hurt_basic_with_critical(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        attack: impl Into<AttackDamage>,
        events: &mut Vec<Event>,
    ) {
        let AttackDamage {
            school,
            effect,
            critical,
            npc_source_kind,
            basic_projectile_release_tick,
        } = attack.into();
        self.hurt_with_origin(
            DamageSpec {
                src,
                team,
                target_idx: i,
                amount: n,
                school,
                effect,
                critical,
                npc_source_kind,
                basic_projectile_release_tick,
                tether_share: false,
                origin: crate::items::actives::DamageOrigin::BasicAttack,
            },
            events,
        );
    }
    pub(crate) fn hurt_item(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        school: DamageSchool,
        events: &mut Vec<Event>,
    ) {
        self.hurt_item_with_effect(src, team, i, n, (school, ImpactEffect::Standard), events);
    }

    pub(crate) fn hurt_item_with_effect(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        (school, effect): (DamageSchool, ImpactEffect),
        events: &mut Vec<Event>,
    ) {
        self.hurt_with_origin(
            DamageSpec {
                src,
                team,
                target_idx: i,
                amount: n,
                school,
                effect,
                critical: false,
                npc_source_kind: None,
                basic_projectile_release_tick: None,
                tether_share: false,
                origin: crate::items::actives::DamageOrigin::ItemProc,
            },
            events,
        );
    }
    pub(crate) fn hurt_with_effect(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        (school, effect): (DamageSchool, ImpactEffect),
        events: &mut Vec<Event>,
    ) {
        self.hurt_with_origin(
            DamageSpec {
                src,
                team,
                target_idx: i,
                amount: n,
                school,
                effect,
                critical: false,
                npc_source_kind: None,
                basic_projectile_release_tick: None,
                tether_share: false,
                origin: crate::items::actives::DamageOrigin::Ability,
            },
            events,
        );
    }
    pub(crate) fn hurt_tether_share(
        &mut self,
        src: u32,
        team: u8,
        target_idx: usize,
        amount: f32,
        events: &mut Vec<Event>,
    ) {
        self.hurt_with_origin(
            DamageSpec {
                src,
                team,
                target_idx,
                amount,
                school: DamageSchool::True,
                effect: ImpactEffect::Standard,
                critical: false,
                npc_source_kind: None,
                basic_projectile_release_tick: None,
                tether_share: true,
                origin: crate::items::actives::DamageOrigin::Ability,
            },
            events,
        );
    }

    fn hurt_with_origin(&mut self, mut spec: DamageSpec, events: &mut Vec<Event>) {
        if matches!(spec.school, DamageSchool::Crystal)
            && spec.src != self.entities[spec.target_idx].id
        {
            let mult =
                self.hero_5v5_crystal_multiplier(spec.src, self.entities[spec.target_idx].kind);
            spec.amount *= mult;
        }
        let (applied, reflection) = self.stormguard_reflection(spec.target_idx, spec.amount);
        let idx = spec.target_idx;
        spec.amount = applied;
        self.apply_damage_with_origin(spec, events);
        if let Some(reflected) = reflection {
            self.reflect_stormguard(idx, reflected, events);
        }
    }
    pub(crate) fn apply_damage(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        (school, effect): (DamageSchool, ImpactEffect),
        events: &mut Vec<Event>,
    ) {
        self.apply_damage_with_origin(
            DamageSpec {
                src,
                team,
                target_idx: i,
                amount: n,
                school,
                effect,
                critical: false,
                npc_source_kind: None,
                basic_projectile_release_tick: None,
                tether_share: false,
                origin: crate::items::actives::DamageOrigin::Ability,
            },
            events,
        );
    }
    fn apply_damage_with_origin(&mut self, spec: DamageSpec, events: &mut Vec<Event>) {
        let DamageSpec {
            src,
            team,
            target_idx: i,
            amount: n,
            school,
            effect,
            origin,
            critical,
            npc_source_kind,
            basic_projectile_release_tick,
            tether_share,
        } = spec;
        let t = &self.entities[i];
        if self.entities.hp(i) <= 0. || n <= 0. || self.is_5v5_resetting(t.id) {
            return;
        }
        // An already airborne projectile or a queued damage tick can still
        // reach an attached Idris after he disappears from target selection.
        if t.kind == Kind::Hero
            && self
                .entities
                .hero_kit(i)
                .and_then(|k| k.shimmer_strike)
                .is_some_and(|state| state.attached())
        {
            return;
        }
        // A passed ballot or a shattered crystal has already fixed the
        // outcome. A projectile in flight cannot produce a second ending.
        if t.kind == Kind::Crystal && self.pending_aral_winner().is_some() {
            return;
        }
        if self.structure_protected(t) {
            if matches!(self.layout, crate::ecs::rules::Layout::Aral { .. }) {
                self.feedback_effect(i, crate::FeedbackEffect::StructureProtection, events);
            }
            return;
        }
        // ARAL tower amplification advances at impact, including a change
        // of hero target. A minion takes the amplified shot without resetting it.
        let aral_shot = self.is_aral_lane()
            && origin == crate::DamageOrigin::BasicAttack
            && self
                .index(src)
                .is_some_and(|source| self.entities[source].kind == Kind::Tower);
        let n = if aral_shot {
            n * self.aral_turret_multiplier(src)
        } else {
            n
        };
        let n = n * self.solo_rise_damage_multiplier(src, t, school, origin);
        let n = if school != DamageSchool::True && self.turret_backdoor_active(i) {
            n * 0.35
        } else {
            n
        };
        let passive_rules = self.state.shop.effect_rules.passive;
        let mut ctx = crate::items::actives::DamageContext {
            src,
            target_idx: i,
            amount: n,
            hp_loss: 0.,
            school,
            origin,
        };
        let Some(n) = crate::items::passives::filter_incoming_damage(
            &mut self.entities,
            ctx,
            self.state.tick,
            &passive_rules,
        ) else {
            return;
        };
        if n <= 0. {
            return;
        }
        ctx.amount = n;
        self.entities.sync_shield_state(i, self.state.tick);
        let shield_before = self.entities.shield_state(i);
        let is_outer_tower = self.is_outer_tower(i);
        let remaining = {
            let ability = self.entities.ability_runtime_mut(i);
            let absorbed = if ability.status.barrier_until > self.state.tick {
                n.min(ability.status.barrier)
            } else {
                0.
            };
            ability.status.barrier -= absorbed;
            let remaining = n - absorbed;
            let remaining = if let Some(ref mut detonation) = ability.status.alpha_detonation
                && self.state.tick < detonation.release_tick
            {
                let absorbed = remaining.min(detonation.barrier);
                detonation.barrier -= absorbed;
                remaining - absorbed
            } else {
                remaining
            };
            let flask_absorbed = if self.state.tick < ability.status.flask_until {
                remaining.min(ability.status.flask_barrier)
            } else {
                0.
            };
            ability.status.flask_barrier -= flask_absorbed;
            let remaining = remaining - flask_absorbed;
            let remaining = if let Some(ref mut active) = ability.status.reflex
                && active.until > self.state.tick
            {
                let absorbed = remaining.min(active.barrier);
                active.barrier -= absorbed;
                remaining - absorbed
            } else {
                remaining
            };
            if let Some(channel) = ability.cast.as_mut().and_then(|c| c.verse.as_mut()) {
                let saved = channel.fortified.min(remaining * 0.5);
                channel.fortified -= saved;
                Ok(remaining - saved)
            } else {
                Err(remaining)
            }
        };
        let remaining = match remaining {
            Ok(r) => r,
            Err(r) => crate::items::passives::apply_slumbering_fortify(
                &mut self.entities,
                i,
                r,
                self.state.tick,
            ),
        };
        let remaining = if self.hero_kit_enabled() || self.entities.hero_kit(i).is_some() {
            self.kit_modify_incoming_damage(
                crate::items::actives::DamageContext {
                    amount: remaining,
                    ..ctx
                },
                tether_share,
                events,
            )
        } else {
            remaining
        };
        self.entities.sync_shield_state(i, self.state.tick);
        let shield_after = self.entities.shield_state(i);
        let absorbed = (shield_before.barrier - shield_after.barrier).max(0.0)
            + (shield_before.fortified_health - shield_after.fortified_health).max(0.0);
        // c65272bb: siege minion 0x2119 dies at 71.597 s. Its 12.5 hit at
        // 72.121 s still carries type 4 and counts toward the 048D minion sum.
        let source_kind =
            npc_source_kind.or_else(|| self.index(src).map(|idx| self.entities[idx].kind));
        let effect = if origin == crate::DamageOrigin::BasicAttack
            && effect == ImpactEffect::Standard
            && let Some(index) = self.index(src)
            && self.entities[index].type_id == EntityTemplate::Glaive.as_raw()
            && self
                .entities
                .hero_kit(index)
                .is_some_and(|k| k.empowered_attacks > 0 && self.tick < k.empowered_until)
        {
            ImpactEffect::GlaiveAfterburn
        } else {
            effect
        };
        let critical = critical
            || matches!(
                effect,
                ImpactEffect::GlaiveCleave | ImpactEffect::GlaiveTwistedCleave
            );
        let presentation = DamagePresentation {
            origin,
            school,
            source_kind,
            critical,
            basic_projectile_release_tick,
            unclamped_hp_damage: remaining,
            absorbed,
            shield_before,
            shield_after,
        };
        let mut vitals = self.entities.vitals(i);
        let amount = remaining.min(vitals.hp);
        if amount <= 0. {
            crate::items::passives::on_damage_landed(self, ctx, events);
            self.detonate_alpha(i, src, events);
            return;
        }
        if self.entities[i].kind == Kind::Hero
            && team != self.entities[i].team
            && let Some(src_idx) = self.index(src)
        {
            if self.uses_incremental_counters() && team < 2 {
                let source = &self.entities[src_idx];
                let owner = if source.kind == Kind::Hero {
                    Some(src)
                } else {
                    source.owner.filter(|&owner| {
                        self.index(owner).is_some_and(|j| {
                            self.entities[j].kind == Kind::Hero && self.entities[j].team == team
                        })
                    })
                };
                if let Some(hero) = owner {
                    let tick = self.state.tick;
                    self.state.scores[i].contributors.hit(hero, tick);
                }
            }
            if self.entities[src_idx].type_id == EntityTemplate::Kestrel.as_raw()
                && self.hero_kit_enabled()
            {
                let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, src_idx);
                ctx.add_mark_ticks(
                    i,
                    crate::heroes::engine::marks::KESTREL_TRAP_TRIGGER,
                    1,
                    1,
                    2,
                );
            }
            self.interrupt_travel(i, events);
            self.interrupt_blitz_spawn_speed(i, events);
            self.interrupt_5v5_homeguard(i, events);
            if self.entities[src_idx].kind == Kind::Hero {
                self.interrupt_blitz_spawn_speed(src_idx, events);
                self.interrupt_5v5_homeguard(src_idx, events);
            }
        }
        self.break_stealth(i, true);
        if amount == vitals.hp
            && self.entities[i].kind == Kind::Minion
            && self.is_aral_lane()
            && (origin == crate::DamageOrigin::BasicAttack
                || matches!(
                    effect,
                    ImpactEffect::GlaiveCleave | ImpactEffect::GlaiveTwistedCleave
                ))
            && let Some(attacker) = self.index(src)
            && self.entities[attacker].type_id == EntityTemplate::Glaive.as_raw()
        {
            self.heal_glaive_last_hit(attacker, events);
        }
        let impact = self.impact_damage(presentation, amount);
        let t = &self.entities[i];
        if team < 2 && team != t.team && matches!(t.kind, Kind::Tower | Kind::Crystal) {
            self.state.team_scores[usize::from(team)]
                .structure_damage
                .hit(t.kind, source_kind, impact);
            self.state.structure_damage.hit(t.kind, source_kind, impact);
        }
        // In all seven complete ARAL recordings the personal column sums
        // turret impacts alone. The crystal has its own match-wide counters.
        let personal_damage = !(self.is_aral_lane() && t.kind == Kind::Crystal);
        let after_crystal = self.aral_crystal_shattered();
        let (id, victim_team, post_kind, armory_respawn) = {
            let t = &self.entities[i];
            vitals.hp -= amount;
            let armory_respawn = if t.kind == Kind::Armory {
                Some(
                    self.state.tick
                        + if vitals.hp == 0. {
                            crate::ecs::rules::REBUILD
                        } else {
                            crate::ecs::rules::REGENERATE
                        },
                )
            } else {
                None
            };
            let id = t.id;
            let victim_team = t.team;
            let kind = t.kind;
            if team != victim_team
                && personal_damage
                && let Some(score) = src
                    .checked_sub(1)
                    .and_then(|seat| self.state.scores.get_mut(seat as usize))
            {
                score.hit(kind, impact, school, vitals.hp == 0. && !after_crystal);
            }
            events.push(
                CombatEvent::Damage {
                    projectile: None,
                    effect,
                    presentation: Some(presentation),
                    source: src,
                    target: id,
                    amount,
                    hp: vitals.hp,
                }
                .into(),
            );
            self.entities.set_vitals(i, vitals);
            (id, victim_team, kind, armory_respawn)
        };
        if source_kind == Some(Kind::Hero)
            && let Some(attacker) = self.index(src)
            && (self.entities[attacker].type_id == EntityTemplate::Glaive.as_raw()
                || self.entities[i].type_id == EntityTemplate::Glaive.as_raw())
        {
            crate::heroes::kits::glaive::on_impact(
                self,
                attacker,
                i,
                presentation,
                effect,
                amount,
                events,
            );
        }
        let shared_lane = post_kind == Kind::Minion
            && team < 2
            && team != victim_team
            && self.entities[i].owner.is_none()
            && EntityTemplate::from_raw(self.entities[i].type_id).is_some_and(|template| {
                (self.is_aral_lane() && template.is_aral_lane_minion())
                    || (self.is_5v5_enabled() && template.is_solo_lane_minion())
            });
        if shared_lane && source_kind == Some(Kind::Hero) {
            self.record_lane_hit(i, src);
        }
        if self.is_aral_lane() && team != victim_team {
            if post_kind == Kind::Tower && source_kind == Some(Kind::Hero) {
                self.aral_turret_contact(self.entities[i].id, Some(src), events);
            } else if post_kind == Kind::Hero && aral_shot {
                self.aral_turret_contact(src, None, events);
            }
        }
        let post_order = self.entities.order(i);
        if let Some(src_idx) = self.index(src)
            && src_idx != i
        {
            self.reveal_attacker_to_team(src_idx, victim_team);
            if team != victim_team
                && post_kind == Kind::Hero
                && self.entities[src_idx].kind == Kind::Hero
                && (matches!(self.layout, crate::ecs::rules::Layout::SoloMid { .. })
                    || self.blitz_state().is_some_and(|mode| {
                        mode.variant == crate::maps::blitz::BlitzVariant::Standard
                    }))
            {
                let tick = self.tick;
                // Keep the prior assistance lifetime of one attack cycle,
                // anchored on actual HP damage rather than projectile release.
                let until = tick
                    + crate::ecs::world::BASIC_ATTACK_WINDUP_TICKS
                    + self
                        .basic_attack_interval(src_idx, self.kit_bonus_stats(src_idx).attack_speed);
                let victim_pos = self.entities.position(i);
                let attacker_pos = self.entities.position(src_idx);
                let attacker_radius =
                    crate::ecs::world::basic_attack_collision_radius(&self.entities[src_idx]);
                let attacker_visible = self.visible_index(victim_team, src_idx);
                for minion in 0..self.entities.len() {
                    let actor = &self.entities[minion];
                    if actor.kind == Kind::Minion
                        && actor.team == victim_team
                        && actor.owner.is_none()
                        && self.entities.hp(minion) > 0.
                        && self.entities.position(minion).dist(victim_pos) <= actor.stats.sight()
                        && attacker_visible
                        && self.entities.position(minion).dist(attacker_pos)
                            <= actor.stats.sight() + attacker_radius
                    {
                        let clock = self.entities.combat_clock(minion);
                        if actor.type_id == halcyon_data::EntityTemplate::TankMinion.as_raw()
                            && clock.lane_assist.is_none_or(|aid| tick >= aid.until)
                        {
                            let peer = self.entities.view(minion).attack_target().filter(|id| {
                                tick <= clock.next_attack
                                    && clock.winding.is_none()
                                    && self.index(*id).is_some_and(|j| {
                                        self.entities[j].type_id == actor.type_id
                                            && self.entities.hp(j) > 0.
                                    })
                            });
                            self.entities.combat_clock_mut(minion).interrupted_contact =
                                peer.map(|peer| crate::ecs::components::InterruptedTankContact {
                                    peer,
                                    entered_reach: None,
                                });
                        }
                        self.entities.combat_clock_mut(minion).lane_assist =
                            Some(crate::ecs::components::LaneAssist {
                                requested: tick,
                                until,
                                attacker: src,
                                victim: id,
                            });
                        if self.choose_target(minion) == Some(src_idx) {
                            let _ = self.order(minion, crate::Command::Attack(src));
                        }
                    }
                }
            }
            // All-mode turret call-for-help aggro switching (Blitz / ARAL / 3v3 / 5v5):
            // when an enemy hero (or its summoned pet) damages an allied hero while the
            // enemy hero is inside an allied turret's attack range, that turret immediately
            // switches target priority onto the diving enemy hero until it dies, leaves
            // range, or becomes invisible/untargetable.
            if !matches!(self.layout, Layout::Validation)
                && team < 2
                && team != victim_team
                && post_kind == Kind::Hero
                && amount > 0.0
            {
                let aggro_hero_idx = if self.entities[src_idx].kind == Kind::Hero {
                    Some(src_idx)
                } else {
                    self.entities[src_idx]
                        .owner
                        .and_then(|owner_id| self.index(owner_id))
                        .filter(|&oi| {
                            self.entities[oi].kind == Kind::Hero && self.entities[oi].team == team
                        })
                };
                if let Some(hero_idx) = aggro_hero_idx
                    && self.entities.hp(hero_idx) > 0.0
                    && !self.is_untargetable(hero_idx)
                    && self.visible_index(victim_team, hero_idx)
                {
                    let attacker_id = self.entities[hero_idx].id;
                    let attacker_pos = self.entities.position(hero_idx);
                    let victim_pos = self.entities.position(i);
                    for tower in 0..self.entities.len() {
                        let actor = &self.entities[tower];
                        if actor.kind != Kind::Tower
                            || actor.team != victim_team
                            || self.entities.hp(tower) <= 0.0
                        {
                            continue;
                        }
                        let tower_pos = self.entities.position(tower);
                        let tower_range = actor.stats.range.min(actor.stats.sight());
                        if tower_pos.dist(attacker_pos) > tower_range
                            || tower_pos.dist(victim_pos) > tower_range + 4.0
                            || !self.layout.clear(tower_pos, attacker_pos)
                        {
                            continue;
                        }
                        // Retain an existing valid hero-aggro lock until that diver leaves or dies.
                        let existing_valid = self
                            .entities
                            .combat_clock(tower)
                            .turret_hero_aggro
                            .and_then(|cur_id| self.index(cur_id))
                            .is_some_and(|ci| {
                                self.entities[ci].kind == Kind::Hero
                                    && self.entities[ci].team != victim_team
                                    && self.entities.hp(ci) > 0.0
                                    && !self.is_untargetable(ci)
                                    && self.visible_index(victim_team, ci)
                                    && tower_pos.dist(self.entities.position(ci)) <= tower_range
                            });
                        if !existing_valid {
                            self.entities.combat_clock_mut(tower).turret_hero_aggro =
                                Some(attacker_id);
                            let _ = self.order(tower, crate::Command::Attack(attacker_id));
                        }
                    }
                }
            }
        }
        if let Some(respawn) = armory_respawn {
            self.entities.set_respawn(i, respawn);
        }
        self.restore_arcane_renewal(i, amount);
        ctx.hp_loss = amount;
        crate::items::passives::on_damage_landed(self, ctx, events);
        self.on_5v5_damage(src, id, events);
        if self.detonate_alpha(i, src, events) {
            return;
        }
        if self.entities.hp(i) > 0. {
            if post_kind == Kind::Neutral && team < 2 && post_order == Command::Stop {
                self.entities.set_order(i, Command::Attack(src));
            }
            return;
        }
        let tick = self.state.tick;
        let native_perks =
            self.hero_kit_enabled() || matches!(self.state.layout, Layout::Aral { .. });
        if native_perks
            && crate::heroes::native::reboot::on_lethal(
                &mut self.entities,
                i,
                src,
                tick,
                &mut self.state.next_id,
                events,
            )
        {
            // c65272bb at 53.826: Reboot starts with positive HP and cancels
            // both Core Overload instances before the next life.
            let mut ctx = crate::heroes::engine::HeroKitContext::new(self, events, i);
            ctx.consume_mark(i, crate::heroes::engine::marks::CORE_OVERLOAD);
            ctx.consume_mark(i, crate::heroes::engine::marks::CORE_OVERLOAD_COST);
            return;
        }
        if self.entities[i].kind == Kind::Hero {
            let dead_id = self.entities[i].id;
            // Immediately clear all active debuffs/temporary buffs on death and emit
            // BuffRemoved for every cached buff on this hero so slows (-40% def=35)
            // and temporary buffs never linger across respawn.
            self.entities.ability_runtime_mut(i).status = Default::default();
            self.entities[i].item_stats.sprint_speed = 0.0;
            self.entities[i].item_stats.sprint_until = 0;
            self.entities[i].item_stats.sprint_fallback = None;
            self.interrupt_blitz_spawn_speed(i, events);
            self.interrupt_5v5_homeguard(i, events);
            let cached_kinds: Vec<crate::SimBuffKind> = self
                .state
                .active_buff_cache
                .keys()
                .filter_map(|&(actor_id, kind)| (actor_id == dead_id).then_some(kind))
                .collect();
            for kind in cached_kinds {
                self.emit_sim_buff_removed(dead_id, kind, false, events);
            }
            crate::items::actives::clear_ephemeral_on_death(&mut self.entities, i, events);
            self.entities.sync_shield_state(i, self.state.tick);
        }
        let pos = self.entities.position(i);
        let dead_level = self.entities.level(i);
        let t = &self.entities[i];
        let kind = t.kind;
        let dead_owner = t.owner;
        let dead_type_id = t.type_id;
        let enemy = t.team != team;
        if enemy && team < 2 {
            let state = &mut *self.state;
            let scoring = &mut state.team_scores[usize::from(team)];
            match kind {
                Kind::Tower => {
                    scoring.structure_kills.towers += 1;
                    if is_outer_tower {
                        scoring
                            .first_enemy_outer_tower_kill_seconds
                            .get_or_insert(state.tick as f64 / TICK_HZ as f64);
                    }
                }
                Kind::Crystal => scoring.structure_kills.crystals += 1,
                Kind::Armory => {
                    scoring.armories_destroyed += 1;
                    scoring
                        .first_enemy_armory_kill_seconds
                        .get_or_insert(state.tick as f64 / TICK_HZ as f64);
                }
                _ => {}
            }
        }
        // Preserve the actual last blow in 0430, including a nonhero
        // source. Resolve the payment separately from this life’s hits.
        if kind == Kind::Hero && matches!(self.layout, Layout::Aral { .. }) {
            self.state.scores[i].aral_death_tick = Some(tick);
            self.state.scores[i].death_after_crystal = after_crystal;
        }
        let contributors = (kind == Kind::Hero && self.uses_incremental_counters())
            .then(|| std::mem::take(&mut self.state.scores[i].contributors));
        // SoloMid shares Rise's streak prices even when run as a standalone
        // lane with legacy counters and its own XP pool.
        let hero_bounty = (kind == Kind::Hero
            && !after_crystal
            && (contributors.is_some() || matches!(self.layout, Layout::SoloMid { .. })))
        .then(|| {
            // Earlier takedowns and creep awards in this tick already affect
            // the price of a return kill. The public scoreboard is committed
            // after the tick, so project the same reducer onto a private copy.
            let mut pending = self.state.scores;
            super::score::tally_combat_counters(&mut pending, events, self.native_counter_seats());
            HeroBounty::for_victim(
                pending[i].combat_counters,
                !self.state.first_blood,
                &self.layout,
            )
        });
        let (bounty, xp) = {
            let t = &self.entities[i];
            match kind {
                Kind::Neutral => t
                    .stats
                    .physiology
                    .map_or((0, 0.), |p| (p.gold_bounty as u32, p.xp_bounty)),
                Kind::Hero => {
                    if matches!(self.state.layout, Layout::Blitz { .. }) {
                        // Official Blitz CFF0 & recordings (14/14 kills): 0g / 0 XP per hero kill.
                        (0, 0.)
                    } else if let Some(bounty) = hero_bounty {
                        // Only native kills split the hero XP pool below. A
                        // tower kill without recent contributors pays no XP.
                        (
                            bounty.coins(),
                            if contributors.is_some() { 0. } else { 90. },
                        )
                    } else {
                        (
                            250 + if self.state.first_blood {
                                0
                            } else {
                                crate::FIRST_BLOOD_GOLD
                            },
                            90.,
                        )
                    }
                }
                Kind::Tower => {
                    if matches!(self.state.layout, Layout::Validation) {
                        (300, 60.)
                    } else {
                        let gold = t
                            .stats
                            .physiology
                            .map(|p| p.gold_bounty as u32)
                            .filter(|&g| g > 0)
                            .unwrap_or(match EntityTemplate::from_raw(t.type_id) {
                                Some(
                                    EntityTemplate::HfOuterTurret | EntityTemplate::HfVainTurret,
                                ) => 100,
                                Some(EntityTemplate::HfMiddleTurret) => 150,
                                Some(EntityTemplate::HfBaseTurret) => 200,
                                Some(
                                    EntityTemplate::OuterTurret5v5
                                    | EntityTemplate::Turret5v5
                                    | EntityTemplate::ArmoryTurret5v5,
                                ) => 50,
                                _ => 300,
                            });
                        let xp = t.stats.physiology.map_or(60., |p| p.xp_bounty);
                        (gold, xp)
                    }
                }
                Kind::Crystal | Kind::Armory => (0, 0.),
                Kind::Minion => {
                    if t.owner.is_some() {
                        t.stats
                            .physiology
                            .map_or((0, 0.), |p| (p.gold_bounty as u32, p.xp_bounty))
                    } else {
                        let template = EntityTemplate::from_raw(t.type_id);
                        let measured = if matches!(self.state.layout, Layout::SoloMid { .. }) {
                            self.state
                                .solo_lane_rewards
                                .and_then(|table| table.for_template(template?))
                        } else if matches!(self.state.layout, Layout::Aral { .. })
                            && template.is_some_and(EntityTemplate::is_aral_lane_minion)
                        {
                            // All three recorded templates pay twice their unit base before proximity sharing.
                            t.stats
                                .physiology
                                .map(|p| ((2. * p.gold_bounty) as u32, 2. * p.xp_bounty))
                        } else if matches!(
                            self.state.layout,
                            Layout::HalcyonFold { .. } | Layout::Blitz { .. }
                        ) {
                            t.stats
                                .physiology
                                .filter(|p| p.gold_bounty > 0.0)
                                .map(|p| (p.gold_bounty as u32, p.xp_bounty))
                        } else {
                            None
                        };
                        measured.unwrap_or(match template {
                            Some(EntityTemplate::LeadMinion) if self.is_aral_lane() => (160, 24.),
                            Some(EntityTemplate::TankMinion | EntityTemplate::RangedMinion)
                                if self.is_aral_lane() =>
                            {
                                (70, 12.)
                            }
                            Some(EntityTemplate::MinionRange5v5) => (25, 6.),
                            Some(EntityTemplate::MinionSiege5v5) => (60, 12.),
                            Some(EntityTemplate::MinionCaptain5v5) => (100, 12.),
                            _ => (35, 6.),
                        })
                    }
                }
            }
        };
        // ARAL 00 #100042 and #100595 still increment 041D/13 and grant
        // XP. Neither last hitter gets 6, 14 or 15 after the shatter.
        let bounty = if after_crystal { 0 } else { bounty };
        let publish_native_counters =
            !after_crystal && !matches!(self.state.layout, Layout::Validation);
        let lane_contributors = shared_lane.then(|| {
            self.entities
                .combat_clock_mut(i)
                .lane_contributors
                .take()
                .unwrap_or_default()
        });
        let score_index = events.len();
        if publish_native_counters
            && !shared_lane
            && enemy
            && matches!(kind, Kind::Minion | Kind::Neutral)
            && self
                .index(src)
                .is_some_and(|index| self.entities[index].kind == Kind::Hero)
        {
            events.push(
                ProgressionEvent::CreepScore {
                    id: src,
                    ambient: false,
                }
                .into(),
            );
        }
        let dead_team = {
            let respawn_tick = self.state.tick
                + match self.state.layout {
                    Layout::HalcyonFold { .. } => {
                        crate::maps::fold_3v3::respawn_ticks(self.state.tick)
                    }
                    Layout::Blitz { variant, .. } => crate::maps::blitz::respawn_ticks(variant),
                    Layout::Aral { .. } => crate::maps::aral::respawn_ticks(self.state.tick),
                    Layout::SoloMid { .. } => {
                        crate::maps::sovereigns_5v5::hero_respawn_ticks(self.state.tick)
                    }
                    Layout::Validation => RESPAWN + (self.state.tick / 60).min(900),
                };
            let team = self.entities[i].team;
            if kind != Kind::Armory {
                self.entities.set_respawn(i, respawn_tick);
            }
            // The defeat observer clears Status immediately. Save the inverse
            // minion modifiers here and send them just after the death record.
            let remove = if kind == Kind::Minion {
                self.take_minion_ace(i)
            } else {
                None
            };
            self.entities.notify_actor_defeated(i);
            events.push(LifecycleEvent::Death { id, killer: src }.into());
            if kind == Kind::Hero
                && self.entities[i].type_id == halcyon_data::EntityTemplate::Lyra.as_raw()
            {
                self.detach_sigil(i, events);
            }
            if kind == Kind::Tower {
                self.aral_turret_fall(id, events);
            }
            events.extend(remove);
            team
        };
        let finisher = src;
        let src = contributors
            .filter(|_| enemy && team < 2)
            .and_then(|hits| hits.last_hit(tick))
            .unwrap_or(src);
        if self.state.independent_bonesaw_stacks {
            crate::items::bonesaw::expire(self, i, u64::MAX, events);
        }
        if kind != Kind::Hero
            && let Some(map) = &mut self.state.native_navigation
        {
            map.forget_route(id);
        }
        if self.hero_kit_enabled() || self.entities.hero_kit(i).is_some() {
            self.kit_on_death(i);
            self.entities.sync_shield_state(i, self.state.tick);
            self.entities.sync_visibility_flags(i, self.state.tick);
        }
        if self.handle_5v5_neutral_death(
            crate::maps::sovereigns_5v5::NeutralDeath5v5 {
                dead_id: id,
                dead_pos: pos,
                dead_level,
                dead_type_id,
                killer_id: src,
                killer_team: team,
                bounty,
                xp,
            },
            events,
        ) && kind == Kind::Neutral
        {
            // c65272bb: each of ten camp last hits delivers gold, the two
            // creep counters and then XP. Move only this kill's score and
            // only when the credited hero actually received its bounty.
            let camp = &mut events[score_index..];
            if matches!(camp.first(), Some(Event::Progression(ProgressionEvent::CreepScore {
                id: hero, ambient: false,
            })) if *hero == src)
                && let Some(paid) = camp.iter().position(|event| {
                    matches!(
                        *event,
                        Event::Progression(ProgressionEvent::GoldAward {
                            id: hero, reward: crate::RewardSource::CampLastHit { victim, .. }, ..
                        }) if hero == src && victim == id
                    )
                })
            {
                camp[..=paid].rotate_left(1);
            }
            return;
        }
        if kind == Kind::Armory {
            return;
        }
        let _ = dead_team;
        if enemy
            && native_perks
            && let Some(killer_index) = self.index(src)
        {
            let killer = &self.entities[killer_index];
            if killer.kind == Kind::Hero
                && killer.type_id == EntityTemplate::Ringo.as_raw()
                && self.entities.hp(killer_index) > 0.
                && killer.team == team
                && self.entities.status(killer_index).double_down.is_none()
            {
                let instance = self.state.next_id;
                self.state.next_id += 1;
                self.entities.status_mut(killer_index).double_down = Some(instance);
                events.push(
                    HeroAbilityEvent::DoubleDown {
                        source: src,
                        instance,
                        attack_target: None,
                    }
                    .into(),
                );
            }
        }
        if kind == Kind::Crystal {
            if self.pending_blitz_surrender().is_none() && !self.defer_aral_crystal(team) {
                self.winner = Some(team);
                events.push(LifecycleEvent::End { winner: team }.into());
            }
            return;
        }
        if kind == Kind::Hero && team < 2 && !after_crystal {
            self.first_blood = true;
        }
        if kind == Kind::Tower && matches!(self.layout, Layout::Aral { .. }) {
            if !after_crystal {
                self.aral_tower_loss(i, events);
            }
            return;
        }
        if self.on_halcyon_fold_lethal(i, src, team, events) {
            return;
        }
        if self.on_blitz_lethal(i, src, team, events) {
            return;
        }
        if let Some(contributors) = lane_contributors {
            self.award_lane_defeat(
                super::score::LaneDefeat {
                    victim: i,
                    finisher,
                    team,
                    bounty,
                    xp,
                    contributors,
                },
                events,
            );
            return;
        }
        // Ten stable hero seats. A death awards its killer even if the projectile
        // travelled beyond the project assist radius after release.
        let killer_kind = self.index(src).map(|j| self.entities[j].kind);
        let hero_kill = killer_kind == Some(Kind::Hero);
        let credited_kill =
            kind == Kind::Hero && hero_kill && src != id && self.uses_incremental_counters();
        if kind == Kind::Hero && team < 2 && self.entities[i].team != team && !after_crystal {
            let scoring_team = &mut self.team_scores[usize::from(team)];
            match killer_kind {
                Some(Kind::Hero) => scoring_team.hero_kills += 1,
                Some(Kind::Tower) => {
                    scoring_team.turret_hero_kills += 1;
                    self.scores[(id - 1) as usize].turret_deaths += 1;
                }
                _ => {}
            }
        }
        let mut allies = [0usize; 10];
        let mut count = 0;
        for j in 0..self.entities.len().min(10) {
            let a_id = self.entities[j].id;
            let a_team = self.entities[j].team;
            let a_kind = self.entities[j].kind;
            if a_team != team || a_kind != Kind::Hero {
                continue;
            }
            let a_hp = self.entities.hp(j);
            let a_pos = self.entities.position(j);
            let nearby =
                a_hp > 0. && (a_id == finisher || kind != Kind::Neutral && a_pos.dist(pos) <= 10.);
            let amount = if a_id == src {
                bounty
            } else if nearby && kind == Kind::Minion && dead_owner.is_none() {
                if matches!(self.state.layout, Layout::Blitz { .. }) {
                    // Official Blitz_3v3 ambient lane gold ratio = 0.75.
                    (bounty * 3 + 2) / 4
                } else if hero_kill {
                    bounty / 2
                } else {
                    bounty * 3 / 10
                }
            } else {
                0
            };
            if amount > 0 {
                if let Some(bounty) = hero_bounty {
                    self.pay_kill_gold(j, bounty);
                } else {
                    let gold = self.entities.gold(j) + amount;
                    self.entities.set_gold(j, gold);
                    let income = &mut self.state.scores[(a_id - 1) as usize].gold_income;
                    if a_id == src {
                        income.last_hit_bounties += u64::from(amount);
                    } else {
                        income.lane_proximity_awards += u64::from(amount);
                    }
                }
                let award = ProgressionEvent::GoldAward {
                    id: a_id,
                    amount,
                    reward: if credited_kill && a_id == src {
                        crate::RewardSource::HeroKill {
                            victim: id,
                            extra_quarters: hero_bounty.map_or(0, HeroBounty::extra_quarters),
                        }
                    } else {
                        crate::RewardSource::Bounty
                    },
                };
                events.push(award.into());
            }
            if !nearby {
                continue;
            }
            if publish_native_counters && enemy && a_id != src {
                match kind {
                    Kind::Hero if hero_kill && !credited_kill => {
                        events.push(
                            ProgressionEvent::Assist {
                                id: a_id,
                                share: crate::AssistShare::Full,
                                gold: None,
                            }
                            .into(),
                        );
                    }
                    Kind::Minion => {
                        events.push(
                            ProgressionEvent::CreepScore {
                                id: a_id,
                                ambient: true,
                            }
                            .into(),
                        );
                    }
                    _ => {}
                }
            }
            allies[count] = j;
            count += 1;
        }
        let mut helpers = [0usize; 4];
        let mut helper_count = 0;
        if credited_kill
            && enemy
            && let (Some(hits), Some(bounty)) = (contributors, hero_bounty)
        {
            // Nearby living heroes receive XP independently. A hero that
            // actually dealt damage can assist even if already dead.
            for j in (0..self.native_counter_seats()).rev() {
                let hero = &self.entities[j];
                if hero.team == team && hero.id != src && hits.contains(hero.id, tick) {
                    helpers[helper_count] = j;
                    helper_count += 1;
                }
            }
            if let Some(share) = crate::AssistShare::for_helpers(helper_count) {
                for &j in &helpers[..helper_count] {
                    let gold = self.pay_assist_gold(j, bounty, share);
                    events.push(
                        ProgressionEvent::Assist {
                            id: self.entities[j].id,
                            share,
                            gold: Some(gold),
                        }
                        .into(),
                    );
                }
            }
        }
        if kind == Kind::Minion
            && self.uses_standard_blitz_basic_attack_phases()
            && EntityTemplate::from_raw(self.entities[i].type_id)
                .is_some_and(EntityTemplate::is_aral_lane_minion)
            && let Some(unit) = self.entities[i].stats.physiology
        {
            // Six-seat Standard Blitz captures award 10.5 (tank/ranged) or
            // 21 (lead) XP to every teammate, including dead and distant seats.
            for seat in 0..self.entities.len().min(6) {
                if self.entities[seat].kind == Kind::Hero && self.entities[seat].team == team {
                    self.award_xp(seat, 1.75 * unit.xp_bounty, events);
                }
            }
        } else if credited_kill && enemy && count > 0 {
            self.award_hero_kill_xp(finisher, dead_level, &allies[..count], events);
        } else if count > 0 {
            let shares = if count == 1 {
                xp
            } else {
                xp * 1.2 / count as f32
            };
            for j in &allies[..count] {
                self.award_xp(*j, shares, events)
            }
        }
        if self.hero_kit_enabled() {
            let killer_idx = self.index(src);
            if let Some(kj) = killer_idx
                && kj != i
                && self.entities[kj].kind == Kind::Hero
                && self.entities.hp(kj) > 0.
            {
                self.kit_on_kill_assist(kj, i, true, events);
            }
            // A nearby spectator may share XP. Reset abilities and
            // activate perks only for heroes credited with the assist.
            let assists = if contributors.is_some() {
                &helpers[..helper_count]
            } else {
                &allies[..count]
            };
            for &aj in assists {
                if Some(aj) != killer_idx && aj != i && self.entities.hp(aj) > 0. {
                    self.kit_on_kill_assist(aj, i, false, events);
                }
            }
        }
    }

    fn award_hero_kill_xp(
        &mut self,
        finisher: u32,
        victim_level: u8,
        recipients: &[usize],
        events: &mut Vec<Event>,
    ) {
        // Solo c65272bb and three ARAL matches: 6 XP at level one, +1.2 per
        // victim level. Keep the shared pool wide until the first award.
        let base = 1.2_f32.mul_add(f32::from(victim_level.saturating_sub(1)), 6.);
        // 8033dd36 #35862 and ARAL #45736, #30797: a tower or
        // minion landing the final blow shares 110% in descending
        // seat order. Gold still goes to the credited hero.
        let direct = self
            .index(finisher)
            .is_some_and(|j| self.entities[j].kind == Kind::Hero);
        let pool = if recipients.len() == 1 {
            f64::from(base)
        } else {
            let bonus = if direct { 1.2_f32 } else { 1.1_f32 };
            f64::from(base) * f64::from(bonus) / recipients.len() as f64
        };
        let aral = matches!(self.state.layout, Layout::Aral { .. });
        let factor = |level: u8| {
            // Update 3.7's level adjustment floors the loss at 90%.
            // Four archived streams cover the interval -2 through +2.
            let gap = (i16::from(victim_level) - i16::from(level)).max(-2);
            1.0 + f64::from(0.45_f32 * f32::from(gap))
        };
        let mut shared = pool as f32;
        if let Some(&j) = recipients
            .iter()
            .find(|&&j| self.entities[j].id == finisher)
        {
            let amount = (pool * factor(self.entities.level(j))) as f32;
            self.award_xp(j, amount, events);
        }
        // A hero finisher applies its own multiplier. ARAL pays the other
        // seats in descending order, carrying the first helper's adjusted
        // share into the next (e.g. 40f4fdf5, 40f4fdf6, 41319e85).
        for &j in recipients.iter().rev() {
            if self.entities[j].id == finisher {
                continue;
            }
            let basis = if aral { f64::from(shared) } else { pool };
            shared = (basis * factor(self.entities.level(j))) as f32;
            self.award_xp(j, shared, events);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{LifecycleEvent, ProgressionEvent};

    use super::*;
    use crate::AbilitySlot;
    use crate::BasicItem;
    use crate::Position;
    use crate::World;
    use crate::ecs::world::base;
    use halcyon_data::GameData;

    fn kill_xp(events: &[Event]) -> Vec<(u32, u32)> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Progression(ProgressionEvent::XpGain {
                    id,
                    amount,
                    reward: crate::RewardSource::Bounty,
                }) => Some((*id, amount.to_bits())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn aral_hero_kill_xp_matches_recorded_recipient_order_and_float_words() {
        // 041D/8 words from the three ARAL previews. Reassign the killers
        // to seat 3 to test that they precede the higher-numbered helpers.
        for (victim, levels, words) in [
            (4, [4, 0, 0], [0x4119999a, 0, 0]),
            (4, [4, 4, 4], [0x4075c291; 3]),
            (4, [5, 5, 5], [0x40072b03, 0x40072b03, 0x3f94af50]),
            (7, [6, 6, 6], [0x40f4fdf5, 0x40f4fdf6, 0x41319e85]),
            (8, [9, 7, 8], [0x404ac084, 0x4105a1cb, 0x4105a1cb]),
            (8, [10, 10, 10], [0x3f1374bf, 0x3f1374bf, 0x3d6bee02]),
            (10, [9, 8, 0], [0x4169db24, 0x4199374d, 0]),
            (12, [11, 11, 11], [0x41322d0f, 0x41322d0f, 0x41812d78]),
        ] {
            let mut world = World::new(15, 6);
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
            world.use_aral_lane().unwrap();
            world.entities.set_position(0, Position::default());
            world.entities.set_level(0, victim);
            let mut expected = Vec::new();
            for ((id, level), word) in [3u32, 6, 5].into_iter().zip(levels).zip(words) {
                let index = world.index(id).unwrap();
                if level > 0 {
                    world.entities.set_level(index, level);
                    world.entities.set_position(index, Position::default());
                    expected.push((id, word));
                } else {
                    world
                        .entities
                        .set_position(index, Position { x: 40., y: 0. });
                }
            }
            let mut events = Vec::new();
            world.hurt(3, 1, 0, 100_000., DamageSchool::True, &mut events);
            assert_eq!(kill_xp(&events), expected, "victim level {victim}");
        }
    }

    #[test]
    fn solo_hero_kill_xp_uses_victim_level_on_rise() {
        for (rise, level, expected) in [
            (true, 1, 0x40c00000),
            (true, 2, 0x40e66666),
            (false, 1, 90_f32.to_bits()),
        ] {
            let mut world = World::new(11, 10);
            world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
            if rise {
                world.use_sovereigns_rise_5v5(None).unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
            }
            world.entities.set_level(0, level);
            world.entities.set_level(5, level);
            let mut events = Vec::new();
            world.hurt(6, 1, 0, 100_000., DamageSchool::True, &mut events);
            assert_eq!(kill_xp(&events), [(6, expected)]);
        }
    }

    #[test]
    fn rise_hero_xp_applies_each_level_gap_without_multiplying_other_shares() {
        let mut world = World::new(11, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.entities.set_level(0, 2);
        world.entities.set_level(2, 8);
        world.entities.set_level(4, 4);
        let mut events = Vec::new();
        world.award_hero_kill_xp(1, 3, &[0, 2, 4], &mut events);
        let awards = kill_xp(&events);
        assert_eq!(awards.len(), 3);
        for ((actor, bits), (expected_id, amount)) in
            awards.into_iter().zip([(1, 4.872), (5, 1.848), (3, 0.336)])
        {
            assert_eq!(actor, expected_id);
            assert!((f32::from_bits(bits) - amount).abs() < 1e-5);
        }
    }

    #[test]
    fn rise_ambient_gold_carries_half_coins_and_keeps_the_first_stack_instance() {
        let data = GameData::builtin();
        let mut w = World::from_data(17, 10, data).unwrap();
        w.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        w.use_sovereigns_rise_5v5(Some(data)).unwrap();
        let pos = Position::default();
        for seat in 0..10 {
            w.entities.set_position(
                seat,
                if seat < 2 {
                    pos
                } else {
                    Position { x: 45., y: 0. }
                },
            );
        }
        let recipient = w.entities[0].id;
        let killer = w.entities[1].id;
        let start = w.entities.gold(0);
        let mut first = None;
        for (template, amount, total, stacks, half) in [
            (EntityTemplate::MinionMelee5v5, 17.5, 17, 18, true),
            (EntityTemplate::MinionRange5v5, 12.5, 30, 31, false),
            (EntityTemplate::MinionSiege5v5, 30., 60, 61, false),
        ] {
            let id = w.spawn(1, Kind::Minion, 0, pos, false);
            let idx = w.index(id).unwrap();
            w.entities[idx].type_id = template.as_raw();
            let mut events = Vec::new();
            w.hurt(killer, 0, idx, 10_000., DamageSchool::True, &mut events);
            let awards: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::Progression(ProgressionEvent::AmbientGold { id, payout }) => {
                        Some((*id, *payout))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(awards.len(), 1);
            let (id, payout) = awards[0];
            assert_eq!((id, payout.gold()), (recipient, amount));
            assert_ne!(payout.instance, payout.stack_instance);
            assert!(!events.iter().any(|ev| matches!(ev, Event::Progression(ProgressionEvent::GoldAward { id, .. }) if *id == recipient)));
            let last_hit = events.iter().position(|ev| matches!(ev,
                Event::Progression(ProgressionEvent::GoldAward { id, reward: crate::RewardSource::LaneLastHit, .. }) if *id == killer)).unwrap();
            let ambient = events
                .iter()
                .position(|ev| {
                    matches!(ev, Event::Progression(ProgressionEvent::AmbientGold { .. }))
                })
                .unwrap();
            assert!(last_hit < ambient);
            assert_eq!(w.entities.gold(0), start + total);
            let account = w.ambient_gold_5v5(recipient).unwrap();
            assert_eq!((account.stacks, account.half_coin), (stacks, half));
            assert_eq!(
                account.first_instance,
                *first.get_or_insert(payout.stack_instance)
            );
            assert_eq!(account.active(w.tick).collect::<Vec<_>>(), [payout]);
            assert_eq!(account.active(w.tick + 5).count(), 0);
            w.tick += 6;
        }
        let enemy = w.entities[5].id;
        w.hurt(enemy, 1, 0, 100_000., DamageSchool::True, &mut Vec::new());
        assert_eq!(w.ambient_gold_5v5(recipient).unwrap().stacks, 61);
        assert!(w.ambient_gold_5v5(killer).is_none());
    }

    #[test]
    fn supplemented_solo_minion_kills_distribute_base_gold_and_xp() {
        let data = GameData::builtin();
        for solo in [false, true] {
            let mut w = World::from_data(1, 10, data).unwrap();
            if solo {
                w.use_solo_mid_lane().unwrap();
            }
            let pos = Position::default();
            // Keep exactly one allied recipient within sharing distance.
            for idx in 0..10 {
                let mut p = w.entities.position(idx);
                p.x = 50.;
                w.entities.set_position(idx, p);
            }
            w.entities.set_position(0, pos);
            let killer = w.entities[0].id;
            let team = w.entities[0].team;
            for (t, gold, extracted, legacy) in [
                (EntityTemplate::MinionRange5v5, 25, 6., 6.),
                (EntityTemplate::MinionMelee5v5, 35, 8., 6.),
                (EntityTemplate::MinionSiege5v5, 60, 9., 12.),
                (EntityTemplate::MinionCaptain5v5, 100, 11., 12.),
            ] {
                let id = w.spawn(1 - team, Kind::Minion, 0, pos, false);
                let idx = w.index(id).unwrap();
                w.entities[idx].type_id = t.as_raw();
                let before = w.entities.xp(0);
                let mut events = Vec::new();
                w.hurt(killer, team, idx, 10000., DamageSchool::True, &mut events);
                assert!(
                    events.contains(&Event::Progression(ProgressionEvent::GoldAward {
                        id: killer,
                        amount: gold,
                        reward: crate::RewardSource::Bounty
                    }))
                );
                assert_eq!(
                    w.entities.xp(0) - before,
                    if solo { extracted } else { legacy }
                );
            }
            if solo {
                let ally = w
                    .entities
                    .iter()
                    .take(10)
                    .position(|a| a.team == team && a.id != killer)
                    .unwrap();
                w.entities.set_position(ally, pos);
                let ally_id = w.entities[ally].id;
                let id = w.spawn(1 - team, Kind::Minion, 0, pos, false);
                let index = w.index(id).unwrap();
                w.entities[index].type_id = EntityTemplate::MinionMelee5v5.as_raw();
                let mut events = Vec::new();
                w.hurt(killer, team, index, 10000., DamageSchool::True, &mut events);
                for id in [killer, ally_id] {
                    assert!(
                        events.contains(&Event::Progression(ProgressionEvent::XpGain {
                            id,
                            amount: 4.8,
                            reward: crate::RewardSource::Bounty
                        }))
                    );
                }
                assert!(
                    events.contains(&Event::Progression(ProgressionEvent::GoldAward {
                        id: ally_id,
                        amount: 17,
                        reward: crate::RewardSource::Bounty
                    }))
                );
            }
        }
    }

    #[test]
    fn remaining_respawn_time_uses_the_authoritative_tick() {
        let mut world = World::new(7, 2);
        assert_eq!(world.respawn_seconds(2), None);
        world.tick = 137;
        let mut events = vec![];
        world.hurt(1, 0, 1, 5000.0, DamageSchool::True, &mut events);
        assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Death {
            id: 2,
            killer: 1
        })));
        let respawn = world.entities.respawn_tick(1);
        assert_eq!(
            world.respawn_seconds(2),
            Some((respawn - world.tick) as f32 / TICK_HZ as f32)
        );
        world.tick = respawn - 1;
        assert_eq!(world.respawn_seconds(2), Some(0.05));
        assert!(world.step().iter().any(|event| matches!(
            event,
            Event::Lifecycle(LifecycleEvent::Respawn { id: 2, .. })
        )));
        assert_eq!(world.respawn_seconds(2), None);
        assert_eq!(world.respawn_seconds(9999), None);
    }

    #[test]
    fn native_modes_use_independent_thresholds_and_single_gain_events() {
        let mut aral = World::new(9, 6);
        aral.use_six_human_roster().unwrap();
        aral.assign_teams(&[]).unwrap();
        aral.use_aral_lane().unwrap();
        let prog = aral.entities.progression(0);
        let vitals = aral.entities.vitals(0);
        assert_eq!((prog.level, prog.skill_points, prog.xp), (4, 4, 0.));
        assert!((vitals.max_hp - (703. + 3. * 127.64)).abs() < 0.001);
        assert_eq!(vitals.max_energy, 163. + 3. * 23.);
        assert_eq!(aral.native_xp_required(4), Some(90.));
        let mut events = vec![];
        aral.award_xp(0, 89., &mut events);
        assert_eq!(
            events,
            [Event::Progression(ProgressionEvent::XpGain {
                id: 1,
                amount: 89.,
                reward: crate::RewardSource::Bounty
            })]
        );
        assert_eq!(aral.entities.level(0), 4);
        events.clear();
        aral.award_xp(0, 131., &mut events);
        assert_eq!(aral.entities.level(0), 4);
        assert_eq!(aral.entities.xp(0), 220.);
        aral.award_xp_from(0, 1.8, crate::RewardSource::PeriodicIncome, &mut events);
        assert_eq!(
            events,
            [
                Event::Progression(ProgressionEvent::XpGain {
                    id: 1,
                    amount: 131.,
                    reward: crate::RewardSource::Bounty
                }),
                Event::Progression(ProgressionEvent::XpGain {
                    id: 1,
                    amount: 1.8,
                    reward: crate::RewardSource::PeriodicIncome
                }),
                Event::Progression(ProgressionEvent::Level { id: 1, level: 5 }),
                Event::Progression(ProgressionEvent::Level { id: 1, level: 6 }),
            ]
        );
        assert_eq!(aral.entities.xp(0), 1.8);
        assert_eq!(aral.native_xp_required(6), Some(140.));

        let mut solo = World::new(9, 1);
        solo.use_solo_mid_lane().unwrap();
        let mut events = vec![];
        solo.award_xp(0, 153., &mut events);
        assert_eq!(
            events,
            [
                Event::Progression(ProgressionEvent::XpGain {
                    id: 1,
                    amount: 153.,
                    reward: crate::RewardSource::Bounty
                }),
                Event::Progression(ProgressionEvent::Level { id: 1, level: 2 }),
                Event::Progression(ProgressionEvent::Level { id: 1, level: 3 }),
            ]
        );
        assert_eq!(solo.entities.xp(0), 1.);
        assert_eq!(solo.native_xp_required(3), Some(100.));
        solo.entities.set_hp(0, 0.);
        events.clear();
        solo.award_xp(0, 100., &mut events);
        assert_eq!(solo.entities.hp(0), 0.);
        assert_eq!(solo.entities.level(0), 4);
        assert_eq!(solo.entities.xp(0), 1.);
        solo.entities.set_level(0, 12);
        solo.entities.set_hp(0, 0.);
        events.clear();
        solo.award_xp(0, 0.6, &mut events);
        assert_eq!(
            events,
            [Event::Progression(ProgressionEvent::XpGain {
                id: 1,
                amount: 0.6,
                reward: crate::RewardSource::Bounty
            })]
        );
        assert_eq!(solo.entities.xp(0), 1.6);
    }

    #[test]
    fn draft_reselection_restores_base_stats_then_applies_growth_once() {
        use halcyon_data::ManifestEntry;

        let unit = halcyon_data::Unit {
            name: "Lorelai".into(),
            hp: 700.,
            energy: 300.,
            weapon: 40.,
            armor: 10.,
            shield: 15.,
            range: 5.,
            attack_speed: 1.,
            move_speed: 3.5,
            hp_per_level: 120.,
            energy_per_level: 50.,
            weapon_per_level: 8.,
            armor_per_level: 3.,
            shield_per_level: 2.,
            other: Default::default(),
        };
        let mut data = GameData::default();
        data.units = vec![unit];
        data.manifest = vec![ManifestEntry {
            name: "*Lorelai*".into(),
            entity_type_id: 409,
            pair_index: 0,
            path: "build://Characters/Hero009/Lorelai.def".into(),
        }];
        data.hero_names = vec!["Lorelai".into()];
        let mut aral = World::new(1, 6);
        aral.use_six_human_roster().unwrap();
        aral.assign_teams(&[]).unwrap();
        aral.use_aral_lane().unwrap();
        for _ in 0..2 {
            aral.select_hero(0, "Lorelai", &data).unwrap();
            let prog = aral.entities.progression(0);
            let vitals = aral.entities.vitals(0);
            let hero = &aral.entities[0];
            assert_eq!((prog.level, prog.skill_points, prog.xp), (4, 4, 0.));
            assert_eq!(
                (vitals.hp, vitals.max_hp, vitals.energy, vitals.max_energy),
                (1060., 1060., 450., 450.)
            );
            assert_eq!(
                (hero.weapon_power(), hero.armor(), hero.shield()),
                (64., 19., 21.)
            );
        }
    }

    #[test]
    fn rank_growth_and_base_shop_are_authoritative() {
        let mut w = World::new(1, 1);
        let mut events = Vec::new();
        w.award_xp(0, 90., &mut events);
        assert_eq!(w.entities.level(0), 2);
        assert_eq!(w.entities[0].stats.weapon, 80.);
        assert!((w.entities.max_hp(0) - 830.64).abs() < 0.01);
        w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
        assert!(w.command(1, Command::Learn(AbilitySlot::A)).is_err());
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.entities.set_gold(0, 300);
        w.entities.set_position(0, Position { x: 10., y: 0. });
        assert!(w.command(1, Command::Buy(BasicItem::WeaponBlade)).is_err());
        w.entities.set_position(0, base(0));
        w.command(1, Command::Buy(BasicItem::WeaponBlade)).unwrap();
        assert_eq!(w.entities.gold(0), 0);
        assert_eq!(w.entities[0].stats.weapon, 90.);
        assert!(w.command(1, Command::Buy(BasicItem::WeaponBlade)).is_err());
    }
    #[test]
    fn roster_assignment_fills_teams_and_rejects_irreversible_partial_assignment() {
        let mut w = World::new(32, 6);
        assert!(w.assign_teams(&[1; 6]).is_err());
        assert_eq!(w.entities[0].team, 0);
        w.assign_teams(&[1, 1, 1, 1, 1, 0]).unwrap();
        assert_eq!(
            w.entities.iter().take(10).filter(|h| h.team == 1).count(),
            5
        );
        for (idx, h) in w.entities.iter().take(10).enumerate() {
            assert_eq!(w.entities.position(idx).x, base(h.team).x)
        }
        w.step();
        assert!(w.assign_teams(&[]).is_err());
    }
}

#[cfg(test)]
mod double_down_tests {
    use crate::HeroAbilityEvent;

    use super::*;

    use crate::Position;
    use crate::World;
    #[test]
    fn ringo_double_down_critical_is_consumed_by_one_basic_outside_aral() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(137, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Ringo", data).unwrap();
        for index in 0..6 {
            world.entities[index].bot = false;
            world
                .entities
                .set_position(index, Position { x: 0., y: 40. });
        }
        world.entities.set_position(0, Position { x: 24., y: 0. });
        world.entities.set_position(1, Position { x: 25., y: 0. });
        world.entities.set_hp(1, 10.);
        let source = world.entities[0].id;
        let victim = world.entities[1].id;
        world.command(source, Command::Attack(victim)).unwrap();
        for _ in 0..60 {
            world.step();
            if world.entities.hp(1) <= 0. {
                break;
            }
        }
        assert_eq!(world.entities.hp(1), 0.);
        assert!(world.entities.status(0).double_down.is_some());

        world.entities.set_position(3, Position { x: 25., y: 0. });
        let second = world.entities[3].id;
        world.command(source, Command::Attack(second)).unwrap();
        let mut critical = Vec::new();
        for _ in 0..120 {
            for event in world.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source: attacker,
                    target,
                    presentation: Some(presentation),
                    ..
                }) = event
                    && attacker == source
                    && target == second
                {
                    critical.push(presentation.critical);
                }
            }
            if critical.len() >= 2 {
                break;
            }
        }
        assert_eq!(critical, [true, false]);
        assert!(world.entities.status(0).double_down.is_none());
    }

    #[test]
    fn aral_ringo_arms_only_once_then_consumes_on_release() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities[0].type_id = 243;
        let team = world.entities[0].team;
        let pos = Position { x: 0., y: 2. };
        let mut events = Vec::new();
        for target_team in [team, 1 - team, 1 - team] {
            let id = world.spawn(target_team, Kind::Minion, 0, pos, false);
            let index = world.index(id).unwrap();
            world.hurt(1, team, index, 100000., DamageSchool::True, &mut events);
            if target_team == team {
                assert!(world.entities.status(0).double_down.is_none());
            }
        }
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::HeroAbility(HeroAbilityEvent::DoubleDown {
                        attack_target: None,
                        ..
                    })
                ))
                .count(),
            1
        );
        let target = world
            .entities
            .iter()
            .find(|e| e.kind == Kind::Hero && e.team != team)
            .unwrap()
            .id;
        let index = world.index(target).unwrap();
        world.entities.set_position(0, pos);
        world.entities[0].stats.range = 6.;
        world.entities[0].item_stats.crit_damage = 0.25;
        world
            .entities
            .set_position(index, Position { x: 4., y: 2. });
        world.entities[index].stats.armor = 0.;
        let weapon = world.entities[0].stats.weapon;
        let original_hp = world.entities.hp(index);
        // Stopping while still on attack recovery must keep Double Down armed.
        world.entities.combat_clock_mut(0).next_attack = world.tick + 3;
        world.command(1, Command::Attack(target)).unwrap();
        world.step();
        world.command(1, Command::Stop).unwrap();
        world.step();
        assert!(world.entities.status(0).double_down.is_some());
        world.entities.combat_clock_mut(0).next_attack = world.tick;
        world.command(1, Command::Attack(target)).unwrap();
        let armed = world.entities.status(0).double_down.unwrap();
        let mut releases = 0;
        for _ in 0..20 {
            let events = world.step();
            if events.iter().any(
                |e| matches!(e,Event::HeroAbility(HeroAbilityEvent::DoubleDown{source:1,attack_target:Some(t),instance}) if *t==target && *instance==armed),
            ) {
                releases += 1;
                world.command(1, Command::Stop).unwrap();
            }
        }
        assert_eq!(releases, 1);
        assert!(world.entities.status(0).double_down.is_none());
        assert!((original_hp - world.entities.hp(index) - weapon * 1.75).abs() < 0.01);
    }
}
