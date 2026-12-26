//! Damage resolves synchronously. A child normally completes defeat and
//! reward before its parent continues. A committed strike resolves one
//! minion defeat after all its components and the kit callback.
//!
//! * Gate checks whether the contact can reach its target. A protected
//!   structure can observe a contact without admitting a damage receipt.
//! * Mitigation spends barriers and produces an immutable Receipt. Use the
//!   receipt for per-component HP loss and the presentation for shield and
//!   overkill accounting. A legacy weapon leech samples the net change.
//! * A phase registers ordered Rule handlers for the acting or receiving
//!   participant. Each handler borrows live state only for its own work.
//!   Use ImpactSpan for declarations tied to the component, including
//!   those discovered after the damage event was recorded.
//! * Lethal can resolve as a reboot. Only a confirmed Defeat grants rewards.
//!   Preserve the event prefix for the same-tick streak and bounty reducer.
mod damage;
mod defeat;
mod engagement;
mod impact;
mod mitigation;
mod reactions;
mod reward;
mod rule;
mod span;
mod strike;

pub(crate) use strike::{CommittedStrike, Components, PendingDefeats, StrikeContact};

pub(crate) use damage::{Contact, Receipt};
pub(crate) use impact::Trigger;
pub(crate) use rule::Rule;
pub(crate) use span::{AfterImpact, ImpactSpan};

#[cfg(test)]
use crate::Command;
use crate::ecs::rules::Layout;
use crate::{
    CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Event, HeroAbilityEvent,
    ImpactEffect, Kind, ProgressionEvent, Room, TICK_HZ,
};
#[cfg(test)]
use halcyon_data::EntityTemplate;

#[cfg(test)]
mod aral_level_health;
#[cfg(test)]
mod pipeline_tests;

#[derive(Clone, Copy)]
pub(crate) enum OnContact {
    /// The duration is sampled at launch. A guard may block the control
    /// completely and still owe the attacker feedback.
    Stun { seconds: f32 },
}

#[derive(Clone, Copy)]
pub(crate) struct AttackDamage {
    pub school: DamageSchool,
    pub effect: ImpactEffect,
    pub critical: bool,
    pub npc_source_kind: Option<Kind>,
    pub basic_projectile_release_tick: Option<u64>,
    /// Source operand before equipment mitigation and skill amplifiers.
    pub nominal: Option<f32>,
    pub shot: Option<crate::combat::shot::Part>,
    pub on_contact: Option<OnContact>,
}

impl From<(DamageSchool, bool)> for AttackDamage {
    fn from((school, critical): (DamageSchool, bool)) -> Self {
        Self {
            school,
            effect: ImpactEffect::Standard,
            critical,
            npc_source_kind: None,
            basic_projectile_release_tick: None,
            nominal: None,
            shot: None,
            on_contact: None,
        }
    }
}

impl From<(DamageSchool, ImpactEffect)> for AttackDamage {
    fn from((school, effect): (DamageSchool, ImpactEffect)) -> Self {
        Self {
            effect,
            ..(school, false).into()
        }
    }
}

impl Room<'_> {
    /// Magnitude shown in 041E and accumulated by 048D. The simulation
    /// spends only the HP removed. ARAL vampirism samples the receipt
    /// separately so a barrier can block HP loss without blocking a heal.
    pub fn impact_damage(&self, damage: DamagePresentation, hp_lost: f32) -> f32 {
        let visible = if self.uses_standard_blitz_basic_attack_phases()
            || ((self.is_aral_lane() || self.is_5v5_enabled()) && damage.source_kind.is_some())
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
        // Preserve the fractional timer in 03F3 and 0433. Only the actor's return
        // is quantized to the first simulation tick at or after expiry.
        if let Some(start) = self.state.scores[index].death_tick {
            let duration = match self.layout {
                Layout::Aral { .. }
                    if start + crate::maps::aral::respawn_ticks(start) == respawn =>
                {
                    Some(crate::maps::aral::respawn_seconds(start))
                }
                Layout::SoloMid { .. }
                    if start + crate::maps::sovereigns_5v5::hero_respawn_ticks(start)
                        == respawn =>
                {
                    Some(crate::maps::sovereigns_5v5::hero_respawn_seconds(start))
                }
                _ => None,
            };
            if let Some(seconds) = duration {
                return Some(seconds - self.tick.saturating_sub(start) as f32 / TICK_HZ as f32);
            }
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
            if self.uses_aral_regen() {
                // 02 #8088..91 pays energy at the old level after XP.
                self.aral_energy_regen(i, 1, events);
            }
            self.apply_earned_levels(i, events);
        }
        let next_xp = self.entities.xp(i) + xp;
        self.entities.set_xp_accounted(
            i,
            next_xp,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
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

    /// Returns whether hero `i` is eligible to level up on the current periodic
    /// income payment, using the pre-payment XP balance (matching `award_xp_from`
    /// and `settle_split_xp`).
    pub(super) fn will_level_on_periodic_income(&self, i: usize, split: bool) -> bool {
        let level = self.entities.level(i);
        if level >= 12 {
            return false;
        }
        let Some(need) = self.native_xp_required(level) else {
            return false;
        };
        if split {
            let before = self.state.scores[i]
                .pulse_balance
                .unwrap_or(f64::from(self.entities.xp(i)));
            before >= f64::from(need)
        } else {
            self.entities.xp(i) >= need
        }
    }

    /// Applies the 5v5 Sovereign's Rise 1 Hz passive + map-buff HP regen pulse
    /// once per whole-second tick (`passive_regen_tick` prevents double-firing
    /// when a hero levels up in `SpawnersAndEconomy` before `ActorTurns`).
    pub(crate) fn apply_5v5_hp_regen_pulse(&mut self, i: usize, events: &mut Vec<Event>) {
        let tick = self.state.tick;
        if tick == 0
            || !tick.is_multiple_of(crate::TICK_HZ)
            || !self.is_5v5_enabled()
            || self.uses_aral_regen()
            || self.entities[i].kind != Kind::Hero
            || self.entities.combat_clock(i).passive_regen_tick == tick
        {
            return;
        }
        self.entities.combat_clock_mut(i).passive_regen_tick = tick;
        let mut vitals = self.entities.vitals(i);
        let pending = std::mem::take(&mut self.entities.combat_clock_mut(i).pending_hp_regen);
        if vitals.hp <= 0. || self.entities.is_rebooting(i) {
            return;
        }
        let level = self.entities.level(i);
        let levels = f32::from(level.saturating_sub(1));
        let base_hp_regen = self.entities[i]
            .stats
            .physiology
            .map_or(0., |p| p.hp_regen + levels * p.hp_regen_growth);
        let total_regen = base_hp_regen + self.five_v_five_bonus_hp_regen_per_sec(i);
        let hp_before = vitals.hp;
        if total_regen > 0. && vitals.hp < vitals.max_hp {
            vitals.hp = (vitals.hp + total_regen).min(vitals.max_hp);
            self.entities.set_hp_accounted(
                i,
                vitals.hp,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
        }
        let delta = (vitals.hp - hp_before).max(0.) + pending.max(0.);
        if delta > 0. && self.hero_kit_enabled() {
            events.push(
                ProgressionEvent::HealthRegenerated {
                    id: self.entities[i].id,
                    delta,
                }
                .into(),
            );
        }
    }

    /// Applies the 5v5 Sovereign's Rise 1 Hz passive + item + map-buff energy
    /// regen pulse once per whole-second tick (`passive_energy_regen_tick`
    /// prevents double-firing across `SpawnersAndEconomy` and `ActorTurns`).
    pub(crate) fn apply_5v5_energy_regen_pulse(&mut self, i: usize, events: &mut Vec<Event>) {
        let tick = self.state.tick;
        if tick == 0
            || !tick.is_multiple_of(crate::TICK_HZ)
            || !self.is_5v5_enabled()
            || self.uses_aral_regen()
            || self.entities[i].kind != Kind::Hero
            || self.entities.combat_clock(i).passive_energy_regen_tick == tick
        {
            return;
        }
        self.entities.combat_clock_mut(i).passive_energy_regen_tick = tick;
        let mut vitals = self.entities.vitals(i);
        let pending = std::mem::take(&mut self.entities.combat_clock_mut(i).pending_energy_regen);
        if vitals.hp <= 0. || self.entities.is_rebooting(i) {
            return;
        }
        let id = self.entities[i].id;
        let level = self.entities.level(i);
        let levels = f32::from(level.saturating_sub(1));
        let base_energy_regen = self.entities[i].item_stats.energy_regen
            + self.entities[i]
                .stats
                .physiology
                .map_or(2.0, |p| p.energy_regen + levels * p.energy_regen_growth);
        let total_regen = base_energy_regen + self.five_v_five_bonus_energy_regen_per_sec(i);
        let energy_before = vitals.energy;
        if total_regen > 0. && vitals.energy < vitals.max_energy {
            vitals.energy = (vitals.energy + total_regen).min(vitals.max_energy);
            self.entities.set_energy_accounted(
                i,
                vitals.energy,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
        }
        let delta = (vitals.energy - energy_before).max(0.) + pending.max(0.);
        if delta > 0. && self.hero_kit_enabled() && vitals.max_energy > 1.0 {
            events.push(
                ProgressionEvent::EnergyRestored {
                    id,
                    amount: delta,
                    energy: vitals.energy,
                }
                .into(),
            );
        }
    }

    /// Applies both 1 Hz passive HP and energy regen pulses for hero `i` in 5v5 Rise.
    pub(crate) fn apply_5v5_regen_pulse(&mut self, i: usize, events: &mut Vec<Event>) {
        self.apply_5v5_hp_regen_pulse(i, events);
        self.apply_5v5_energy_regen_pulse(i, events);
    }

    /// In 5v5 Rise, retail emits natural HP regen (`0x041D/0`) *before* the
    /// passive gold/XP payment (`0x041D/6`, `0x041D/8`), while energy regen
    /// (`0x041D/2`) sits between XP and `0x0434 LevelUp`. Apply the 1 Hz HP
    /// pulse ahead of the payment when this hero is about to level up.
    pub(super) fn flush_5v5_hp_regen_before_income(&mut self, i: usize, events: &mut Vec<Event>) {
        self.apply_5v5_hp_regen_pulse(i, events);
    }

    /// Before `apply_level_up` in 5v5 Rise, ensure the hero's pre-level 1 Hz HP
    /// and energy regen pulses have been applied and emitted so both server and
    /// client scale the exact same pools on `0x0434`. For periodic-income
    /// level-ups, HP regen was already applied ahead of gold/XP so only energy
    /// regen (`0x041D/2`) appears between XP (`0x041D/8`) and `0x0434 LevelUp`.
    fn flush_5v5_regen_before_level_up(&mut self, i: usize, events: &mut Vec<Event>) {
        self.apply_5v5_hp_regen_pulse(i, events);
        self.apply_5v5_energy_regen_pulse(i, events);
    }

    /// Flushes any accumulated per-tick passive regen (Halcyon Fold / SoloMid /
    /// non-Standard Blitz) before `apply_level_up` scales the hero's pools.
    fn flush_pending_regen_before_level_up(&mut self, i: usize, events: &mut Vec<Event>) {
        let hp_delta = std::mem::take(&mut self.entities.combat_clock_mut(i).pending_hp_regen);
        let en_delta = std::mem::take(&mut self.entities.combat_clock_mut(i).pending_energy_regen);
        if !self.hero_kit_enabled() || self.entities.hp(i) <= 0. || self.entities.is_rebooting(i) {
            return;
        }
        let id = self.entities[i].id;
        if hp_delta > 0. {
            events.push(
                ProgressionEvent::HealthRegenerated {
                    id,
                    delta: hp_delta,
                }
                .into(),
            );
        }
        let vitals = self.entities.vitals(i);
        if en_delta > 0. && vitals.max_energy > 1.0 {
            events.push(
                ProgressionEvent::EnergyRestored {
                    id,
                    amount: en_delta,
                    energy: vitals.energy,
                }
                .into(),
            );
        }
    }

    /// Rescales or clamps unpublished per-tick passive HP/energy regen when an
    /// item purchase or sale resizes a hero's max pools mid-second so the next
    /// 1 Hz pulse bridges the exact gap between the client's resized pools and
    /// the server's resized pools.
    pub(crate) fn adjust_pending_regen_for_pool_resize(
        &mut self,
        i: usize,
        before: crate::ActorVitals,
        after: crate::ActorVitals,
        hp_delta: f32,
        energy_delta: f32,
        resize: impl Fn(f32, f32, f32) -> f32,
    ) {
        let hp_resized = before.hp > 0.;
        let full_energy = before.energy > 0. && before.energy == before.max_energy;
        let energy_resized = hp_resized || (self.uses_aral_regen() && full_energy);
        let clock = self.entities.combat_clock_mut(i);
        if hp_resized && clock.pending_hp_regen > 0. {
            let client_before = (before.hp - clock.pending_hp_regen).max(0.);
            let client_after = resize(client_before, before.max_hp, hp_delta);
            clock.pending_hp_regen = (after.hp - client_after).max(0.);
        }
        if energy_resized && clock.pending_energy_regen > 0. {
            let client_before = (before.energy - clock.pending_energy_regen).max(0.);
            let client_after = resize(client_before, before.max_energy, energy_delta);
            clock.pending_energy_regen = (after.energy - client_after).max(0.);
        }
    }

    /// Clears unpublished per-tick passive HP regen (superseded by a death or
    /// Alpha reboot HP reset) and flushes any unpublished per-tick passive
    /// energy regen so live clients keep exact energy parity across death,
    /// level-up while dead, and Alpha reboot.
    pub(crate) fn flush_pending_energy_and_clear_regen(
        &mut self,
        i: usize,
        events: &mut Vec<Event>,
    ) {
        let en_delta = std::mem::take(&mut self.entities.combat_clock_mut(i).pending_energy_regen);
        self.entities.combat_clock_mut(i).clear_pending_regen();
        let id = self.entities[i].id;
        let vitals = self.entities.vitals(i);
        if en_delta > 0. && self.hero_kit_enabled() && vitals.max_energy > 1.0 {
            events.push(
                ProgressionEvent::EnergyRestored {
                    id,
                    amount: en_delta,
                    energy: vitals.energy,
                }
                .into(),
            );
        }
    }

    pub(super) fn apply_earned_levels(&mut self, i: usize, events: &mut Vec<Event>) {
        if self.entities[i].kind == Kind::Hero {
            let prog = self.entities.progression(i);
            let need = self
                .state
                .layout
                .native_xp_required(prog.level)
                .unwrap_or_else(|| 90. + 8. * f32::from(prog.level - 1));
            if prog.level < 12 && prog.xp >= need {
                if self.is_5v5_enabled() {
                    self.flush_5v5_regen_before_level_up(i, events);
                } else {
                    self.flush_pending_regen_before_level_up(i, events);
                }
            }
        }
        let layout = &self.state.layout;
        let is_rebooting = self.entities.is_rebooting(i);
        let aral_bonus = (self.uses_aral_regen() && self.entities[i].kind == Kind::Hero)
            .then(|| self.entities.bonus_hp(i));
        let mut view = self.entities.mut_view(i);
        let id = view.entity().id;
        let mut prog = view.progression();
        let old_level = prog.level;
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
            view.set_progression_accounted(
                prog,
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
            if let Some(bonus) = aral_bonus {
                view.apply_aral_level(bonus, is_rebooting);
            } else {
                let hp = if native && view.hp() <= 0. {
                    Some(0.)
                } else {
                    is_rebooting.then_some(view.hp())
                };
                view.apply_level_up(1, hp);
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
        view.set_progression_accounted(
            prog,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        if prog.level != old_level && aral_bonus.is_some() {
            self.refresh_aral_shield(i);
        }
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
        let n = if kind == crate::HealKind::Ability
            && self.is_5v5_enabled()
            && self.entities[i].id == src
            && self.entities[i].type_id == halcyon_data::EntityTemplate::Alpha.as_raw()
        {
            self.rise_overload_recovery(i, n).unwrap_or(n)
        } else {
            n
        };
        self.apply_heal(
            src,
            i,
            n * self.entities.recovery_multiplier(i),
            kind,
            events,
        );
    }

    // Rise #10516, #11334 and #13249 pay only bonus weapon power. Resolve
    // the kit's full-weapon input before recovery modifiers, the HP cap,
    // and on-heal effects. A charge pays the stacks held before its hit.
    fn rise_overload_recovery(&self, i: usize, amount: f32) -> Option<f32> {
        let hero = &self.entities[i];
        let stacks = self.active_mark_stacks(
            i,
            crate::heroes::engine::marks::CORE_OVERLOAD,
            Some(hero.id),
        );
        if stacks == 0 {
            return None;
        }
        let rank = self.entities.ability_ranks(i)[crate::AbilitySlot::B as usize];
        let charge = halcyon_data::GameData::builtin().ability("Alpha", "Ability__Alpha__B")?;
        let heal = charge.variable("Heal Bonus per stack")?;
        let base = *heal
            .ranks
            .as_ref()?
            .get(usize::from(rank.checked_sub(1)?))?;
        let stats = self.hero_stat_layers(i);
        let full = base + heal.wp_ratio * (stats.wp + stats.wp_bonus);
        let bonus = base + heal.wp_ratio * stats.wp_bonus;
        let penalty = if self
            .entities
            .hero_kit(i)
            .is_some_and(|kit| self.tick < kit.mortal_wound_until)
        {
            0.67
        } else {
            1.
        };
        for scale in [1., charge.variable("Minion Heal Reduction")?.base] {
            let factor = f32::from(stacks) * scale * penalty;
            if (amount - full * factor).abs() <= amount * f32::EPSILON * 2. {
                return Some(bonus * factor);
            }
        }
        None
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

    pub(crate) fn heal_lifespring(&mut self, i: usize, n: f32, events: &mut Vec<Event>) {
        let actor = self.entities[i].id;
        if self.entities.hp(i) <= 0. {
            // The nominal change repeats at full missing HP until 0432.
            // It must never touch vitals, heal statistics or item procs.
            if n >= 1. {
                events.push(
                    crate::ItemEvent::LifespringPulse {
                        actor,
                        amount: n,
                        during_respawn: true,
                    }
                    .into(),
                );
            }
        } else {
            self.apply_heal(actor, i, n, crate::HealKind::LifespringPulse, events);
        }
    }

    fn apply_heal(
        &mut self,
        src: u32,
        i: usize,
        n: f32,
        kind: crate::HealKind,
        events: &mut Vec<Event>,
    ) {
        let lethal = self.entities.hp(i) <= 0.;
        let rebooting = self.entities.is_rebooting(i);
        let vamp = crate::HealKind::Equipment(crate::EquipmentHeal::Vampirism);
        if (lethal && !matches!(kind, crate::HealKind::JuliasGift { .. }))
            || (rebooting && !(self.is_aral_lane() && kind == vamp))
            || n <= 0.
        {
            return;
        }
        let tick = self.state.tick;
        let rules = self.state.shop.effect_rules.active;
        let (src_idx, adjusted) = crate::items::actives::adjusted_heal_amount(
            &self.entities,
            src,
            i,
            n,
            tick,
            &rules,
            kind,
        );
        if adjusted <= 0. {
            return;
        }
        let target_id = self.entities[i].id;
        // The client displays the untruncated fragment heal. Combat metrics
        // and on-heal item procs still use only the HP actually restored.
        if kind == crate::HealKind::LifespringPulse {
            if adjusted < 1. {
                return;
            }
            events.push(
                crate::ItemEvent::LifespringPulse {
                    actor: target_id,
                    amount: adjusted,
                    during_respawn: false,
                }
                .into(),
            );
        } else if let crate::HealKind::Equipment(kind) = kind {
            // ARAL 02 #4307 and #4442 display both types of equipment
            // heal before either recipient has lost HP.
            events.push(
                crate::ItemEvent::EquipmentHeal {
                    actor: target_id,
                    kind,
                    amount: adjusted,
                }
                .into(),
            );
            // 00 #88965..88998. Termination still displays Serpent Mask
            // after reboot starts. The alternate pool cannot receive it.
            if rebooting {
                return;
            }
        } else if kind == crate::HealKind::SoulFragment {
            self.record_soul(target_id, adjusted, events);
        } else if let crate::HealKind::JuliasGift { attacker } = kind {
            // #64746 carries 0x3603126f even though adding it rounds to
            // the same HP. Only the actual recovery belongs in the ledger.
            events.push(
                HeroAbilityEvent::JuliasGift {
                    source: target_id,
                    attacker,
                    amount: adjusted,
                }
                .into(),
            );
            // #75373..75392. The lethal hit still emits a green number
            // larger than the overkill. It cannot undo death or proc items.
            if lethal {
                return;
            }
        } else if let Some(heal) = kind.displayed_ability_heal(src, target_id, adjusted) {
            events.push(heal.into());
        }
        let mut vitals = self.entities.vitals(i);
        let was = vitals.hp;
        vitals.hp = (was + adjusted).min(vitals.max_hp);
        self.entities.set_vitals_accounted(
            i,
            vitals,
            crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
        );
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

    pub(crate) fn hurt_with_critical<'e>(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        attack: impl Into<AttackDamage>,
        events: &'e mut Vec<Event>,
    ) -> ImpactSpan<'e> {
        let hit = Contact::new(src, team, i, n, DamageOrigin::Ability, attack.into());
        self.hurt_with_origin(hit, events)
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

    pub(crate) fn hurt_basic_with_critical<'e>(
        &mut self,
        src: u32,
        team: u8,
        i: usize,
        n: f32,
        attack: impl Into<AttackDamage>,
        events: &'e mut Vec<Event>,
    ) -> ImpactSpan<'e> {
        let hit = Contact::new(src, team, i, n, DamageOrigin::BasicAttack, attack.into());
        self.hurt_with_origin(hit, events)
    }

    pub(crate) fn hurt_attack_bonus(
        &mut self,
        src: u32,
        team: u8,
        target: usize,
        amount: f32,
        damage: impl Into<AttackDamage>,
        events: &mut Vec<Event>,
    ) -> bool {
        let hit = Contact::new(
            src,
            team,
            target,
            amount,
            DamageOrigin::AttackBonus,
            damage.into(),
        );
        self.hurt_with_origin(hit, events).admitted()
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
        let hit = Contact::new(
            src,
            team,
            i,
            n,
            DamageOrigin::ItemProc,
            (school, effect).into(),
        );
        self.hurt_with_origin(hit, events);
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
        self.hurt_with_critical(src, team, i, n, (school, effect), events);
    }

    pub(crate) fn hurt_tether_share(
        &mut self,
        src: u32,
        team: u8,
        target_idx: usize,
        amount: f32,
        events: &mut Vec<Event>,
    ) {
        let mut hit = Contact::new(
            src,
            team,
            target_idx,
            amount,
            DamageOrigin::Ability,
            (DamageSchool::True, false).into(),
        );
        hit.tether_share = true;
        self.hurt_with_origin(hit, events);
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
        let hit = Contact::new(
            src,
            team,
            i,
            n,
            DamageOrigin::Ability,
            (school, effect).into(),
        );
        self.apply_damage_with_origin(hit, events);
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
    fn rise_respawn_clocks_match_the_five_dead_hero_checkpoints() {
        // Solo c65272bb, 03F3+334 in chunks 5, 6, 9 and 10. Round the
        // 0430 time since 03EF and elapsed recording time to 20 Hz.
        // Two actors are simultaneously dead in the last checkpoint.
        for (actor, start, elapsed, bits) in [
            (1523, 806, 93, 0x3fcd_ec75),
            (1520, 1028, 70, 0x4044_576d),
            (1523, 1620, 78, 0x4063_e229),
            (1520, 1886, 12, 0x40e9_1b52),
            (1522, 1885, 13, 0x40e7_7669),
        ] {
            let mut world = World::new(7, 10);
            world.use_sovereigns_rise_5v5(None).unwrap();
            world.tick = start;
            world.hurt(1, 0, 1, 100_000., DamageSchool::True, &mut Vec::new());
            let due = world.entities.respawn_tick(1);
            assert_eq!(due, start + 5 * TICK_HZ + start.div_ceil(33));
            world.tick += elapsed;
            let remaining = world.respawn_seconds(2).unwrap();
            assert!(
                (remaining - f32::from_bits(bits)).abs() < 1. / TICK_HZ as f32,
                "actor {actor} at tick {} has {remaining} seconds left",
                world.tick
            );
            world.tick = due - 1;
            let last = world.respawn_seconds(2).unwrap();
            assert!(last > 0. && last < 1. / TICK_HZ as f32);
            world.tick = due;
            assert_eq!(world.respawn_seconds(2), None);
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
    fn aral_ringo_arms_only_once_then_consumes_at_the_muzzle() {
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
        let tick = world.tick;
        world.entities.combat_clock_mut(0).record_release(tick);
        world.command(1, Command::Attack(target)).unwrap();
        let armed = world.entities.status(0).double_down.unwrap();
        // 02 #21684, #21761 and #21799 use the same grant. Only the
        // last attack fires. Cancelling a windup leaves the crit armed.
        for _ in 0..2 {
            let tick = world.tick;
            world.entities.combat_clock_mut(0).record_release(tick);
            world.command(1, Command::Attack(target)).unwrap();
            let mut start = Vec::new();
            for _ in 0..=crate::ecs::world::BASIC_ATTACK_WINDUP_TICKS {
                let events = world.step();
                let released = events.iter().any(|e| {
                    matches!(
                        e,
                        Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
                            source: 1,
                            double_down: Some(instance),
                            critical: true,
                            ..
                        }) if *instance == armed
                    )
                });
                start.extend(events);
                if released {
                    break;
                }
            }
            assert!(start.iter().any(|e| matches!(
                e, Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
                    source: 1, double_down: Some(instance), critical: true, ..
                }) if *instance == armed)));
            assert_eq!(world.entities.status(0).double_down, Some(armed));
            world.command(1, Command::Stop).unwrap();
            let cancelled = world.step();
            assert!(cancelled.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::ProjectileEnded {
                    source: 1,
                    reason: crate::ProjectileEnd::CancelledBeforeLaunch,
                    ..
                })
            )));
            assert_eq!(world.entities.status(0).double_down, Some(armed));
        }
        let tick = world.tick;
        world.entities.combat_clock_mut(0).record_release(tick);
        world.command(1, Command::Attack(target)).unwrap();
        let mut releases = 0;
        let mut fired = false;
        for _ in 0..20 {
            let events = world.step();
            if events.iter().any(
                |e| matches!(e,Event::HeroAbility(HeroAbilityEvent::DoubleDown{source:1,attack_target:Some(t),instance}) if *t==target && *instance==armed),
            ) {
                releases += 1;
                assert!(!fired);
                assert!(world.entities.status(0).double_down.is_none());
            }
            if events.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::BasicProjectile {source: 1, target: t, ..}) if *t == target)) {
                assert_eq!(releases, 1);
                assert!(!fired);
                fired = true;
                world.command(1, Command::Stop).unwrap();
            }
        }
        assert_eq!(releases, 1);
        assert!(fired);
        assert!(world.entities.status(0).double_down.is_none());
        assert!((original_hp - world.entities.hp(index) - weapon * 1.75).abs() < 0.01);
    }
}
