use super::flight::Displacement;
use super::{
    AbilityKitSpec, BuffStatKind, EvalInputs, HeroKitBook, HeroKitSpec, HeroKitState, HeroSlot,
    KitEffect, KitEffectKind, KitStatBonus, MarkInstance, ResourceKind, RonaWhirlwindFortification,
    TimedBuff, ValueSpec, ZoneKind, apply_stat_to_bonus, clamp_map_pos, dir_between, marks,
    seconds_to_ticks,
};
use crate::combat::casting::CooldownAt;

enum HitRoute {
    Ability,
    OnContact(crate::ecs::progression::OnContact),
    TriggerBasic,
    Feint,
    Rose,
    /// A weapon replacement also runs the hero's basic attack hook.
    BasicAttack,
    Bonus(crate::combat::shot::Weapon),
}
use crate::combat::{AbilitySlot, CastTarget};
use crate::ecs::progression::{AfterImpact, Components, ImpactSpan, PendingDefeats};
use crate::ecs::score::DamageSchool;
use crate::heroes::talents::{self, ActiveTalentState, TalentSpecial, find_talent};
use crate::{Event, Kind, Position, Room, StealthKind, StealthSource, TICK_HZ};

mod admission;
mod area;
mod commit;
mod knockback;
pub(crate) use area::{Cone, Coverage};
pub(crate) use knockback::{Knockback, Reach, Wall};

struct ChargeUse {
    remaining: u8,
    interval: u64,
}

pub(crate) struct ValidatedKitCast {
    caster: usize,
    slot: AbilitySlot,
    target: CastTarget,
    pub(crate) ability: &'static AbilityKitSpec,
    pub(crate) spec: &'static HeroKitSpec,
    pub(crate) action: HeroSlot,
    pub(crate) recast_stage: Option<u8>,
    pub(crate) marked_target: Option<u32>,
    pub(crate) windup_ticks: u64,
    pub(crate) startup_slow: Option<f32>,
    cooldown_at: CooldownAt,
    charge: Option<ChargeUse>,
    pub(crate) rank: u8,
    pub(crate) cost: f32,
    pub(crate) energy_spent: Option<f32>,
    pub(crate) cooldown_seconds: f32,
    pub(crate) cooldown_ticks: u64,
}

/// Safe, ergonomic runtime execution context handed to declarative primitives and custom callbacks.
pub(crate) struct HeroKitContext<'a, 'w> {
    pub room: &'a mut Room<'w>,
    pub events: &'a mut Vec<Event>,
    immediately_after: AfterImpact,
    basic_target: Option<usize>,
    strike: Option<crate::ecs::progression::CommittedStrike>,
    settling: &'a [crate::ecs::progression::CommittedStrike],
    pub caster: usize,
    pub tick: u64,
}

/// How long a pull slides its target.
pub(crate) enum PullTiming {
    Speed(f32),
    Duration(f32),
    Default,
}

impl<'a, 'w> HeroKitContext<'a, 'w> {
    pub(crate) fn new(room: &'a mut Room<'w>, events: &'a mut Vec<Event>, caster: usize) -> Self {
        let tick = room.tick;
        Self {
            room,
            events,
            caster,
            tick,
            immediately_after: AfterImpact::default(),
            basic_target: None,
            strike: None,
            settling: &[],
        }
    }

    pub(crate) fn after_impact(&mut self, event: impl Into<Event>) {
        self.immediately_after.emit(self.events, event);
    }

    fn execute_bound_ability(
        &mut self,
        ab: &'static AbilityKitSpec,
        spec: &'static HeroKitSpec,
        slot: AbilitySlot,
        rank: u8,
        target: CastTarget,
    ) -> Result<(), &'static str> {
        let handled = if let Some(custom) = ab.custom_exec {
            custom(self, slot, rank, target)?
        } else {
            false
        };
        if !handled {
            self.exec_primitives(ab.ability_id, slot, rank, target, ab.effects);
        }
        if let Some(on_cast) = spec.perk.on_ability_cast {
            on_cast(self, slot, rank, target);
        }
        Ok(())
    }

    pub(crate) fn caster_id(&self) -> u32 {
        self.room.entities[self.caster].id
    }

    pub(crate) fn caster_team(&self) -> u8 {
        self.room.entities[self.caster].team
    }

    pub(crate) fn caster_pos(&self) -> Position {
        self.room.entities.position(self.caster)
    }

    pub(crate) fn caster_type(&self) -> u16 {
        self.room.entities[self.caster].type_id
    }

    pub(crate) fn spec(&self) -> Option<&'static HeroKitSpec> {
        crate::heroes::kits::kit_spec(self.caster_type())
    }

    pub(crate) fn kit(&self) -> Option<&HeroKitState> {
        self.room.entities.hero_kit(self.caster)
    }

    pub(crate) fn kit_of(&self, index: usize) -> Option<&HeroKitState> {
        self.room.entities.hero_kit(index)
    }

    pub(crate) fn kit_mut(&mut self) -> Option<&mut HeroKitState> {
        self.room.entities.hero_kit_mut(self.caster)
    }

    pub(crate) fn kit_of_mut(&mut self, index: usize) -> Option<&mut HeroKitState> {
        self.room.entities.hero_kit_mut(index)
    }

    pub(crate) fn kit_or_insert(&mut self) -> &mut HeroKitState {
        self.room.entities.hero_kit_or_insert(self.caster)
    }

    pub(crate) fn kit_or_insert_at(&mut self, index: usize) -> &mut HeroKitState {
        self.room.entities.hero_kit_or_insert(index)
    }

    pub(crate) fn eval_inputs(&self) -> EvalInputs {
        let e = &self.room.entities[self.caster];
        let bonus = self.room.kit_bonus_stats(self.caster);
        let cp =
            e.item_stats.crystal + bonus.crystal_flat + e.item_stats.crystal * bonus.crystal_pct;
        let base_wp = e.stats.weapon;
        let wp = (base_wp + bonus.weapon_flat) * (1.0 + bonus.weapon_pct);
        let bwp = e.item_stats.bonus_weapon + bonus.weapon_flat + base_wp * bonus.weapon_pct;
        EvalInputs {
            cp,
            wp,
            bonus_wp: bwp.max(0.0),
            bonus_hp: self.room.entities.bonus_hp(self.caster),
            alt: (self.room.entities.max_energy(self.caster) - 200.0).max(0.0),
            bonus_as: (e.item_stats.attack_speed + bonus.attack_speed).max(0.0),
        }
    }

    pub(crate) fn eval_var(&self, ability_id: &str, rank: u8, fallback: ValueSpec) -> f32 {
        self.eval_with_inputs(ability_id, rank, fallback, self.eval_inputs())
    }

    pub(crate) fn eval_with_inputs(
        &self,
        ability_id: &str,
        rank: u8,
        fallback: ValueSpec,
        inputs: EvalInputs,
    ) -> f32 {
        fallback.resolve(
            self.room.abilities.hero_kits.as_ref(),
            self.caster_type(),
            ability_id,
            rank,
            inputs,
        )
    }

    /// Returns a lightweight evaluator bound to `(ability_id, rank)` for concise formula lookups.
    pub(crate) fn vars(&self, ability_id: &'static str, rank: u8) -> AbilityVars<'_, 'a, 'w> {
        AbilityVars {
            ctx: self,
            ability_id,
            rank,
        }
    }

    pub(crate) fn var(
        &self,
        ability_id: &str,
        rank: u8,
        name: &'static str,
        ranks: [f32; 5],
    ) -> f32 {
        self.eval_var(ability_id, rank, ValueSpec::var(name, ranks))
    }

    pub(crate) fn var3(
        &self,
        ability_id: &str,
        rank: u8,
        name: &'static str,
        ranks: [f32; 3],
    ) -> f32 {
        self.eval_var(ability_id, rank, ValueSpec::var3(name, ranks))
    }

    pub(crate) fn dmg(
        &self,
        ability_id: &str,
        rank: u8,
        idx: u8,
        ranks: [f32; 5],
        scales: (f32, f32, f32),
    ) -> f32 {
        self.eval_var(
            ability_id,
            rank,
            ValueSpec::dmg(idx, ranks, scales.0, scales.1, scales.2),
        )
    }

    pub(crate) fn dmg3(
        &self,
        ability_id: &str,
        rank: u8,
        idx: u8,
        ranks: [f32; 3],
        scales: (f32, f32, f32),
    ) -> f32 {
        self.eval_var(
            ability_id,
            rank,
            ValueSpec::dmg3(idx, ranks, scales.0, scales.1, scales.2),
        )
    }

    pub(crate) fn dmg_cp(
        &self,
        ability_id: &str,
        rank: u8,
        idx: u8,
        ranks: [f32; 5],
        cp: f32,
    ) -> f32 {
        self.dmg(ability_id, rank, idx, ranks, (cp, 0.0, 0.0))
    }

    pub(crate) fn dmg3_cp(
        &self,
        ability_id: &str,
        rank: u8,
        idx: u8,
        ranks: [f32; 3],
        cp: f32,
    ) -> f32 {
        self.dmg3(ability_id, rank, idx, ranks, (cp, 0.0, 0.0))
    }

    pub(crate) fn dmg_wp(
        &self,
        ability_id: &str,
        rank: u8,
        idx: u8,
        ranks: [f32; 5],
        wp: f32,
    ) -> f32 {
        self.dmg(ability_id, rank, idx, ranks, (0.0, wp, 0.0))
    }

    pub(crate) fn dmg3_wp(
        &self,
        ability_id: &str,
        rank: u8,
        idx: u8,
        ranks: [f32; 3],
        wp: f32,
    ) -> f32 {
        self.dmg3(ability_id, rank, idx, ranks, (0.0, wp, 0.0))
    }

    pub(crate) fn var_cp(
        &self,
        ability_id: &str,
        rank: u8,
        name: &'static str,
        ranks: [f32; 5],
        cp: f32,
    ) -> f32 {
        self.eval_var(
            ability_id,
            rank,
            ValueSpec::var_scaled(name, ranks, cp, 0.0, 0.0, 0.0),
        )
    }

    pub(crate) fn var3_cp(
        &self,
        ability_id: &str,
        rank: u8,
        name: &'static str,
        ranks: [f32; 3],
        cp: f32,
    ) -> f32 {
        self.eval_var(ability_id, rank, ValueSpec::var3_scaled(name, ranks, cp))
    }

    /// Returns `(origin, unit_dir, full_range_endpoint)` for a skillshot or ray toward `target`.
    #[allow(dead_code)]
    pub(crate) fn aim_ray(
        &self,
        target: CastTarget,
        range: f32,
    ) -> (Position, (f32, f32), Position) {
        let origin = self.caster_pos();
        let aim = self.resolve_target_pos(target, range);
        let (dx, dy) = dir_between(origin, aim);
        let end = clamp_map_pos(Position {
            x: origin.x + dx * range,
            y: origin.y + dy * range,
        });
        (origin, (dx, dy), end)
    }

    pub(crate) fn resolve_target_idx(&self, target: CastTarget) -> Option<usize> {
        match target {
            CastTarget::SelfCast => Some(self.caster),
            CastTarget::Entity(id) => self.room.index(id),
            CastTarget::Point(_) => None,
        }
    }

    pub(crate) fn resolve_target_pos(&self, target: CastTarget, max_range: f32) -> Position {
        let origin = self.caster_pos();
        let raw = match target {
            CastTarget::SelfCast => origin,
            CastTarget::Entity(id) => self
                .room
                .index(id)
                .map_or(origin, |j| self.room.entities.position(j)),
            CastTarget::Point(p) => p,
        };
        if max_range <= 0.0 || origin.dist(raw) <= max_range {
            clamp_map_pos(raw)
        } else {
            let (dx, dy) = dir_between(origin, raw);
            clamp_map_pos(Position {
                x: origin.x + dx * max_range,
                y: origin.y + dy * max_range,
            })
        }
    }

    pub(crate) fn active_talent(&self) -> Option<&ActiveTalentState> {
        self.kit().and_then(|k| k.talent.as_ref())
    }

    pub(crate) fn has_talent(&self, id: &str) -> bool {
        self.active_talent().is_some_and(|t| t.id == id)
    }

    pub(crate) fn talent_special(&self) -> TalentSpecial {
        self.active_talent()
            .and_then(|t| find_talent(&t.id))
            .map_or(TalentSpecial::None, |s| s.special)
    }

    pub(crate) fn talent_mod(&self, label: &str) -> Option<f32> {
        let t = self.active_talent()?;
        let inputs = self.eval_inputs();
        let loaded = self.room.abilities.hero_kits.as_ref().map(|b| &b.talents);
        talents::eval_talent_mod(&t.id, label, t.level, inputs.cp, inputs.wp, loaded)
    }

    pub(crate) fn talent_dmg_mult(&self, slot: AbilitySlot) -> f32 {
        let Some(t) = self.active_talent() else {
            return 1.0;
        };
        let inputs = self.eval_inputs();
        let loaded = self.room.abilities.hero_kits.as_ref().map(|b| &b.talents);
        talents::talent_damage_multiplier(t, slot, inputs.cp, inputs.wp, loaded)
    }

    pub(crate) fn talent_scaled_damage(&self, slot: AbilitySlot, damage: f32) -> f32 {
        let Some(t) = self.active_talent() else {
            return damage;
        };
        let loaded = self.room.abilities.hero_kits.as_ref().map(|b| &b.talents);
        let Some(rule) = talents::damage_modifier(t, slot, loaded) else {
            return damage;
        };
        let inputs = self.eval_inputs();
        rule.scale_damage(t.level, inputs.cp, inputs.wp, damage)
    }

    pub(crate) fn talent_barrier_mult(&self, slot: AbilitySlot) -> f32 {
        let Some(t) = self.active_talent() else {
            return 1.0;
        };
        let inputs = self.eval_inputs();
        let loaded = self.room.abilities.hero_kits.as_ref().map(|b| &b.talents);
        talents::talent_barrier_multiplier(t, slot, inputs.cp, inputs.wp, loaded)
    }

    pub(crate) fn talent_heal_mult(&self, slot: AbilitySlot) -> f32 {
        let Some(t) = self.active_talent() else {
            return 1.0;
        };
        let inputs = self.eval_inputs();
        let loaded = self.room.abilities.hero_kits.as_ref().map(|b| &b.talents);
        talents::talent_heal_multiplier(t, slot, inputs.cp, inputs.wp, loaded)
    }

    pub(crate) fn deal_damage(
        &mut self,
        target_idx: usize,
        raw: f32,
        school: DamageSchool,
        extra_pierce: f32,
        triggers_basic: bool,
    ) {
        self.deal_damage_with_effect(
            target_idx,
            raw,
            school,
            extra_pierce,
            triggers_basic,
            crate::ImpactEffect::Standard,
        );
    }

    pub(crate) fn rose_strike(&mut self, victim: usize, raw: f32) {
        self.resolve_damage(
            victim,
            (raw, 1.),
            DamageSchool::Weapon,
            0.,
            HitRoute::Rose,
            crate::ImpactEffect::Standard,
        );
    }

    pub(crate) fn feint_strike(&mut self, victim: usize, raw: f32) {
        self.resolve_damage(
            victim,
            (raw, 1.),
            DamageSchool::Weapon,
            0.,
            HitRoute::Feint,
            crate::ImpactEffect::Standard,
        );
    }

    /// Process the defender's guard first, then the impact control, then
    /// any admitted HP loss. This does not require an emitted damage event.
    pub(crate) fn deal_controlled_damage(
        &mut self,
        target: usize,
        raw: f32,
        school: DamageSchool,
        effect: crate::ImpactEffect,
        control: crate::ecs::progression::OnContact,
    ) {
        self.resolve_damage(
            target,
            (raw, 1.),
            school,
            0.,
            HitRoute::OnContact(control),
            effect,
        );
    }

    pub(crate) fn deal_damage_with_effect(
        &mut self,
        target_idx: usize,
        raw: f32,
        school: DamageSchool,
        extra_pierce: f32,
        triggers_basic: bool,
        effect: crate::ImpactEffect,
    ) {
        self.deal_scaled_damage_with_effect(
            target_idx,
            (raw, 1.),
            school,
            extra_pierce,
            triggers_basic,
            effect,
        );
    }

    /// An attached attack component uses the same live mitigation as a
    /// skill. Its origin prevents another round of basic and spell procs.
    pub(crate) fn deal_attack_bonus(
        &mut self,
        target_idx: usize,
        bonus: crate::combat::shot::Boost,
        weapon: crate::combat::shot::Weapon,
    ) {
        self.resolve_damage(
            target_idx,
            (bonus.crystal, 1.),
            DamageSchool::Crystal,
            0.,
            HitRoute::Bonus(weapon),
            bonus.effect,
        );
    }

    /// Resolve one weapon-first strike. A child context keeps the scope
    /// local to this call, including nested attacks against the same target.
    pub(crate) fn committed_strike<R>(
        &mut self,
        victim: usize,
        closing: crate::ImpactEffect,
        execute: impl FnOnce(&mut HeroKitContext<'_, 'w>) -> R,
    ) -> R {
        let mut ctx = self.child_strike(victim, closing);
        let result = execute(&mut ctx);
        if let Some(strike) = ctx.strike {
            strike.finish(ctx.room, ctx.events);
        }
        result
    }

    fn child_strike(
        &mut self,
        victim: usize,
        closing: crate::ImpactEffect,
    ) -> HeroKitContext<'_, 'w> {
        let mut ctx = HeroKitContext::new(self.room, self.events, self.caster);
        ctx.strike =
            crate::ecs::progression::CommittedStrike::begin(ctx.room, ctx.caster, victim, closing);
        ctx
    }

    /// ARAL 08 #19298..19340. One cone resolves every damage pair, then
    /// applies controls to the same victims before settling any last hits.
    pub(crate) fn committed_sweep(
        &mut self,
        victims: &[usize],
        closing: crate::ImpactEffect,
        mut strike: impl FnMut(&mut HeroKitContext<'_, 'w>, usize),
        after: impl FnOnce(&mut HeroKitContext<'_, 'w>),
    ) {
        let mut pending = PendingDefeats::default();
        self.committed_group(
            &mut pending,
            victims,
            Components::WeaponThenCrystal,
            |_, _| closing,
            |ctx, victim, _| strike(ctx, victim),
            after,
        );
        pending.finish(self.room, self.events);
    }

    /// Resolve an ordered, preselected group. Each target owns a single
    /// lethal receipt. It stays at zero HP without paying a reward until
    /// the group completes, including the primary of a bouncing skill.
    pub(crate) fn committed_group(
        &mut self,
        pending: &mut PendingDefeats,
        targets: &[usize],
        components: Components,
        mut effect: impl FnMut(&Room<'_>, usize) -> crate::ImpactEffect,
        mut strike: impl FnMut(&mut HeroKitContext<'_, 'w>, usize, crate::ImpactEffect),
        after: impl FnOnce(&mut HeroKitContext<'_, 'w>),
    ) {
        let start = pending.strikes().len();
        for &victim in targets {
            let closing = effect(self.room, victim);
            self.group_hit(pending, victim, components, closing, |ctx| {
                strike(ctx, victim, closing)
            });
        }
        let mut controls = HeroKitContext::new(self.room, self.events, self.caster);
        controls.settling = &pending.strikes()[start..];
        after(&mut controls);
    }

    fn group_hit<R>(
        &mut self,
        pending: &mut PendingDefeats,
        victim: usize,
        components: Components,
        closing: crate::ImpactEffect,
        strike: impl FnOnce(&mut HeroKitContext<'_, 'w>) -> R,
    ) -> R {
        let mut ctx = self.child_strike(victim, closing);
        ctx.strike = ctx.strike.map(|s| s.components(components));
        let result = strike(&mut ctx);
        pending.capture(ctx.strike);
        result
    }

    /// A single-school wave retains only admitted contacts, in the order
    /// chosen at release. A later target can become ineligible during an
    /// earlier hit. Keep its rejection out of the control pass while
    /// allowing a fully shielded hit and a pending lethal hit to participate.
    pub(crate) fn spell_wave<R>(
        &mut self,
        mut victims: Vec<usize>,
        school: DamageSchool,
        effect: crate::ImpactEffect,
        raw: impl Fn(&Room<'_>, usize) -> f32,
        after: impl FnOnce(&mut HeroKitContext<'_, 'w>, Vec<usize>) -> R,
    ) -> R {
        let mut pending = PendingDefeats::default();
        victims.retain(|&i| {
            self.group_hit(&mut pending, i, Components::Single(school), effect, |ctx| {
                let amount = raw(ctx.room, i);
                ctx.resolve_damage(i, (amount, 1.), school, 0., HitRoute::Ability, effect)
            })
        });
        let mut controls = HeroKitContext::new(self.room, self.events, self.caster);
        controls.settling = pending.strikes();
        let result = after(&mut controls, victims);
        pending.finish(self.room, self.events);
        result
    }

    pub(crate) fn deal_replacement_attack(&mut self, target: usize, weapon: f32) {
        self.resolve_damage(
            target,
            (weapon, 1.),
            DamageSchool::Weapon,
            0.,
            HitRoute::BasicAttack,
            crate::ImpactEffect::Standard,
        );
    }

    pub(crate) fn deal_scaled_damage_with_effect(
        &mut self,
        target_idx: usize,
        (base, scale): (f32, f32),
        school: DamageSchool,
        extra_pierce: f32,
        triggers_basic: bool,
        effect: crate::ImpactEffect,
    ) {
        let route = if triggers_basic {
            HitRoute::TriggerBasic
        } else {
            HitRoute::Ability
        };
        self.resolve_damage(
            target_idx,
            (base, scale),
            school,
            extra_pierce,
            route,
            effect,
        );
    }

    fn resolve_damage(
        &mut self,
        target_idx: usize,
        (base, scale): (f32, f32),
        school: DamageSchool,
        extra_pierce: f32,
        route: HitRoute,
        effect: crate::ImpactEffect,
    ) -> bool {
        let raw = base * scale;
        let empty_contact = raw == 0.
            && matches!(route, HitRoute::Ability)
            && self.room.empty_spell_contact(effect, school);
        if (raw <= 0. && !empty_contact) || target_idx >= self.room.entities.len() {
            return false;
        }
        if self.room.is_untargetable(target_idx) {
            return false;
        }
        let src_id = self.caster_id();
        let team = self.caster_team();
        let caster_bonus = self.room.kit_bonus_stats(self.caster);
        let target_bonus = self.room.kit_bonus_stats(target_idx);
        let target = &self.room.entities[target_idx];
        let caster = &self.room.entities[self.caster];
        let amp = (1.0 + caster_bonus.damage_amp + target_bonus.damage_amp).max(0.1);
        let soul_multiplier = if self.mark_stacks(self.caster, marks::BAPTISTE_EMPOWERED) > 0 {
            2.
        } else {
            1.
        };
        let effective_raw = raw * amp * soul_multiplier;
        let mitigated = match school {
            DamageSchool::Weapon => {
                let armor = self.room.ability_armor(target_idx);
                let defense = (armor + target_bonus.armor_flat) * (1.0 + target_bonus.armor_pct);
                let pierce =
                    (caster.item_stats.armor_pierce + caster_bonus.armor_pierce + extra_pierce)
                        .clamp(0.0, 1.0);
                if matches!(route, HitRoute::Feint) && pierce == 0. {
                    // 8454884c #7168: rounding 307.6 * 100 before dividing
                    // by 145 loses one binary32 step on both hit and vamp.
                    (f64::from(effective_raw) * 100. / (100. + f64::from(defense))) as f32
                } else {
                    self.room
                        .weapon_after_armor(caster, effective_raw, defense, pierce)
                }
            }
            DamageSchool::Crystal => {
                let defense = (target.stats.shield + target_bonus.shield_flat)
                    * (1.0 + target_bonus.shield_pct);
                let pierce =
                    (caster.item_stats.shield_pierce + caster_bonus.shield_pierce + extra_pierce)
                        .clamp(0.0, 1.0);
                if self.room.is_aral_lane() && target.kind == crate::Kind::Hero && pierce == 0. {
                    crate::maps::aral::crystal_after_shield(effective_raw, defense)
                } else {
                    crate::items::shop::mitigated(effective_raw, defense, pierce)
                }
            }
            DamageSchool::True => effective_raw,
        };
        let hp_before = self.room.entities.hp(target_idx);
        let mut attack = crate::ecs::progression::AttackDamage {
            effect,
            nominal: Some(base),
            on_contact: match route {
                HitRoute::OnContact(control) => Some(control),
                _ => None,
            },
            ..(
                school,
                matches!(route, HitRoute::TriggerBasic)
                    && effect == crate::ImpactEffect::GlaiveTwistedStroke,
            )
                .into()
        };
        if let HitRoute::Bonus(weapon) = route {
            let attack = crate::ecs::progression::AttackDamage {
                basic_projectile_release_tick: weapon.released_at,
                shot: Some(crate::combat::shot::Part::Bonus(weapon)),
                ..attack
            };
            return self.room.hurt_attack_bonus(
                src_id,
                team,
                target_idx,
                mitigated,
                attack,
                self.events,
            );
        }
        if let Some(strike) = &mut self.strike
            && let Some(lethal) = strike.attach(src_id, target_idx, &mut attack)
        {
            lethal.finish_component(self.room, attack, mitigated, self.events);
            return true;
        }
        let mut impact = if matches!(
            route,
            HitRoute::TriggerBasic | HitRoute::BasicAttack | HitRoute::Feint | HitRoute::Rose
        ) {
            self.room.trigger_ability_basic_hit(
                self.caster,
                target_idx,
                mitigated,
                attack,
                self.events,
            )
        } else {
            Some(self.room.hurt_with_critical(
                src_id,
                team,
                target_idx,
                mitigated,
                attack,
                self.events,
            ))
        };
        let admitted = impact.as_ref().is_some_and(ImpactSpan::admitted);
        if let (Some(strike), Some(hit)) = (&mut self.strike, &mut impact) {
            strike.capture(hit);
        }
        if matches!(route, HitRoute::Feint | HitRoute::Rose)
            && let Some(hit) = impact.take()
        {
            // #7168..71 and #9149..51. Award Focus at the weapon
            // callback, before vamp, without running the basic perk.
            let (events, mut reward) = hit.into_callback();
            let target = self.room.entities[target_idx].id;
            let kit = self.room.entities.hero_kit_or_insert(self.caster);
            if matches!(route, HitRoute::Feint) {
                kit.feint_contact = Some((self.tick, target));
            } else {
                kit.rose_contacts.retain(|&(at, _)| at == self.tick);
                kit.rose_contacts.push((self.tick, target));
            }
            let next = (self.room.kit_resource_value(self.caster) + 10.)
                .min(self.room.kit_resource_max(self.caster));
            if let Some(change) = self.room.update_kit_resource(
                self.caster,
                next,
                10.,
                crate::SecondaryOrigin::Effect,
            ) {
                reward.emit(events, change);
            }
        }
        if matches!(route, HitRoute::BasicAttack)
            && let Some(impact) = impact.filter(ImpactSpan::has_impact)
        {
            self.room
                .kit_on_basic_impact(self.caster, target_idx, raw, false, impact);
        }
        let actual_dmg = (hp_before - self.room.entities.hp(target_idx)).max(0.0);
        if caster_bonus.lifesteal > 0.0 && actual_dmg > 0.0 {
            self.heal_unit_with_kind(
                self.caster,
                actual_dmg * caster_bonus.lifesteal,
                crate::HealKind::Lifesteal,
            );
        }
        if let Some(spec) = self.spec()
            && let Some(cb) = spec.perk.on_ability_damage
        {
            cb(self, target_idx, mitigated);
        }
        admitted
    }

    pub(crate) fn heal_unit(&mut self, target_idx: usize, amount: f32) {
        self.heal_unit_with_kind(target_idx, amount, crate::HealKind::Ability);
    }

    pub(crate) fn heal_unit_with_kind(
        &mut self,
        target_idx: usize,
        amount: f32,
        kind: crate::HealKind,
    ) {
        if amount <= 0.0 || target_idx >= self.room.entities.len() {
            return;
        }
        let mut adjusted = amount;
        // ARAL shares the item and kit penalty in adjusted_heal_amount.
        if !self.room.is_aral_lane()
            && self
                .kit_of(target_idx)
                .is_some_and(|k| self.tick < k.mortal_wound_until)
        {
            adjusted *= 0.67;
        }
        let src_id = self.caster_id();
        self.room
            .heal_with_kind(src_id, target_idx, adjusted, kind, self.events);
    }

    pub(crate) fn grant_barrier(
        &mut self,
        target_idx: usize,
        amount: f32,
        duration_sec: f32,
        stack_cap: Option<(f32, u8)>,
    ) {
        if amount <= 0.0 || target_idx >= self.room.entities.len() {
            return;
        }
        let scaled = self
            .room
            .aral_ability_barrier(self.caster, target_idx, amount)
            * crate::heroes::kits::recovery_received_multiplier(
                self.room.entities[target_idx].type_id,
                self.room.entities.level(target_idx),
            );
        let until = self.tick + seconds_to_ticks(duration_sec).max(1);
        let caster = self.caster_id();
        {
            let status = self.room.entities.status_mut(target_idx);
            let prev = if status.barrier_until > self.tick {
                status.barrier
            } else {
                0.0
            };
            if let Some((cap_mult, _)) = stack_cap {
                status.barrier = (prev + scaled).min(scaled * cap_mult);
            } else {
                status.barrier = prev.max(scaled);
            }
            status.record_ability_barrier(caster, until);
        }
        self.room.entities.sync_shield_state(target_idx, self.tick);
    }

    pub(crate) fn grant_fortified(&mut self, target_idx: usize, amount: f32, duration_sec: f32) {
        if amount <= 0.0 || target_idx >= self.room.entities.len() {
            return;
        }
        let scaled = amount
            * crate::heroes::kits::recovery_received_multiplier(
                self.room.entities[target_idx].type_id,
                self.room.entities.level(target_idx),
            );
        let dur_ticks = seconds_to_ticks(duration_sec).max(1);
        let until = self.tick + dur_ticks;
        let tick = self.tick;
        let target_id = self.room.entities[target_idx].id;
        let source_id = self.caster_id();
        let caster_is_phinn = self.caster_type() == halcyon_data::EntityTemplate::Phinn.as_raw();
        {
            let state = self.kit_or_insert_at(target_idx);
            let prev = if tick < state.fortified_until {
                state.fortified_health
            } else {
                0.0
            };
            if scaled >= prev {
                state.fortified_by = Some(source_id);
            }
            state.fortified_health = prev.max(scaled);
            state.fortified_until = state.fortified_until.max(until);
        }
        self.room.entities.sync_shield_state(target_idx, self.tick);
        if caster_is_phinn {
            self.room.emit_sim_buff_applied(
                crate::ActiveSimBuff {
                    instance: crate::ecs::world::sim_buff_instance(
                        target_id,
                        crate::SimBuffKind::PhinnPoliteCompanyFortify,
                    ),
                    target: target_id,
                    source: source_id,
                    kind: crate::SimBuffKind::PhinnPoliteCompanyFortify,
                    remaining_seconds: dur_ticks as f32 / TICK_HZ as f32,
                    stacks: 1,
                },
                self.events,
            );
        }
    }

    pub(crate) fn target_blocks_debuffs(&self, target_idx: usize) -> bool {
        self.room
            .entities
            .status(target_idx)
            .blocks_debuffs(self.tick)
            || self.room.is_untargetable(target_idx)
            || self
                .kit_of(target_idx)
                .is_some_and(|k| self.tick < k.unstoppable_until)
    }

    /// A committed sweep can still owe an effect to the victim of its own
    /// hit (08 #19304), including after the lethal component reached zero.
    pub(crate) fn can_finish_contact(&self, i: usize) -> bool {
        self.room.entities.hp(i) > 0.
            || self
                .strike
                .iter()
                .chain(self.settling)
                .any(|hit| hit.pending_for(self.caster_id(), i))
    }

    // Only a real application attempt can produce a block. Keep targeting
    // queries side-effect free and do not expose untargetable heroes.
    pub(crate) fn reject_debuff(&mut self, i: usize, movement: bool) -> bool {
        if !self.can_finish_contact(i) {
            return true;
        }
        if !self.target_blocks_debuffs(i)
            && !(movement
                && self
                    .room
                    .entities
                    .status(i)
                    .blocks_movement_impairment(self.tick))
        {
            return false;
        }
        let team = self.room.entities[self.caster].team;
        self.room.blocked_debuff(i, team, self.events);
        true
    }

    pub(crate) fn apply_stun(&mut self, target_idx: usize, sec: f32) {
        self.apply_stun_ticks(target_idx, seconds_to_ticks(sec));
    }

    /// Wall impacts and the Stormforged Spear talent retain their scaled
    /// initial duration before rounding to the simulation clock.
    pub(crate) fn apply_precise_stun(&mut self, target_idx: usize, seconds: f32) {
        self.resolve_stun(target_idx, crate::ecs::control::Duration::precise(seconds));
    }

    pub(crate) fn apply_stun_ticks(&mut self, target_idx: usize, dur: u64) {
        self.resolve_stun(target_idx, crate::ecs::control::Duration::ticks(dur));
    }

    fn resolve_stun(&mut self, target_idx: usize, duration: crate::ecs::control::Duration) {
        use crate::ecs::control::Response;
        if duration.ticks == 0
            || target_idx >= self.room.entities.len()
            || self.reject_debuff(target_idx, false)
        {
            return;
        }
        let source = self.caster_id();
        let target = &self.room.entities[target_idx];
        if crate::heroes::kits::kit_spec(target.type_id)
            .is_some_and(|s| s.perk.unstoppable_cc_downgrade)
        {
            let target = target.id;
            let tick = self.tick;
            let silence = &mut self.room.entities.status_mut(target_idx).silence;
            silence.apply(source, tick + duration.ticks, tick);
            let kind = crate::SimBuffKind::Silence;
            let buff = crate::ActiveSimBuff {
                target,
                kind,
                instance: crate::ecs::world::sim_buff_instance(target, kind),
                source: silence.source().unwrap_or(target),
                remaining_seconds: silence.remaining(tick) as f32 / TICK_HZ as f32,
                stacks: 1,
            };
            self.room.emit_sim_buff_applied(buff, self.events);
        } else {
            let response = if matches!(
                target.kind,
                crate::Kind::Tower | crate::Kind::Crystal | crate::Kind::Armory
            ) {
                Response::Marker
            } else {
                Response::Cast
            };
            self.room
                .stun_control(target_idx, source, duration, response, self.events);
        }
    }

    pub(crate) fn apply_slow(&mut self, target_idx: usize, factor: f32, sec: f32) {
        self.apply_slow_ticks(target_idx, factor, seconds_to_ticks(sec));
    }

    pub(crate) fn apply_slow_ticks(&mut self, target_idx: usize, slow_pct: f32, dur: u64) {
        self.try_slow_ticks(target_idx, slow_pct, dur);
    }

    pub(crate) fn accepted_slow(&mut self, target_idx: usize, slow_pct: f32) -> Option<f32> {
        if slow_pct <= 0.0 || target_idx >= self.room.entities.len() {
            return None;
        }
        let type_id = self.room.entities[target_idx].type_id;
        if self.reject_debuff(target_idx, true) {
            return None;
        }
        let phinn =
            crate::heroes::kits::kit_spec(type_id).is_some_and(|s| s.perk.unstoppable_cc_downgrade);
        Some(if phinn {
            (slow_pct * 0.5).min(0.4)
        } else {
            slow_pct.clamp(0.05, 0.85)
        })
    }

    pub(crate) fn try_slow_ticks(&mut self, target_idx: usize, slow_pct: f32, dur: u64) -> bool {
        if dur == 0 {
            return false;
        }
        let Some(eff_slow) = self.accepted_slow(target_idx, slow_pct) else {
            return false;
        };
        let speed_factor = (1.0 - eff_slow).clamp(0.15, 0.95);
        let tick = self.tick;
        let source = self.caster_id();
        let status = self.room.entities.status_mut(target_idx);
        status.slow_from(source, speed_factor, tick + dur, tick);
        true
    }

    pub(crate) fn apply_root(&mut self, target_idx: usize, sec: f32) {
        self.apply_root_ticks(target_idx, seconds_to_ticks(sec));
    }

    pub(crate) fn apply_root_ticks(&mut self, target_idx: usize, dur: u64) {
        if dur == 0
            || target_idx >= self.room.entities.len()
            || self.reject_debuff(target_idx, true)
        {
            return;
        }
        let type_id = self.room.entities[target_idx].type_id;
        let phinn =
            crate::heroes::kits::kit_spec(type_id).is_some_and(|s| s.perk.unstoppable_cc_downgrade);
        let tick = self.tick;
        let source = self.caster_id();
        let status = self.room.entities.status_mut(target_idx);
        if phinn {
            status.slow_from(source, 0.65, tick + dur, tick);
        } else {
            status.root.apply(source, tick + dur, tick);
        }
    }

    pub(crate) fn apply_silence(&mut self, target_idx: usize, sec: f32) {
        self.apply_silence_ticks(target_idx, seconds_to_ticks(sec));
    }

    pub(crate) fn apply_silence_ticks(&mut self, target_idx: usize, dur: u64) {
        if dur == 0
            || target_idx >= self.room.entities.len()
            || self.reject_debuff(target_idx, false)
        {
            return;
        }
        let tick = self.tick;
        let source = self.caster_id();
        self.room
            .entities
            .status_mut(target_idx)
            .silence
            .apply(source, tick + dur, tick);
    }

    pub(crate) fn apply_fear(&mut self, target_idx: usize, sec: f32) {
        let dur = seconds_to_ticks(sec);
        if dur == 0
            || target_idx >= self.room.entities.len()
            || self.reject_debuff(target_idx, false)
        {
            return;
        }
        if crate::heroes::kits::kit_spec(self.room.entities[target_idx].type_id)
            .is_some_and(|s| s.perk.unstoppable_cc_downgrade)
        {
            self.apply_slow_ticks(target_idx, 0.35, dur);
            return;
        }
        let src = self.caster_id();
        let until = self.tick + dur;
        let state = self.kit_or_insert_at(target_idx);
        state.fear_until = state.fear_until.max(until);
        state.fear_source = src;
        self.room
            .entities
            .combat_clock_mut(target_idx)
            .interrupt_attack();
    }

    pub(crate) fn apply_sleep_ticks(&mut self, target_idx: usize, dur: u64, unwaking: bool) {
        if dur == 0
            || target_idx >= self.room.entities.len()
            || self.reject_debuff(target_idx, false)
        {
            return;
        }
        if crate::heroes::kits::kit_spec(self.room.entities[target_idx].type_id)
            .is_some_and(|s| s.perk.unstoppable_cc_downgrade)
        {
            self.apply_silence_ticks(target_idx, dur);
            return;
        }
        let tick = self.tick;
        let until = tick + dur;
        let source = self.caster_id();
        let state = self.kit_or_insert_at(target_idx);
        state.sleep_unwaking = unwaking || state.sleep_until > tick && state.sleep_unwaking;
        state.sleep_until = state.sleep_until.max(until);
        state.sleep_source = source;
        if let Some(event) = self.room.interrupt_cast(target_idx) {
            self.events.push(event);
        }
        self.room
            .entities
            .combat_clock_mut(target_idx)
            .interrupt_attack();
    }

    pub(crate) fn apply_taunt(&mut self, target_idx: usize, sec: f32) {
        let dur = seconds_to_ticks(sec);
        if dur == 0
            || target_idx >= self.room.entities.len()
            || self.reject_debuff(target_idx, false)
        {
            return;
        }
        let src = self.caster_id();
        let until = self.tick + dur;
        let state = self.kit_or_insert_at(target_idx);
        state.taunt_until = state.taunt_until.max(until);
        state.taunt_target = src;
        if self.room.entities.order(target_idx) != crate::Command::Attack(src) {
            self.room
                .entities
                .combat_clock_mut(target_idx)
                .interrupt_attack();
        }
    }

    pub(crate) fn apply_mortal_wound(&mut self, target_idx: usize, sec: f32) {
        let dur = seconds_to_ticks(sec);
        if dur == 0 || target_idx >= self.room.entities.len() {
            return;
        }
        let until = self.tick + dur;
        let source = self.caster_id();
        let state = self.kit_or_insert_at(target_idx);
        if until >= state.mortal_wound_until {
            state.mortal_wound_until = until;
            state.mortal_wound_source = Some(source);
        }
        self.room.apply_aral_wound(
            source,
            target_idx,
            dur,
            crate::items::wounds::Cause::Ability,
            self.events,
        );
    }

    pub(crate) fn apply_reveal(&mut self, target_idx: usize, sec: f32) {
        let dur = seconds_to_ticks(sec);
        if dur == 0 || target_idx >= self.room.entities.len() {
            return;
        }
        let until = self.tick + dur;
        self.room.apply_true_sight_reveal(target_idx, until);
    }

    pub(crate) fn cleanse_cc(&mut self, target_idx: usize) {
        if target_idx >= self.room.entities.len() {
            return;
        }
        let status = self.room.entities.status_mut(target_idx);
        status.cleanse_controls();
        if let Some(k) = self.kit_of_mut(target_idx) {
            k.fear_until = 0;
            k.sleep_until = 0;
            k.taunt_until = 0;
        }
    }

    pub(crate) fn set_unstoppable(&mut self, target_idx: usize, sec: f32) {
        let dur = seconds_to_ticks(sec);
        if dur == 0 || target_idx >= self.room.entities.len() {
            return;
        }
        let until = self.tick + dur;
        let k = self.kit_or_insert_at(target_idx);
        k.unstoppable_until = k.unstoppable_until.max(until);
    }

    pub(crate) fn set_untargetable(&mut self, target_idx: usize, sec: f32) {
        let dur = seconds_to_ticks(sec);
        if dur == 0 || target_idx >= self.room.entities.len() {
            return;
        }
        let until = self.tick + dur;
        let k = self.kit_or_insert_at(target_idx);
        k.untargetable_until = k.untargetable_until.max(until);
        self.on_untargetable_granted(target_idx);
    }

    pub(crate) fn on_untargetable_granted(&mut self, target_idx: usize) {
        let actor_id = self.room.entities[target_idx].id;
        self.room
            .entities
            .sync_visibility_flags(target_idx, self.tick);
        self.room.entities.invalidate_target(actor_id, false);
    }

    pub(crate) fn set_stealth(
        &mut self,
        target_idx: usize,
        kind: StealthKind,
        sec: f32,
        speed: f32,
        grace_sec: f32,
    ) {
        let dur = seconds_to_ticks(sec);
        if dur == 0 || target_idx >= self.room.entities.len() {
            return;
        }
        let source = StealthSource {
            kind,
            actor: self.caster_id(),
        };
        let tick = self.tick;
        let until = tick + dur;
        let grace = tick + seconds_to_ticks(grace_sec);
        let src_id = self.caster_id();
        let actor_id = self.room.entities[target_idx].id;
        {
            let kit = self.kit_or_insert_at(target_idx);
            if tick < kit.stealth_until
                && kind == StealthKind::FlickerBrush
                && kit.stealth_source != Some(source)
            {
                return;
            }
            if tick < kit.stealth_until && kit.stealth_source == Some(source) {
                kit.stealth_until = kit.stealth_until.max(until);
                let rem = kit.stealth_until.saturating_sub(tick) as f32 / TICK_HZ as f32;
                let buff_kind = match kind {
                    StealthKind::TakaSmokeBomb => crate::SimBuffKind::SayocKakuStealth,
                    StealthKind::KestrelCamouflage => crate::SimBuffKind::KestrelActiveCamo,
                    _ => crate::SimBuffKind::Stealth,
                };
                self.room.emit_sim_buff_applied(
                    crate::ActiveSimBuff {
                        instance: crate::ecs::world::sim_buff_instance(actor_id, buff_kind),
                        target: actor_id,
                        source: src_id,
                        kind: buff_kind,
                        remaining_seconds: rem,
                        stacks: 1,
                    },
                    self.events,
                );
                return;
            }
            kit.stealth_source = Some(source);
            kit.stealth_until = until;
            kit.stealth_grace_until = grace;
            kit.stealth_speed = speed;
        }
        let buff_kind = match kind {
            StealthKind::TakaSmokeBomb => crate::SimBuffKind::SayocKakuStealth,
            StealthKind::KestrelCamouflage => crate::SimBuffKind::KestrelActiveCamo,
            _ => crate::SimBuffKind::Stealth,
        };
        self.room.emit_sim_buff_applied(
            crate::ActiveSimBuff {
                instance: crate::ecs::world::sim_buff_instance(actor_id, buff_kind),
                target: actor_id,
                source: src_id,
                kind: buff_kind,
                remaining_seconds: dur as f32 / TICK_HZ as f32,
                stacks: 1,
            },
            self.events,
        );
        self.room.clear_attack_reveal(actor_id);
        self.room.entities.invalidate_target(actor_id, false);
    }

    pub(crate) fn knockback(
        &mut self,
        target_idx: usize,
        from: Position,
        distance: f32,
        wall_stun_sec: f32,
    ) -> bool {
        self.knockback_with_speed(target_idx, from, distance, wall_stun_sec, None)
    }

    /// Resolve the furthest walkable point along a short forced movement.
    /// Fourteen bisections give sub-millimetre precision for a ten-unit
    /// Knockout Punch, shared with Super Punch and its backstep.
    pub(crate) fn clip_motion(&self, start: Position, goal: Position) -> Position {
        use crate::heroes::kits::lerp_pos;
        self.trace_motion(start, 14, |t| lerp_pos(start, goal, t)).0
    }

    fn trace_motion(
        &self,
        start: Position,
        steps: u8,
        at: impl Fn(f32) -> Position,
    ) -> (Position, bool) {
        let goal = at(1.);
        if self.room.spell_motion_clear(start, goal) {
            return (goal, true);
        }
        let (mut lo, mut hi) = (0., 1.);
        for _ in 0..steps {
            let mid = (lo + hi) * 0.5;
            if self.room.spell_motion_clear(start, at(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (if lo > 0. { at(lo) } else { start }, false)
    }

    pub(crate) fn knockback_with_speed(
        &mut self,
        target_idx: usize,
        from: Position,
        distance: f32,
        wall_stun_sec: f32,
        speed: Option<f32>,
    ) -> bool {
        Knockback::push(distance, speed, wall_stun_sec).apply(self, target_idx, from)
    }

    pub(crate) fn pull_toward(&mut self, target_idx: usize, toward: Position, distance: f32) {
        self.pull_with_timing(target_idx, toward, distance, PullTiming::Default);
    }

    pub(crate) fn pull_with_timing(
        &mut self,
        target_idx: usize,
        toward: Position,
        distance: f32,
        timing: PullTiming,
    ) {
        if distance <= 0.0 || target_idx >= self.room.entities.len() {
            return;
        }
        if crate::heroes::kits::kit_spec(self.room.entities[target_idx].type_id)
            .is_some_and(|s| s.perk.unstoppable_cc_downgrade)
        {
            return;
        }
        let tpos = self.room.entities.position(target_idx);
        let next = tpos.advance(toward, distance);
        if self.room.spell_motion_clear(tpos, next) {
            self.supersede_flights(target_idx, Displacement::Superseded);
            self.room.place_spell_actor(target_idx, next, self.events);
            let moved_dist = tpos.dist(next);
            if moved_dist > 0.01 {
                let target_id = self.room.entities[target_idx].id;
                let (speed, duration) = match timing {
                    PullTiming::Speed(s) if s > 0. && s.is_finite() => (s, moved_dist / s),
                    PullTiming::Duration(t) if t > 0. && t.is_finite() => (moved_dist / t, t),
                    _ => ((moved_dist / 0.31).max(15.), 0.31),
                };
                self.emit_forced_move(
                    target_id,
                    crate::ForcedMoveKind::Pull,
                    tpos,
                    next,
                    speed,
                    0.,
                    duration,
                );
            }
        }
    }

    pub(crate) fn add_buff(
        &mut self,
        target_idx: usize,
        stat: BuffStatKind,
        amount: f32,
        duration_sec: f32,
    ) {
        self.add_buff_ticks(
            target_idx,
            stat,
            amount,
            seconds_to_ticks(duration_sec).max(1),
        );
    }

    pub(crate) fn add_decaying_buff(
        &mut self,
        target_idx: usize,
        stat: BuffStatKind,
        amount: f32,
        duration_sec: f32,
    ) {
        self.add_buff_internal(
            target_idx,
            stat,
            amount,
            seconds_to_ticks(duration_sec).max(1),
            true,
            None,
        );
    }

    pub(crate) fn add_named_speed(&mut self, kind: crate::SimBuffKind, amount: f32, seconds: f32) {
        self.add_buff_internal(
            self.caster,
            BuffStatKind::MoveSpeedFlat,
            amount,
            seconds_to_ticks(seconds).max(1),
            false,
            Some(kind),
        );
    }

    pub(crate) fn add_represented_buff(
        &mut self,
        target_idx: usize,
        stat: BuffStatKind,
        amount: f32,
        duration_sec: f32,
        represented_by: crate::SimBuffKind,
    ) {
        self.add_buff_internal(
            target_idx,
            stat,
            amount,
            seconds_to_ticks(duration_sec).max(1),
            false,
            Some(represented_by),
        );
    }

    pub(crate) fn add_buff_ticks(
        &mut self,
        target_idx: usize,
        stat: BuffStatKind,
        amount: f32,
        dur: u64,
    ) {
        self.add_buff_internal(target_idx, stat, amount, dur, false, None);
    }

    fn add_buff_internal(
        &mut self,
        target_idx: usize,
        stat: BuffStatKind,
        amount: f32,
        dur: u64,
        decaying: bool,
        represented_by: Option<crate::SimBuffKind>,
    ) {
        if dur == 0 || target_idx >= self.room.entities.len() {
            return;
        }
        let tick = self.tick;
        let until = tick + dur;
        let decay_start = decaying.then_some(tick);
        let k = self.kit_or_insert_at(target_idx);
        k.buffs.retain(|b| b.until > tick);
        // Refresh in-place only when an existing buff has the same stat, amount, and decay mode
        // so recurring small passives never extend the expiry of a larger temporary boost.
        if let Some(existing) = k.buffs.iter_mut().find(|b| {
            b.owner_mark.is_none()
                && b.represented_by == represented_by
                && b.stat == stat
                && b.amount.to_bits() == amount.to_bits()
                && b.decay_start.is_some() == decaying
        }) {
            existing.until = existing.until.max(until);
            existing.decay_start = decay_start;
            return;
        }
        // Drop strictly dominated entries of the same stat to keep the buffer compact.
        if !decaying {
            k.buffs.retain(|b| {
                b.owner_mark.is_some()
                    || b.represented_by != represented_by
                    || !(b.stat == stat && b.amount <= amount && b.until <= until)
            });
        }
        k.buffs.push(TimedBuff {
            stat,
            amount,
            until,
            owner_mark: None,
            represented_by,
            decay_start,
        });
    }

    pub(crate) fn bind_mark_stats(&mut self, mark: u8, stats: &[(BuffStatKind, f32)]) {
        self.bind_mark_stats_at(self.caster, mark, stats, None);
    }

    /// The recipient's mark owns both the visible effect and the movement curve.
    /// Varya and both Lyra grants run independently of flat speed equipment.
    pub(crate) fn add_decaying_speed_mark(
        &mut self,
        target: usize,
        mark: u8,
        amount: f32,
        duration_sec: f32,
    ) {
        if self.add_mark(target, mark, 1, 1, duration_sec) != 0 {
            self.bind_mark_stats_at(
                target,
                mark,
                &[(BuffStatKind::ActionSpeed, amount)],
                Some(self.tick),
            );
        }
    }

    fn bind_mark_stats_at(
        &mut self,
        target: usize,
        mark: u8,
        stats: &[(BuffStatKind, f32)],
        decay_start: Option<u64>,
    ) {
        let Some(kit) = self.kit_of_mut(target) else {
            return;
        };
        let Some(&MarkInstance { until, .. }) = kit.marks.get(&mark) else {
            return;
        };
        kit.buffs.retain(|b| b.owner_mark != Some(mark));
        kit.buffs
            .extend(stats.iter().map(|&(stat, amount)| TimedBuff {
                stat,
                amount,
                until,
                decay_start,
                owner_mark: Some(mark),
                represented_by: None,
            }));
    }

    pub(crate) fn clear_buff_stat(&mut self, target_idx: usize, stat: BuffStatKind) {
        if let Some(k) = self.room.entities.hero_kit_mut(target_idx) {
            k.buffs.retain(|b| b.stat != stat);
        }
    }

    /// Client-local `ActionSpeedBoost` (applied via `MAX()` outside `StatBlock[18]`, e.g.
    /// Catherine A Merciless Pursuit, Gwen B Skedaddle).
    pub(crate) fn add_action_speed_boost(
        &mut self,
        target_idx: usize,
        speed: f32,
        duration_sec: f32,
    ) {
        if speed > 0. {
            self.add_buff(target_idx, BuffStatKind::ActionSpeed, speed, duration_sec);
        }
    }

    pub(crate) fn add_mark(
        &mut self,
        target_idx: usize,
        mark: u8,
        add: u8,
        max: u8,
        duration_sec: f32,
    ) -> u8 {
        self.add_mark_ticks(
            target_idx,
            mark,
            add,
            max,
            seconds_to_ticks(duration_sec).max(1),
        )
    }

    /// A fresh application can have its own presentation even at the cap.
    /// Duration-only extensions continue to use add_mark with a zero delta.
    pub(crate) fn grant_mark_stack(&mut self, mark: u8, cap: u8, seconds: f32) -> u8 {
        let old = self.mark_stacks(self.caster, mark);
        let stacks = self.add_mark(self.caster, mark, 1, cap, seconds);
        if stacks > 0
            && stacks == old
            && let Some(kind) = super::mark_buff(mark)
        {
            let target = self.caster_id();
            self.events.push(
                crate::CombatEvent::BuffUpdated {
                    target,
                    instance: crate::ecs::world::sim_buff_instance(target, kind),
                    remaining_seconds: None,
                    stacks: Some(u32::from(stacks)),
                }
                .into(),
            );
        }
        stacks
    }

    pub(crate) fn add_mark_ticks(
        &mut self,
        target_idx: usize,
        mark: u8,
        add: u8,
        max: u8,
        dur: u64,
    ) -> u8 {
        self.add_mark_with_duration(target_idx, mark, add, max, dur, dur as f32 / TICK_HZ as f32)
    }

    /// An attack proc is a separate contact even when it shares the
    /// weapon's impact tick. Ignore marks applied outside a basic callback.
    pub(crate) fn reveal_on_hit_proc(&mut self, target: usize) {
        if self.basic_target == Some(target) && self.room.entities[target].kind == Kind::Hero {
            let team = self.room.entities[target].team;
            self.room.reveal_attacker_to_team(self.caster, team);
        }
    }

    /// Keep the client's unrounded duration when the simulation deadline
    /// must be quantized to a whole tick (e.g. Super Punch with Galactic Punch).
    pub(crate) fn add_mark_with_duration(
        &mut self,
        target_idx: usize,
        mark: u8,
        add: u8,
        max: u8,
        dur: u64,
        duration: f32,
    ) -> u8 {
        if target_idx >= self.room.entities.len() {
            return 0;
        }
        let buff_kind = super::mark_buff(mark);
        if buff_kind.is_some() && self.room.entities.hp(target_idx) <= 0.0 {
            return 0;
        }
        self.reveal_on_hit_proc(target_idx);
        let src_id = self.caster_id();
        let target = self.room.entities[target_idx].id;
        let until = self.tick + dur;
        let tick = self.tick;
        let k = self.kit_or_insert_at(target_idx);
        let entry = k.marks.entry(mark).or_insert(MarkInstance {
            stacks: 0,
            until,
            source_id: src_id,
        });
        let source_changed = buff_kind.is_some() && entry.source_id != src_id;
        if entry.until <= tick || source_changed {
            entry.stacks = 0;
        }
        let old = entry.stacks;
        entry.stacks = entry.stacks.saturating_add(add).min(max.max(1));
        entry.until = until;
        entry.source_id = src_id;
        let stacks = entry.stacks;
        if mark == marks::SPIN_UP {
            super::spin_up::change(target, old, stacks, self.events);
        }
        if let Some(kind) = buff_kind {
            if source_changed {
                self.room
                    .emit_sim_buff_removed(target, kind, false, self.events);
            }
            self.room.emit_sim_buff_applied(
                crate::ActiveSimBuff {
                    instance: crate::ecs::world::sim_buff_instance(target, kind),
                    target,
                    source: src_id,
                    kind,
                    remaining_seconds: duration,
                    stacks: u32::from(stacks),
                },
                self.events,
            );
        }
        stacks
    }

    pub(crate) fn mark_stacks(&self, target_idx: usize, mark: u8) -> u8 {
        if target_idx >= self.room.entities.len() {
            return 0;
        }
        let owner = super::mark_buff(mark).map(|_| self.caster_id());
        self.room.active_mark_stacks(target_idx, mark, owner)
    }

    pub(crate) fn end_primary_charge(&mut self) -> bool {
        use halcyon_data::EntityTemplate;
        let (control, windup, charged) =
            match EntityTemplate::from_raw(self.room.entities[self.caster].type_id) {
                Some(EntityTemplate::Ylva) => (
                    marks::YLVA_CHARGING,
                    marks::YLVA_WINDUP,
                    marks::YLVA_CHARGED,
                ),
                Some(EntityTemplate::Amael) => (
                    marks::AMAEL_CHARGE_CONTROL,
                    marks::AMAEL_CHARGING,
                    marks::AMAEL_CHARGED,
                ),
                _ => return false,
            };
        if self.consume_mark(self.caster, control) == 0 {
            return false;
        }
        self.consume_mark(self.caster, windup);
        self.consume_mark(self.caster, charged);
        self.room.finish_charge_cooldown(self.caster);
        self.clear_recast(AbilitySlot::A);
        true
    }

    pub(crate) fn consume_mark(&mut self, target_idx: usize, mark: u8) -> u8 {
        if target_idx >= self.room.entities.len() {
            return 0;
        }
        let stacks = self.mark_stacks(target_idx, mark);
        if stacks == 0 {
            return 0;
        }
        let kit = self.kit_or_insert_at(target_idx);
        kit.retain_marks(|id, _| id != mark);
        if let Some(kind) = super::mark_buff(mark) {
            let target = self.room.entities[target_idx].id;
            if mark == marks::SPIN_UP {
                super::spin_up::change(target, stacks, 0, self.events);
            }
            self.room
                .emit_sim_buff_removed(target, kind, false, self.events);
        }
        stacks
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn empower_next_attacks(
        &mut self,
        count: u8,
        bonus_dmg: f32,
        is_crystal: bool,
        stun_sec: f32,
        slow_pct: f32,
        slow_sec: f32,
        knockback: f32,
        duration_sec: f32,
    ) {
        let dur_ticks = seconds_to_ticks(duration_sec).max(1);
        let until = self.tick + dur_ticks;
        let caster_id = self.caster_id();
        let caster_type = self.caster_type();
        let stacks = count.max(1);
        {
            let k = self.kit_or_insert();
            k.empowered_attacks = stacks;
            k.empowered_until = until;
            k.empowered_bonus_damage = bonus_dmg;
            k.empowered_is_crystal = is_crystal;
            k.empowered_stun_sec = stun_sec;
            k.empowered_slow_pct = slow_pct;
            k.empowered_slow_sec = slow_sec;
            k.empowered_knockback = knockback;
        }
        let kind =
            if caster_type == halcyon_data::EntityTemplate::Glaive.as_raw() && knockback > 0.0 {
                Some(crate::SimBuffKind::GlaiveAfterburnEmpower)
            } else if caster_type == halcyon_data::EntityTemplate::Baron.as_raw() {
                Some(crate::SimBuffKind::BaronJumpJetsHaste)
            } else {
                None
            };
        if let Some(kind) = kind {
            self.room.emit_sim_buff_applied(
                crate::ActiveSimBuff {
                    instance: crate::ecs::world::sim_buff_instance(caster_id, kind),
                    target: caster_id,
                    source: caster_id,
                    kind,
                    remaining_seconds: dur_ticks as f32 / TICK_HZ as f32,
                    stacks: u32::from(stacks),
                },
                self.events,
            );
        }
    }

    pub(crate) fn reset_attack_cd(&mut self) {
        self.room
            .entities
            .combat_clock_mut(self.caster)
            .reset_attack(self.tick);
    }

    /// Cast, takedown and hero-specific events can already carry a timer
    /// change. Their callers must not also publish a generic adjustment.
    pub(crate) fn reset_slot_cd_for_event(&mut self, slot: AbilitySlot) {
        self.room.entities.cooldown_mut(self.caster)[slot.idx()] = self.tick;
    }

    pub(crate) fn reduce_slot_cd_for_event(&mut self, slot: AbilitySlot, seconds: f32) {
        self.cut_slot_ticks(slot, seconds_to_ticks(seconds));
    }

    pub(crate) fn cap_slot_cd(&mut self, slot: AbilitySlot, remaining: u64) {
        let ready = self.room.entities.cooldown(self.caster)[slot.idx()];
        self.shorten_slot_cd(slot, ready.saturating_sub(self.tick + remaining));
    }

    pub(crate) fn reset_slot_cd(&mut self, slot: AbilitySlot) {
        self.shorten_slot_cd(slot, u64::MAX);
    }

    pub(crate) fn reduce_slot_cd(&mut self, slot: AbilitySlot, seconds: f32) {
        self.shorten_slot_cd(slot, seconds_to_ticks(seconds));
    }

    fn cut_slot_ticks(&mut self, slot: AbilitySlot, ticks: u64) -> u64 {
        let ready = &mut self.room.entities.cooldown_mut(self.caster)[slot.idx()];
        let cut = ticks.min(ready.saturating_sub(self.tick));
        *ready = (*ready - cut).max(self.tick);
        cut
    }

    fn shorten_slot_cd(&mut self, slot: AbilitySlot, ticks: u64) {
        let cut = self.cut_slot_ticks(slot, ticks);
        if cut > 0 {
            self.after_impact(crate::HeroAbilityEvent::AbilityCooldownReduction {
                source: self.caster_id(),
                slot,
                seconds: cut as f32 / TICK_HZ as f32,
            });
        }
    }

    pub(crate) fn open_recast(
        &mut self,
        slot: AbilitySlot,
        stage: u8,
        target_id: u32,
        window_sec: f32,
    ) {
        self.open_recast_with_delay(slot, stage, target_id, window_sec, 0);
    }

    pub(crate) fn open_recast_with_delay(
        &mut self,
        slot: AbilitySlot,
        stage: u8,
        target_id: u32,
        window_sec: f32,
        ready_delay_ticks: u64,
    ) {
        let dur_ticks = seconds_to_ticks(window_sec).max(1);
        let until = self.tick + dur_ticks;
        let ready_at = self.tick + ready_delay_ticks;
        self.room.move_recast_cooldown(self.caster, slot, until);
        let caster_id = self.caster_id();
        let k = self.kit_or_insert();
        k.step_stage[slot.idx()] = stage;
        k.recast_until[slot.idx()] = until;
        k.recast_ready_at[slot.idx()] = ready_at;
        k.recast_target[slot.idx()] = target_id;
        self.events.push(
            crate::CombatEvent::AbilityOverrideChanged {
                source: caster_id,
                slot,
                stage,
                remaining_seconds: dur_ticks as f32 / TICK_HZ as f32,
            }
            .into(),
        );
    }

    pub(crate) fn clear_recast(&mut self, slot: AbilitySlot) {
        self.close_recast_at(slot, self.tick);
    }

    /// Consume the button now. A move can defer the start of its cooldown
    /// until landing even though another press must already be rejected.
    pub(crate) fn close_recast_at(&mut self, slot: AbilitySlot, cooldown_start: u64) {
        let tick = self.tick;
        if self.kit().is_some_and(|k| k.step_stage[slot.idx()] != 0) {
            self.room
                .move_recast_cooldown(self.caster, slot, cooldown_start);
        }
        let caster_id = self.caster_id();
        let had_active = if let Some(k) = self.kit_mut() {
            let active = k.step_stage[slot.idx()] != 0 || k.recast_until[slot.idx()] > tick;
            k.step_stage[slot.idx()] = 0;
            k.recast_until[slot.idx()] = 0;
            k.recast_ready_at[slot.idx()] = 0;
            k.recast_target[slot.idx()] = 0;
            active
        } else {
            false
        };
        if had_active {
            self.events.push(
                crate::CombatEvent::AbilityOverrideChanged {
                    source: caster_id,
                    slot,
                    stage: 0,
                    remaining_seconds: 0.0,
                }
                .into(),
            );
        }
    }

    pub(crate) fn start_rona_fortification(&mut self, rank: u8, strength: f32, duration: f32) {
        let layer = strength.max(0.0);
        let tick = self.tick;
        self.kit_or_insert().rona_whirlwind_fortification = Some(RonaWhirlwindFortification {
            rank,
            cooldown_seconds: None,
            amount: layer * 2.0,
            per_layer: layer,
            stacks: 2,
            next_layer_at: tick + TICK_HZ,
            tail_ticks: seconds_to_ticks(duration),
            expires_at: None,
        });
        self.room.entities.sync_shield_state(self.caster, tick);
        if self.room.is_aral_lane() {
            let after = self
                .room
                .entities
                .shield_state(self.caster)
                .fortified_health;
            self.announce_red_mist_layer(1, layer, after - layer);
            self.announce_red_mist_layer(2, layer, after);
        }
    }

    fn announce_red_mist_layer(&mut self, stacks: u32, amount: f32, after: f32) {
        self.events.push(
            crate::HeroAbilityEvent::RonaRedMistLayer {
                source: self.caster_id(),
                stacks,
                amount,
                after,
            }
            .into(),
        );
    }

    pub(crate) fn pulse_rona_fortification(&mut self, due: u64) {
        let tick = self.tick;
        if let Some(state) = self
            .kit_mut()
            .and_then(|k| k.rona_whirlwind_fortification.as_mut())
            && due >= state.next_layer_at
        {
            state.next_layer_at = due + TICK_HZ;
            state.amount += state.per_layer;
            state.stacks += 1;
            let (stacks, amount) = (state.stacks, state.per_layer);
            self.room.entities.sync_shield_state(self.caster, tick);
            if self.room.is_aral_lane() {
                let after = self
                    .room
                    .entities
                    .shield_state(self.caster)
                    .fortified_health;
                self.announce_red_mist_layer(stacks, amount, after);
            }
        }
    }

    pub(crate) fn finish_rona_whirlwind(&mut self) {
        self.clear_recast(AbilitySlot::C);
        let tick = self.tick;
        let cooldown = self
            .room
            .is_aral_lane()
            .then(|| crate::heroes::kits::red_mist::start_cooldown(self));
        if let Some(state) = self
            .kit_mut()
            .and_then(|k| k.rona_whirlwind_fortification.as_mut())
        {
            state.expires_at = Some(tick + state.tail_ticks);
            state.cooldown_seconds = cooldown;
        }
    }

    pub(crate) fn end_rona_whirlwind(&mut self) -> bool {
        let removed = self.pop_all_owned_effects(|effect| {
            matches!(
                effect.kind,
                KitEffectKind::GroundZone {
                    zone_kind: ZoneKind::RonaRedMist,
                    ..
                }
            )
        });
        let Some(effect) = removed.first() else {
            return false;
        };
        self.finish_rona_whirlwind();
        if self.room.is_aral_lane()
            && let KitEffectKind::GroundZone {
                next_tick, radius, ..
            } = effect.kind
        {
            crate::heroes::kits::red_mist::cancel(self, next_tick, radius);
        }
        true
    }

    /// Stop Skye's active Forward Barrage channel, clearing its pending shots.
    pub(crate) fn end_skye_barrage(&mut self) -> bool {
        if !self.room.finish_skye_barrage(self.caster) {
            return false;
        }
        self.clear_recast(AbilitySlot::A);
        true
    }

    pub(crate) fn swap_form(&mut self, new_form: u8) {
        let k = self.kit_or_insert();
        k.form = if new_form == 0xFF {
            u8::from(k.form == 0)
        } else {
            new_form
        };
    }

    pub(crate) fn resource(&self) -> f32 {
        self.room.kit_resource_value(self.caster)
    }

    pub(crate) fn resource_max(&self) -> f32 {
        self.room.kit_resource_max(self.caster)
    }

    pub(crate) fn add_resource(&mut self, delta: f32) {
        let max = self.resource_max();
        let cur = self.resource();
        let next = (cur + delta).clamp(0.0, max);
        let gain = if delta > 0.
            && self.caster_type() == halcyon_data::EntityTemplate::Blackfeather.as_raw()
        {
            delta
        } else {
            next - cur
        };
        self.room
            .set_kit_resource(self.caster, next, gain, self.events);
    }

    /// ARAL 04 #4349, #4438 and #4459 carry the full attack and
    /// on-damage rewards even with the meter already at 100.
    pub(crate) fn add_rona_bloodrage(&mut self, amount: f32) {
        let next = (self.resource() + amount).min(self.resource_max());
        if let Some(change) =
            self.room
                .update_kit_resource(self.caster, next, amount, crate::SecondaryOrigin::Effect)
        {
            self.after_impact(change);
        }
    }

    /// Red Mist exhaustion and Foesplitter both write an absolute zero.
    /// Ordinary gains and periodic spending use Bloodrage deltas instead.
    pub(crate) fn clear_rona_bloodrage(&mut self) {
        let remaining = self.resource();
        self.room.set_kit_resource(self.caster, 0., 0., self.events);
        self.events.push(
            crate::ProgressionEvent::SecondaryResource {
                origin: crate::SecondaryOrigin::Effect,
                id: self.caster_id(),
                current: 0.,
                max: self.resource_max(),
                delta: -remaining,
            }
            .into(),
        );
    }

    pub(crate) fn spend_resource(&mut self, amount: f32) -> bool {
        let cur = self.resource();
        if cur + 0.001 < amount {
            return false;
        }
        let next = (cur - amount).max(0.0);
        self.room
            .set_kit_resource(self.caster, next, next - cur, self.events);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_forced_move(
        &mut self,
        actor: u32,
        kind: crate::ForcedMoveKind,
        origin: Position,
        destination: Position,
        speed: f32,
        height: f32,
        duration_seconds: f32,
    ) {
        self.emit_motion(
            actor,
            kind,
            origin,
            destination,
            speed,
            height,
            duration_seconds,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_motion(
        &mut self,
        actor: u32,
        kind: crate::ForcedMoveKind,
        origin: Position,
        destination: Position,
        speed: f32,
        height: f32,
        duration_seconds: f32,
        landing_tick: Option<u64>,
    ) {
        let source = self.caster_id();
        let mut broke_dash = false;
        if let Some(index) = self.room.index(actor) {
            broke_dash = kind == crate::ForcedMoveKind::Knockback && self.break_dash(index);
            // A pull owns its target until the announced slide ends. A hero
            // walking out of it would leave the path every client draws.
            let slides = match kind {
                crate::ForcedMoveKind::Pull => true,
                // Both Fold and Blitz draw the whole push. A walk step can
                // otherwise replace the slide even in a replay checkpoint.
                crate::ForcedMoveKind::Knockback => {
                    self.room.entities[index].kind == Kind::Minion
                        || self.room.halcyon_fold_state().is_some()
                        || self.room.blitz_state().is_some()
                }
                _ => false,
            };
            let ticks = if slides {
                (duration_seconds * TICK_HZ as f32).ceil() as u64
            } else {
                0
            };
            self.room.replace_motion(index, ticks);
            if kind == crate::ForcedMoveKind::Dash {
                self.room.entities.combat_clock_mut(index).dashing_until =
                    landing_tick.unwrap_or_else(|| self.tick + seconds_to_ticks(duration_seconds));
            }
        }
        // Fearsome Shade starts fear and a knockback on the same impact.
        // Walking the victim during the slide would move it past the
        // announced landing before the client can start the flee route.
        if kind == crate::ForcedMoveKind::Knockback
            && let Some(index) = self.room.index(actor)
            && let Some(kit) = self.room.entities.hero_kit_mut(index)
            && kit.fear_until > self.tick
        {
            let landing = self.tick + seconds_to_ticks(duration_seconds);
            kit.forced_move_lock_until = kit.forced_move_lock_until.max(landing);
        }
        self.events.push(
            crate::CombatEvent::ForcedMove {
                actor,
                source,
                kind,
                origin,
                destination,
                speed,
                height,
                duration_seconds,
                lock: None,
            }
            .into(),
        );
        if broke_dash {
            self.report_broken_dash(actor, origin);
        }
    }

    /// Takes an unfinished dash away from an actor that is being knocked back.
    /// The old path may neither drag the actor along nor keep its order locked.
    fn break_dash(&mut self, index: usize) -> bool {
        let landing = self.room.entities.combat_clock(index).dashing_until;
        if landing <= self.tick {
            return false;
        }
        self.supersede_flights(index, Displacement::Interrupted);
        self.room.release_dash(index, landing);
        true
    }

    /// ff8a37e1 #9297..9299 and #23959..23961: this follows the knockback.
    fn report_broken_dash(&mut self, actor: u32, position: Position) {
        self.events.push(
            crate::CombatEvent::ForcedMoveInterrupted {
                actor,
                position,
                reason: crate::ForcedMoveInterruption::Knockback,
            }
            .into(),
        );
    }

    pub(crate) fn spawn_effect(&mut self, kind: KitEffectKind, position: Position, goal: Position) {
        if let KitEffectKind::TrapZone { end_tick, .. } = kind
            && self.caster_type() == halcyon_data::EntityTemplate::Ylva.as_raw()
        {
            self.spawn_child_effect(
                kind,
                position,
                goal,
                halcyon_data::CombatChildTemplate::YlvaTrap,
                self.tick,
                end_tick,
            );
            return;
        }
        self.spawn_effect_with_projectile(kind, position, goal, None);
    }

    pub(crate) fn spawn_child_effect(
        &mut self,
        kind: KitEffectKind,
        position: Position,
        goal: Position,
        template: halcyon_data::CombatChildTemplate,
        visible_from: u64,
        until: u64,
    ) {
        use halcyon_data::CombatChildTemplate::{YlvaShatteredFangTrap, YlvaTrap};
        let actor = (self.room.is_aral_lane()
            && matches!(template, YlvaTrap | YlvaShatteredFangTrap))
        .then(|| {
            let id = self.room.next_actor_id();
            self.room.next_id = id + 1;
            id
        });
        self.room.entities.spawn_spell(KitEffect {
            child: Some(super::ChildVisual {
                actor,
                cast_origin: if matches!(
                    template,
                    halcyon_data::CombatChildTemplate::RonaRupturedGround
                        | halcyon_data::CombatChildTemplate::GenericLocator
                        | halcyon_data::CombatChildTemplate::ArdanArena
                        | halcyon_data::CombatChildTemplate::SkaarfGoop
                ) {
                    goal
                } else {
                    self.caster_pos()
                },
                motion_heading: if matches!(
                    template,
                    halcyon_data::CombatChildTemplate::GenericLocator
                        | halcyon_data::CombatChildTemplate::YlvaShatteredFangTrap
                ) && position != goal
                {
                    Some((goal.y - position.y).atan2(goal.x - position.x))
                } else if matches!(
                    template,
                    halcyon_data::CombatChildTemplate::CelesteCore
                        | halcyon_data::CombatChildTemplate::GenericLocator
                ) || (template == YlvaTrap && actor.is_some())
                {
                    self.room.entities.status(self.caster).motion_heading
                } else {
                    None
                },
                template,
                visible_from,
                until,
            }),
            projectile: None,
            owner_id: self.caster_id(),
            team: self.caster_team(),
            position,
            goal,
            kind,
        });
    }

    pub(crate) fn spawn_effect_with_projectile(
        &mut self,
        kind: KitEffectKind,
        position: Position,
        goal: Position,
        definition: Option<crate::ProjectileDefinition>,
    ) {
        let owner_id = self.caster_id();
        let owner_type = self.caster_type();
        let team = self.caster_team();
        let (dx, dy) = dir_between(position, goal);
        let range = position.dist(goal);
        let projectile = match &kind {
            KitEffectKind::Projectile {
                ability_slot,
                speed_per_tick,
                impact,
                ..
            } => {
                // Caine and Varya repeat the 0416 aim in 040E, even
                // when the shot continues along the full ray.
                let destination = match *impact {
                    super::ProjectileImpact::CaineTripleTap { aim, .. }
                    | super::ProjectileImpact::CaineExecution { aim, .. }
                    | super::ProjectileImpact::VaryaSpear { aim, .. } => aim,
                    _ => goal,
                };
                let slot = super::slot_from_idx(*ability_slot);
                let id = self.room.launch_ability_projectile(
                    owner_id,
                    slot,
                    crate::CastTarget::Point(destination),
                    self.events,
                );
                // Kestrel C is a global instant ray node rather than a 0x040F projectile.
                if !(owner_type == halcyon_data::EntityTemplate::Kestrel.as_raw()
                    && slot == AbilitySlot::C)
                {
                    self.events.push(
                        crate::CombatEvent::ProjectileSpawned {
                            projectile: id,
                            source: owner_id,
                            slot: Some(slot),
                            origin_actor: None,
                            def_override: definition,
                            kind: if let super::ProjectileImpact::CelesteSolarStar {
                                origin,
                                direction,
                                lane,
                                ..
                            } = *impact
                            {
                                crate::ProjectileLaunchKind::SolarStorm {
                                    origin,
                                    direction,
                                    lane,
                                }
                            } else if matches!(
                                definition,
                                Some(
                                    crate::ProjectileDefinition::AnkaDagger
                                        | crate::ProjectileDefinition::KineticPlasma
                                        | crate::ProjectileDefinition::KineticChargedPlasma
                                        | crate::ProjectileDefinition::SilvernailBolt
                                        | crate::ProjectileDefinition::BaptisteBadMojo
                                        | crate::ProjectileDefinition::BaptisteBadMojoEmpowered
                                        | crate::ProjectileDefinition::CaineTripleTap
                                        | crate::ProjectileDefinition::CaineExecution
                                        | crate::ProjectileDefinition::VaryaSpear
                                )
                            ) {
                                crate::ProjectileLaunchKind::Point {
                                    destination,
                                    radius: 0.0,
                                }
                            } else {
                                crate::ProjectileLaunchKind::Directed {
                                    origin: position,
                                    direction: [dx, dy],
                                    speed: *speed_per_tick * TICK_HZ as f32,
                                    range,
                                }
                            },
                        }
                        .into(),
                    );
                }
                Some(id)
            }
            KitEffectKind::KestrelGlimmerArrow {
                speed_per_tick,
                dir,
                ..
            } => {
                let id = self.room.launch_ability_projectile(
                    owner_id,
                    AbilitySlot::A,
                    crate::CastTarget::Point(goal),
                    self.events,
                );
                self.events.push(
                    crate::CombatEvent::ProjectileSpawned {
                        projectile: id,
                        source: owner_id,
                        slot: Some(AbilitySlot::A),
                        origin_actor: None,
                        def_override: None,
                        kind: crate::ProjectileLaunchKind::Directed {
                            origin: position,
                            direction: *dir,
                            speed: *speed_per_tick * TICK_HZ as f32,
                            range,
                        },
                    }
                    .into(),
                );
                Some(id)
            }
            KitEffectKind::PhinnHook { speed_per_tick, .. } => {
                let id = self.room.launch_ability_projectile(
                    owner_id,
                    AbilitySlot::C,
                    crate::CastTarget::Point(goal),
                    self.events,
                );
                self.events.push(
                    crate::CombatEvent::ProjectileSpawned {
                        projectile: id,
                        source: owner_id,
                        slot: Some(AbilitySlot::C),
                        origin_actor: None,
                        def_override: Some(crate::ProjectileDefinition::PhinnForcedAccord),
                        kind: crate::ProjectileLaunchKind::Directed {
                            origin: position,
                            direction: [dx, dy],
                            speed: *speed_per_tick * TICK_HZ as f32,
                            range,
                        },
                    }
                    .into(),
                );
                Some(id)
            }
            KitEffectKind::DelayedBlast {
                ability_slot,
                radius,
                ..
            } if definition.is_some()
                || (owner_type == halcyon_data::EntityTemplate::Baron.as_raw()
                    && super::slot_from_idx(*ability_slot) == AbilitySlot::A) =>
            {
                let slot = super::slot_from_idx(*ability_slot);
                let id = self.room.launch_ability_projectile(
                    owner_id,
                    slot,
                    crate::CastTarget::Point(position),
                    self.events,
                );
                self.events.push(
                    crate::CombatEvent::ProjectileSpawned {
                        projectile: id,
                        source: owner_id,
                        slot: Some(slot),
                        origin_actor: None,
                        def_override: definition,
                        kind: crate::ProjectileLaunchKind::Point {
                            destination: position,
                            radius: *radius,
                        },
                    }
                    .into(),
                );
                Some(id)
            }
            KitEffectKind::DashMotion { ability_slot, .. }
                if owner_type == halcyon_data::EntityTemplate::Glaive.as_raw()
                    && super::slot_from_idx(*ability_slot) == AbilitySlot::A =>
            {
                let id = self.room.launch_ability_projectile(
                    owner_id,
                    AbilitySlot::A,
                    crate::CastTarget::Point(goal),
                    self.events,
                );
                self.events.push(
                    crate::CombatEvent::ProjectileSpawned {
                        projectile: id,
                        source: owner_id,
                        slot: Some(AbilitySlot::A),
                        origin_actor: None,
                        def_override: None,
                        kind: crate::ProjectileLaunchKind::Tracked { target: owner_id },
                    }
                    .into(),
                );
                Some(id)
            }
            _ => None,
        };
        self.room.entities.spawn_spell(KitEffect {
            child: None,
            projectile,
            owner_id,
            team,
            position,
            goal,
            kind,
        });
    }

    pub(crate) fn launch_homing(
        &mut self,
        target_idx: usize,
        origin_idx: Option<usize>,
        slot: Option<AbilitySlot>,
        definition: crate::ProjectileDefinition,
        speed: f32,
        impact: super::HomingImpact,
    ) {
        let source = self.caster_id();
        let target = self.room.entities[target_idx].id;
        let projectile = match slot {
            Some(slot) => self.room.launch_ability_projectile(
                source,
                slot,
                CastTarget::Entity(target),
                self.events,
            ),
            None => self.room.next_hero_projectile(),
        };
        self.events.push(
            crate::CombatEvent::ProjectileSpawned {
                projectile,
                source,
                slot,
                origin_actor: origin_idx.map(|idx| self.room.entities[idx].id),
                def_override: Some(definition),
                kind: crate::ProjectileLaunchKind::Tracked { target },
            }
            .into(),
        );
        self.room.entities.spawn_spell(KitEffect {
            child: None,
            projectile: Some(projectile),
            owner_id: source,
            team: self.caster_team(),
            position: self
                .room
                .entities
                .position(origin_idx.unwrap_or(self.caster)),
            goal: self.room.entities.position(target_idx),
            kind: KitEffectKind::Homing {
                target,
                speed_per_tick: speed / TICK_HZ as f32,
                impact,
            },
        });
    }

    /// Moves `actor_idx` to `dest` if `spell_motion_clear` succeeds, returning whether moved.
    pub(crate) fn move_actor(&mut self, actor_idx: usize, dest: Position) -> bool {
        let origin = self.room.entities.position(actor_idx);
        if self.room.spell_motion_clear(origin, dest) {
            self.room.place_spell_actor(actor_idx, dest, self.events);
            true
        } else {
            false
        }
    }

    /// Moves the caster to `dest` if `spell_motion_clear` succeeds and emits a default `Dash`
    /// `CombatEvent::ForcedMove`, returning whether moved.
    pub(crate) fn move_self(&mut self, dest: Position) -> bool {
        self.move_self_forced(dest, crate::ForcedMoveKind::Dash, 16.0, 0.0)
    }

    pub(crate) fn attach_dash_projectile(&mut self, kind: crate::DashProjectile, origin: Position) {
        self.events.push(
            crate::HeroAbilityEvent::DashProjectile {
                source: self.caster_id(),
                kind,
                origin,
            }
            .into(),
        );
    }

    /// Moves the caster to `dest` and emits `CombatEvent::ForcedMove` with real origin and landing.
    pub(crate) fn move_self_forced(
        &mut self,
        dest: Position,
        kind: crate::ForcedMoveKind,
        speed: f32,
        height: f32,
    ) -> bool {
        let origin = self.caster_pos();
        if !self.room.bulwark_blocks_leap(self.caster, dest) && self.move_actor(self.caster, dest) {
            let destination = self.caster_pos();
            if destination != origin {
                let dist = origin.dist(destination);
                let dur = (dist / speed.max(1.0)).max(0.05);
                let lock_ticks = seconds_to_ticks(dur).max(2);
                let until = self.tick + lock_ticks;
                let k = self.kit_or_insert();
                k.forced_move_lock_until = k.forced_move_lock_until.max(until);
                self.supersede_flights(self.caster, Displacement::Superseded);
                self.emit_forced_move(
                    self.caster_id(),
                    kind,
                    origin,
                    destination,
                    speed,
                    height,
                    dur,
                );
            }
            true
        } else {
            false
        }
    }

    /// Stops an actor's older flights from dragging it back to their own path.
    pub(super) fn supersede_flights(&mut self, actor_idx: usize, reason: Displacement) {
        let owner_id = self.room.entities[actor_idx].id;
        // Twister owns its movement and contacts in a native spell. Once
        // displaced, Karas no longer traverses that path or hits along it.
        self.room
            .entities
            .remove_spell::<crate::heroes::native::twister::Dash>(|dash| dash.source == owner_id);
        let ecs = &mut self.room.entities.ecs;
        for mut effect in ecs.query::<&mut KitEffect>().iter_mut(ecs) {
            if effect.owner_id != owner_id {
                continue;
            }
            match &mut effect.kind {
                KitEffectKind::FixedDash(flight) => flight.supersede(reason),
                KitEffectKind::DashMotion { superseded, .. } => *superseded = true,
                _ => {}
            }
        }
    }

    /// Collects ECS handles of active [`KitEffect`]s owned by the caster matching `pred`.
    pub(crate) fn owned_effect_handles(
        &mut self,
        mut pred: impl FnMut(&KitEffect) -> bool,
    ) -> Vec<bevy_ecs::entity::Entity> {
        let owner_id = self.caster_id();
        self.room
            .entities
            .ecs
            .query::<(bevy_ecs::entity::Entity, &KitEffect)>()
            .iter(&self.room.entities.ecs)
            .filter_map(|(eh, eff)| (eff.owner_id == owner_id && pred(eff)).then_some(eh))
            .collect()
    }

    /// Despawns active [`KitEffect`]s owned by the caster matching `pred`, returning removed count.
    pub(crate) fn remove_owned_effects(&mut self, pred: impl FnMut(&KitEffect) -> bool) -> usize {
        let handles = self.owned_effect_handles(pred);
        let removed = handles.len();
        for eh in handles {
            self.room.entities.remove_spell_handle::<KitEffect>(eh);
        }
        removed
    }

    /// Finds and despawns the first active [`KitEffect`] owned by the caster matching `pred`.
    #[allow(dead_code)]
    pub(crate) fn pop_owned_effect(
        &mut self,
        mut pred: impl FnMut(&KitEffect) -> bool,
    ) -> Option<KitEffect> {
        let owner_id = self.caster_id();
        let found = self
            .room
            .entities
            .ecs
            .query::<(bevy_ecs::entity::Entity, &KitEffect)>()
            .iter(&self.room.entities.ecs)
            .find(|&(_, eff)| eff.owner_id == owner_id && pred(eff))
            .map(|(eh, eff)| (eh, eff.clone()));
        if let Some((eh, eff)) = found {
            self.room.entities.remove_spell_handle::<KitEffect>(eh);
            Some(eff)
        } else {
            None
        }
    }

    /// Finds and despawns all active [`KitEffect`]s owned by the caster matching `pred`.
    #[allow(dead_code)]
    pub(crate) fn pop_all_owned_effects(
        &mut self,
        mut pred: impl FnMut(&KitEffect) -> bool,
    ) -> Vec<KitEffect> {
        let owner_id = self.caster_id();
        let found: Vec<_> = self
            .room
            .entities
            .ecs
            .query::<(bevy_ecs::entity::Entity, &KitEffect)>()
            .iter(&self.room.entities.ecs)
            .filter(|&(_, eff)| eff.owner_id == owner_id && pred(eff))
            .map(|(eh, eff)| (eh, eff.clone()))
            .collect();
        let mut out = Vec::with_capacity(found.len());
        for (eh, eff) in found {
            self.room.entities.remove_spell_handle::<KitEffect>(eh);
            out.push(eff);
        }
        out
    }

    /// Resolve a preselected wave before opponents and structures. Preserve
    /// the simulation order within each class, including staggered waves.
    pub(crate) fn units_before_heroes(&self, victims: &mut [usize]) {
        victims.sort_by_key(|&i| match self.room.entities[i].kind {
            Kind::Minion | Kind::Neutral => 0,
            Kind::Hero => 1,
            _ => 2,
        });
    }

    pub(crate) fn enemies_in_radius(
        &self,
        center: Position,
        radius: f32,
        heroes_only: bool,
    ) -> Vec<usize> {
        self.enemies_in_range_of(center, heroes_only, |_| radius)
    }

    pub(crate) fn enemies_in_range_of(
        &self,
        center: Position,
        heroes_only: bool,
        reach: impl Fn(&crate::Entity) -> f32,
    ) -> Vec<usize> {
        let team = self.caster_team();
        self.room
            .entities
            .iter()
            .enumerate()
            .filter_map(|(j, e)| {
                let valid_kind = if heroes_only {
                    e.kind == Kind::Hero
                } else {
                    matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                };
                (e.team != team
                    && self.room.entities.hp(j) > 0.0
                    && valid_kind
                    && self.room.entities.position(j).dist(center) <= reach(e))
                .then_some(j)
            })
            .collect()
    }

    /// Ally waves in ARAL 02 #9354..60 and #17472..74 visit heroes in
    /// descending actor order, then units in their original traversal.
    pub(crate) fn heroes_first_descending(&self, allies: &mut [usize]) {
        allies.sort_by_key(|&i| {
            std::cmp::Reverse(match self.room.entities[i].kind {
                Kind::Hero => self.room.entities[i].id,
                _ => 0,
            })
        });
    }

    pub(crate) fn allies_in_radius(
        &self,
        center: Position,
        radius: f32,
        include_self: bool,
        heroes_only: bool,
    ) -> Vec<usize> {
        let team = self.caster_team();
        self.room
            .entities
            .iter()
            .enumerate()
            .filter_map(|(j, e)| {
                if e.team != team
                    || self.room.entities.hp(j) <= 0.0
                    || (!include_self && j == self.caster)
                {
                    return None;
                }
                let valid_kind = if heroes_only {
                    e.kind == Kind::Hero
                } else {
                    matches!(e.kind, Kind::Hero | Kind::Minion)
                };
                (valid_kind && self.room.entities.position(j).dist(center) <= radius).then_some(j)
            })
            .collect()
    }
}

/// Scoped ability variable evaluator bound to one `(ability_id, rank)` pair.
#[allow(dead_code)]
pub(crate) struct AbilityVars<'ctx, 'a, 'w> {
    ctx: &'ctx HeroKitContext<'a, 'w>,
    ability_id: &'static str,
    rank: u8,
}

#[allow(dead_code)]
impl AbilityVars<'_, '_, '_> {
    /// Resolve an unscaled rank curve without duplicating it in the kit.
    /// Worlds with a partial book (or no book) use the shipped CE row.
    pub(crate) fn ranked(&self, name: &'static str) -> f32 {
        let hero = self.ctx.caster_type();
        if let Some(book) = &self.ctx.room.abilities.hero_kits
            && let Some(loaded) = book.hero_by_type(hero)
            && let Some(ability) = loaded.abilities.get(self.ability_id)
            && let Some(row) = ability.variable(name)
        {
            return row.eval(self.rank, ability.max_rank, self.ctx.eval_inputs(), false);
        }
        let spec = crate::heroes::kits::kit_spec(hero).expect("registered caster");
        let ranks = halcyon_data::GameData::builtin()
            .ability(spec.hero_id, self.ability_id)
            .and_then(|ability| ability.variable(name))
            .and_then(|row| row.ranks.as_deref())
            .filter(|ranks| !ranks.is_empty())
            .unwrap_or_else(|| panic!("missing embedded curve {} {name}", self.ability_id));
        ranks[usize::from(self.rank.saturating_sub(1)).min(ranks.len() - 1)]
    }

    /// Accept fractional Hertz. Only missing or invalid rows use the
    /// fallback floor. The scheduler rounds the resulting interval to ticks.
    pub(crate) fn frequency(&self, name: &'static str, fallback: f32) -> f32 {
        self.ctx.effect_measure(
            self.ability_id,
            self.rank,
            ValueSpec::var(name, [fallback; 5]),
            1.,
        )
    }

    pub(crate) fn var(&self, name: &'static str, ranks: [f32; 5]) -> f32 {
        self.ctx.var(self.ability_id, self.rank, name, ranks)
    }

    pub(crate) fn var3(&self, name: &'static str, ranks: [f32; 3]) -> f32 {
        self.ctx.var3(self.ability_id, self.rank, name, ranks)
    }

    pub(crate) fn var_cp(&self, name: &'static str, ranks: [f32; 5], cp: f32) -> f32 {
        self.var_scaled(name, ranks, cp, 0.0, 0.0, 0.0)
    }

    pub(crate) fn var3_cp(&self, name: &'static str, ranks: [f32; 3], cp: f32) -> f32 {
        self.ctx.eval_var(
            self.ability_id,
            self.rank,
            ValueSpec::var3_scaled(name, ranks, cp),
        )
    }

    pub(crate) fn var_wp(&self, name: &'static str, ranks: [f32; 5], wp: f32) -> f32 {
        self.var_scaled(name, ranks, 0.0, wp, 0.0, 0.0)
    }

    pub(crate) fn var_scaled(
        &self,
        name: &'static str,
        ranks: [f32; 5],
        cp: f32,
        wp: f32,
        bwp: f32,
        bhp: f32,
    ) -> f32 {
        self.ctx.eval_var(
            self.ability_id,
            self.rank,
            ValueSpec::var_scaled(name, ranks, cp, wp, bwp, bhp),
        )
    }

    pub(crate) fn dmg(&self, idx: u8, ranks: [f32; 5], cp: f32, wp: f32, bwp: f32) -> f32 {
        self.ctx
            .dmg(self.ability_id, self.rank, idx, ranks, (cp, wp, bwp))
    }

    pub(crate) fn dmg3(&self, idx: u8, ranks: [f32; 3], cp: f32, wp: f32, bwp: f32) -> f32 {
        self.ctx
            .dmg3(self.ability_id, self.rank, idx, ranks, (cp, wp, bwp))
    }

    pub(crate) fn dmg_cp(&self, idx: u8, ranks: [f32; 5], cp: f32) -> f32 {
        self.dmg(idx, ranks, cp, 0.0, 0.0)
    }

    pub(crate) fn dmg3_cp(&self, idx: u8, ranks: [f32; 3], cp: f32) -> f32 {
        self.dmg3(idx, ranks, cp, 0.0, 0.0)
    }

    pub(crate) fn dmg_wp(&self, idx: u8, ranks: [f32; 5], wp: f32) -> f32 {
        self.dmg(idx, ranks, 0.0, wp, 0.0)
    }

    pub(crate) fn dmg3_wp(&self, idx: u8, ranks: [f32; 3], wp: f32) -> f32 {
        self.dmg3(idx, ranks, 0.0, wp, 0.0)
    }
}

impl Room<'_> {
    pub(crate) fn hero_kit_enabled(&self) -> bool {
        self.abilities.hero_kits.is_some()
    }

    pub fn enable_builtin_hero_kits(&mut self) {
        let book = std::sync::Arc::make_mut(&mut self.abilities);
        if book.hero_kits.is_none() {
            book.hero_kits = Some(HeroKitBook::builtin());
        }
    }

    /// Read-only callers and the cast planner resolve the same action.
    pub(crate) fn active_ability_spec(
        &self,
        caster_idx: usize,
        slot: AbilitySlot,
    ) -> Option<&'static AbilityKitSpec> {
        let spec = crate::heroes::kits::kit_spec(self.entities[caster_idx].type_id)?;
        Some(self.resolve_kit_action(caster_idx, slot, spec)?.1)
    }

    pub(crate) fn set_kit_resource(
        &mut self,
        i: usize,
        next: f32,
        delta: f32,
        events: &mut Vec<Event>,
    ) {
        if let Some(change) =
            self.update_kit_resource(i, next, delta, crate::SecondaryOrigin::Effect)
        {
            events.push(change.into());
        }
    }

    /// A basic attack can place its reward directly after the weapon hit
    /// even if an equipment proc already appended another contact.
    fn update_kit_resource(
        &mut self,
        i: usize,
        next: f32,
        delta: f32,
        origin: crate::SecondaryOrigin,
    ) -> Option<crate::ProgressionEvent> {
        if self.uses_blood_for_blood_meter(i) {
            return None;
        }
        let k = self.entities.hero_kit_or_insert(i);
        k.resource = next;
        k.resource_initialized = true;
        if delta == 0. {
            return None;
        }
        let type_id = self.entities[i].type_id;
        let id = self.entities[i].id;
        if type_id == halcyon_data::EntityTemplate::Rona.as_raw() {
            Some(crate::ProgressionEvent::Bloodrage { id, delta })
        } else if crate::heroes::kits::kit_spec(type_id)
            .is_some_and(|spec| !matches!(spec.resource, ResourceKind::Energy | ResourceKind::None))
        {
            Some(crate::ProgressionEvent::SecondaryResource {
                id,
                origin,
                current: next,
                max: self.kit_resource_max(i),
                delta,
            })
        } else {
            None
        }
    }

    pub(crate) fn reset_secondary_resource_on_respawn(
        &mut self,
        i: usize,
        events: &mut Vec<Event>,
    ) {
        if !self.hero_kit_enabled() {
            return;
        }
        let Some(spec) = crate::heroes::kits::kit_spec(self.entities[i].type_id) else {
            return;
        };
        if matches!(spec.resource, ResourceKind::Energy | ResourceKind::None) {
            return;
        }
        let prev = self.kit_resource_value(i);
        let max = self.kit_resource_max(i);
        let target = if spec.resource == ResourceKind::Stamina {
            max
        } else {
            spec.resource_initial.min(max)
        };
        let delta = target - prev;
        self.set_kit_resource(i, target, delta, events);
    }

    pub(crate) fn kit_resource_max(&self, i: usize) -> f32 {
        if self.uses_blood_for_blood_meter(i) {
            return self.blood_for_blood_meter(i).1;
        }
        let e = &self.entities[i];
        let max_energy = self.entities.max_energy(i);
        let Some(spec) = crate::heroes::kits::kit_spec(e.type_id) else {
            return max_energy;
        };
        if spec.resource == ResourceKind::Energy {
            return max_energy;
        }
        let talent_bonus = self
            .entities
            .hero_kit(i)
            .and_then(|k| k.talent.as_ref())
            .map_or(0.0, |t| {
                let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
                talents::talent_passive_stats(t, e.item_stats.crystal, e.stats.weapon, loaded)
                    .max_resource_bonus
            });
        // Both stamina heroes have zero innate energy in their 03F3.
        // Use the same equipment layer as hero_stat_layers, including
        // worlds that give test heroes a nonzero base energy pool.
        let levels = f32::from(self.entities.level(i).clamp(1, 12) - 1);
        let bonus_energy = (max_energy - (e.stats.energy + levels * e.stats.growth.energy)).max(0.);
        spec.resource_max + bonus_energy * spec.resource_energy_conversion.0 + talent_bonus
    }

    pub(crate) fn kit_resource_value(&self, i: usize) -> f32 {
        if self.uses_blood_for_blood_meter(i) {
            return self.blood_for_blood_meter(i).0;
        }
        let e = &self.entities[i];
        let energy = self.entities.energy(i);
        let Some(spec) = crate::heroes::kits::kit_spec(e.type_id) else {
            return energy;
        };
        if spec.resource == ResourceKind::Energy {
            return energy;
        }
        match self.entities.hero_kit(i) {
            Some(k) if k.resource_initialized => k.resource,
            _ => spec.resource_initial,
        }
    }

    pub(crate) fn kit_can_learn(&self, i: usize, slot: AbilitySlot) -> bool {
        if !self.hero_kit_enabled() {
            return false;
        }
        let e = &self.entities[i];
        let Some(spec) = crate::heroes::kits::kit_spec(e.type_id) else {
            return false;
        };
        let prog = self.entities.progression(i);
        let rank = prog.ability_ranks[slot.idx()];
        let max_rank = self.active_ability_spec(i, slot).map_or(
            if slot == AbilitySlot::C {
                spec.ult_max_rank
            } else {
                5
            },
            |ab| {
                if slot == AbilitySlot::C {
                    ab.max_rank.min(spec.ult_max_rank)
                } else {
                    ab.max_rank.min(5)
                }
            },
        );
        if prog.skill_points == 0 || rank >= max_rank {
            return false;
        }
        let needed = if slot == AbilitySlot::C {
            if spec.ult_from_level_one {
                1 + 2 * rank
            } else {
                6 + 3 * rank
            }
        } else {
            self.basic_rank_level(rank)
        };
        prog.level >= needed
    }

    pub(crate) fn valid_spell_landing(&self, goal: Position) -> bool {
        self.native_navigation
            .as_ref()
            .map_or_else(|| self.layout.walkable(goal), |map| map.has_ground(goal))
    }

    pub(crate) fn project_spell_landing(&self, goal: Position) -> Option<Position> {
        if self.valid_spell_landing(goal) {
            Some(goal)
        } else {
            self.native_navigation.as_ref()?.project_within(goal, 3.0)
        }
    }

    /// Only a complete AAA is Fleeting Song. Before the third note the active
    /// ability also resolves to the primary C, so the spec flag alone is not enough.
    pub(crate) fn fleeting_song_prepared(&self, i: usize) -> bool {
        self.entities[i].type_id == halcyon_data::EntityTemplate::Viola.as_raw()
            && self.hero_kit_enabled()
            && self.entities.hero_kit(i).is_some_and(|k| {
                k.musical_note_count == 3
                    && k.musical_notes == [Some(super::MusicalNote::Harmony); 3]
                    && self.tick >= k.sleep_until
                    && self.tick >= k.fear_until
                    && self.tick >= k.taunt_until
            })
    }

    /// Power Ballad consumes all three notes on release, sometimes in the
    /// same tick as the cast. Use the same ability as the combat evaluator.
    pub fn viola_song_selector(&self, actor: u32) -> Option<u8> {
        let i = self.index(actor)?;
        let template = self.entities[i].type_id;
        if template != halcyon_data::EntityTemplate::Viola.as_raw()
            || self.entities.hero_kit(i)?.musical_note_count < 3
        {
            return None;
        }
        let song = self.active_ability_spec(i, AbilitySlot::C)?;
        halcyon_data::lookup_hero_ability_slots_by_raw(template)?.index_of(song.ability_id)
    }

    /// Varya uses the quick Stormforged Spear animation during Arc Recursion
    /// and for the short window after a dash. Snapshot it at cast start.
    pub fn varya_quick_spear_ready(&self, actor_id: u32) -> bool {
        self.index(actor_id)
            .is_some_and(|i| self.varya_quick_spear_at(i))
    }

    fn varya_quick_spear_at(&self, i: usize) -> bool {
        self.entities[i].type_id == halcyon_data::EntityTemplate::Varya.as_raw()
            && self.entities.hero_kit(i).is_some_and(|kit| {
                self.tick < kit.timers[1]
                    || kit.step_stage[1] > 0 && self.tick < kit.recast_until[1]
            })
    }

    #[cfg(test)]
    pub(crate) fn kit_execute_release(
        &mut self,
        i: usize,
        slot: AbilitySlot,
        rank: u8,
        target: CastTarget,
        events: &mut Vec<Event>,
    ) -> Result<(), &'static str> {
        let ab = self
            .active_ability_spec(i, slot)
            .ok_or("ability unavailable")?;
        let spec =
            crate::heroes::kits::kit_spec(self.entities[i].type_id).ok_or("ability unavailable")?;
        let mut ctx = HeroKitContext::new(self, events, i);
        ctx.execute_bound_ability(ab, spec, slot, rank, target)
    }

    /// Combat, including abilities that scale with bonus WP, sees the map's
    /// base-only percentage as extra WP. Keep it separate for the three
    /// 0x03F3 layers so equipment and reconnects never apply it twice.
    pub(crate) fn kit_bonus_stats(&self, i: usize) -> KitStatBonus {
        let mut bonus = self.hero_effect_bonuses(i);
        let hero = &self.entities[i];
        let pct = self.solo_rise_weapon_pct(hero);
        if pct > 0.0 {
            bonus.weapon_flat += hero.base_weapon() * pct;
        }
        bonus
    }

    /// Aggregate active temporary buffs, passive skill bonuses, and talent stats on entity `i`.
    pub(crate) fn hero_effect_bonuses(&self, i: usize) -> KitStatBonus {
        let mut b = KitStatBonus::default();
        let e = &self.entities[i];
        let kit = self.entities.hero_kit(i);
        if e.type_id == halcyon_data::EntityTemplate::Glaive.as_raw()
            && kit.is_some_and(|k| {
                k.empowered_knockback > 0.
                    && k.empowered_attacks > 0
                    && self.tick < k.empowered_until
            })
        {
            // BonusBasicAttackRange and SpeedBoostStrength both end with
            // this attack. Other sources of range or speed stay intact.
            b.attack_range += halcyon_data::ability_profiles::GLAIVE_AFTERBURN_RANGE_BONUS;
            b.move_speed_flat += 0.55;
        }
        if let Some(mark) = kit
            .and_then(|k| k.marks.get(&marks::SPIN_UP))
            .filter(|mark| self.tick < mark.until)
        {
            let stacks = f32::from(mark.stacks);
            let speed_per_stack = kit
                .and_then(|k| k.talent.as_ref())
                .filter(|talent| {
                    find_talent(&talent.id)
                        .is_some_and(|spec| spec.special == TalentSpecial::SawSpinUpSpeedNotSlow)
                })
                .and_then(|talent| {
                    talents::eval_talent_mod(
                        &talent.id,
                        "SPEED_BOOST_PER_STACK",
                        talent.level,
                        0.0,
                        0.0,
                        self.abilities.hero_kits.as_ref().map(|book| &book.talents),
                    )
                })
                .unwrap_or(crate::SPIN_UP_MOVE_SPEED);
            b.attack_speed += stacks * crate::SPIN_UP_ATTACK_SPEED;
            b.move_speed_flat += stacks * speed_per_stack;
        }
        if let Some(kit) = kit
            && kit
                .marks
                .get(&marks::SAW_ROADIE)
                .is_some_and(|m| self.tick < m.until)
        {
            b.move_speed_flat += kit.values[1];
            b.attack_range += 2.4 - e.stats.range;
        }
        if let Some(kit) = kit
            && kit
                .marks
                .get(&marks::YLVA_CHARGING)
                .is_some_and(|m| self.tick < m.until)
        {
            b.move_speed_pct -= kit.values[2];
        }
        if e.type_id == halcyon_data::EntityTemplate::Idris.as_raw()
            && kit
                .is_some_and(|k| self.tick < k.timers[crate::heroes::native::chakram::POST_ABILITY])
        {
            b.attack_range += halcyon_data::ability_profiles::IDRIS_POST_ABILITY_RANGE;
        }
        if self.idris_unlocked_paths_index(i).1 {
            // Idris CP path (or Talent_Idris_PathOfTheSeeker) unlocks ranged chakram basic attacks.
            b.attack_range += halcyon_data::ability_profiles::IDRIS_CRYSTAL_RANGE_BONUS;
        }
        if !self.hero_kit_enabled() && kit.is_none() {
            return b;
        }
        if let Some(spec) = crate::heroes::kits::kit_spec(e.type_id) {
            for (slot_idx, ab) in [(0usize, &spec.a), (1usize, &spec.b), (2usize, &spec.c)] {
                let r = self.entities.ability_ranks(i)[slot_idx];
                if r > 0
                    && let Some((stat, vs)) = ab.passive_bonus
                {
                    // This is the bonus pass itself. Read item CP directly so
                    // Grace's passive can scale without re-entering kit_bonus_stats.
                    let val = vs.resolve(
                        self.abilities.hero_kits.as_ref(),
                        e.type_id,
                        ab.ability_id,
                        r,
                        EvalInputs {
                            cp: e.item_stats.crystal,
                            ..EvalInputs::default()
                        },
                    );
                    apply_stat_to_bonus(&mut b, stat, val);
                }
            }
        }
        if let Some(k) = kit {
            b.move_speed_flat += k
                .mistral_stacks_until
                .iter()
                .filter(|&&until| self.tick < until)
                .count()
                .min(super::MISTRAL_SPEED_STACK_CAP) as f32
                * super::MISTRAL_SPEED_PER_STACK;
            let mut active_buff_ms_flat = match k.packmates {
                Some(super::Packmates::Active { until }) if self.tick < until => {
                    super::Packmates::BONUS
                }
                _ => 0.,
            };
            let mut active_buff_ms_pct = 0.0_f32;
            const STAT_SLOTS: usize = BuffStatKind::AttackRecoverySpeed as usize + 1;
            let mut active_buff_max = [0.0_f32; STAT_SLOTS];
            let mut active_buff_set = [false; STAT_SLOTS];
            for buff in &k.buffs {
                if self.tick < buff.until {
                    let eff = buff.effective_amount(self.tick);
                    if buff.stat == BuffStatKind::MoveSpeedFlat {
                        // Track the runner-up so replication can reject intervals
                        // where MAX could switch to another boost.
                        if eff > active_buff_ms_flat {
                            b.flat_decay = buff.decay_start.map(|start| crate::FlatSpeedDecay {
                                start,
                                until: buff.until,
                                amount: buff.amount,
                                runner_up: active_buff_ms_flat,
                            });
                        } else if let Some(decay) = &mut b.flat_decay {
                            decay.runner_up = decay.runner_up.max(eff);
                        }
                        active_buff_ms_flat = active_buff_ms_flat.max(eff);
                    } else if buff.stat == BuffStatKind::MoveSpeedPct {
                        active_buff_ms_pct = active_buff_ms_pct.max(eff);
                    } else {
                        let slot = buff.stat as usize;
                        if slot < active_buff_max.len() {
                            if active_buff_set[slot] {
                                active_buff_max[slot] = active_buff_max[slot].max(eff);
                            } else {
                                active_buff_max[slot] = eff;
                                active_buff_set[slot] = true;
                            }
                        } else {
                            apply_stat_to_bonus(&mut b, buff.stat, eff);
                        }
                    }
                }
            }
            for buff in &k.buffs {
                if self.tick < buff.until
                    && buff.stat != BuffStatKind::MoveSpeedFlat
                    && buff.stat != BuffStatKind::MoveSpeedPct
                {
                    let slot = buff.stat as usize;
                    if slot < active_buff_max.len() && active_buff_set[slot] {
                        active_buff_set[slot] = false;
                        apply_stat_to_bonus(&mut b, buff.stat, active_buff_max[slot]);
                    }
                }
            }
            if self.is_stealthed(i) {
                if k.stealth_speed >= active_buff_ms_flat {
                    b.flat_decay = None;
                } else if let Some(decay) = &mut b.flat_decay {
                    decay.runner_up = decay.runner_up.max(k.stealth_speed);
                }
                active_buff_ms_flat = active_buff_ms_flat.max(k.stealth_speed);
            }
            b.move_speed_flat += active_buff_ms_flat;
            b.move_speed_pct += active_buff_ms_pct;
            if let Some(t) = &k.talent {
                let loaded = self.abilities.hero_kits.as_ref().map(|bk| &bk.talents);
                let tb =
                    talents::talent_passive_stats(t, e.item_stats.crystal, e.stats.weapon, loaded);
                b.weapon_pct += tb.weapon_pct;
                b.weapon_flat += tb.weapon_flat;
                b.crystal_pct += tb.crystal_pct;
                b.crystal_flat += tb.crystal_flat;
                b.attack_speed += tb.attack_speed;
                b.armor_pct += tb.armor_pct;
                b.armor_flat += tb.armor_flat;
                b.shield_pct += tb.shield_pct;
                b.shield_flat += tb.shield_flat;
                b.move_speed_flat += tb.move_speed_flat;
                b.move_speed_pct += tb.move_speed_pct;
                b.attack_range += tb.attack_range;
                b.cooldown_accel += tb.cooldown_accel;
                b.crit_chance += tb.crit_chance;
                b.crit_damage += tb.crit_damage;
                b.armor_pierce += tb.armor_pierce;
                b.shield_pierce += tb.shield_pierce;
                b.lifesteal += tb.lifesteal;
                b.hp_regen_per_sec += tb.hp_regen_per_sec;
                b.max_resource_bonus += tb.max_resource_bonus;

                if let Some(sp) = find_talent(&t.id).map(|s| s.special) {
                    let cp = e.item_stats.crystal;
                    let wp = e.stats.weapon;
                    if sp == TalentSpecial::FortressWolvesCritChance {
                        let active_wolves = self
                            .living_summons(e.id, super::summon::Species::Wolf)
                            .count() as f32;
                        if active_wolves > 0.0 {
                            let per_wolf = talents::eval_talent_mod(
                                &t.id,
                                "CRITICAL_CHANCE_PER_WOLF",
                                t.level,
                                cp,
                                wp,
                                loaded,
                            )
                            .unwrap_or(0.15);
                            b.crit_chance += active_wolves * per_wolf;
                        }
                    } else if sp == TalentSpecial::IshtarBladeAttackSpeedStacks {
                        let stacks = k
                            .marks
                            .get(&marks::LIVING_BLADE_ASPD)
                            .filter(|m| self.tick < m.until)
                            .map_or(0, |m| m.stacks);
                        if stacks > 0 {
                            let per_stack = talents::eval_talent_mod(
                                &t.id,
                                "ATK_SPEED_PER_STACK",
                                t.level,
                                cp,
                                wp,
                                loaded,
                            )
                            .unwrap_or(0.06);
                            b.attack_speed += f32::from(stacks) * per_stack;
                        }
                    } else if sp == TalentSpecial::IshtarKillStackDefenses {
                        let stacks = k
                            .marks
                            .get(&marks::ISHTAR_INDOMITABLE)
                            .filter(|m| self.tick < m.until)
                            .map_or(0, |m| m.stacks);
                        if stacks > 0 {
                            let armor_per = talents::eval_talent_mod(
                                &t.id,
                                "ARMOR_PER_STACK",
                                t.level,
                                cp,
                                wp,
                                loaded,
                            )
                            .unwrap_or(10.0);
                            let shield_per = talents::eval_talent_mod(
                                &t.id,
                                "SHIELD_PER_STACK",
                                t.level,
                                cp,
                                wp,
                                loaded,
                            )
                            .unwrap_or(10.0);
                            let ls_per = talents::eval_talent_mod(
                                &t.id,
                                "LIFESTEAL_PER_STACK",
                                t.level,
                                cp,
                                wp,
                                loaded,
                            )
                            .unwrap_or(0.05);
                            b.armor_flat += f32::from(stacks) * armor_per;
                            b.shield_flat += f32::from(stacks) * shield_per;
                            b.lifesteal += f32::from(stacks) * ls_per;
                        }
                    }
                }
            }
        }
        b
    }

    pub(crate) fn lower_lance_guard(&mut self, i: usize) {
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Lance.as_raw() {
            return;
        }
        let overdrive = self.entities.ability_ranks(i)[AbilitySlot::B.idx()] >= 5;
        let Some(kit) = self.entities.hero_kit_mut(i) else {
            return;
        };
        let Some(pos) = kit
            .buffs
            .iter()
            .position(|b| b.stat == BuffStatKind::LanceGuard)
        else {
            return;
        };
        let guard = kit.buffs.remove(pos);
        if overdrive && kit.unstoppable_until == guard.until {
            kit.unstoppable_until = 0;
        }
    }

    // ARAL 00 #55265..61551 and #15741..15896: stamina ticks even while
    // dead, including when already full. Equipment may change during death.
    fn regenerate_secondary(&mut self, i: usize, spec: &HeroKitSpec, events: &mut Vec<Event>) {
        if matches!(spec.resource, ResourceKind::Energy | ResourceKind::None)
            || self.uses_blood_for_blood_meter(i)
        {
            return;
        }
        let regen = spec.resource_regen_per_sec
            + self.entities[i].item_stats.energy_regen * spec.resource_energy_conversion.1;
        if regen == 0. {
            return;
        }
        let max = self.kit_resource_max(i);
        let cur = self.kit_resource_value(i);
        let focus = self.entities[i].type_id == halcyon_data::EntityTemplate::Blackfeather.as_raw();
        if focus || spec.resource == ResourceKind::Stamina {
            const PULSES_PER_SECOND: u64 = 10;
            let tick = self.tick;
            if !tick.is_multiple_of(TICK_HZ / PULSES_PER_SECOND) {
                return;
            }
            let mut pulse = |room: &mut Self, rate: f32| {
                let delta = rate * regen / PULSES_PER_SECOND as f32;
                if let Some(change) = room.update_kit_resource(
                    i,
                    (cur + delta).min(max),
                    delta,
                    crate::SecondaryOrigin::Regeneration,
                ) {
                    events.push(change.into());
                }
            };
            // ARAL 04/08: focus pulses continue during Rose Offensive,
            // independently of each on-hit award and even at the cap.
            if focus {
                pulse(self, 1.);
                return;
            }
            let pause = if self.entities[i].type_id == halcyon_data::EntityTemplate::Idris.as_raw()
            {
                crate::heroes::native::chakram::STAMINA_PAUSE
            } else {
                crate::heroes::kits::LANCE_STAMINA_PAUSE
            };
            let kit = self.entities.hero_kit(i);
            if kit.is_some_and(|k| tick < k.timers[pause]) {
                return;
            }
            let guarding = kit.is_some_and(|k| {
                k.buffs
                    .iter()
                    .any(|b| b.stat == BuffStatKind::LanceGuard && b.until > tick)
            });
            pulse(self, if guarding { 0.5 } else { 1. });
        } else {
            let next = (cur + regen / TICK_HZ as f32).clamp(0., max);
            if (next - cur).abs() > 1e-5 {
                self.set_kit_resource(i, next, next - cur, events);
            }
        }
    }

    /// 20Hz per-actor HeroKit maintenance: resource regen, ammo recharge, HP regen talents, perk ticks.
    pub(crate) fn tick_hero_kits(&mut self, events: &mut Vec<Event>) {
        if !self.hero_kit_enabled() {
            return;
        }
        let actor_count = self.entities.len();
        for i in 0..actor_count {
            if self.entities[i].kind != Kind::Hero {
                continue;
            }
            let type_id = self.entities[i].type_id;
            let Some(spec) = crate::heroes::kits::kit_spec(type_id) else {
                continue;
            };
            if self.entities.hp(i) <= 0.0 {
                if spec.resource == ResourceKind::Stamina
                    || type_id == halcyon_data::EntityTemplate::Blackfeather.as_raw()
                {
                    self.regenerate_secondary(i, spec, events);
                }
                if spec.resource == ResourceKind::Bloodrage
                    && let Some(decay) = spec.perk.on_tick
                {
                    decay(&mut HeroKitContext::new(self, events, i));
                }
                continue;
            }

            if type_id == halcyon_data::EntityTemplate::Idris.as_raw() {
                crate::heroes::native::chakram::advance(self, i);
            }
            if type_id == halcyon_data::EntityTemplate::Lance.as_raw()
                && self.is_aral_lane()
                && self.tick.is_multiple_of(TICK_HZ / 10)
            {
                self.update_lance_lock(i, events);
            }
            // Advance the hosted spell before the generic recast timeout. A timeout
            // also detaches, even if the player never sent a second command.
            if self
                .entities
                .hero_kit(i)
                .is_some_and(|k| k.shimmer_strike.is_some())
            {
                crate::heroes::kits::shimmer_strike::advance(&mut HeroKitContext::new(
                    self, events, i,
                ));
            }
            // Prune expired buffs/marks cleanly.
            let tick = self.tick;
            let is_stopped = matches!(self.entities.order(i), crate::Command::Stop);
            if is_stopped && spec.perk.on_tick.is_some() {
                self.entities.hero_kit_or_insert(i);
            }
            let actor = self.entities[i].id;
            let mut expired_rona_fortification = false;
            let mut expired_recasts: [bool; 3] = [false; 3];
            if let Some(k) = self.entities.hero_kit_mut(i) {
                k.buffs.retain(|b| b.until > tick);
                k.mistral_stacks_until.retain(|until| tick < *until);
                for (slot_idx, flag) in expired_recasts.iter_mut().enumerate() {
                    if k.step_stage[slot_idx] != 0 && k.recast_until[slot_idx] <= tick {
                        k.step_stage[slot_idx] = 0;
                        k.recast_until[slot_idx] = 0;
                        k.recast_ready_at[slot_idx] = 0;
                        k.recast_target[slot_idx] = 0;
                        *flag = true;
                    }
                }
                if k.rona_whirlwind_fortification
                    .as_ref()
                    .is_some_and(|state| state.expired(tick))
                {
                    k.rona_whirlwind_fortification = None;
                    expired_rona_fortification = true;
                }
                if type_id == halcyon_data::EntityTemplate::Saw.as_raw() {
                    super::spin_up::decay(k, actor, tick, events);
                } else if type_id == halcyon_data::EntityTemplate::Baptiste.as_raw() {
                    crate::heroes::kits::baptiste::clear(k, actor, tick, false, events);
                }
                k.retain_marks(|_, m| m.until > tick);
                if type_id == halcyon_data::EntityTemplate::Ishtar.as_raw()
                    && k.empowered_until <= tick
                {
                    k.empowered_attacks = 0;
                    k.empowered_until = 0;
                    k.empowered_bonus_damage = 0.;
                }
                if is_stopped {
                    k.stationary_ticks = k.stationary_ticks.saturating_add(1);
                } else {
                    k.stationary_ticks = 0;
                }
            }

            for (slot_idx, expired) in expired_recasts.into_iter().enumerate() {
                if expired {
                    if slot_idx == AbilitySlot::A.idx() {
                        self.finish_charge_cooldown(i);
                    }
                    events.push(
                        crate::CombatEvent::AbilityOverrideChanged {
                            source: self.entities[i].id,
                            slot: super::slot_from_idx(slot_idx as u8),
                            stage: 0,
                            remaining_seconds: 0.0,
                        }
                        .into(),
                    );
                }
            }

            if expired_rona_fortification {
                self.entities.sync_shield_state(i, tick);
            }

            self.regenerate_secondary(i, spec, events);

            // Pre-compute bonus stats cleanly for charge recharge & passive regen.
            let bonus = self.kit_bonus_stats(i);

            // Recharge ability ammo charges when needed.
            for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                let max_c = self.kit_max_charges(i, slot);
                if max_c == 0 {
                    continue;
                }
                let cur_c = self.kit_ammo_charges(i, slot);
                if cur_c < max_c
                    && self
                        .entities
                        .hero_kit(i)
                        .is_some_and(|k| tick >= k.charge_regen_at[slot.idx()])
                {
                    let Some(seconds) = self.kit_cooldown_seconds(i, slot, &bonus) else {
                        continue;
                    };
                    let cd_ticks = self.cooldown_clock(i, slot).ticks(seconds).max(1);
                    if let Some(k) = self.entities.hero_kit_mut(i) {
                        k.charges[slot.idx()] = (cur_c + 1).min(max_c);
                        k.charges_initialized[slot.idx()] = true;
                        if k.charges[slot.idx()] < max_c {
                            k.charge_regen_at[slot.idx()] = tick + cd_ticks;
                        }
                    }
                }
            }

            // Passive HP regen from talents (e.g., Talent_BonusRegen, Phinn RaidBoss, Flicker FairyHealing).
            let mut regen_hp = bonus.hp_regen_per_sec / TICK_HZ as f32;
            if let Some(t) = self.entities.hero_kit(i).and_then(|k| k.talent.as_ref())
                && let Some(sp) = find_talent(&t.id).map(|s| s.special)
            {
                let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
                let cp = self.entities[i].item_stats.crystal;
                let wp = self.entities[i].stats.weapon;
                match sp {
                    TalentSpecial::PhinnRapidRegen => {
                        if let Some(pct) = talents::eval_talent_mod(
                            &t.id,
                            "CURRENT_HEALTH_REGEN",
                            t.level,
                            cp,
                            wp,
                            loaded,
                        ) {
                            regen_hp += (self.entities.hp(i) * pct) / TICK_HZ as f32;
                        }
                    }
                    TalentSpecial::FlickerStealthRegen => {
                        if self.is_stealthed(i)
                            && let Some(pct) = talents::eval_talent_mod(
                                &t.id,
                                "MAX_HEALTH_TO_HEALING",
                                t.level,
                                cp,
                                wp,
                                loaded,
                            )
                        {
                            regen_hp += (self.entities.max_hp(i) * pct) / TICK_HZ as f32;
                        }
                    }
                    TalentSpecial::None
                    | TalentSpecial::Modeled(_)
                    | TalentSpecial::BonusAttackRange
                    | TalentSpecial::BonusAttackSpeed
                    | TalentSpecial::BonusAttackSpeedCooldown
                    | TalentSpecial::BonusCooldown
                    | TalentSpecial::BonusCritChance
                    | TalentSpecial::BonusCritChanceDamage
                    | TalentSpecial::BonusCritDamage
                    | TalentSpecial::BonusCrystal
                    | TalentSpecial::BonusCrystalPierce
                    | TalentSpecial::BonusCrystalVamp
                    | TalentSpecial::BonusDamageAttackSpeed
                    | TalentSpecial::BonusDefense
                    | TalentSpecial::BonusMovementSpeed
                    | TalentSpecial::BonusRegen
                    | TalentSpecial::BonusWeapon
                    | TalentSpecial::BonusWeaponPierce
                    | TalentSpecial::BonusWeaponVamp
                    | TalentSpecial::AdagioGiftFortified
                    | TalentSpecial::AdagioHealingVerseAllies
                    | TalentSpecial::AlphaAccelerationMoveSpeed
                    | TalentSpecial::AlphaPrimeTimeFortified
                    | TalentSpecial::AnkaRefreshAllOnKill
                    | TalentSpecial::ArdanFullSelfVanguard
                    | TalentSpecial::ArdanKnockoutPush
                    | TalentSpecial::BaptisteArmyDualWave
                    | TalentSpecial::BaptisteReaperOverflowSouls
                    | TalentSpecial::BaronTurboJetsTripleShot
                    | TalentSpecial::BlackfeatherPointGuardAllies
                    | TalentSpecial::CaineDoubleBullets
                    | TalentSpecial::CaineOnceMoreInvuln
                    | TalentSpecial::CaineHigherExecuteNoRefresh
                    | TalentSpecial::CatherineAdvancingGuardPower
                    | TalentSpecial::CatherineQuickPursuitCdr
                    | TalentSpecial::CatherineShockwaveKnockbackStun
                    | TalentSpecial::CelesteFourCollapses
                    | TalentSpecial::CelesteChainSupernova
                    | TalentSpecial::CelesteYoungStarDoT
                    | TalentSpecial::ChurnwalkerHealShareTrade
                    | TalentSpecial::ChurnwalkerTormentCloud
                    | TalentSpecial::ChurnwalkerGrapplePull
                    | TalentSpecial::FlickerDustRootAndSpeed
                    | TalentSpecial::FortressWolvesCritChance
                    | TalentSpecial::FortressSpawnWolvesOnAb
                    | TalentSpecial::GlaiveBloodsongStun
                    | TalentSpecial::GlaiveTwistedDash
                    | TalentSpecial::GlaiveAfterburnPuntStun
                    | TalentSpecial::GraceUnitedFrontSelfHeal
                    | TalentSpecial::GrumpjawEatMultiple
                    | TalentSpecial::GrumpjawGrumpyPathDamage
                    | TalentSpecial::GrumpjawHangryLifesteal
                    | TalentSpecial::GwenThreeCards
                    | TalentSpecial::IdrisTripleChakram
                    | TalentSpecial::IdrisBothPaths
                    | TalentSpecial::IdrisShimmerHeal
                    | TalentSpecial::InaraDanceHealAllies
                    | TalentSpecial::InaraInvulnOnDash
                    | TalentSpecial::IshtarKillStackDefenses
                    | TalentSpecial::IshtarWhirlRoot
                    | TalentSpecial::IshtarBladeAttackSpeedStacks
                    | TalentSpecial::JouleLeapResetNoStun
                    | TalentSpecial::JouleThunderSpeed
                    | TalentSpecial::KarasTwisterHeal
                    | TalentSpecial::KarasDoubleGust
                    | TalentSpecial::KarasDevilsDustAoE
                    | TalentSpecial::KenseiMaxStacksOnHit
                    | TalentSpecial::KenseiEmpoweredInvuln
                    | TalentSpecial::KenseiResetOnUltHit
                    | TalentSpecial::KestrelCamoRefillsGlimmershot
                    | TalentSpecial::KestrelDoubleArrow
                    | TalentSpecial::KestrelUltPierces
                    | TalentSpecial::KineticTripleBurstA
                    | TalentSpecial::KineticHitAReducesB
                    | TalentSpecial::KoshkaAttacksReduceCdr
                    | TalentSpecial::KoshkaUltAoEStun
                    | TalentSpecial::KrulUltMaxWeakness
                    | TalentSpecial::KrulSmiteHealsAllies
                    | TalentSpecial::LanceWallGrantsAllyBarrier
                    | TalentSpecial::LanceRollDamagesPath
                    | TalentSpecial::LanceBasicReducesAC
                    | TalentSpecial::LeoTurboMoveSpeed
                    | TalentSpecial::LeoCycloneTaunt
                    | TalentSpecial::LeoUltEmpowersBoth
                    | TalentSpecial::LorelaiStunExtended
                    | TalentSpecial::LorelaiUltInvulnerability
                    | TalentSpecial::LyraTwinMissilesNoSlow
                    | TalentSpecial::LyraGythianWardCleanseBarrier
                    | TalentSpecial::MagnusMarkReveals
                    | TalentSpecial::MagnusMarkNotConsumed
                    | TalentSpecial::MagnusHitReducesAllCdr
                    | TalentSpecial::MaleneShadowBExplosion
                    | TalentSpecial::MaleneShadowAFear
                    | TalentSpecial::MaleneLightBAllyBarrierBoom
                    | TalentSpecial::MihoTrueBurstNoUnguarded
                    | TalentSpecial::MihoUltHealsAllies
                    | TalentSpecial::OzoUltBonusCharge
                    | TalentSpecial::OzoCircusHealsAllies
                    | TalentSpecial::OzoThirdBounceReset
                    | TalentSpecial::PetalFastTrampoline
                    | TalentSpecial::PetalUltKnockback
                    | TalentSpecial::PetalSeedHeavyNoKnockback
                    | TalentSpecial::PhinnBResetsAAndHalfCost
                    | TalentSpecial::PhinnBGrantsSpeed
                    | TalentSpecial::ReimSpirePathDamage
                    | TalentSpecial::ReimLongFortified
                    | TalentSpecial::ReimChillBarrierSlowImmune
                    | TalentSpecial::RezaDashBarrier
                    | TalentSpecial::RezaDashAppliesFirestarter
                    | TalentSpecial::RezaUltAttackSpeedDuration
                    | TalentSpecial::RingoAnotherRoundKillReset
                    | TalentSpecial::RingoSplitShotB
                    | TalentSpecial::RingoSpikedBrewBounce
                    | TalentSpecial::RonaWhirlwindMoveSpeed
                    | TalentSpecial::RonaAttacksReduceA
                    | TalentSpecial::RonaMaxBloodrage
                    | TalentSpecial::SawPiercingBasics
                    | TalentSpecial::SawRoadieGrantsSpinUpAndCdr
                    | TalentSpecial::SawSpinUpSpeedNotSlow
                    | TalentSpecial::SamuelFrequentPerk
                    | TalentSpecial::SamuelSleepNeverWakes
                    | TalentSpecial::SamuelSlowingDriftingDark
                    | TalentSpecial::SanfengReverseFling
                    | TalentSpecial::SanfengDivineFistSlow
                    | TalentSpecial::SanfengCounterRefreshesA
                    | TalentSpecial::SilvernailExtraBoltAndCRange
                    | TalentSpecial::SilvernailThreeFlasks
                    | TalentSpecial::SilvernailTripwireTriangle
                    | TalentSpecial::SkaarfSpitfireDropsGoop
                    | TalentSpecial::SkaarfSplitfireThreeCones
                    | TalentSpecial::SkaarfFastFlashFire
                    | TalentSpecial::SkyeSuriGrantsSpeed
                    | TalentSpecial::SkyePiercingBarrage
                    | TalentSpecial::TakaKakuHealInvuln
                    | TalentSpecial::TakaUltChainsTargets
                    | TalentSpecial::TonyJawbreakerAoE
                    | TalentSpecial::TonyImmuneToTaunted
                    | TalentSpecial::TonyPerkAspdBarrier
                    | TalentSpecial::VaryaSpearStuns
                    | TalentSpecial::VaryaFastArcBarrier
                    | TalentSpecial::VaryaExtraGlobalStrikes
                    | TalentSpecial::ViolaDoubleHarmonyStacks
                    | TalentSpecial::ViolaBalladAmpAndDr
                    | TalentSpecial::ViolaChordChargesAndUltReset
                    | TalentSpecial::VoxExtraBounce
                    | TalentSpecial::VoxBasicAttackBarrier
                    | TalentSpecial::WarhawkGrenadeHealsAllies
                    | TalentSpecial::WarhawkRocketMoreKnockback
                    | TalentSpecial::WarhawkFiveBarrageMissiles
                    | TalentSpecial::YatesFlailHeavyThirdHit
                    | TalentSpecial::YatesFastUlt
                    | TalentSpecial::YlvaThreeBindingMines
                    | TalentSpecial::YlvaDropMineOnB => {}
                }
            }
            let vitals_i = self.entities.vitals(i);
            if regen_hp > 0.0 && vitals_i.hp < vitals_i.max_hp {
                self.heal_regeneration(i, regen_hp, events);
            }

            // Heroic perk per-tick callback.
            if let Some(on_tick) = spec.perk.on_tick {
                let mut ctx = HeroKitContext::new(self, events, i);
                on_tick(&mut ctx);
            }
        }
    }

    /// Hook called inside `apply_damage` for HeroKit fortified HP absorption & perk reactions.
    ///
    /// Returns the remaining HP damage together with the actor's shield state
    /// immediately after barrier/fortified absorption and before any
    /// `on_take_damage` perk can grant a replacement shield.
    pub(crate) fn kit_modify_incoming_damage(
        &mut self,
        damage: crate::ecs::progression::Contact,
        mut shield_before: crate::ActorShieldState,
        events: &mut Vec<Event>,
    ) -> (f32, crate::ActorShieldState, crate::ActorShieldState) {
        let crate::ecs::progression::Contact {
            src: source_id,
            target_idx,
            amount: raw,
            school,
            tether_share,
            ..
        } = damage;
        if target_idx >= self.entities.len() {
            return (
                raw,
                crate::ActorShieldState::default(),
                crate::ActorShieldState::default(),
            );
        }
        if raw <= 0.0 {
            self.entities.sync_shield_state(target_idx, self.tick);
            return (raw, shield_before, self.entities.shield_state(target_idx));
        }
        let src_idx = self.index(source_id);
        let mut amount = raw;

        // Apply active damage reduction from buffs/perks.
        let bonus = self.kit_bonus_stats(target_idx);
        if bonus.damage_reduction > 0.0 {
            amount *= (1.0 - bonus.damage_reduction.clamp(0.0, 0.85)).max(0.15);
        }

        // Tony Legendary C: immune to taunted attacker.
        if let Some(si) = src_idx
            && self.entities.hero_kit(si).is_some_and(|k| {
                self.tick < k.taunt_until && k.taunt_target == self.entities[target_idx].id
            })
            && self
                .entities
                .hero_kit(target_idx)
                .and_then(|k| k.talent.as_ref())
                .and_then(|t| find_talent(&t.id))
                .is_some_and(|s| s.special == TalentSpecial::TonyImmuneToTaunted)
        {
            self.entities.sync_shield_state(target_idx, self.tick);
            return (0.0, shield_before, self.entities.shield_state(target_idx));
        }

        // Catherine Stormguard (B): HeroKit bubble caps burst damage > 7.5% max HP and reflects to nearby enemies.
        let tick_now = self.tick;
        if self.hero_kit_enabled()
            && self.entities[target_idx].type_id == halcyon_data::EntityTemplate::Catherine.as_raw()
            && self
                .entities
                .hero_kit(target_idx)
                .is_some_and(|k| tick_now < k.timers[0] && k.counters[2] == 0)
        {
            // Stormguard uses Catherine's base maximum health. Bonus health is
            // excluded from the 7.5% threshold, matching the official ability
            // parameter and the native replay path.
            let base_max_hp = (self.entities.max_hp(target_idx)
                - self.entities.bonus_hp(target_idx).max(0.0))
            .max(0.0);
            let rank = self.entities.ability_ranks(target_idx)[1].clamp(1, 5);
            let ctx = HeroKitContext::new(self, events, target_idx);
            let bubble = ctx.vars("Ability__Catherine__B", rank);
            let thresh = base_max_hp * bubble.var("Base_Health_Threshold", [0.075; 5]);
            if amount > thresh {
                let excess = amount - thresh;
                let loss = seconds_to_ticks(bubble.var("Duration_Loss_Per_Proc", [0.2; 5]));
                let radius = bubble.var("DamageReflectRange", [10.; 5]);
                let refl_mult =
                    1.0 + bubble.var("ReflectDamageMultiplier", [0.0, 0.05, 0.1, 0.15, 0.25]);
                let reflected = excess * refl_mult;
                amount = thresh;
                if let Some(k) = self.entities.hero_kit_mut(target_idx) {
                    k.timers[0] = k.timers[0].saturating_sub(loss);
                    k.counters[2] = 1;
                }
                let cpos = self.entities.position(target_idx);
                let cid = self.entities[target_idx].id;
                let cteam = self.entities[target_idx].team;
                let cpierce = self.entities[target_idx].item_stats.shield_pierce;
                let victims: Vec<usize> = self
                    .entities
                    .iter()
                    .enumerate()
                    .filter_map(|(j, e)| {
                        (e.team != cteam
                            && self.entities.hp(j) > 0.0
                            && matches!(e.kind, Kind::Hero | Kind::Neutral | Kind::Minion)
                            && self.entities.position(j).dist(cpos) <= radius)
                            .then_some(j)
                    })
                    .take(3)
                    .collect();
                let share = reflected / victims.len().max(1) as f32;
                for vj in victims {
                    {
                        let mut ctx = HeroKitContext::new(self, events, target_idx);
                        ctx.launch_homing(
                            vj,
                            None,
                            None,
                            crate::ProjectileDefinition::CatherineReflectShot,
                            10.0,
                            super::HomingImpact::VisualOnly,
                        );
                    }
                    let applied = crate::items::shop::mitigated(
                        share,
                        self.entities[vj].stats.shield,
                        cpierce,
                    );
                    self.hurt(cid, cteam, vj, applied, DamageSchool::Crystal, events);
                }
                if let Some(k2) = self.entities.hero_kit_mut(target_idx) {
                    k2.counters[2] = 0;
                }
            }
        }

        let tick = self.tick;
        // Snapshot the post-barrier balance before on_take_damage perks
        // (e.g. Tony's heroic perk) can grant a replacement barrier, and
        // record any fortified health already spent by `spend_barriers`
        // (Slumbering Husk or Adagio Verse).
        self.entities.sync_shield_state(target_idx, tick);
        let state_after_spend_barriers = self.entities.shield_state(target_idx);
        let barrier_after_absorb = state_after_spend_barriers.barrier;
        let fort_spent_by_spend_barriers =
            (shield_before.fortified_health - state_after_spend_barriers.fortified_health).max(0.0);

        // Record combat timestamp & trigger on_take_damage perk before Fortified
        // Health absorption so damage reduction multipliers (Sanfeng counter
        // stance, Grumpjaw Living Armor, Joule Heavy Plating) scale the hit
        // before the 50/50 fortified split, matching the native 0x041E client.
        // A first hit can arrive before Idris has cast and allocated kit state.
        if self.entities[target_idx].type_id == halcyon_data::EntityTemplate::Idris.as_raw()
            && self.entities.ability_ranks(target_idx)[0] > 0
        {
            self.entities.hero_kit_or_insert(target_idx);
        }
        if let Some(k) = self.entities.hero_kit_mut(target_idx) {
            k.last_damaged_tick = tick;
            if tick < k.sleep_until && !k.sleep_unwaking {
                k.sleep_until = 0;
                k.sleep_source = 0;
                self.emit_sim_buff_removed(
                    self.entities[target_idx].id,
                    crate::SimBuffKind::Sleep,
                    false,
                    events,
                );
            }
        }
        if self.hero_kit_enabled()
            && let Some(spec) = crate::heroes::kits::kit_spec(self.entities[target_idx].type_id)
            && let Some(cb) = spec.perk.on_take_damage
        {
            let mut ctx = HeroKitContext::new(self, events, target_idx);
            let mult = cb(&mut ctx, src_idx, amount, school);
            amount *= mult.clamp(0.0, 2.0);
        }

        // Snapshot fortified health *after* on_take_damage (and any re-entrant
        // reflect hits it triggered, e.g. Sanfeng counter -> Pulseweave/thorns)
        // while preserving any fortified already spent by `spend_barriers`
        // (Slumbering Husk or Adagio Verse) so `DamagePresentation` never erases
        // that absorption or double-counts inner reflect hits.
        self.entities.sync_shield_state(target_idx, tick);
        shield_before.fortified_health =
            self.entities.shield_state(target_idx).fortified_health + fort_spent_by_spend_barriers;

        // Fortified Health absorbs at most 50% of remaining post-barrier/post-DR
        // damage across all fortified pools combined (Husk/Verse + kit fortified).
        if let Some(k) = self.entities.hero_kit_mut(target_idx) {
            let cap = ((amount + fort_spent_by_spend_barriers) * 0.5
                - fort_spent_by_spend_barriers)
                .max(0.0);
            let other_saved = if tick < k.fortified_until && k.fortified_health > 0.0 {
                let saved = k.fortified_health.min(cap);
                k.fortified_health -= saved;
                saved
            } else {
                0.0
            };
            let mut total_saved = other_saved;
            if let Some(state) = k.rona_whirlwind_fortification.as_mut()
                && !state.expired(tick)
            {
                let saved = state.amount.min((cap - other_saved).max(0.0));
                state.amount -= saved;
                total_saved += saved;
            }
            amount -= total_saved;
        }
        // Sync after both on_take_damage (e.g. Tony replacement barrier) and
        // fortified absorption, while returning the pre-perk barrier so 0x041E
        // spends against the prior barrier and projects any replacement grant separately.
        self.entities.sync_shield_state(target_idx, tick);
        let shield_after_absorb = crate::ActorShieldState {
            barrier: barrier_after_absorb,
            fortified_health: self.entities.shield_state(target_idx).fortified_health,
        };

        // Churnwalker Futility of Life: heal Churnwalker & share damage with other tethered enemies.
        if !tether_share
            && self.hero_kit_enabled()
            && let Some(cw_id) = self
                .entities
                .hero_kit(target_idx)
                .and_then(|k| k.marks.get(&marks::CHURNWALKER_TETHER).copied())
                .filter(|m| self.tick < m.until)
                .map(|m| m.source_id)
            && let Some(cw_idx) = self.index(cw_id)
            && self.entities.hp(cw_idx) > 0.0
        {
            let (heal_ratio, share_ratio) = if let Some(t) = self
                .entities
                .hero_kit(cw_idx)
                .and_then(|k| k.talent.as_ref())
                .filter(|t| {
                    find_talent(&t.id)
                        .is_some_and(|s| s.special == TalentSpecial::ChurnwalkerHealShareTrade)
                }) {
                let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
                let cp = self.entities[cw_idx].item_stats.crystal;
                let wp = self.entities[cw_idx].stats.weapon;
                let heal_mult =
                    talents::eval_talent_mod(&t.id, "HEAL_MULTIPLIER", t.level, cp, wp, loaded)
                        .unwrap_or(2.1);
                let dec_share = talents::eval_talent_mod(
                    &t.id,
                    "DECREASE_DAMAGE_SHARE",
                    t.level,
                    cp,
                    wp,
                    loaded,
                )
                .unwrap_or(0.5);
                (
                    (0.25 * heal_mult).clamp(0.05, 1.0),
                    (0.30 * (1.0 - dec_share.clamp(0.0, 0.95))).max(0.0),
                )
            } else {
                (0.25, 0.30)
            };
            self.heal(cw_id, cw_idx, amount * heal_ratio, events);
            let other_chained: Vec<usize> = (0..self.entities.len())
                .filter(|&j| {
                    j != target_idx
                        && self.entities.hp(j) > 0.0
                        && self
                            .entities
                            .hero_kit(j)
                            .and_then(|k| k.marks.get(&marks::CHURNWALKER_TETHER))
                            .is_some_and(|m| self.tick < m.until && m.source_id == cw_id)
                })
                .collect();
            for oj in other_chained {
                let team = self.entities[cw_idx].team;
                self.hurt_tether_share(cw_id, team, oj, amount * share_ratio, events);
            }
        }

        (amount.max(0.0), shield_before, shield_after_absorb)
    }

    /// Dispatches basic-attack on-hit item passives (`AttackItems` + `passives::on_basic_hit`
    /// + 5v5 weapon treant slow) cleanly for abilities flagged `triggers_basic = true`.
    fn trigger_ability_basic_hit<'e>(
        &mut self,
        caster: usize,
        target: usize,
        damage: f32,
        attack: crate::ecs::progression::AttackDamage,
        events: &'e mut Vec<Event>,
    ) -> Option<ImpactSpan<'e>> {
        if caster >= self.entities.len()
            || target >= self.entities.len()
            || self.entities.hp(target) <= 0.0
        {
            return None;
        }
        let src_id = self.entities[caster].id;
        let team = self.entities[caster].team;
        let living_target = matches!(
            self.entities[target].kind,
            Kind::Hero | Kind::Neutral | Kind::Minion
        );
        let impact = self.basic_hit_with_critical(src_id, team, target, damage, attack, events);
        // A spell-triggered weapon hit has no basic release of its own.
        if impact.has_impact() && self.is_aral_lane() && self.entities[target].kind == Kind::Hero {
            self.reveal_attacker_to_team(caster, self.entities[target].team);
        }
        if living_target {
            self.on_5v5_basic_hit(src_id, target);
        }
        Some(impact)
    }

    /// A Rollout projectile reaches the aim point while its caster is
    /// still rolling. An interrupted roll no longer has a pending landing.
    pub fn pending_rollout_landing(&self, source: u32) -> Option<Position> {
        self.entities
            .spells_with_handles::<KitEffect>()
            .find_map(|(_, effect)| {
                (effect.owner_id == source
                    && matches!(
                        effect.kind,
                        KitEffectKind::FixedDash(ref flight) if matches!(
                            flight.kind,
                            super::FixedDashKind::Lance(super::LanceLanding::CombatRoll {
                                path_damage: Some(_),
                                ..
                            })
                        )
                    ))
                .then_some(effect.goal)
            })
    }

    /// Opening participants still on this gate, and the enemy entry time.
    pub fn lyra_portal_access(&self, id: u64) -> Option<(&[u32], u64)> {
        self.entities
            .spells_with_handles::<KitEffect>()
            .find_map(|(key, effect)| {
                if key.to_bits() == id
                    && let KitEffectKind::LyraPortal {
                        initial_occupants,
                        enemy_open_tick,
                        ..
                    } = &effect.kind
                {
                    Some((initial_occupants.as_slice(), *enemy_open_tick))
                } else {
                    None
                }
            })
    }

    pub fn active_combat_children(&self) -> impl Iterator<Item = crate::ActiveCombatChild> + '_ {
        self.entities
            .spells_with_handles::<KitEffect>()
            .filter_map(move |(id, effect)| {
                let visual = effect.child?;
                // Fish Food is declared once in its warning phase. The same
                // actor becomes the pool on impact.
                let fish = visual.template == halcyon_data::CombatChildTemplate::LorelaiFishFood;
                let star = visual.template == halcyon_data::CombatChildTemplate::CelesteStar;
                ((fish || star || self.tick >= visual.visible_from) && self.tick < visual.until)
                    .then_some(crate::ActiveCombatChild {
                        id: id.to_bits(),
                        owner: effect.owner_id,
                        template: visual.template,
                        cast_origin: Some(visual.cast_origin),
                        motion_heading: visual.motion_heading,
                        armed_at: match effect.kind {
                            _ if fish || star => Some(visual.visible_from),
                            KitEffectKind::SkaarfGoop(pool) => pool.last_flame,
                            KitEffectKind::RupturedGround { rupture, .. } => Some(rupture),
                            KitEffectKind::TrapZone { armed_at, .. } => Some(armed_at),
                            KitEffectKind::YlvaDetonation { impact_tick, .. } => Some(impact_tick),
                            KitEffectKind::LyraPortal { opens_at, .. } => Some(opens_at),
                            _ => None,
                        },
                        portal_exit: matches!(
                            effect.kind,
                            KitEffectKind::LyraPortal {
                                caster_transit: Some(_),
                                ..
                            }
                        )
                        .then_some(effect.goal),
                        position: effect.position,
                        remaining_seconds: (visual.until.saturating_sub(self.tick)) as f32
                            / TICK_HZ as f32,
                        active_phase: match effect.kind {
                            KitEffectKind::SkaarfGoop(pool) => pool.burning,
                            KitEffectKind::YlvaDetonation { .. } => true,
                            KitEffectKind::ScheduledProjectile {
                                definition: crate::ProjectileDefinition::VoxShockwave,
                                ..
                            } => true,
                            _ => fish && self.tick >= visual.visible_from,
                        },
                    })
            })
            .chain(self.active_water())
            .chain(self.active_spires())
            .chain(self.active_sigils())
            .chain(self.active_bulwarks())
    }

    pub fn kit_form(&self, actor_id: u32) -> u8 {
        self.index(actor_id)
            .and_then(|i| self.entities.hero_kit(i))
            .map_or(0, |k| k.form)
    }

    /// The ARAL controller remains full until Power Ready is spent.
    /// Other queues expose progress towards the next Pump It Up proc.
    pub fn amael_empower_meter(&self, actor_id: u32) -> u32 {
        self.index(actor_id)
            .filter(|&i| self.entities[i].type_id == halcyon_data::EntityTemplate::Amael.as_raw())
            .and_then(|i| self.entities.hero_kit(i))
            .map_or(0, |kit| {
                if self.is_aral_lane() && kit.marks.contains_key(&marks::PUMP_IT_UP) {
                    halcyon_data::ability_profiles::AMAEL_PUMP_HITS
                } else {
                    kit.counters[0]
                }
            })
    }

    /// Time until this living hero can initiate another basic attack. Read
    /// the committed deadline so attack resets and changes to haste after the
    /// swing are reflected exactly as they are in the combat loop.
    pub fn basic_attack_recovery_ticks(&self, actor_id: u32) -> Option<u64> {
        let i = self.index(actor_id)?;
        if self.entities[i].kind != Kind::Hero || self.entities.hp(i) <= 0. {
            return None;
        }
        Some(
            self.entities
                .combat_clock(i)
                .next_attack
                .saturating_sub(self.tick),
        )
    }

    /// Maximum ready casts for a learned skill, including overdrives and talents.
    /// Ordinary single-use abilities carry one charge in the cooldown snapshot.
    pub fn ability_charge_capacity(&self, actor_id: u32, slot: AbilitySlot) -> Option<u8> {
        let i = self.index(actor_id)?;
        if !self.hero_kit_enabled() || self.entities.ability_ranks(i)[slot.idx()] == 0 {
            return None;
        }
        Some(self.kit_max_charges(i, slot).max(1))
    }

    /// Remaining casts and ticks until the next charge for a learned, charge-based skill.
    /// The timer for the next charge is independent of the interval between casts.
    pub fn ability_charge_state(&self, actor_id: u32, slot: AbilitySlot) -> Option<(u8, u64)> {
        let i = self.index(actor_id)?;
        let idx = slot.idx();
        if !self.hero_kit_enabled() || self.entities.ability_ranks(i)[idx] == 0 {
            return None;
        }
        let capacity = self.kit_max_charges(i, slot);
        if capacity == 0 {
            return None;
        }
        let Some(kit) = self
            .entities
            .hero_kit(i)
            .filter(|k| k.charges_initialized[idx])
        else {
            return Some((capacity, 0));
        };
        let available = kit.charges[idx].min(capacity);
        let remaining = if available < capacity {
            kit.charge_regen_at[idx].saturating_sub(self.tick)
        } else {
            0
        };
        Some((available, remaining))
    }

    /// Telemetry helper: query active charges on `slot` (or Caine's Peacemaker ammo clip on slot A).
    pub fn kit_ammo(&self, actor_id: u32, slot: AbilitySlot) -> u8 {
        self.index(actor_id).map_or(0, |i| {
            let e = &self.entities[i];
            if slot == AbilitySlot::A
                && crate::heroes::kits::kit_spec(e.type_id).is_some_and(|s| s.hero_id == "Caine")
            {
                let kit = self.entities.hero_kit(i);
                let has_double = kit
                    .and_then(|k| k.talent.as_ref())
                    .and_then(|t| find_talent(&t.id))
                    .is_some_and(|s| s.special == TalentSpecial::CaineDoubleBullets);
                let cap = if has_double { 12 } else { 6 };
                return kit.and_then(|k| k.caine).map_or(cap, |s| s.remaining);
            }
            self.kit_ammo_charges(i, slot)
        })
    }

    /// Identify the landing separately from ordinary weapon hits and Rose Offensive.
    pub fn feint_contact_this_tick(&self, source: u32, target: u32) -> bool {
        self.index(source)
            .and_then(|i| self.entities.hero_kit(i))
            .is_some_and(|kit| kit.feint_contact == Some((self.tick, target)))
    }

    pub fn rose_contact_this_tick(&self, source: u32, target: u32) -> bool {
        self.index(source)
            .and_then(|i| self.entities.hero_kit(i))
            .is_some_and(|kit| kit.rose_contacts.contains(&(self.tick, target)))
    }

    /// Telemetry helper: query current non-energy resource (`Focus`, `Stamina`, `Vengeance`, `Bloodrage`).
    pub fn kit_resource(&self, actor_id: u32) -> f32 {
        self.index(actor_id)
            .map_or(0.0, |i| self.kit_resource_value(i))
    }

    /// Whether Rona is still channeling Red Mist.
    pub fn rona_whirlwind_active(&self, actor_id: u32) -> bool {
        self.index(actor_id).is_some_and(|i| {
            self.entities[i].type_id == halcyon_data::EntityTemplate::Rona.as_raw()
                && self.entities.hp(i) > 0.0
                && self
                    .entities
                    .hero_kit(i)
                    .is_some_and(|kit| kit.recast_until[AbilitySlot::C.idx()] == u64::MAX)
        })
    }

    /// Red Mist's granted layers and the optional one-channel-tail duration in seconds.
    pub fn rona_whirlwind_buffs(&self, actor_id: u32) -> Option<(u32, Option<f32>)> {
        let i = self.index(actor_id)?;
        let state = self
            .entities
            .hero_kit(i)?
            .rona_whirlwind_fortification
            .as_ref()?;
        (!state.expired(self.tick)).then(|| {
            let remaining = state
                .expires_at
                .map(|end| end.saturating_sub(self.tick) as f32 / TICK_HZ as f32);
            (state.stacks, remaining)
        })
    }

    /// Red Mist's final cooldown in seconds before simulation tick rounding.
    pub fn rona_red_mist_cooldown(&self, actor_id: u32) -> Option<f32> {
        self.entities
            .hero_kit(self.index(actor_id)?)?
            .rona_whirlwind_fortification
            .as_ref()?
            .cooldown_seconds
    }

    /// Stop Rona's active Red Mist when the native client sends its cancel selector.
    pub fn cancel_rona_whirlwind(&mut self, actor_id: u32) -> bool {
        let Some(i) = self.index(actor_id) else {
            return false;
        };
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Rona.as_raw() {
            return false;
        }
        let mut events = Vec::new();
        let ended = HeroKitContext::new(self, &mut events, i).end_rona_whirlwind();
        if self.is_aral_lane() {
            self.state.pending_item_events.extend(events);
        }
        ended
    }

    pub(crate) fn finish_charge_cooldown(&mut self, i: usize) {
        if let Some(duration) = self
            .entities
            .hero_kit_mut(i)
            .and_then(|kit| kit.charge_cooldown.take())
        {
            let ready = self.tick + duration;
            self.entities.cooldown_mut(i)[AbilitySlot::A.idx()] = ready;
        }
    }

    /// End Ylva's Charge Shot stance when the client presses its cancel selector.
    pub fn cancel_ylva_charge(&mut self, actor_id: u32) -> bool {
        let Some(index) = self.index(actor_id) else {
            return false;
        };
        if self.entities[index].type_id != halcyon_data::EntityTemplate::Ylva.as_raw() {
            return false;
        }
        if self.take_windup(index, AbilitySlot::A).is_some() {
            return true;
        }
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(self, &mut events, index);
        if !ctx.end_primary_charge() {
            return false;
        }
        self.state.pending_item_events.extend(events);
        true
    }

    /// Stop only SAW's windup or beam, keeping the cooldown after release.
    pub fn cancel_saw_suppressing_fire(&mut self, actor_id: u32) -> bool {
        let Some(i) = self.index(actor_id) else {
            return false;
        };
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Saw.as_raw() {
            return false;
        }
        if self.take_windup(i, AbilitySlot::B).is_some() {
            return true;
        }
        HeroKitContext::new(self, &mut Vec::new(), i).remove_owned_effects(|effect| {
            matches!(effect.kind, KitEffectKind::ChannelBeam { ability_slot, .. }
                if ability_slot == AbilitySlot::B.idx() as u8)
        }) != 0
    }

    fn adjusted_cooldown_ticks(
        &self,
        i: usize,
        slot: AbilitySlot,
        base: f32,
        inputs: EvalInputs,
        cdr: f32,
    ) -> u64 {
        let seconds = self.adjusted_cooldown_seconds(i, slot, base, inputs, cdr);
        self.cooldown_clock(i, slot).ticks(seconds)
    }

    pub(crate) fn adjusted_cooldown_seconds(
        &self,
        i: usize,
        slot: AbilitySlot,
        base: f32,
        inputs: EvalInputs,
        cdr: f32,
    ) -> f32 {
        let mut seconds = base;
        if let Some(t) = self.entities.hero_kit(i).and_then(|k| k.talent.as_ref()) {
            let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
            seconds = talents::apply_cooldown_modifier(t, slot, base, inputs.cp, inputs.wp, loaded);
        }
        crate::combat::apply_linear_cdr(seconds, cdr)
    }

    fn finish_skye_barrage(&mut self, i: usize) -> bool {
        let Some(kit) = self.entities.hero_kit_mut(i) else {
            return false;
        };
        if kit.timers[0] == 0 {
            return false;
        }
        kit.counters[..2].fill(0);
        kit.timers[..2].fill(0);
        // ARAL 08 #35604 upgrades A between the final shot and #35606.
        // Evaluate both rank and cooldown modifiers when firing stops.
        let rank = self.entities.ability_ranks(i)[AbilitySlot::A.idx()].max(1);
        let cdr = self.entities[i].item_stats.cooldown + self.kit_bonus_stats(i).cooldown_accel;
        let mut events = Vec::new();
        let ctx = HeroKitContext::new(self, &mut events, i);
        let base = crate::heroes::kits::skye_barrage_cooldown(&ctx, rank);
        let inputs = ctx.eval_inputs();
        let duration = self.adjusted_cooldown_ticks(i, AbilitySlot::A, base, inputs, cdr);
        let ready = self.tick + duration;
        self.entities.cooldown_mut(i)[AbilitySlot::A.idx()] = ready;
        true
    }

    pub fn skye_barrage_remaining_ticks(&self, actor_id: u32) -> Option<u64> {
        let i = self.index(actor_id)?;
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Skye.as_raw() {
            return None;
        }
        let end = self.entities.hero_kit(i)?.timers[0];
        (end > 0).then(|| end.saturating_sub(self.tick))
    }

    /// Cancel Skye's Forward Barrage windup or stop an active channel.
    pub fn cancel_skye_barrage(&mut self, actor_id: u32) -> bool {
        let Some(i) = self.index(actor_id) else {
            return false;
        };
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Skye.as_raw() {
            return false;
        }
        if self.take_windup(i, AbilitySlot::A).is_some() {
            return true;
        }
        HeroKitContext::new(self, &mut Vec::new(), i).end_skye_barrage()
    }

    /// The current Bloodrage and its capacity for a hero with the active Rona kit.
    pub fn actor_bloodrage(&self, actor_id: u32) -> Option<(f32, f32)> {
        let i = self.index(actor_id)?;
        (self.hero_kit_enabled()
            && self.entities[i].type_id == halcyon_data::EntityTemplate::Rona.as_raw())
        .then(|| (self.kit_resource_value(i), self.kit_resource_max(i)))
    }

    /// Whether this actor's active kit uses the stamina meter.
    pub fn actor_uses_stamina(&self, actor_id: u32) -> bool {
        self.hero_kit_enabled()
            && self
                .index(actor_id)
                .and_then(|i| crate::heroes::kits::kit_spec(self.entities[i].type_id))
                .is_some_and(|spec| spec.resource == ResourceKind::Stamina)
    }

    /// Resource 3 (value, capacity), including meters backed by cooldowns.
    pub fn actor_secondary_resource(&self, actor_id: u32) -> Option<(f32, f32)> {
        let i = self.index(actor_id)?;
        if !self.hero_kit_enabled() {
            return None;
        }
        if (self.is_aral_lane() || self.is_5v5_enabled())
            && self.entities[i].type_id == halcyon_data::EntityTemplate::Alpha.as_raw()
        {
            use crate::heroes::native::reboot::FULL;
            return Some((
                self.entities
                    .reboot(i)
                    .map_or(FULL, |phase| phase.meter(self.tick)),
                FULL,
            ));
        }
        let spec = crate::heroes::kits::kit_spec(self.entities[i].type_id)?;
        if matches!(spec.resource, ResourceKind::Energy | ResourceKind::None) {
            return None;
        }
        Some((self.kit_resource_value(i), self.kit_resource_max(i)))
    }

    /// Whether Gwen's `Boomstick` heroic perk is currently armed on `actor_id`.
    pub fn gwen_boomstick_ready(&self, actor_id: u32) -> bool {
        self.gwen_boomstick_remaining_ticks(actor_id) == Some(0)
    }

    /// A living Gwen has zero ticks left when armed. Use the attack's stored
    /// deadline even if her attack speed changed during the recharge.
    pub fn gwen_boomstick_remaining_ticks(&self, actor_id: u32) -> Option<u64> {
        let i = self.index(actor_id)?;
        (self.entities[i].type_id == halcyon_data::EntityTemplate::Gwen.as_raw()
            && self.entities.hp(i) > 0.0)
            .then(|| {
                self.entities
                    .hero_kit(i)
                    .map_or(0, |k| k.timers[0].saturating_sub(self.tick))
            })
    }

    /// Whether Alpha's `Infinite Reboot` heroic perk is currently ready on `actor_id`.
    pub fn alpha_reboot_ready(&self, actor_id: u32) -> bool {
        let Some(i) = self.index(actor_id) else {
            return false;
        };
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Alpha.as_raw()
            || self.entities.hp(i) <= 0.0
        {
            return false;
        }
        !matches!(
            self.entities.reboot(i),
            Some(crate::heroes::native::reboot::Phase::Rebooting { .. })
                | Some(crate::heroes::native::reboot::Phase::Recharging { .. })
                if !matches!(
                    self.entities.reboot(i),
                    Some(crate::heroes::native::reboot::Phase::Recharging { until, .. }) if self.tick >= until
                )
        )
    }

    /// Whether SAW's Roadie Run currently replaces his ranged attack with a shank.
    pub fn saw_roadie_ready(&self, actor_id: u32) -> bool {
        self.kit_mark_stacks(actor_id, marks::SAW_ROADIE) > 0
    }

    /// Gameplay gates and consumption must agree at the expiration tick and
    /// when another caster has replaced the same mark on a victim.
    pub(crate) fn active_mark_stacks(&self, i: usize, mark: u8, owner: Option<u32>) -> u8 {
        self.entities
            .hero_kit(i)
            .and_then(|k| k.marks.get(&mark))
            .filter(|m| self.tick < m.until && owner.is_none_or(|id| m.source_id == id))
            .map_or(0, |m| m.stacks)
    }

    /// Telemetry helper: query active mark stacks on an actor.
    pub fn kit_mark_stacks(&self, actor_id: u32, mark: u8) -> u8 {
        self.index(actor_id)
            .map_or(0, |i| self.active_mark_stacks(i, mark, None))
    }

    /// Magnitude captured when Ylva began charging. Retain it for the
    /// matching speed restoration even after the control ends.
    pub fn ylva_charge_slow(&self, index: usize) -> Option<(f32, bool)> {
        let hero = self.entities.get(index)?;
        if hero.type_id != halcyon_data::EntityTemplate::Ylva.as_raw() {
            return None;
        }
        let kit = self.entities.hero_kit(index)?;
        let active = kit
            .marks
            .get(&marks::YLVA_CHARGING)
            .is_some_and(|m| self.tick < m.until);
        Some((kit.values[2], active))
    }

    /// Returns `GameData`-hydrated wire cooldowns for `(type_id, slot, form)`, falling back
    /// to compiled [`halcyon_data::ability_profiles`] defaults when supplement data is absent.
    pub fn kit_wire_cooldowns(&self, type_id: u16, slot: AbilitySlot, form: u8) -> [f32; 5] {
        let data_slot = match slot {
            AbilitySlot::A => halcyon_data::AbilitySlot::A,
            AbilitySlot::B => halcyon_data::AbilitySlot::B,
            AbilitySlot::C => halcyon_data::AbilitySlot::C,
        };
        let data_form = if form == 0 {
            halcyon_data::AbilityForm::Primary
        } else {
            halcyon_data::AbilityForm::Alternate
        };
        if let Some(book) = &self.abilities.hero_kits
            && !book.hydrated.is_empty()
        {
            return book.hydrated.slot_cooldowns(type_id, data_slot, data_form);
        }
        halcyon_data::hero_ability_profile(type_id)
            .map_or([8.0; 5], |p| p.slot(data_slot, form).cooldowns)
    }

    /// Hook called when hero `attacker` releases a basic attack hitting `target_idx`.
    /// Handles empowered basic-attack charges, perk basic-attack callbacks, cleave, and Target Lock.
    pub(crate) fn kit_on_basic_attack_started(&mut self, attacker: usize, target_id: u32) {
        if !self.hero_kit_enabled() || attacker >= self.entities.len() {
            return;
        }
        let type_id = self.entities[attacker].type_id;
        let tick = self.tick;
        self.break_stealth(attacker, false);
        // c65272bb #14107 and #19387 grant self 61 without global sight.
        // Record its timer for the attacker's team only. A neutral target
        // cannot give the opposing player vision into a hidden camp.
        let team = self.entities[attacker].team;
        if self.is_solo_rise()
            && team < 2
            && self.entities[attacker].kind == Kind::Hero
            && self
                .index(target_id)
                .is_some_and(|i| self.entities[i].kind == Kind::Neutral)
        {
            let slot =
                &mut self.entities.status_mut(attacker).attack_reveal_until[usize::from(team)];
            *slot = (*slot).max(tick + crate::combat::ATTACK_REVEAL_TICKS);
            self.entities.sync_visibility_flags(attacker, tick);
        }
        let lance = type_id == halcyon_data::EntityTemplate::Lance.as_raw() && self.is_aral_lane();
        let lock_ticks = if lance {
            self.lance_lock_ticks(attacker)
        } else {
            TICK_HZ * 4
        };
        if type_id == halcyon_data::EntityTemplate::Ishtar.as_raw() || lance {
            self.entities.hero_kit_or_insert(attacker);
        }
        if let Some(k) = self.entities.hero_kit_mut(attacker) {
            k.last_attack_tick = tick;
            if type_id != halcyon_data::EntityTemplate::Skye.as_raw()
                && (k.lock_target_id == 0
                    || k.lock_target_id != target_id
                    || tick >= k.lock_target_until)
            {
                k.lock_target_id = target_id;
            }
            k.lock_target_until = tick + lock_ticks;
        }
    }

    pub(crate) fn kit_on_basic_attack(
        &mut self,
        attacker: usize,
        target_idx: usize,
        base_damage: f32,
        was_crit: bool,
        events: &mut Vec<Event>,
    ) {
        self.kit_on_basic_impact(
            attacker,
            target_idx,
            base_damage,
            was_crit,
            ImpactSpan::new(events),
        );
    }

    pub(crate) fn kit_on_basic_impact(
        &mut self,
        attacker: usize,
        target_idx: usize,
        base_damage: f32,
        was_crit: bool,
        impact: ImpactSpan<'_>,
    ) {
        if !self.hero_kit_enabled()
            || attacker >= self.entities.len()
            || target_idx >= self.entities.len()
        {
            return;
        }
        let type_id = self.entities[attacker].type_id;
        let tick = self.tick;
        // A charge tracks the active effect for Ishtar; only time ends her C empowerment.
        // Baron consumes Jump Jets Quick Attack charges per rocket launch in `world.rs`
        // so `SimBuffKind::BaronJumpJetsHaste` remains active through the final volley shot.
        let emp = self.entities.hero_kit_mut(attacker).and_then(|k| {
            if k.empowered_attacks > 0 && tick < k.empowered_until {
                if !matches!(
                    halcyon_data::EntityTemplate::from_raw(type_id),
                    Some(
                        halcyon_data::EntityTemplate::Ishtar | halcyon_data::EntityTemplate::Baron
                    )
                ) {
                    k.empowered_attacks -= 1;
                }
                Some((
                    k.empowered_bonus_damage,
                    k.empowered_is_crystal,
                    k.empowered_stun_sec,
                    k.empowered_slow_pct,
                    k.empowered_slow_sec,
                    k.empowered_knockback,
                ))
            } else {
                None
            }
        });
        let (events, immediately_after) = impact.into_callback();
        let mut ctx = HeroKitContext::new(self, events, attacker);
        if ctx.room.is_aral_lane() {
            ctx.immediately_after = immediately_after;
            ctx.basic_target = Some(target_idx);
        }
        let lance =
            type_id == halcyon_data::EntityTemplate::Lance.as_raw() && ctx.room.is_aral_lane();
        let mut roll = None;
        if let Some((bonus_dmg, is_cp, stun_sec, slow_pct, slow_sec, kb)) = emp {
            let mut total_bonus_dmg = bonus_dmg;
            // Adagio Agent of Wrath (B): extra burn bonus per hit against Arcane Fire targets,
            // plus synchronize/consume the authoritative Agent of Wrath buff stacks.
            let wrath_meta = ctx.kit().and_then(|k| {
                k.marks
                    .get(&marks::ADAGIO_WRATH)
                    .filter(|m| ctx.tick < m.until)
                    .map(|m| (m.source_id, m.until, k.empowered_attacks, k.values[3]))
            });
            if let Some((source_id, until, remaining, burn_bonus)) = wrath_meta {
                let target_burning = ctx
                    .kit_of(target_idx)
                    .and_then(|k| k.marks.get(&marks::ARCANE_FIRE))
                    .is_some_and(|m| ctx.tick < m.until);
                if target_burning && burn_bonus > 0.0 {
                    total_bonus_dmg += burn_bonus;
                }
                let attacker_id = ctx.caster_id();
                if remaining == 0 {
                    if let Some(k) = ctx.kit_mut() {
                        k.marks.remove(&marks::ADAGIO_WRATH);
                        k.values[3] = 0.0;
                    }
                    ctx.room.emit_sim_buff_removed(
                        attacker_id,
                        crate::SimBuffKind::AdagioAgentOfWrath,
                        false,
                        ctx.events,
                    );
                } else {
                    if let Some(k) = ctx.kit_mut()
                        && let Some(m) = k.marks.get_mut(&marks::ADAGIO_WRATH)
                    {
                        m.stacks = remaining;
                    }
                    ctx.room.emit_sim_buff_applied(
                        crate::ActiveSimBuff {
                            instance: crate::ecs::world::sim_buff_instance(
                                attacker_id,
                                crate::SimBuffKind::AdagioAgentOfWrath,
                            ),
                            target: attacker_id,
                            source: source_id,
                            kind: crate::SimBuffKind::AdagioAgentOfWrath,
                            remaining_seconds: until.saturating_sub(ctx.tick) as f32
                                / TICK_HZ as f32,
                            stacks: u32::from(remaining),
                        },
                        ctx.events,
                    );
                }
            }
            if lance && total_bonus_dmg > 0. {
                // ARAL 02 #29055..29073: 125.9091 bonus WP produces a
                // 37.77273 weapon hit and a separate 100 crystal hit.
                let weapon = ctx.eval_inputs().bonus_wp * 0.3 * ctx.talent_dmg_mult(AbilitySlot::C);
                roll = Some((weapon, total_bonus_dmg));
            } else if total_bonus_dmg > 0.0 {
                let sch = if is_cp {
                    DamageSchool::Crystal
                } else {
                    DamageSchool::Weapon
                };
                ctx.deal_damage(target_idx, total_bonus_dmg, sch, 0.0, false);
            }
            if stun_sec > 0.0 {
                ctx.apply_stun(target_idx, stun_sec);
            }
            if slow_pct > 0.0 && slow_sec > 0.0 {
                ctx.apply_slow(target_idx, slow_pct, slow_sec);
            }
            if kb > 0.0 {
                let pos = ctx.caster_pos();
                let before_pos = ctx.room.entities.position(target_idx);
                if type_id == halcyon_data::EntityTemplate::Glaive.as_raw() {
                    let speed = ctx.var(
                        "Ability__Glaive__A",
                        ctx.room.entities.ability_ranks(attacker)[0].max(1),
                        "KnockbackSpeed",
                        [22.; 5],
                    );
                    ctx.knockback_with_speed(target_idx, pos, kb, 0., Some(speed));
                } else {
                    ctx.knockback(target_idx, pos, kb, 0.0);
                }
                let after_pos = ctx.room.entities.position(target_idx);
                if type_id == halcyon_data::EntityTemplate::Glaive.as_raw()
                    && ctx.talent_special() == TalentSpecial::GlaiveAfterburnPuntStun
                {
                    let rank_a = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
                    let base_a = ctx.eval_var(
                        "Ability__Glaive__A",
                        rank_a,
                        ValueSpec::dmg(0, [100.0, 150.0, 200.0, 250.0, 300.0], 1.3, 0.0, 0.0),
                    );
                    let mod_dmg = ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(0.7);
                    let stun_sec = ctx.talent_mod("STUN_DURATION").unwrap_or(1.0);
                    let punt_dmg = base_a * mod_dmg;
                    let caster_team = ctx.caster_team();
                    let path_hits: Vec<usize> = ctx
                        .room
                        .entities
                        .iter()
                        .enumerate()
                        .filter_map(|(j, e)| {
                            (j != target_idx
                                && e.team != caster_team
                                && ctx.room.entities.hp(j) > 0.0
                                && matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                                && crate::combat::line_distance(
                                    ctx.room.entities.position(j),
                                    before_pos,
                                    after_pos,
                                ) <= 2.2)
                                .then_some(j)
                        })
                        .collect();
                    for pj in path_hits {
                        ctx.deal_damage(pj, punt_dmg, DamageSchool::Crystal, 0.0, false);
                        ctx.apply_stun(pj, stun_sec);
                    }
                }
            }
        }

        // Catherine Quick Pursuit (B Epic): while Stormguard B is active, basic attacks reduce A & C cooldowns.
        if type_id == 242 && ctx.talent_special() == TalentSpecial::CatherineQuickPursuitCdr {
            let b_active = ctx.kit().is_some_and(|k| ctx.tick < k.timers[0])
                || ctx
                    .room
                    .entities
                    .status(ctx.caster)
                    .captain_effects
                    .read()
                    .stormguard
                    .is_some();
            if b_active {
                let pct_a = ctx.talent_mod("COOLDOWN_REDUCTION_A").unwrap_or(0.1);
                let pct_c = ctx.talent_mod("COOLDOWN_REDUCTION_C").unwrap_or(0.05);
                for (slot, pct) in [(AbilitySlot::A, pct_a), (AbilitySlot::C, pct_c)] {
                    let cd = ctx.room.entities.cooldown(ctx.caster)[slot.idx()];
                    if cd > ctx.tick && pct > 0.0 {
                        let rem = cd - ctx.tick;
                        let cut = ((rem as f32 * pct).round() as u64).max(1);
                        ctx.shorten_slot_cd(slot, cut);
                    }
                }
            }
        }

        // Trigger Heroic Perk basic attack hook & built-in cleave/splash.
        let mut roll_targets = Vec::new();
        if let Some(spec) = crate::heroes::kits::kit_spec(type_id) {
            if let Some(on_aa) = spec.perk.on_basic_attack {
                let (bonus_dmg, school) = on_aa(&mut ctx, target_idx, base_damage, was_crit);
                if bonus_dmg > 0.0 {
                    ctx.deal_damage(target_idx, bonus_dmg, school, 0.0, false);
                }
            }
            if spec.perk.basic_cleave_radius > 0.0 && spec.perk.basic_cleave_fraction > 0.0 {
                let origin = ctx.room.entities.position(attacker);
                let center = ctx.room.entities.position(target_idx);
                let direction_x = center.x - origin.x;
                let direction_y = center.y - origin.y;
                let cleave_dmg = base_damage * spec.perk.basic_cleave_fraction;
                let nearby = ctx.enemies_in_radius(center, spec.perk.basic_cleave_radius, false);
                for oj in nearby.into_iter().filter(|&index| index != target_idx) {
                    let position = ctx.room.entities.position(oj);
                    let along_attack = (position.x - origin.x) * direction_x
                        + (position.y - origin.y) * direction_y;
                    // Lance's thrust and Leo's sweep extend forward from the attacker.
                    if along_attack < 0.0 {
                        continue;
                    }
                    let m = if ctx.room.entities[oj].kind == Kind::Hero {
                        1.0
                    } else {
                        0.5
                    };
                    let effect = if lance {
                        if roll.is_some() {
                            roll_targets.push(oj);
                        }
                        crate::ImpactEffect::LanceStrike {
                            secondary: true,
                            empowered: emp.is_some(),
                        }
                    } else {
                        crate::ImpactEffect::Standard
                    };
                    ctx.deal_damage_with_effect(
                        oj,
                        cleave_dmg * m,
                        DamageSchool::Weapon,
                        0.0,
                        false,
                        effect,
                    );
                }
            }
        }
        if let Some((weapon, crystal)) = roll {
            // ARAL 00 #42573..42581: only the cleave portion is halved
            // on minions, and the primary target gets its bonus last.
            for victim in roll_targets.into_iter().chain([target_idx]) {
                for (amount, school, follows_weapon) in [
                    (weapon, DamageSchool::Weapon, false),
                    (crystal, DamageSchool::Crystal, weapon > 0.),
                ] {
                    if amount > 0. {
                        ctx.deal_damage_with_effect(
                            victim,
                            amount,
                            school,
                            0.,
                            false,
                            crate::ImpactEffect::LanceRollBonus { follows_weapon },
                        );
                    }
                }
            }
        }
    }

    /// Hook called on unit kill or assist to trigger Heroic Perks & kill/assist Talents.
    pub(crate) fn kit_on_kill_assist(
        &mut self,
        actor: usize,
        victim: usize,
        is_killer: bool,
        events: &mut Vec<Event>,
    ) {
        if !self.hero_kit_enabled() || actor >= self.entities.len() || victim >= self.entities.len()
        {
            return;
        }
        let is_hero = self.entities[victim].kind == Kind::Hero;
        let type_id = self.entities[actor].type_id;
        let before = *self.entities.cooldown(actor);
        let mut ctx = HeroKitContext::new(self, events, actor);

        if is_hero
            && let Some(t) = ctx.active_talent().cloned()
            && let Some(s) = find_talent(&t.id)
        {
            match s.special {
                TalentSpecial::RingoAnotherRoundKillReset => {
                    ctx.reset_slot_cd_for_event(AbilitySlot::C);
                }
                TalentSpecial::AnkaRefreshAllOnKill => {
                    ctx.reset_slot_cd_for_event(AbilitySlot::A);
                    ctx.reset_slot_cd_for_event(AbilitySlot::B);
                    ctx.reset_slot_cd_for_event(AbilitySlot::C);
                }
                TalentSpecial::IshtarKillStackDefenses => {
                    let max_stacks = ctx
                        .talent_mod("MAX_STACKS")
                        .unwrap_or(10.0)
                        .round()
                        .clamp(1.0, 30.0) as u8;
                    ctx.add_mark(actor, marks::ISHTAR_INDOMITABLE, 1, max_stacks, 3600.0);
                }
                TalentSpecial::None
                | TalentSpecial::Modeled(_)
                | TalentSpecial::BonusAttackRange
                | TalentSpecial::BonusAttackSpeed
                | TalentSpecial::BonusAttackSpeedCooldown
                | TalentSpecial::BonusCooldown
                | TalentSpecial::BonusCritChance
                | TalentSpecial::BonusCritChanceDamage
                | TalentSpecial::BonusCritDamage
                | TalentSpecial::BonusCrystal
                | TalentSpecial::BonusCrystalPierce
                | TalentSpecial::BonusCrystalVamp
                | TalentSpecial::BonusDamageAttackSpeed
                | TalentSpecial::BonusDefense
                | TalentSpecial::BonusMovementSpeed
                | TalentSpecial::BonusRegen
                | TalentSpecial::BonusWeapon
                | TalentSpecial::BonusWeaponPierce
                | TalentSpecial::BonusWeaponVamp
                | TalentSpecial::AdagioGiftFortified
                | TalentSpecial::AdagioHealingVerseAllies
                | TalentSpecial::AlphaAccelerationMoveSpeed
                | TalentSpecial::AlphaPrimeTimeFortified
                | TalentSpecial::ArdanFullSelfVanguard
                | TalentSpecial::ArdanKnockoutPush
                | TalentSpecial::BaptisteArmyDualWave
                | TalentSpecial::BaptisteReaperOverflowSouls
                | TalentSpecial::BaronTurboJetsTripleShot
                | TalentSpecial::BlackfeatherPointGuardAllies
                | TalentSpecial::CaineDoubleBullets
                | TalentSpecial::CaineOnceMoreInvuln
                | TalentSpecial::CaineHigherExecuteNoRefresh
                | TalentSpecial::CatherineAdvancingGuardPower
                | TalentSpecial::CatherineQuickPursuitCdr
                | TalentSpecial::CatherineShockwaveKnockbackStun
                | TalentSpecial::CelesteFourCollapses
                | TalentSpecial::CelesteChainSupernova
                | TalentSpecial::CelesteYoungStarDoT
                | TalentSpecial::ChurnwalkerHealShareTrade
                | TalentSpecial::ChurnwalkerTormentCloud
                | TalentSpecial::ChurnwalkerGrapplePull
                | TalentSpecial::FlickerDustRootAndSpeed
                | TalentSpecial::FlickerStealthRegen
                | TalentSpecial::FortressWolvesCritChance
                | TalentSpecial::FortressSpawnWolvesOnAb
                | TalentSpecial::GlaiveBloodsongStun
                | TalentSpecial::GlaiveTwistedDash
                | TalentSpecial::GlaiveAfterburnPuntStun
                | TalentSpecial::GraceUnitedFrontSelfHeal
                | TalentSpecial::GrumpjawEatMultiple
                | TalentSpecial::GrumpjawGrumpyPathDamage
                | TalentSpecial::GrumpjawHangryLifesteal
                | TalentSpecial::GwenThreeCards
                | TalentSpecial::IdrisTripleChakram
                | TalentSpecial::IdrisBothPaths
                | TalentSpecial::IdrisShimmerHeal
                | TalentSpecial::InaraDanceHealAllies
                | TalentSpecial::InaraInvulnOnDash
                | TalentSpecial::IshtarWhirlRoot
                | TalentSpecial::IshtarBladeAttackSpeedStacks
                | TalentSpecial::JouleLeapResetNoStun
                | TalentSpecial::JouleThunderSpeed
                | TalentSpecial::KarasTwisterHeal
                | TalentSpecial::KarasDoubleGust
                | TalentSpecial::KarasDevilsDustAoE
                | TalentSpecial::KenseiMaxStacksOnHit
                | TalentSpecial::KenseiEmpoweredInvuln
                | TalentSpecial::KenseiResetOnUltHit
                | TalentSpecial::KestrelCamoRefillsGlimmershot
                | TalentSpecial::KestrelDoubleArrow
                | TalentSpecial::KestrelUltPierces
                | TalentSpecial::KineticTripleBurstA
                | TalentSpecial::KineticHitAReducesB
                | TalentSpecial::KoshkaAttacksReduceCdr
                | TalentSpecial::KoshkaUltAoEStun
                | TalentSpecial::KrulUltMaxWeakness
                | TalentSpecial::KrulSmiteHealsAllies
                | TalentSpecial::LanceWallGrantsAllyBarrier
                | TalentSpecial::LanceRollDamagesPath
                | TalentSpecial::LanceBasicReducesAC
                | TalentSpecial::LeoTurboMoveSpeed
                | TalentSpecial::LeoCycloneTaunt
                | TalentSpecial::LeoUltEmpowersBoth
                | TalentSpecial::LorelaiStunExtended
                | TalentSpecial::LorelaiUltInvulnerability
                | TalentSpecial::LyraTwinMissilesNoSlow
                | TalentSpecial::LyraGythianWardCleanseBarrier
                | TalentSpecial::MagnusMarkReveals
                | TalentSpecial::MagnusMarkNotConsumed
                | TalentSpecial::MagnusHitReducesAllCdr
                | TalentSpecial::MaleneShadowBExplosion
                | TalentSpecial::MaleneShadowAFear
                | TalentSpecial::MaleneLightBAllyBarrierBoom
                | TalentSpecial::MihoTrueBurstNoUnguarded
                | TalentSpecial::MihoUltHealsAllies
                | TalentSpecial::OzoUltBonusCharge
                | TalentSpecial::OzoCircusHealsAllies
                | TalentSpecial::OzoThirdBounceReset
                | TalentSpecial::PetalFastTrampoline
                | TalentSpecial::PetalUltKnockback
                | TalentSpecial::PetalSeedHeavyNoKnockback
                | TalentSpecial::PhinnBResetsAAndHalfCost
                | TalentSpecial::PhinnBGrantsSpeed
                | TalentSpecial::PhinnRapidRegen
                | TalentSpecial::ReimSpirePathDamage
                | TalentSpecial::ReimLongFortified
                | TalentSpecial::ReimChillBarrierSlowImmune
                | TalentSpecial::RezaDashBarrier
                | TalentSpecial::RezaDashAppliesFirestarter
                | TalentSpecial::RezaUltAttackSpeedDuration
                | TalentSpecial::RingoSplitShotB
                | TalentSpecial::RingoSpikedBrewBounce
                | TalentSpecial::RonaWhirlwindMoveSpeed
                | TalentSpecial::RonaAttacksReduceA
                | TalentSpecial::RonaMaxBloodrage
                | TalentSpecial::SawPiercingBasics
                | TalentSpecial::SawRoadieGrantsSpinUpAndCdr
                | TalentSpecial::SawSpinUpSpeedNotSlow
                | TalentSpecial::SamuelFrequentPerk
                | TalentSpecial::SamuelSleepNeverWakes
                | TalentSpecial::SamuelSlowingDriftingDark
                | TalentSpecial::SanfengReverseFling
                | TalentSpecial::SanfengDivineFistSlow
                | TalentSpecial::SanfengCounterRefreshesA
                | TalentSpecial::SilvernailExtraBoltAndCRange
                | TalentSpecial::SilvernailThreeFlasks
                | TalentSpecial::SilvernailTripwireTriangle
                | TalentSpecial::SkaarfSpitfireDropsGoop
                | TalentSpecial::SkaarfSplitfireThreeCones
                | TalentSpecial::SkaarfFastFlashFire
                | TalentSpecial::SkyeSuriGrantsSpeed
                | TalentSpecial::SkyePiercingBarrage
                | TalentSpecial::TakaKakuHealInvuln
                | TalentSpecial::TakaUltChainsTargets
                | TalentSpecial::TonyJawbreakerAoE
                | TalentSpecial::TonyImmuneToTaunted
                | TalentSpecial::TonyPerkAspdBarrier
                | TalentSpecial::VaryaSpearStuns
                | TalentSpecial::VaryaFastArcBarrier
                | TalentSpecial::VaryaExtraGlobalStrikes
                | TalentSpecial::ViolaDoubleHarmonyStacks
                | TalentSpecial::ViolaBalladAmpAndDr
                | TalentSpecial::ViolaChordChargesAndUltReset
                | TalentSpecial::VoxExtraBounce
                | TalentSpecial::VoxBasicAttackBarrier
                | TalentSpecial::WarhawkGrenadeHealsAllies
                | TalentSpecial::WarhawkRocketMoreKnockback
                | TalentSpecial::WarhawkFiveBarrageMissiles
                | TalentSpecial::YatesFlailHeavyThirdHit
                | TalentSpecial::YatesFastUlt
                | TalentSpecial::YlvaThreeBindingMines
                | TalentSpecial::YlvaDropMineOnB => {}
            }
        }

        if let Some(spec) = crate::heroes::kits::kit_spec(type_id)
            && let Some(cb) = spec.perk.on_kill_assist
        {
            cb(&mut ctx, victim, is_killer, is_hero);
        }
        // Both the perk and the talent can reset the same slot. Only
        // publish timers that changed from running to ready.
        if is_hero {
            for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                if before[slot.idx()] > self.tick
                    && self.entities.cooldown(actor)[slot.idx()] == self.tick
                {
                    events.push(
                        crate::HeroAbilityEvent::TakedownCooldownReset {
                            source: self.entities[actor].id,
                            slot,
                        }
                        .into(),
                    );
                }
            }
        }
    }

    /// Clean temporary HeroKit combat state on death while retaining permanent stacks & talent.
    pub(crate) fn kit_on_death(&mut self, i: usize) {
        if i >= self.entities.len() {
            return;
        }
        let type_id = self.entities[i].type_id;
        self.finish_charge_cooldown(i);
        for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
            if self
                .entities
                .hero_kit(i)
                .is_some_and(|k| k.step_stage[slot.idx()] > 0)
            {
                self.move_recast_cooldown(i, slot, self.tick);
            }
        }
        if type_id == halcyon_data::EntityTemplate::Skye.as_raw() {
            self.finish_skye_barrage(i);
        }
        let tick = self.tick;
        let Some(k) = self.entities.hero_kit_mut(i) else {
            return;
        };
        k.packmates = None;
        k.fear_until = 0;
        k.fear_source = 0;
        k.sleep_until = 0;
        k.sleep_unwaking = false;
        k.sleep_source = 0;
        k.musical_notes = [None; 3];
        k.musical_note_count = 0;
        k.taunt_until = 0;
        k.taunt_target = 0;
        k.stealth_source = None;
        k.stealth_until = 0;
        k.stealth_grace_until = 0;
        k.stealth_speed = 0.0;
        k.forced_move_lock_until = 0;
        if type_id == halcyon_data::EntityTemplate::Amael.as_raw() {
            k.timers = [0; 4];
            k.counters = [0; 4];
        }
        if type_id == halcyon_data::EntityTemplate::Idris.as_raw() {
            k.shimmer_strike = None;
            k.timers[crate::heroes::native::chakram::STAMINA_PAUSE] = 0;
            k.timers[crate::heroes::native::chakram::DONT_CATCH] = 0;
            k.timers[crate::heroes::native::chakram::POST_ABILITY] = 0;
            k.timers[crate::heroes::native::chakram::AFTER_MOVEMENT] = 0;
        }
        if type_id == halcyon_data::EntityTemplate::Lance.as_raw() {
            k.timers[crate::heroes::kits::LANCE_STAMINA_PAUSE] = 0;
        }
        k.unstoppable_until = 0;
        k.untargetable_until = 0;
        k.fortified_health = 0.0;
        k.fortified_until = 0;
        k.fortified_by = None;
        k.rona_whirlwind_fortification = None;
        k.mortal_wound_until = 0;
        k.mortal_wound_source = None;
        k.empowered_attacks = 0;
        k.empowered_until = 0;
        k.recast_until = [0; 3];
        k.recast_ready_at = [0; 3];
        k.recast_target = [0; 3];
        k.step_stage = [0; 3];
        k.buffs.retain(|b| b.until >= tick + TICK_HZ * 600);
        k.mistral_stacks_until.clear();
        if type_id == halcyon_data::EntityTemplate::Skye.as_raw() {
            k.skye_strike = None;
            k.lock_target_id = 0;
            k.lock_target_until = 0;
        }
        if type_id == halcyon_data::EntityTemplate::Saw.as_raw() {
            k.timers[2] = 0;
            k.counters[2] = 0;
        }
        if crate::heroes::kits::kit_spec(type_id).is_some_and(|s| s.hero_id == "Ishtar")
            && let Some(m) = k.marks.get_mut(&marks::ISHTAR_INDOMITABLE)
        {
            m.stacks = m.stacks.saturating_sub(1);
            if m.stacks == 0 {
                k.marks.remove(&marks::ISHTAR_INDOMITABLE);
            }
        }
        self.entities.sync_visibility_flags(i, tick);
        self.entities.sync_shield_state(i, tick);
    }
}
