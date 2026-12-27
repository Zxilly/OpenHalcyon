//! Event-only hero ledger shared by the long arena runs and per-frame accounting tests.
use halcyon_data::{EntityTemplate, GameData};
use halcyon_sim::{
    BasicItem, CombatEvent, Event, HeroAbilityEvent, ItemEvent, LifecycleEvent, NativeItemStat,
    ProgressionEvent, PurchaseDelivery, RewardSource, TICK_HZ, World,
};

/// Float accumulation tolerance across per-tick additions and proportional pool scaling.
pub(super) const BAR_TOLERANCE: f32 = 0.05;
pub(super) const SHIELD_TOLERANCE: f32 = 0.05;
const XP_TOLERANCE: f32 = 0.05;
/// Exact coin sub-unit denominator matching `GoldIncome::PARTS_PER_COIN` (96ths).
pub(super) const COIN_PARTS: i64 = 96;
const HALF_COIN_PARTS: i64 = COIN_PARTS / 2;
const QUARTER_COIN_PARTS: i64 = COIN_PARTS / 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arena {
    HalcyonFold,
    Aral,
    Blitz,
    SovereignsRise,
}

pub(super) const SUBJECT_HERO: &str = "Ringo";
impl Arena {
    pub(super) const ALL: [Self; 4] = [
        Self::HalcyonFold,
        Self::Aral,
        Self::Blitz,
        Self::SovereignsRise,
    ];

    pub(super) const fn seats(self) -> usize {
        match self {
            Self::SovereignsRise => 10,
            _ => 6,
        }
    }

    pub(super) const fn teams(self) -> &'static [u8] {
        match self {
            Self::SovereignsRise => &[0, 0, 0, 0, 0, 1, 1, 1, 1, 1],
            _ => &[0, 1, 0, 1, 0, 1],
        }
    }

    pub(super) fn world(self) -> World {
        self.world_with_heroes(&[])
    }

    pub(super) fn world_with_heroes(self, overrides: &[(usize, &str)]) -> World {
        let data = GameData::builtin();
        let seats = u8::try_from(self.seats()).expect("seat count fits a byte");
        let mut world = World::from_data(71, seats, data).unwrap();
        if self != Self::SovereignsRise {
            world.use_six_human_roster().unwrap();
        }
        world.assign_teams(self.teams()).unwrap();
        world.enable_builtin_hero_kits();
        for seat in 0..self.seats() {
            let hero = overrides
                .iter()
                .find_map(|&(slot, name)| (slot == seat).then_some(name))
                .unwrap_or(SUBJECT_HERO);
            world.select_hero(seat, hero, data).unwrap();
        }
        match self {
            Self::HalcyonFold => world.use_halcyon_fold().unwrap(),
            Self::Aral => world.use_aral_lane().unwrap(),
            Self::Blitz => world.use_blitz().unwrap(),
            Self::SovereignsRise => world.use_sovereigns_rise_5v5(Some(data)).unwrap(),
        }
        for seat in 0..self.seats() {
            world.entities[seat].bot = false;
        }
        world
    }
}

/// Static per-hero growth & baseline values a wire client knows from hero definitions.
#[derive(Clone, Copy, Debug)]
pub(super) struct HeroGrowth {
    base_hp: f32,
    hp_per_level: f32,
    base_energy: f32,
    energy_per_level: f32,
}

impl HeroGrowth {
    fn for_name(name: &str) -> Self {
        let data = GameData::builtin();
        let unit = data
            .unit(name)
            .unwrap_or_else(|| panic!("builtin unit {name}"));
        Self {
            base_hp: unit.hp,
            hp_per_level: unit.hp_per_level,
            base_energy: unit.energy,
            energy_per_level: unit.energy_per_level,
        }
    }

    fn aral_base_hp(self, level: u8) -> f32 {
        self.hp_per_level
            .mul_add(f32::from(level.saturating_sub(1)), self.base_hp)
    }

    pub(super) fn alpha_reboot_max_hp(self, level: u8, max_energy: f32) -> f32 {
        let lvl = level.clamp(1, 12);
        let base = (600. + 2000. * f64::from(lvl - 1) / 11.) as f32;
        let base_en = self.base_energy + f32::from(lvl - 1) * self.energy_per_level;
        base + 0.65 * (max_energy - base_en).max(0.)
    }
}

/// Client-side pool resize matching `0x041C` (`resize_pool` in `items/shop.rs`).
fn resize_pool(current: f32, maximum: f32, delta: f32) -> f32 {
    if delta <= 0. {
        current.min(maximum + delta).max(0.)
    } else if current > 0. && maximum > 0. {
        current + current * (delta / maximum)
    } else {
        current
    }
}

/// Client-side level-up pool scaling matching `0x0434` (`level_up_pool` in `ecs/actors.rs`).
fn level_up_pool(current: f32, maximum: f32, gained: f32) -> f32 {
    let share = if maximum > 0. { current / maximum } else { 1. };
    gained.mul_add(share, current).min(maximum + gained)
}

/// One actor's complete 9-channel state as reconstructed purely from published events.
#[derive(Clone, Copy, Debug)]
pub(super) struct ShadowHero {
    arena: Arena,
    pub(super) seat: usize,
    pub(super) actor_id: u32,
    pub(super) growth: HeroGrowth,
    pub(super) hp: f32,
    pub(super) max_hp: f32,
    bonus_hp: f32,
    pub(super) energy: f32,
    pub(super) max_energy: f32,
    pub(super) barrier: f32,
    arc_until: u64,
    pub(super) fortified_health: f32,
    pub(super) gold_96ths: i64,
    // Varya sees ten 041D pairs before the whole-second settlement.
    // Delay rounding until then (a Rise pulse of 0.3 is not an integer
    // number of 96ths).
    pending_gold: f64,
    pending_xp: f64,
    pub(super) xp: f32,
    pub(super) level: u8,
    pub(super) rebooting: bool,
    pub(super) secondary_resource: Option<(f32, f32)>,
}

impl ShadowHero {
    pub(super) fn observe(world: &World, arena: Arena, seat: usize, hero_name: &str) -> Self {
        let growth = HeroGrowth::for_name(hero_name);
        let level = world.entities.level(seat);
        let max_hp = world.entities.max_hp(seat);
        let bonus_hp = if arena == Arena::Aral {
            max_hp - growth.aral_base_hp(level)
        } else {
            0.0
        };
        let shields = world.entities.shield_state(seat);
        let (pending_gold, pending_xp) = world.pending_passive_income(world.entities.view(seat));
        let gold_whole = i64::from(world.entities.gold(seat));
        let half_coin = world
            .ambient_gold(world.entities[seat].id)
            .is_some_and(|a| a.half_coin);
        Self {
            arena,
            seat,
            actor_id: world.entities[seat].id,
            growth,
            hp: world.entities.hp(seat) - world.entities.pending_hp_regen(seat),
            max_hp,
            bonus_hp,
            energy: world.entities.energy(seat) - world.entities.pending_energy_regen(seat),
            max_energy: world.entities.max_energy(seat),
            barrier: shields.barrier,
            arc_until: 0,
            fortified_health: shields.fortified_health,
            gold_96ths: gold_whole * COIN_PARTS + if half_coin { HALF_COIN_PARTS } else { 0 },
            pending_gold: f64::from(pending_gold),
            pending_xp: f64::from(pending_xp),
            xp: world.entities.xp(seat),
            level,
            rebooting: false,
            secondary_resource: world.actor_secondary_resource(world.entities[seat].id),
        }
    }

    fn whole_gold(&self) -> i64 {
        self.gold_96ths.div_euclid(COIN_PARTS)
    }

    fn add_hp(&mut self, delta: f32) {
        if self.hp > 0. && !self.rebooting {
            self.hp = (self.hp + delta).clamp(0., self.max_hp);
        }
    }

    fn add_energy(&mut self, delta: f32) {
        self.energy = (self.energy + delta).clamp(0., self.max_energy);
    }

    fn apply_item_delta(&mut self, health_delta: f32, energy_delta: f32) {
        self.bonus_hp += health_delta;
        let alive = self.hp > 0.;
        if alive {
            self.hp = resize_pool(self.hp, self.max_hp, health_delta);
        }
        self.max_hp += health_delta;
        let full_energy = self.energy > 0. && (self.energy - self.max_energy).abs() < 1e-4;
        if alive || (self.arena == Arena::Aral && full_energy) {
            self.energy = resize_pool(self.energy, self.max_energy, energy_delta);
        }
        self.max_energy += energy_delta;
    }

    fn apply_level_up(
        &mut self,
        world: &World,
        new_level: u8,
        mismatches: &mut Vec<String>,
        label: &str,
    ) {
        if let Some(need) = world.native_xp_required(self.level) {
            // A level can consume the earned portion before the next
            // settlement. Keep any unspent pulse XP pending.
            let borrowed = f64::from((need - self.xp).max(0.)).min(self.pending_xp);
            self.pending_xp -= borrowed;
            self.xp += borrowed as f32;
            self.xp -= need;
        }
        self.level += 1;
        if self.level != new_level {
            mismatches.push(format!(
                "{label} tick {}: Level event reported {new_level}, shadow expected {}",
                world.tick, self.level
            ));
            self.level = new_level;
        }
        if self.arena == Arena::Aral {
            let new_max_hp = self.growth.aral_base_hp(self.level) + self.bonus_hp;
            if !self.rebooting && self.hp > 0. && self.max_hp > 0. {
                self.hp = self
                    .growth
                    .hp_per_level
                    .mul_add(self.hp / self.max_hp, self.hp)
                    .min(new_max_hp);
            }
            self.max_hp = new_max_hp;
            let old_max_en = self.max_energy;
            let en_growth = self.growth.energy_per_level;
            self.max_energy += en_growth;
            if old_max_en > 0. && self.energy < old_max_en && en_growth != 0. {
                self.energy = en_growth.mul_add(self.energy / old_max_en, self.energy);
            } else {
                self.energy += en_growth;
            }
        } else {
            if !self.rebooting && self.hp > 0. {
                self.hp = level_up_pool(self.hp, self.max_hp, self.growth.hp_per_level);
            }
            self.max_hp += self.growth.hp_per_level;
            self.energy = level_up_pool(self.energy, self.max_energy, self.growth.energy_per_level);
            self.max_energy += self.growth.energy_per_level;
        }
    }

    pub(super) fn apply(
        &mut self,
        world: &World,
        event: &Event,
        label: &str,
        coverage: &mut Coverage,
        mismatches: &mut Vec<String>,
    ) {
        let id = self.actor_id;
        match *event {
            Event::Combat(CombatEvent::Damage {
                target,
                amount,
                hp,
                presentation,
                ..
            }) if target == id => {
                if let Some(pres) = presentation {
                    let barrier_spent =
                        (pres.shield_before.barrier - pres.shield_after.barrier).max(0.0);
                    let fort_spent = (pres.shield_before.fortified_health
                        - pres.shield_after.fortified_health)
                        .max(0.0);
                    if (pres.absorbed - (barrier_spent + fort_spent)).abs() > SHIELD_TOLERANCE {
                        mismatches.push(format!(
                            "{label} tick {}: Damage absorbed {} != barrier_spent({barrier_spent}) + fort_spent({fort_spent}); pres={pres:?}",
                            world.tick, pres.absorbed
                        ));
                    }
                    // Barrier must absorb 100% before any damage reaches HP or fortified health.
                    if pres.shield_before.barrier > 0.0
                        && (pres.unclamped_hp_damage > SHIELD_TOLERANCE
                            || fort_spent > SHIELD_TOLERANCE)
                        && pres.shield_after.barrier > SHIELD_TOLERANCE
                    {
                        mismatches.push(format!(
                            "{label} tick {}: Barrier left {} unspent while hp_dmg={} fort_spent={fort_spent}; pres={pres:?}",
                            world.tick, pres.shield_after.barrier, pres.unclamped_hp_damage
                        ));
                    }
                    // Fortified health absorbs at most 50% of post-barrier damage.
                    let post_barrier = pres.unclamped_hp_damage + fort_spent;
                    if fort_spent > post_barrier * 0.5 + SHIELD_TOLERANCE {
                        mismatches.push(format!(
                            "{label} tick {}: Fortified absorbed {fort_spent} > 50% of post-barrier {post_barrier}; pres={pres:?}",
                            world.tick
                        ));
                    }
                    // A true delta client applies `-pres.unclamped_hp_damage` directly (without
                    // peeking at `pending_hp_regen`). Only check `hp` consistency within the
                    // pending regen window so pre- vs post-turn ordering never false-positives.
                    let pending_hp = world.entities.pending_hp_regen(self.seat);
                    let min_expected = (self.hp - pres.unclamped_hp_damage).max(0.0);
                    let max_expected = (self.hp + pending_hp - pres.unclamped_hp_damage).max(0.0);
                    if hp < min_expected - BAR_TOLERANCE || hp > max_expected + BAR_TOLERANCE {
                        mismatches.push(format!(
                            "{label} tick {}: Damage hp={hp} (amount={amount}) outside [{min_expected}, {max_expected}] (shadow_hp={}, pending={pending_hp}, unclamped={})",
                            world.tick, self.hp, pres.unclamped_hp_damage
                        ));
                    }
                    self.barrier = pres.shield_after.barrier;
                    self.fortified_health = pres.shield_after.fortified_health;
                    coverage.barrier_absorbed += barrier_spent;
                    coverage.fortified_absorbed += fort_spent;
                    self.hp = min_expected;
                } else {
                    self.hp = hp;
                }
            }
            Event::Combat(CombatEvent::Heal { target, amount, .. }) if target == id => {
                self.add_hp(amount);
                coverage.hp_gained += amount;
            }
            Event::Progression(ProgressionEvent::HealthRegenerated { id: healed, delta })
                if healed == id =>
            {
                self.add_hp(delta);
                coverage.hp_gained += delta;
            }
            Event::Progression(ProgressionEvent::EnergyRestored {
                id: restored,
                amount,
                ..
            }) if restored == id => {
                // Retail ARAL repeats nominal EnergyRestored writes during death without
                // changing the fallen hero's energy pool until respawn.
                if !(self.arena == Arena::Aral && self.hp <= 0.0) {
                    self.add_energy(amount);
                }
                coverage.energy_gained += amount;
            }
            Event::Item(ItemEvent::FlaskPulse {
                actor,
                energy,
                shields,
                ..
            }) if actor == id => {
                self.add_energy(energy);
                coverage.energy_gained += energy;
                if let Some(s) = shields {
                    self.barrier = s.barrier;
                    self.fortified_health = s.fortified_health;
                }
            }
            Event::Item(ItemEvent::ReflexActivated { actor, barrier, .. }) if actor == id => {
                self.barrier += barrier;
            }
            Event::HeroAbility(HeroAbilityEvent::ReimFortified {
                source,
                amount,
                after,
            }) if source == id => {
                self.fortified_health += amount;
                if (self.fortified_health - after).abs() > SHIELD_TOLERANCE {
                    mismatches.push(format!(
                        "{label} tick {}: ReimFortified after={after} != shadow {}",
                        world.tick, self.fortified_health
                    ));
                    self.fortified_health = after;
                }
            }
            Event::HeroAbility(HeroAbilityEvent::AlphaTerminationStarted {
                source,
                hp,
                amount,
                after,
                ..
            }) if source == id => {
                self.hp = hp;
                self.barrier += amount;
                if (self.barrier - after).abs() > SHIELD_TOLERANCE {
                    mismatches.push(format!(
                        "{label} tick {}: AlphaTerminationStarted after={after} != shadow {}",
                        world.tick, self.barrier
                    ));
                    self.barrier = after;
                }
            }
            Event::HeroAbility(HeroAbilityEvent::RonaRedMistLayer {
                source,
                amount,
                after,
                ..
            }) if source == id => {
                self.fortified_health += amount;
                if (self.fortified_health - after).abs() > SHIELD_TOLERANCE {
                    mismatches.push(format!(
                        "{label} tick {}: RonaRedMistLayer after={after} != shadow {}",
                        world.tick, self.fortified_health
                    ));
                    self.fortified_health = after;
                }
            }
            Event::Combat(
                CombatEvent::CastStarted {
                    source,
                    energy_spent: Some(spent),
                    ..
                }
                | CombatEvent::CastReleased {
                    source,
                    energy_spent: Some(spent),
                    ..
                },
            ) if source == id => self.add_energy(-spent),
            Event::Combat(CombatEvent::LyraProjectile {
                source,
                heavy: Some(heavy),
                ..
            }) if source == id => {
                self.add_energy(-heavy.energy_spent);
            }
            Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
                source,
                health_cost,
            }) if source == id => {
                self.hp = (self.hp - health_cost).max(0.0);
            }
            Event::HeroAbility(
                HeroAbilityEvent::HellfireStarted { source, cost, .. }
                | HeroAbilityEvent::VaryaSpearStarted { source, cost, .. }
                | HeroAbilityEvent::VaryaStormStarted { source, cost },
            ) if source == id => {
                self.add_energy(-cost);
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                source,
                energy,
                barrier,
                charges,
                ..
            }) if source == id => {
                self.add_energy(energy);
                // 975 carries a per-strike share. ARAL adds one opening
                // share per two-second window, even on a one-charge hit.
                let opening = self.arena == Arena::Aral && self.arc_until <= world.tick;
                self.barrier += barrier * f32::from(charges + u8::from(opening));
                self.arc_until = world.tick + 2 * TICK_HZ;
            }
            Event::Progression(ProgressionEvent::Bloodrage { id: actor, delta }) if actor == id => {
                if let Some((cur, max)) = &mut self.secondary_resource {
                    *cur = (*cur + delta).clamp(0.0, *max);
                }
            }
            Event::Progression(ProgressionEvent::SecondaryResource {
                id: actor,
                current,
                max,
                delta,
                ..
            }) if actor == id => {
                if let Some((cur, cur_max)) = &mut self.secondary_resource {
                    *cur_max = max;
                    let expected = (*cur + delta).clamp(0.0, max);
                    if (expected - current).abs() > BAR_TOLERANCE {
                        mismatches.push(format!(
                            "{label} tick {}: SecondaryResource current={current} != shadow {expected} (prev={}, delta={delta})",
                            world.tick, *cur
                        ));
                    }
                    *cur = current;
                } else {
                    self.secondary_resource = Some((current, max));
                }
            }
            Event::HeroAbility(HeroAbilityEvent::VaryaChainSpent { source, amount })
                if source == id =>
            {
                self.add_energy(-amount);
            }
            Event::Progression(ProgressionEvent::GoldAward {
                id: paid,
                amount,
                reward,
            }) if paid == id => {
                let extra_quarters = match reward {
                    RewardSource::HeroKill { extra_quarters, .. } => i64::from(extra_quarters),
                    _ => 0,
                };
                self.gold_96ths +=
                    i64::from(amount) * COIN_PARTS + extra_quarters * QUARTER_COIN_PARTS;
                coverage.gold_gained += amount;
            }
            Event::Progression(ProgressionEvent::PassiveIncomePulse { id: paid, gold, xp })
                if paid == id =>
            {
                self.pending_gold += f64::from(gold);
                self.pending_xp += f64::from(xp);
                if world.tick.is_multiple_of(TICK_HZ) {
                    let parts =
                        (std::mem::take(&mut self.pending_gold) * COIN_PARTS as f64).round() as i64;
                    let xp = std::mem::take(&mut self.pending_xp) as f32;
                    self.gold_96ths += parts;
                    self.xp += xp;
                    coverage.gold_gained += (parts / COIN_PARTS) as u32;
                    coverage.xp_gained += xp;
                }
            }
            Event::Progression(ProgressionEvent::AmbientGold { id: paid, payout })
                if paid == id =>
            {
                self.gold_96ths += i64::from(payout.credited_half_coins()) * HALF_COIN_PARTS;
                coverage.ambient_payouts += 1;
            }
            Event::Progression(ProgressionEvent::Assist {
                id: paid,
                gold: Some(amount),
                ..
            }) if paid == id => {
                self.gold_96ths += (f64::from(amount) * COIN_PARTS as f64).round() as i64;
            }
            Event::Progression(ProgressionEvent::XpGain {
                id: gained, amount, ..
            }) if gained == id => {
                self.xp += amount;
                coverage.xp_gained += amount;
            }
            Event::Progression(ProgressionEvent::Level { id: leveled, level }) if leveled == id => {
                self.apply_level_up(world, level, mismatches, label);
                coverage.levels_gained += 1;
            }
            Event::Item(ItemEvent::Purchase(ref purchase)) if purchase.actor == id => {
                self.gold_96ths -= i64::from(purchase.paid) * COIN_PARTS;
                if purchase.delivery != PurchaseDelivery::UseImmediately {
                    for used in &purchase.consumed {
                        let (hp_d, en_d) = item_pool_deltas(world, used.kind);
                        self.apply_item_delta(-hp_d, -en_d);
                    }
                    let (hp_d, en_d) = item_pool_deltas(world, purchase.granted.kind);
                    self.apply_item_delta(hp_d, en_d);
                }
            }
            Event::Item(ItemEvent::ItemSold(ref sale)) if sale.actor == id => {
                self.gold_96ths += i64::from(sale.refund) * COIN_PARTS;
                if self.whole_gold() != i64::from(sale.balance) {
                    mismatches.push(format!(
                        "{label} tick {}: ItemSold balance={} != shadow gold {}",
                        world.tick,
                        sale.balance,
                        self.whole_gold()
                    ));
                }
                let (hp_d, en_d) = item_pool_deltas(world, sale.sold.kind);
                self.apply_item_delta(-hp_d, -en_d);
            }
            Event::HeroAbility(HeroAbilityEvent::RebootStarted { actor, .. }) if actor == id => {
                self.rebooting = true;
                self.hp = self.growth.alpha_reboot_max_hp(self.level, self.max_energy);
                self.barrier = 0.0;
                coverage.reboots_started += 1;
            }
            Event::HeroAbility(HeroAbilityEvent::RebootRecovered { actor, hp, .. })
                if actor == id =>
            {
                self.rebooting = false;
                let expected = self.max_hp * 0.4;
                if (hp - expected).abs() > BAR_TOLERANCE {
                    mismatches.push(format!(
                        "{label} tick {}: RebootRecovered hp={hp} != 40% of shadow max_hp ({expected})",
                        world.tick
                    ));
                }
                self.hp = hp;
                // Alpha's RebootRecovered owns the zero SET between the reboot drain
                // series and the recharge series (reboot.rs / ff8a37e1 #11807..12592).
                if let Some((cur, _)) = &mut self.secondary_resource {
                    *cur = 0.0;
                }
                coverage.reboots_recovered += 1;
            }
            Event::Lifecycle(LifecycleEvent::Death { id: actor, .. }) if actor == id => {
                self.hp = 0.0;
                if self.rebooting
                    && let Some((cur, _)) = &mut self.secondary_resource
                {
                    *cur = 0.0;
                }
                self.rebooting = false;
                self.barrier = 0.0;
                self.fortified_health = 0.0;
                self.arc_until = 0;
                coverage.deaths += 1;
            }
            Event::Lifecycle(LifecycleEvent::Respawn { id: actor, .. }) if actor == id => {
                self.hp = self.max_hp;
                self.energy = self.max_energy;
                self.rebooting = false;
                self.barrier = 0.0;
                self.fortified_health = 0.0;
                coverage.respawns += 1;
            }
            _ => {}
        }
    }

    /// Compare all 9 state variables against the authoritative world.
    /// `check_shields`: set true when every shield transition is driven by events tracked directly,
    /// or sync non-event shield grants/expiries through `sync_shield_delta` separately.
    pub(super) fn compare(
        &mut self,
        world: &World,
        label: &str,
        check_shields: bool,
        mismatches: &mut Vec<String>,
    ) {
        let idx = self.seat;
        let tick = world.tick;
        let owed_hp = world.entities.pending_hp_regen(idx);
        let owed_en = world.entities.pending_energy_regen(idx);
        let hp = world.entities.hp(idx) - owed_hp;
        let max_hp = world.entities.max_hp(idx);
        let energy = world.entities.energy(idx) - owed_en;
        let max_energy = world.entities.max_energy(idx);
        let shields = world.entities.shield_state(idx);
        let gold = i64::from(world.entities.gold(idx));
        let xp = world.entities.xp(idx);
        let level = world.entities.level(idx);

        if (hp - self.hp).abs() > BAR_TOLERANCE {
            mismatches.push(format!(
                "{label} tick {tick}: hp {hp} (owed {owed_hp}) != shadow {}",
                self.hp
            ));
            self.hp = hp;
        }
        if (max_hp - self.max_hp).abs() > BAR_TOLERANCE {
            mismatches.push(format!(
                "{label} tick {tick}: max_hp {max_hp} != shadow {}",
                self.max_hp
            ));
            self.max_hp = max_hp;
        }
        if (energy - self.energy).abs() > BAR_TOLERANCE {
            mismatches.push(format!(
                "{label} tick {tick}: energy {energy} (owed {owed_en}) != shadow {}",
                self.energy
            ));
            self.energy = energy;
        }
        if (max_energy - self.max_energy).abs() > BAR_TOLERANCE {
            mismatches.push(format!(
                "{label} tick {tick}: max_energy {max_energy} != shadow {}",
                self.max_energy
            ));
            self.max_energy = max_energy;
        }
        if check_shields {
            if (shields.barrier - self.barrier).abs() > SHIELD_TOLERANCE {
                mismatches.push(format!(
                    "{label} tick {tick}: barrier {} != shadow {}",
                    shields.barrier, self.barrier
                ));
                self.barrier = shields.barrier;
            }
            if (shields.fortified_health - self.fortified_health).abs() > SHIELD_TOLERANCE {
                mismatches.push(format!(
                    "{label} tick {tick}: fortified_health {} != shadow {}",
                    shields.fortified_health, self.fortified_health
                ));
                self.fortified_health = shields.fortified_health;
            }
        }
        if gold != self.whole_gold() {
            mismatches.push(format!(
                "{label} tick {tick}: gold {gold} != shadow {}",
                self.whole_gold()
            ));
            self.gold_96ths = gold * COIN_PARTS;
        }
        if (xp - self.xp).abs() > XP_TOLERANCE {
            mismatches.push(format!(
                "{label} tick {tick}: xp {xp} != shadow {}",
                self.xp
            ));
            self.xp = xp;
        }
        if level != self.level {
            mismatches.push(format!(
                "{label} tick {tick}: level {level} != shadow {}",
                self.level
            ));
            self.level = level;
        }
        if let Some((actual_sec, actual_max)) = world.actor_secondary_resource(self.actor_id) {
            if let Some((shadow_sec, shadow_max)) = self.secondary_resource {
                // Skip Alpha's Reboot meter (tracked via RebootStarted/RebootRecovered, not SecondaryResource).
                if world.entities[idx].type_id != EntityTemplate::Alpha.as_raw()
                    && ((actual_sec - shadow_sec).abs() > BAR_TOLERANCE
                        || (actual_max - shadow_max).abs() > BAR_TOLERANCE)
                {
                    mismatches.push(format!(
                        "{label} tick {tick}: secondary_resource ({actual_sec}/{actual_max}) != shadow ({shadow_sec}/{shadow_max})"
                    ));
                    self.secondary_resource = Some((actual_sec, actual_max));
                }
            } else {
                self.secondary_resource = Some((actual_sec, actual_max));
            }
        }
    }
}

fn item_pool_deltas(world: &World, kind: BasicItem) -> (f32, f32) {
    let mut hp = 0.0_f32;
    let mut energy = 0.0_f32;
    for (stat, value) in world.item_modifiers(kind) {
        match stat {
            NativeItemStat::Health => hp += value,
            NativeItemStat::Energy => energy += value,
            _ => {}
        }
    }
    (hp, energy)
}

/// Totals that prove a scenario exercised the paths it claims to cover.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Coverage {
    pub(super) hp_gained: f32,
    pub(super) energy_gained: f32,
    pub(super) barrier_absorbed: f32,
    pub(super) fortified_absorbed: f32,
    pub(super) gold_gained: u32,
    pub(super) ambient_payouts: u32,
    pub(super) xp_gained: f32,
    pub(super) levels_gained: u32,
    pub(super) deaths: u32,
    pub(super) respawns: u32,
    pub(super) reboots_started: u32,
    pub(super) reboots_recovered: u32,
}

/// Both participants start at the same frame boundary. Compare each step,
/// including command receipts and sub-second frames between income pulses.
pub(super) struct Duel {
    pub(super) world: World,
    pub(super) heroes: [ShadowHero; 2],
    pub(super) paid: [Coverage; 2],
}

impl Duel {
    pub(super) fn new(world: World, arena: Arena, caster: &str) -> Self {
        let heroes = [
            ShadowHero::observe(&world, arena, 0, caster),
            ShadowHero::observe(&world, arena, 1, "Ringo"),
        ];
        Self {
            world,
            heroes,
            paid: [Coverage::default(); 2],
        }
    }

    pub(super) fn cast(&mut self, slot: halcyon_sim::AbilitySlot, target: halcyon_sim::CastTarget) {
        self.world
            .command(
                self.heroes[0].actor_id,
                halcyon_sim::Command::Cast { slot, target },
            )
            .unwrap();
    }

    pub(super) fn check(&mut self, events: &[Event]) {
        self.world.verify_shield_states_synced().unwrap();
        let mut errors = Vec::new();
        for (hero, coverage) in self.heroes.iter_mut().zip(&mut self.paid) {
            let label = format!("actor {}", hero.actor_id);
            // These duels have no other barriers during Arc Recursion.
            if hero.arc_until != 0 && hero.arc_until == self.world.tick {
                hero.barrier = 0.;
            }
            for event in events {
                // Unamplified ARAL starter. Derive the opening shield from
                // the activation and level before any hits in this frame.
                if let Event::Item(ItemEvent::FlaskActivated { actor, .. }) = *event
                    && actor == hero.actor_id
                    && hero.arena == Arena::Aral
                {
                    hero.barrier += 115. + 35. * f32::from(hero.level - 1);
                }
                hero.apply(&self.world, event, &label, coverage, &mut errors);
            }
            hero.compare(&self.world, &label, true, &mut errors);
        }
        assert!(errors.is_empty(), "{}\n{events:#?}", errors.join("\n"));
    }

    pub(super) fn step(&mut self) -> Vec<Event> {
        let events = self.world.step();
        self.check(&events);
        events
    }
}

/// Track every seat, including distant and opposing heroes that must not receive
/// a share. The caller sets up purchases and starting pools before observation.
pub(super) struct Roster {
    heroes: Vec<(ShadowHero, Coverage)>,
}

impl Roster {
    pub(super) fn observe(world: &World, arena: Arena, caster: &str) -> Self {
        let heroes = (0..arena.seats())
            .map(|seat| {
                let name = if seat == 0 { caster } else { SUBJECT_HERO };
                (
                    ShadowHero::observe(world, arena, seat, name),
                    Coverage::default(),
                )
            })
            .collect();
        Self { heroes }
    }

    pub(super) fn check(&mut self, world: &World, events: &[Event]) {
        world.verify_shield_states_synced().unwrap();
        let mut errors = Vec::new();
        for (hero, coverage) in &mut self.heroes {
            let label = format!("{:?} actor {}", hero.arena, hero.actor_id);
            for event in events {
                match *event {
                    Event::Objective(halcyon_sim::ObjectiveEvent::TreantReward {
                        actor,
                        change: halcyon_sim::map_5v5::TreantRewardChange::Pulse { energy, .. },
                        ..
                    }) if actor == hero.actor_id => {
                        // The HP credit is published separately as Heal(TreantRecovery).
                        hero.add_energy(energy);
                    }
                    Event::Objective(halcyon_sim::ObjectiveEvent::GhostwingCaptured { team })
                        if hero.arena.teams()[hero.seat] == team && hero.hp > 0. =>
                    {
                        let grant = 300. + 40. * f32::from(hero.level - 1);
                        hero.barrier = hero.barrier.max(grant);
                    }
                    _ => {}
                }
                hero.apply(world, event, &label, coverage, &mut errors);
            }
            hero.compare(world, &label, true, &mut errors);
        }
        assert!(errors.is_empty(), "{}\n{events:#?}", errors.join("\n"));
    }
}

/// Keep the fight outside spawn protection and away from normal lane traffic.
pub(super) fn field(hero: &str) -> World {
    let mut world = Arena::Aral.world_with_heroes(&[(0, hero)]);
    world.entities.set_ability_ranks(0, [1, 1, 1]);
    for (i, x) in [(0, 0.), (1, 2.), (3, 2.5)] {
        world.entities.set_position(i, crate::Position { x, y: 5. });
    }
    world
}
