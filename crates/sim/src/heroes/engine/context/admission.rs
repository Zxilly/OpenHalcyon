//! Read-only HeroKit admission. Resolve the active variant, charge use,
//! price and targeting against one snapshot before committing anything.
use super::{
    AbilityKitSpec, AbilitySlot, CastTarget, ChargeUse, EvalInputs, KitStatBonus, ResourceKind,
    Room, TICK_HZ, TalentSpecial, ValidatedKitCast, ValueSpec, find_talent, seconds_to_ticks,
    talents,
};
use crate::combat::casting::KitCheck;
use crate::heroes::engine::{CastGate, HeroKitSpec, HeroSlot, MusicalNote};

/// Keep the resolved variant and stat inputs together. Admission, the
/// charge clock and range queries must evaluate the same data rows.
#[derive(Clone, Copy)]
struct CastValues<'a> {
    book: Option<&'a super::HeroKitBook>,
    hero: u16,
    ability: &'static AbilityKitSpec,
    rank: u8,
    inputs: EvalInputs,
    cdr: f32,
}

impl CastValues<'_> {
    fn eval(&self, value: ValueSpec) -> f32 {
        value.resolve(
            self.book,
            self.hero,
            self.ability.ability_id,
            self.rank,
            self.inputs,
        )
    }
}

impl Room<'_> {
    /// Match the variant to the requested button before validation. A
    /// multi-stage A cannot borrow a C2 from another controller.
    pub(super) fn resolve_kit_action(
        &self,
        i: usize,
        slot: AbilitySlot,
        spec: &'static HeroKitSpec,
    ) -> Option<(HeroSlot, &'static AbilityKitSpec, Option<u8>)> {
        let kit = self.entities.hero_kit(i);
        let recast = kit
            .filter(|k| self.tick < k.recast_until[slot.idx()])
            .map(|k| k.step_stage[slot.idx()]);
        let action = if slot == AbilitySlot::C
            && spec.type_id == halcyon_data::EntityTemplate::Viola.as_raw()
            && let Some(k) = kit
            && k.musical_note_count >= 3
        {
            match k.count_notes(MusicalNote::Discord) {
                0 => HeroSlot::C,
                1 => HeroSlot::C2,
                2 => HeroSlot::C3,
                _ => HeroSlot::C4,
            }
        } else if recast.is_some() || kit.is_some_and(|k| k.form == 1) {
            HeroSlot::alternate(slot)
        } else {
            HeroSlot::primary(slot)
        };
        let ability = spec.variant(action).filter(|ab| ab.executable())?;
        Some((action, ability, recast))
    }

    pub(crate) fn kit_ammo_charges(&self, i: usize, slot: AbilitySlot) -> u8 {
        self.available_charges(i, slot, self.kit_max_charges(i, slot))
    }

    fn available_charges(&self, i: usize, slot: AbilitySlot, capacity: u8) -> u8 {
        self.entities
            .hero_kit(i)
            .filter(|k| k.charges_initialized[slot.idx()])
            .map_or(capacity, |k| k.charges[slot.idx()].min(capacity))
    }

    pub(crate) fn kit_max_charges(&self, i: usize, slot: AbilitySlot) -> u8 {
        let Some(ab) = self.active_ability_spec(i, slot) else {
            return 0;
        };
        let rank = self.entities.ability_ranks(i)[slot.idx()].max(1);
        self.charge_capacity(i, slot, ab, rank)
    }

    fn charge_capacity(&self, i: usize, slot: AbilitySlot, ab: &AbilityKitSpec, rank: u8) -> u8 {
        let e = &self.entities[i];
        let mut base = ab
            .charges
            .resolve(
                self.abilities.hero_kits.as_ref(),
                e.type_id,
                ab.ability_id,
                rank,
                EvalInputs::default(),
            )
            .round() as u8;
        if let Some(t) = self.entities.hero_kit(i).and_then(|k| k.talent.as_ref()) {
            let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
            let bonus = talents::talent_bonus_charges(
                t,
                slot,
                e.item_stats.crystal,
                e.stats.weapon,
                loaded,
            )
            .saturating_add(talents::talent_overdrive_bonus_charges(
                t,
                slot,
                rank,
                e.item_stats.crystal,
                e.stats.weapon,
                loaded,
            ));
            if bonus > 0 {
                base = base.max(1).saturating_add(bonus);
            }
        }
        base
    }

    fn cast_values(
        &self,
        i: usize,
        ability: &'static AbilityKitSpec,
        rank: u8,
        bonus: &KitStatBonus,
    ) -> CastValues<'_> {
        let e = &self.entities[i];
        CastValues {
            book: self.abilities.hero_kits.as_ref(),
            hero: e.type_id,
            ability,
            rank,
            inputs: EvalInputs {
                cp: e.item_stats.crystal + bonus.crystal_flat,
                wp: e.stats.weapon + bonus.weapon_flat,
                bonus_wp: e.item_stats.bonus_weapon + bonus.weapon_flat,
                bonus_hp: self.entities.bonus_hp(i),
                alt: (self.entities.max_energy(i) - 200.0).max(0.0),
                bonus_as: (e.item_stats.attack_speed + bonus.attack_speed).max(0.0),
            },
            cdr: e.item_stats.cooldown + bonus.cooldown_accel,
        }
    }

    fn bound_cooldown_seconds(&self, i: usize, slot: AbilitySlot, values: &CastValues<'_>) -> f32 {
        let raw = values.eval(values.ability.cooldown);
        self.adjusted_cooldown_seconds(i, slot, raw, values.inputs, values.cdr)
    }

    /// A subsequent charge uses the current rank and the same hydrated
    /// cooldown and stat inputs as the first charge.
    pub(crate) fn kit_cooldown_seconds(
        &self,
        i: usize,
        slot: AbilitySlot,
        bonus: &KitStatBonus,
    ) -> Option<f32> {
        let ab = self.active_ability_spec(i, slot)?;
        let rank = self.entities.ability_ranks(i)[slot.idx()].max(1);
        let values = self.cast_values(i, ab, rank, bonus);
        Some(self.bound_cooldown_seconds(i, slot, &values))
    }

    pub(crate) fn kit_effective_range(&self, i: usize, slot: AbilitySlot) -> Option<f32> {
        self.entities.get(i)?;
        self.kit_range_with_radius(i, slot, self.kit_aim_radius(i, slot))
    }

    pub(crate) fn kit_range_with_radius(
        &self,
        i: usize,
        slot: AbilitySlot,
        radius: Option<f32>,
    ) -> Option<f32> {
        let ab = self.active_ability_spec(i, slot)?;
        let rank = self.entities.ability_ranks(i)[slot.idx()].max(1);
        let values = self.cast_values(i, ab, rank, &self.kit_bonus_stats(i));
        Some(self.kit_range(i, slot, &values, radius))
    }

    fn kit_range(
        &self,
        i: usize,
        slot: AbilitySlot,
        values: &CastValues<'_>,
        radius: Option<f32>,
    ) -> f32 {
        let inputs = values.inputs;
        // Explicit aim policies own their projection radius. For table-driven
        // casts the generic fallback must not extend a shorter loaded rank.
        const DEFAULT_REACH: f32 = 1.5;
        let range = radius.unwrap_or_else(|| {
            values
                .ability
                .range
                .measure(DEFAULT_REACH, |spec| values.eval(spec))
        });
        if let Some(t) = self.entities.hero_kit(i).and_then(|k| k.talent.as_ref()) {
            let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
            if slot == AbilitySlot::A
                && values.hero == halcyon_data::EntityTemplate::Skaarf.as_raw()
                && talents::find_talent(&t.id)
                    .is_some_and(|s| s.special == TalentSpecial::SkaarfSpitfireDropsGoop)
            {
                return 9.;
            }
            // Heavy Hitter subtracts reach. Retain the reduction floor
            // without extending an already shorter authored range.
            let bonus = talents::talent_bonus_range(t, slot, inputs.cp, inputs.wp, loaded);
            return (range + bonus).max(range.min(DEFAULT_REACH));
        }
        range
    }

    pub(crate) fn kit_instant_self_radius(&self, i: usize, slot: AbilitySlot) -> Option<f32> {
        use crate::heroes::engine::PrimitiveEffect;

        self.entities.get(i)?;
        let ab = self.active_ability_spec(i, slot)?;
        let eval_rank = self.entities.ability_ranks(i)[slot.idx()].max(1);
        let values = self.cast_values(i, ab, eval_rank, &self.kit_bonus_stats(i));
        // The self-cast preview must agree with the effect, even below
        // the default search radius for abilities without an authored area.
        let area = |spec: ValueSpec| spec.measure(1.5, |v| values.eval(v));
        let mut max_radius = 0.0_f32;
        for eff in ab.effects {
            let rad = match *eff {
                PrimitiveEffect::GroundAoE { radius, .. }
                | PrimitiveEffect::DelayedBlast { radius, .. }
                | PrimitiveEffect::AllyHealBarrier { radius, .. } => area(radius),
                PrimitiveEffect::TrapZone { blast_radius, .. } => area(blast_radius),
                PrimitiveEffect::SegmentBarrier { radius_or_span, .. } => area(radius_or_span),
                PrimitiveEffect::DashBlink { arrival_radius, .. } => {
                    if arrival_radius > 0. {
                        arrival_radius.max(1.5)
                    } else {
                        0.
                    }
                }
                PrimitiveEffect::TargetedStrike { .. }
                | PrimitiveEffect::SkillshotProjectile { .. }
                | PrimitiveEffect::ConeWave { .. }
                | PrimitiveEffect::SelfBuff { .. }
                | PrimitiveEffect::ChannelBeam { .. }
                | PrimitiveEffect::SummonPet(_)
                | PrimitiveEffect::StealthMode { .. }
                | PrimitiveEffect::MarkStacks { .. }
                | PrimitiveEffect::ExecuteDamage { .. }
                | PrimitiveEffect::CleanseImmune { .. }
                | PrimitiveEffect::FormSwap { .. }
                | PrimitiveEffect::AmmoPool { .. }
                | PrimitiveEffect::RefreshCooldown { .. }
                | PrimitiveEffect::OpenRecast { .. } => 0.0,
            };
            max_radius = max_radius.max(rad);
        }
        if max_radius > 0.0 {
            Some(max_radius)
        } else {
            Some(self.kit_range(i, slot, &values, self.kit_aim_radius(i, slot)))
        }
    }

    fn check_gate(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        values: &CastValues<'_>,
    ) -> Result<Option<u32>, &'static str> {
        let e = &self.entities[i];
        let kit = self.entities.hero_kit(i);
        let gate = values.ability.gate;
        match gate {
            CastGate::None => {}
            CastGate::RequiresFullResource => {
                if self.kit_resource_value(i) + 0.01 < self.kit_resource_max(i) {
                    return Err("insufficient resource");
                }
            }
            CastGate::RequiresMinimumResource(name, fallback) => {
                let minimum = values.eval(ValueSpec::var(name, [f32::from(fallback); 5]));
                if self.kit_resource_value(i) < minimum {
                    return Err("insufficient resource");
                }
            }
            CastGate::RequiresTetheredTarget(mark) => {
                if self.tethered_targets(i, mark).next().is_none() {
                    return Err("no tethered target");
                }
            }
            CastGate::RequiresStoredMark(mark) | CastGate::RequiresSelectedMark(mark) => {
                let id = if matches!(gate, CastGate::RequiresStoredMark(_)) {
                    let stored = kit.map_or(0, |k| k.recast_target[slot.idx()]);
                    if matches!(target, CastTarget::Entity(id) if id != e.id && id != stored) {
                        return Err("wrong marked target");
                    }
                    stored
                } else if let CastTarget::Entity(id) = target {
                    id
                } else {
                    return Err("target required");
                };
                let victim = self.index(id).ok_or("unknown marked target")?;
                if self.entities[victim].team == e.team
                    || self.entities.hp(victim) <= 0.
                    || self.is_untargetable(victim)
                    || self.active_mark_stacks(victim, mark, Some(e.id)) == 0
                {
                    return Err("invalid marked target");
                }
                return Ok(Some(id));
            }
            CastGate::RequiresLockedTarget => {
                let has_lock = kit.is_some_and(|k| {
                    self.tick < k.lock_target_until
                        && self
                            .index(k.lock_target_id)
                            .is_some_and(|j| self.entities.hp(j) > 0.0)
                });
                if !has_lock {
                    return Err("no locked target");
                }
            }
            CastGate::RequiresRebootReady => {
                let ready = match self.entities.reboot(i) {
                    None => true,
                    Some(crate::heroes::native::reboot::Phase::Recharging { until, .. }) => {
                        self.tick >= until
                    }
                    Some(crate::heroes::native::reboot::Phase::Rebooting { .. }) => false,
                };
                if !ready {
                    return Err("reboot on cooldown");
                }
            }
            CastGate::RequiresNotRecentlyDamaged => {
                let last_dmg = kit.map_or(0, |k| k.last_damaged_tick);
                // Active Camo scales the damage lock with bonus weapon
                // power. Ignore a short lock entirely, before tick rounding.
                let mut camo = *values;
                camo.inputs.wp = values.inputs.bonus_wp;
                let lock = camo.eval(ValueSpec::var_wp("DisableOnTakeDamage", [2.5; 5], -0.01));
                let minimum = camo.eval(ValueSpec::var("IgnoreDisablesLessThan", [0.5; 5]));
                if last_dmg > 0 && lock >= minimum && self.tick < last_dmg + seconds_to_ticks(lock)
                {
                    return Err("recently damaged");
                }
            }
            CastGate::RequiresMusicalChord3 => {
                let ready = kit.is_some_and(|k| k.musical_note_count >= 3);
                if !ready {
                    return Err("requires 3 musical notes");
                }
            }
            CastGate::RequiresEmpowered => {
                let ready =
                    kit.is_some_and(|k| k.empowered_attacks > 0 || self.tick < k.empowered_until);
                if !ready {
                    return Err("requires empowerment");
                }
            }
            CastGate::RequiresOutOfCombat => {
                let last = kit.map_or(0, |k| k.last_damaged_tick.max(k.last_attack_tick));
                if last > 0 && self.tick < last + TICK_HZ * 3 {
                    return Err("in combat");
                }
            }
        }

        Ok(None)
    }

    pub(crate) fn validate_kit_cast(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        check: KitCheck,
    ) -> Result<ValidatedKitCast, &'static str> {
        if !self.hero_kit_enabled() {
            return Err("ability unavailable");
        }
        let e = &self.entities[i];
        let Some(spec) = crate::heroes::kits::kit_spec(e.type_id) else {
            return Err("ability unavailable");
        };
        let (action, ab, recast_stage) = self
            .resolve_kit_action(i, slot, spec)
            .ok_or("ability unavailable")?;
        let rank = self.entities.ability_ranks(i)[slot.idx()];
        let allow_unlearned_ult = slot == AbilitySlot::C && spec.ult_from_level_one && rank == 0;
        if rank == 0 && !allow_unlearned_ult {
            return Err("ability unlearned");
        }
        let eval_rank = rank.max(1);

        let rt = self.entities.ability_runtime(i);
        let kit = self.entities.hero_kit(i);
        if (rt.status.silence.active(self.tick)
            || rt.status.stun.active(self.tick)
            || kit.is_some_and(|k| self.tick < k.fear_until || self.tick < k.sleep_until))
            && !(ab.castable_while_cc && self.fleeting_song_prepared(i))
        {
            return Err("crowd controlled");
        }

        let is_recast = recast_stage.is_some();
        if kit.is_some_and(|k| k.shimmer_strike.is_some())
            && !(slot == AbilitySlot::C && is_recast && matches!(target, CastTarget::Point(_)))
        {
            return Err("shimmer strike in progress");
        }
        let remaining = if is_recast {
            if kit.is_some_and(|k| self.tick < k.recast_ready_at[slot.idx()]) {
                return Err("cooldown");
            }
            None
        } else {
            if self.tick < rt.cooldown[slot.idx()]
                || kit
                    .and_then(|k| k.effect_cooldown)
                    .is_some_and(|effect| effect.slot() == slot)
            {
                return Err("cooldown");
            }
            let capacity = self.charge_capacity(i, slot, ab, eval_rank);
            if capacity > 0 {
                let available = self.available_charges(i, slot, capacity);
                Some(available.checked_sub(1).ok_or("cooldown")?)
            } else {
                None
            }
        };

        let values = self.cast_values(i, ab, eval_rank, &self.kit_bonus_stats(i));
        let marked_target = self.check_gate(i, slot, target, &values)?;
        if let Some(check_target) = ab.check_target {
            check_target(self, i, target)?;
        }

        let inputs = values.inputs;

        let mut cost = if is_recast || check.prepaid() {
            0.0
        } else if self.is_aral_lane()
            && e.type_id == halcyon_data::EntityTemplate::Blackfeather.as_raw()
            && slot == AbilitySlot::A
        {
            // Feint of Heart: 8454884c #7094, #9072, #16153 and all nine
            // casts in 2f7085e8 debit 50 despite the catalog's 60.
            50.
        } else {
            values.eval(ab.cost)
        };
        if let Some(t) = kit.and_then(|k| k.talent.as_ref()) {
            let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
            if let Some(em) = talents::eval_talent_mod(
                &t.id,
                "ENERGY_MODIFIER",
                t.level,
                inputs.cp,
                inputs.wp,
                loaded,
            )
            .or_else(|| {
                talents::eval_talent_mod(
                    &t.id,
                    "FOCUS_MODIFIER",
                    t.level,
                    inputs.cp,
                    inputs.wp,
                    loaded,
                )
            }) && find_talent(&t.id).is_some_and(|s| s.scope.matches(slot))
            {
                cost *= em.max(0.0);
            }
        }

        match spec.resource {
            ResourceKind::Energy => {
                if self.entities.energy(i) + 0.01 < cost {
                    return Err("insufficient energy");
                }
            }
            ResourceKind::None => {}
            _ => {
                if self.kit_resource_value(i) + 0.01 < cost {
                    return Err("insufficient resource");
                }
            }
        }

        let range = self.kit_range(i, slot, &values, check.aim_radius(self, i));
        self.check_kit_target(i, target, ab.targeting, range, check)?;

        // A free follow-up cannot replace the first press's rank or
        // modifiers with a sub-action's placeholder cooldown.
        let held = kit
            .filter(|_| is_recast)
            .and_then(|k| match check.cooldown() {
                super::CooldownAt::RecastEnd => {
                    Some(rt.cooldown[slot.idx()].saturating_sub(k.recast_until[slot.idx()]))
                }
                super::CooldownAt::ChargeEnd => k.charge_cooldown,
                _ => None,
            });
        let cooldown_seconds = held.map_or_else(
            || self.bound_cooldown_seconds(i, slot, &values),
            |ticks| ticks as f32 / TICK_HZ as f32,
        );
        let charge = remaining.map(|remaining| {
            let between_sec = kit
                .and_then(|k| k.talent.as_ref())
                .and_then(|t| {
                    let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
                    talents::talent_between_charges_override(
                        t,
                        slot,
                        self.entities[i].item_stats.crystal,
                        self.entities[i].stats.weapon,
                        loaded,
                    )
                })
                .unwrap_or_else(|| values.eval(ab.between_charges_cd));
            ChargeUse {
                remaining,
                interval: check.clock().ticks(between_sec),
            }
        });
        let windup_ticks =
            check.windup(|| self.kit_startup_seconds(i, slot, target, range, values));
        let startup_slow = ab
            .distance_delay
            .filter(|_| windup_ticks > 0)
            .map(|d| values.eval(d.movement_slow).clamp(0., 1.));
        Ok(ValidatedKitCast {
            windup_ticks,
            startup_slow,
            caster: i,
            slot,
            // Play and cancellation keep the input. Only the callback uses
            // the victim resolved and pinned by the marked-target gate.
            target: marked_target.map_or(target, CastTarget::Entity),
            marked_target,
            ability: ab,
            spec,
            action,
            recast_stage,
            cooldown_at: check.cooldown(),
            charge,
            rank: eval_rank,
            cost,
            energy_spent: (spec.resource == ResourceKind::Energy && cost > 0. && !is_recast)
                .then_some(cost),
            cooldown_seconds,
            cooldown_ticks: held.unwrap_or_else(|| check.clock().ticks(cooldown_seconds)),
        })
    }

    fn kit_startup_seconds(
        &self,
        i: usize,
        slot: AbilitySlot,
        target: CastTarget,
        range: f32,
        mut values: CastValues<'_>,
    ) -> f32 {
        let ab = values.ability;
        // 8454884c #7094..7107 and #9072..77 launch in the play frame.
        // The targeted lunge owns travel. A separate preparation here
        // stops the walk several ticks before the release pays Focus.
        if self.is_aral_lane()
            && self.entities[i].type_id == halcyon_data::EntityTemplate::Blackfeather.as_raw()
            && slot == AbilitySlot::A
        {
            return 0.;
        }
        let mut sec = if slot == AbilitySlot::A && self.varya_quick_spear_at(i) {
            values.eval(ValueSpec::var("FAST_STARTUP", [0.5; 5]))
        } else if let Some(delay) = ab.distance_delay {
            let origin = self.entities.position(i);
            let distance = match target {
                CastTarget::SelfCast => 0.,
                CastTarget::Entity(id) => self
                    .index(id)
                    .map_or(0., |j| origin.dist(self.entities.position(j))),
                CastTarget::Point(point) => origin.dist(point),
            }
            .min(range);
            let power = values.inputs.wp + values.inputs.cp;
            let cap = values.eval(delay.power_cap).max(0.);
            if power > cap {
                let ratio = cap / power;
                values.inputs.wp *= ratio;
                values.inputs.cp *= ratio;
            }
            let extra = (distance - values.eval(delay.after)).max(0.);
            values.eval(ab.startup) + extra * values.eval(delay.per_meter)
        } else {
            values.eval(ab.startup)
        };
        if let Some(t) = self.entities.hero_kit(i).and_then(|k| k.talent.as_ref()) {
            let loaded = self.abilities.hero_kits.as_ref().map(|b| &b.talents);
            sec = talents::talent_startup_seconds(
                t,
                slot,
                sec,
                self.entities[i].item_stats.crystal,
                self.entities[i].stats.weapon,
                loaded,
            );
        }
        sec
    }
}
