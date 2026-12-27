use crate::BasicItem;
use crate::Event;
use crate::Kind;
use crate::ProgressionEvent;
use crate::RewardSource;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use serde::Serialize;

mod lane;
pub(super) use lane::LaneDefeat;
pub use lane::{AmbientGold, AmbientPayout};
mod takedowns;
pub(super) use takedowns::{Contributors, HeroBounty};
pub use takedowns::{FIRST_BLOOD_GOLD, HeroDefeat};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DamageSchool {
    Weapon,
    Crystal,
    True,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GoldIncome {
    pub starting_balance: u32,
    pub last_hit_bounties: u64,
    #[serde(skip_serializing_if = "zero_coins")]
    pub tower_team_awards: u64,
    pub lane_proximity_awards: u64,
    pub passive_awards: u64,
    /// The assist pool pays half the bounty across one to four helpers.
    /// Retain the whole quarters exposed by earlier match summaries.
    #[serde(skip_serializing_if = "zero_coins")]
    pub assist_quarter_coins: u64,
    /// A quarter coin split by 2 * {1, 2, 3, 4} needs 96 parts per coin.
    #[serde(skip_serializing_if = "zero_part")]
    pub assist_remainder_96ths: u8,
    #[serde(skip_serializing_if = "zero_part")]
    pub last_hit_quarters: u8,
}

fn zero_part(value: &u8) -> bool {
    *value == 0
}

fn zero_coins(coins: &u64) -> bool {
    *coins == 0
}

impl GoldIncome {
    const PARTS_PER_QUARTER: u64 = 24;
    pub(crate) const PARTS_PER_COIN: u64 = 4 * Self::PARTS_PER_QUARTER;

    fn assist_parts(self) -> u64 {
        (self.assist_quarter_coins % 4) * Self::PARTS_PER_QUARTER
            + u64::from(self.assist_remainder_96ths)
    }

    pub fn assist_fraction(self) -> f32 {
        self.assist_parts() as f32 / Self::PARTS_PER_COIN as f32
    }

    fn bounty_parts(self) -> u64 {
        self.assist_parts() + u64::from(self.last_hit_quarters) * Self::PARTS_PER_QUARTER
    }

    /// Fraction earned from kills and assists alone.
    pub fn bounty_fraction(self) -> f32 {
        (self.bounty_parts() % Self::PARTS_PER_COIN) as f32 / Self::PARTS_PER_COIN as f32
    }

    // The ambient stack counts its own half coins. Fold that
    // remainder into the same wallet as kills and assists, in either
    // order, without changing any individual wire delta or stack count.
    fn pending_parts(self, lane_half: bool) -> u64 {
        self.bounty_parts() % Self::PARTS_PER_COIN
            + u64::from(lane_half) * (Self::PARTS_PER_COIN / 2)
    }

    pub(crate) fn wallet_parts(self, lane_half: bool) -> u64 {
        self.pending_parts(lane_half) % Self::PARTS_PER_COIN
    }

    pub fn wallet_fraction(self, lane_half: bool) -> f32 {
        self.wallet_parts(lane_half) as f32 / Self::PARTS_PER_COIN as f32
    }

    pub fn cumulative_coins(self, lane_half: bool) -> u64 {
        u64::from(self.starting_balance)
            + self.passive_awards
            + self.bounty_income()
            + self.lane_proximity_awards
            + self.pending_parts(lane_half) / Self::PARTS_PER_COIN
    }

    pub fn bounty_income(self) -> u64 {
        self.last_hit_bounties
            + self.tower_team_awards
            + self.assist_quarter_coins / 4
            + self.bounty_parts() / Self::PARTS_PER_COIN
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureKills {
    pub towers: u32,
    pub crystals: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct SourceDamage {
    pub minions: f32,
    pub others: f32,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct StructureDamage {
    pub towers: SourceDamage,
    pub crystals: SourceDamage,
}

impl StructureDamage {
    pub(super) fn hit(&mut self, target: Kind, source: Option<Kind>, impact: f32) {
        let bucket = match target {
            Kind::Tower => &mut self.towers,
            Kind::Crystal => &mut self.crystals,
            _ => return,
        };
        if source == Some(Kind::Minion) {
            bucket.minions += impact;
        } else {
            bucket.others += impact;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamMilestone {
    pub average_net_worth: f64,
    pub average_level: f64,
    pub hero_kills: u32,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamScore {
    pub structure_damage: StructureDamage,
    pub armories_destroyed: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_enemy_armory_kill_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_enemy_outer_tower_kill_seconds: Option<f64>,
    pub hero_kills: u32,
    pub turret_hero_kills: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_five: Option<TeamMilestone>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_ten: Option<TeamMilestone>,
    pub structure_kills: StructureKills,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structure_kills_at_five: Option<StructureKills>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structure_kills_at_ten: Option<StructureKills>,
    #[serde(skip_serializing_if = "is_zero")]
    pub blackclaw_captures: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub ghostwing_captures: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_blackclaw_capture_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_ghostwing_capture_seconds: Option<f64>,
}

/// Counters carried by the native actor resource stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CombatCounters {
    pub kill_streak: u32,
    pub death_streak: u32,
    pub assists: u32,
    pub assist_streak: u32,
    /// Fraction of the next streak point, shared evenly by up to four helpers.
    pub assist_streak_twelfths: u8,
    pub ambient_minion_kills: u32,
    pub creep_score: u32,
    pub creep_score_streak: u32,
}

impl CombatCounters {
    pub fn assist_streak_value(self) -> f32 {
        self.assist_streak as f32 + f32::from(self.assist_streak_twelfths) / 12.
    }
}

/// Reset just the previously nonzero native resources in the death event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Streaks {
    pub kills: bool,
    pub deaths: bool,
    pub assists: bool,
    pub creeps: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerScore {
    // Kill and death streaks also feed the bounty calculation.
    #[serde(skip)]
    pub combat_counters: CombatCounters,
    /// Stored on the victim so that a double kill clears the attacker's
    /// death streak on the first kill only, even in a single tick.
    #[serde(skip)]
    pub cleared_streaks: Streaks,
    /// Resolved once per victim at the point of death, before later kills in the same tick.
    #[serde(skip)]
    pub defeat: Option<HeroDefeat>,
    #[serde(skip)]
    pub(super) contributors: takedowns::Contributors,
    #[serde(skip)]
    pub(super) death_tick: Option<u64>,
    /// After the crystal falls ARAL still reports deaths and XP, without KDA credit.
    #[serde(skip)]
    pub death_after_crystal: bool,
    /// Fractional XP already spent on a level before the next whole second.
    #[serde(skip)]
    spent_pulse_xp: f32,
    /// Rise level cost paid by pulses before the regular ledger was eligible.
    #[serde(skip)]
    prepaid_level_xp: f32,
    /// Varya's 041D stream can straddle a level by less than a single f32
    /// unit. Preserve the decoded fractions until a bounty or level.
    #[serde(skip)]
    pub(super) pulse_balance: Option<f64>,
    pub gold_income: GoldIncome,
    /// Ordered 048D purchase history. A sale removes equipment from the
    /// inventory, but it cannot undo the purchase already in the report.
    #[serde(skip)]
    completed_items: [Option<BasicItem>; 10],
    /// Accepted orders, purchases and item uses while alive.
    #[serde(skip)]
    pub interactions: u32,
    /// Match ticks spent alive, the denominator of the non-ARAL 048D interaction rate.
    #[serde(skip)]
    pub alive_ticks: u64,
    /// Sum of initial `0x0433` respawn timer durations charged on each hero death.
    /// Retail ARAL deducts each death's full initial timer from match elapsed time,
    /// including fractional timers before minute 10 and timers still running at `0x048D`.
    #[serde(skip)]
    pub respawn_seconds_charged: f64,
    pub turret_deaths: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub scout_cam_uses: u32,
    pub damage_to_heroes: f32,
    pub damage_to_structures: f32,
    pub weapon_damage_to_heroes: f32,
    pub crystal_damage_to_heroes: f32,
    pub true_damage_to_heroes: f32,
    pub lane_last_hits: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub jungle_last_hits: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub jungle_last_hits_at_five: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_last_hits_at_five: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_worth_at_five: Option<u64>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl PlayerScore {
    /// The 048D interaction rate. A seat that never acts reports zero.
    pub fn average_interactions_per_minute_alive(&self) -> f32 {
        if self.alive_ticks == 0 {
            return 0.;
        }
        let minutes_alive = self.alive_ticks as f32 / (TICK_HZ as f32 * 60.);
        self.interactions as f32 / minutes_alive
    }

    pub fn completed_items(&self) -> impl Iterator<Item = BasicItem> + '_ {
        self.completed_items.iter().copied().flatten()
    }

    pub(crate) fn record_completed_item(&mut self, item: BasicItem) {
        // ARAL 00: two Alternating Currents appear together at the first
        // purchase position, despite three other purchases between them.
        let Some(end) = self.completed_items.iter().position(Option::is_none) else {
            return;
        };
        let slot = self.completed_items[..end]
            .iter()
            .position(|entry| *entry == Some(item))
            .unwrap_or(end);
        self.completed_items[slot..=end].rotate_right(1);
        self.completed_items[slot] = Some(item);
    }

    pub(crate) fn hit(
        &mut self,
        target: Kind,
        impact: f32,
        school: DamageSchool,
        effect: crate::ImpactEffect,
    ) {
        match target {
            Kind::Hero => {
                self.damage_to_heroes += impact;
                if !effect.reports_damage_school() {
                    return;
                }
                match school {
                    DamageSchool::Weapon => self.weapon_damage_to_heroes += impact,
                    DamageSchool::Crystal => self.crystal_damage_to_heroes += impact,
                    DamageSchool::True => self.true_damage_to_heroes += impact,
                }
            }
            Kind::Armory | Kind::Tower | Kind::Crystal => self.damage_to_structures += impact,
            Kind::Minion | Kind::Neutral => {}
        }
    }

    pub(crate) fn last_hit(&mut self, kind: Kind) {
        match kind {
            Kind::Minion => self.lane_last_hits += 1,
            Kind::Neutral => self.jungle_last_hits += 1,
            _ => {}
        }
    }
}

pub(super) fn tally_combat_counters(
    scores: &mut [PlayerScore],
    events: &[Event],
    native_seats: usize,
) {
    fn counter(scores: &mut [PlayerScore], id: u32) -> Option<&mut CombatCounters> {
        scores
            .get_mut(id.checked_sub(1)? as usize)
            .map(|score| &mut score.combat_counters)
    }
    for player in scores.iter_mut() {
        player.defeat = None;
        player.cleared_streaks = Streaks::default();
    }
    for event in events {
        match *event {
            Event::Lifecycle(crate::LifecycleEvent::Death { id, killer }) => {
                let is_native = native_seats != 0;
                let real_seat = |actor: u32| (1..=native_seats).contains(&(actor as usize));
                if is_native && (!real_seat(id) || scores[id as usize - 1].death_after_crystal) {
                    continue;
                }
                // 0430 carries the actual source. Only a paid takedown changes
                // streaks when the last blow came from a tower, pet or minion.
                let killer = if is_native && !real_seat(killer) {
                    let Some(credited) = events.iter().find_map(|ev| match *ev {
                        Event::Progression(ProgressionEvent::GoldAward {
                            id: hero,
                            reward: RewardSource::HeroKill { victim, .. },
                            ..
                        }) if victim == id && real_seat(hero) => Some(hero),
                        _ => None,
                    }) else {
                        continue;
                    };
                    credited
                } else {
                    killer
                };
                if is_native && killer == id {
                    continue;
                }
                let Some(victim) = counter(scores, id) else {
                    continue;
                };
                let before = *victim;
                victim.death_streak += 1;
                victim.kill_streak = 0;
                victim.assist_streak = 0;
                victim.assist_streak_twelfths = 0;
                victim.creep_score_streak = 0;
                if id != killer
                    && let Some(attacker) = counter(scores, killer)
                {
                    let clear_deaths = attacker.death_streak > 0;
                    attacker.kill_streak += 1;
                    attacker.death_streak = 0;
                    let kill_streak = attacker.kill_streak;
                    let entry = &mut scores[id as usize - 1];
                    entry.defeat = Some(HeroDefeat {
                        killer,
                        kill_streak,
                        victim_streak: before.kill_streak,
                    });
                    if is_native {
                        entry.cleared_streaks = Streaks {
                            deaths: clear_deaths,
                            kills: before.kill_streak > 0,
                            assists: before.assist_streak > 0 || before.assist_streak_twelfths != 0,
                            creeps: before.creep_score_streak > 0,
                        };
                    }
                }
            }
            Event::Progression(ProgressionEvent::Assist { id, share, .. }) => {
                if let Some(actor) = counter(scores, id) {
                    actor.assists += 1;
                    let total = actor.assist_streak_twelfths + share.twelfths();
                    actor.assist_streak += u32::from(total / 12);
                    actor.assist_streak_twelfths = total % 12;
                }
            }
            Event::Progression(ProgressionEvent::CreepScore { id, ambient }) => {
                if let Some(actor) = counter(scores, id) {
                    if ambient {
                        actor.ambient_minion_kills += 1;
                    } else {
                        actor.creep_score += 1;
                        actor.creep_score_streak += 1;
                    }
                }
            }
            _ => {}
        }
    }
}

// In c65272bb and ff8a37e1 Varya alone receives a tenth of each
// mode's regular payment, including when she is a bot.
const INCOME_PARTS: u64 = 10;
pub(super) const PULSE_TICKS: u64 = TICK_HZ / INCOME_PARTS;
const ARAL_INCOME_DELAY_TICKS: u64 = 30 * TICK_HZ;
const ARAL_SCOUT_CAM_GOLD: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RisePulse {
    BeforeIncome,
    Regular,
    Split,
}

impl RisePulse {
    pub(super) fn step(self) -> f32 {
        match self {
            Self::Split => 1. / INCOME_PARTS as f32,
            Self::BeforeIncome | Self::Regular => 1.,
        }
    }
}

struct PassiveIncome {
    first_tick: u64,
    gold: u32,
    xp: f32,
}

impl PassiveIncome {
    // Varya starts on the first tenth after the delay, irrespective of
    // where the regular payment lands in that second.
    fn pulse_origin(&self) -> u64 {
        (self.first_tick - 1) / TICK_HZ * TICK_HZ
    }

    fn pulse(&self, balance: u32) -> (f32, f32) {
        (
            self.gold.min(u32::MAX - balance) as f32 / INCOME_PARTS as f32,
            self.xp / INCOME_PARTS as f32,
        )
    }
}

impl Room<'_> {
    /// All sixteen 0430 defeats of ARAL template 392 pay the final hitter.
    /// This bounty does not award XP, creep score or proximity gold.
    pub(crate) fn scout_cam_reward(
        &mut self,
        index: usize,
        device: u32,
    ) -> Option<ProgressionEvent> {
        if !self.is_aral_lane() || self.aral_crystal_shattered() {
            return None;
        }
        let balance = self.entities.gold(index);
        let amount = ARAL_SCOUT_CAM_GOLD.min(u32::MAX - balance);
        if amount == 0 {
            return None;
        }
        self.entities.set_gold_accounted(
            index,
            balance + amount,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        self.scores[index].gold_income.last_hit_bounties += u64::from(amount);
        Some(ProgressionEvent::GoldAward {
            id: self.entities[index].id,
            amount,
            reward: RewardSource::ScoutCam { device },
        })
    }

    pub(super) fn native_counter_seats(&self) -> usize {
        if self.is_5v5_enabled() {
            10
        } else if matches!(
            self.layout,
            Layout::Aral { .. } | Layout::HalcyonFold { .. }
        ) {
            6
        } else {
            0
        }
    }

    pub fn uses_incremental_counters(&self) -> bool {
        self.native_counter_seats() != 0
    }

    /// The ARAL income clock runs during loading, in tenths of a second.
    /// Latch its phase once at 03EF. Rejoining cannot move future payments.
    pub fn set_aral_income_phase(&mut self, loading_ticks: u64) {
        if self.tick == 0
            && let Layout::Aral { stage, .. } = &mut self.state.layout
        {
            stage
                .income_phase_ticks
                .get_or_insert(loading_ticks % TICK_HZ / PULSE_TICKS * PULSE_TICKS);
        }
    }

    fn passive_income(&self) -> Option<PassiveIncome> {
        let (first_tick, gold, xp) = match &self.layout {
            Layout::SoloMid { .. } => (40 * TICK_HZ, 3, 0.6),
            Layout::HalcyonFold { .. } => (35 * TICK_HZ, 6, 1.0),
            Layout::Blitz {
                variant: crate::map_blitz::BlitzVariant::Standard,
                ..
            } => (26 * TICK_HZ, 25, 2.2),
            Layout::Blitz { .. } => (5 * TICK_HZ, 10, 1.5),
            Layout::Aral { stage, .. } => {
                let phase = stage.income_phase_ticks.unwrap_or_default();
                (ARAL_INCOME_DELAY_TICKS + TICK_HZ - phase, 15, 1.8)
            }
            Layout::Validation => return None,
        };
        Some(PassiveIncome {
            first_tick,
            gold,
            xp,
        })
    }

    fn income_source(&self) -> RewardSource {
        if self.is_5v5_enabled() || matches!(self.layout, Layout::Aral { .. }) {
            RewardSource::PeriodicIncome
        } else {
            RewardSource::Passive
        }
    }

    fn splits_passive_income(template: u16, reward: RewardSource) -> bool {
        template == halcyon_data::EntityTemplate::Varya.as_raw()
            && reward == RewardSource::PeriodicIncome
    }

    // Rise c65272bb #10342..45: Varya's HP and energy use the same
    // tenth-second cadence as her income, even between settlements.
    pub(super) fn rise_regen_pulse(&self, i: usize) -> Option<RisePulse> {
        if self.tick == 0 || !self.is_5v5_enabled() || self.entities[i].kind != Kind::Hero {
            return None;
        }
        if Self::splits_passive_income(self.entities[i].type_id, RewardSource::PeriodicIncome) {
            return self
                .tick
                .is_multiple_of(PULSE_TICKS)
                .then_some(RisePulse::Split);
        }
        if !self.tick.is_multiple_of(TICK_HZ) {
            return None;
        }
        Some(if self.tick <= self.passive_income()?.pulse_origin() {
            RisePulse::BeforeIncome
        } else {
            RisePulse::Regular
        })
    }

    /// Fractions already seen since the last whole-second settlement. A new
    /// declaration replaces the client baseline, including those increments.
    pub fn pending_passive_income(&self, hero: crate::ActorView<'_>) -> (f32, f32) {
        if Self::splits_passive_income(hero.type_id, self.income_source())
            && let Some(rate) = self.passive_income()
            && self.tick > rate.pulse_origin()
        {
            let parts = (self.tick % TICK_HZ / PULSE_TICKS) as f32;
            let (gold, xp) = rate.pulse(hero.gold());
            let pending = self
                .player_score(hero.id)
                .and_then(|s| s.pulse_balance)
                .map_or(parts * xp, |balance| balance as f32 - hero.xp());
            return (parts * gold, pending);
        }
        (0., 0.)
    }

    fn settle_split_xp(&mut self, i: usize, rate: &PassiveIncome, events: &mut Vec<Event>) {
        // Varya levels on the next tenth-second pulse, including when a
        // previous pulse crossed the threshold. Only borrow the shortfall
        // from pending XP. Keep all other XP on the whole-second ledger.
        let level = self.entities.level(i);
        let earned = self.entities.xp(i);
        let before = self.state.scores[i]
            .pulse_balance
            .unwrap_or(f64::from(earned));
        let mut balance = before + f64::from(rate.pulse(self.entities.gold(i)).1);
        if level < 12
            && let Some(need) = self.native_xp_required(level)
            && before >= f64::from(need)
        {
            if earned < need {
                // Keep the whole-second economy identical to the ordinary
                // payment. Fractional credit changes when 0434 becomes due.
                let carry = (earned + rate.xp) - need;
                self.state.scores[i].spent_pulse_xp += rate.xp - carry;
                self.entities.set_xp_accounted(
                    i,
                    need,
                    crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
                );
            }
            self.apply_earned_levels(i, events);
            for paid in level..self.entities.level(i) {
                let threshold = self.native_xp_required(paid).expect("native XP");
                if self.is_5v5_enabled() {
                    self.state.scores[i].prepaid_level_xp += threshold;
                }
                balance = f64::from((balance - f64::from(threshold)) as f32);
            }
        }
        self.state.scores[i].pulse_balance = Some(balance);
        if self.tick.is_multiple_of(TICK_HZ) {
            // A borrowed fraction crosses the threshold this second. The
            // regular ledger deducts the cost on the *following* payment.
            // Round that credit against the balance before the early level.
            let score = &mut self.state.scores[i];
            let spent = std::mem::take(&mut score.spent_pulse_xp);
            let next_xp = if spent != 0. {
                self.entities.xp(i) + (rate.xp - spent)
            } else {
                let cost = std::mem::take(&mut score.prepaid_level_xp);
                (self.entities.xp(i) + cost + rate.xp) - cost
            };
            self.entities.set_xp_accounted(
                i,
                next_xp,
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
        }
    }

    pub(crate) fn native_passive_income(&mut self, events: &mut Vec<Event>) {
        if !self.tick.is_multiple_of(PULSE_TICKS) {
            return;
        }
        let settle = self.tick.is_multiple_of(TICK_HZ);
        let reward = self.income_source();
        if !settle && reward != RewardSource::PeriodicIncome {
            return;
        }
        let Some(rate) = self.passive_income() else {
            return;
        };
        let paying = self.tick > rate.pulse_origin();
        let aral_regen = self.uses_aral_regen();
        if !paying && !aral_regen {
            return;
        }
        let regular = self.tick % TICK_HZ == rate.first_tick % TICK_HZ;
        // Heroes occupy the first seats. Their income continues while they await respawn.
        let count = self
            .entities
            .iter()
            .take_while(|e| e.kind == Kind::Hero)
            .count();
        // Complete 041D batches on ARAL and Rise visit seats in reverse.
        for seat in 0..count {
            let i = if reward == RewardSource::PeriodicIncome {
                count - 1 - seat
            } else {
                seat
            };
            let hero_id = self.entities[i].id;
            let split = Self::splits_passive_income(self.entities[i].type_id, reward);
            if !regular && !split {
                continue;
            }
            if aral_regen {
                let parts = if split { INCOME_PARTS } else { 1 };
                self.aral_base_regen(i, parts, events);
                if !paying {
                    self.aral_energy_regen(i, parts, events);
                    continue;
                }
            } else if let Some(pulse) = self.rise_regen_pulse(i) {
                // c65272bb #10579..82: HP precedes even a non-leveling payment.
                self.apply_5v5_hp_regen_pulse(i, pulse, events);
            }
            let cur_gold = self.entities.gold(i);
            if split {
                let (gold, xp) = rate.pulse(cur_gold);
                events.push(
                    ProgressionEvent::PassiveIncomePulse {
                        id: hero_id,
                        gold,
                        xp,
                    }
                    .into(),
                );
                if aral_regen {
                    self.aral_energy_regen(i, INCOME_PARTS, events);
                }
                self.settle_split_xp(i, &rate, events);
                if !settle {
                    continue;
                }
            }
            let amount = rate.gold.min(u32::MAX - cur_gold);
            self.entities.set_gold_accounted(
                i,
                cur_gold + amount,
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
            self.state.scores[i].gold_income.passive_awards += u64::from(amount);
            if !split && amount > 0 {
                events.push(
                    ProgressionEvent::GoldAward {
                        id: hero_id,
                        amount,
                        reward,
                    }
                    .into(),
                );
            }
            if !split {
                self.award_xp_from(i, rate.xp, reward, events);
            }
        }
    }

    pub fn player_score(&self, actor: u32) -> Option<&PlayerScore> {
        self.index(actor)
            .filter(|i| self.entities[*i].kind == Kind::Hero)
            .and_then(|_| self.scores.get(actor.checked_sub(1)? as usize))
    }

    /// Restore the quarter coins of a captured wallet. The balance held by
    /// the entity itself only counts whole coins.
    pub fn set_wallet_quarters(&mut self, actor: u32, quarters: u8) -> bool {
        if self.player_score(actor).is_none() {
            return false;
        }
        self.state.scores[(actor - 1) as usize]
            .gold_income
            .last_hit_quarters = quarters % 4;
        true
    }

    pub(crate) fn record_milestone(&mut self, five: bool) {
        let mut totals = [(0u32, 0u64, 0u32); 2];
        for (idx, hero) in self
            .entities
            .iter()
            .enumerate()
            .take_while(|(_, e)| e.kind == Kind::Hero)
        {
            let income = self.state.scores[idx].gold_income;
            let lane_half = self.ambient_gold(hero.id).is_some_and(|a| a.half_coin);
            let worth = if self.is_aral_lane() {
                // ARAL 00 includes a spent infusion at five minutes. ARAL 04
                // still counts all earnings after the Stormcrown sale at ten.
                income.cumulative_coins(lane_half)
            } else {
                let equipment: u64 = hero
                    .inventory
                    .iter()
                    .map(|i| self.acquisition_value(i.kind))
                    .sum();
                u64::from(self.entities.gold(idx)) + equipment
            };
            // The per-player 048D column truncates to whole coins. The team
            // mean keeps both the 043F/44 half coin and the bounty remainder.
            let remainder = income.wallet_parts(lane_half);
            let (count, net_worth, levels) = &mut totals[usize::from(hero.team)];
            *count += 1;
            *net_worth += worth * GoldIncome::PARTS_PER_COIN + remainder;
            *levels += u32::from(self.entities.level(idx));
            if five {
                let score = &mut self.state.scores[(hero.id - 1) as usize];
                score.lane_last_hits_at_five = Some(score.lane_last_hits);
                score.jungle_last_hits_at_five = score.jungle_last_hits;
                score.net_worth_at_five = Some(worth);
            }
        }
        for (score, (count, net_worth, levels)) in self.team_scores.iter_mut().zip(totals) {
            let snapshot = TeamMilestone {
                average_net_worth: net_worth as f64
                    / (u64::from(count) * GoldIncome::PARTS_PER_COIN) as f64,
                average_level: f64::from(levels) / f64::from(count),
                hero_kills: score.hero_kills,
            };
            if five {
                score.at_five = Some(snapshot);
                score.structure_kills_at_five = Some(score.structure_kills);
            } else {
                score.at_ten = Some(snapshot);
                score.structure_kills_at_ten = Some(score.structure_kills);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::BasicItem;
    use crate::World;
    use crate::combat::SpellEffect;
    use crate::ecs::world::base;
    #[test]
    fn interactions_count_each_action_once_and_only_while_alive() {
        let mut w = World::new(17, 1);
        let count = |w: &World| w.player_score(1).unwrap().interactions;
        w.step();
        assert_eq!(w.player_score(1).unwrap().alive_ticks, 1);
        assert_eq!(count(&w), 0);

        w.entities.set_gold(0, 0);
        assert!(w.try_purchase(1, BasicItem::MinionsFoot).unwrap().is_none());
        assert_eq!(count(&w), 0);
        w.entities.set_gold(0, 5_000);
        let held = w.purchase(1, BasicItem::MinionsFoot).unwrap().granted;
        assert_eq!(count(&w), 1);
        let instance = held.instance;
        w.command(1, crate::Command::Sell { instance }).unwrap();
        assert_eq!(count(&w), 2);
        w.command(1, crate::Command::Buy(BasicItem::MinionsFoot))
            .unwrap();
        assert_eq!(count(&w), 3);
        assert!(w.command(1, crate::Command::Attack(u32::MAX)).is_err());
        assert_eq!(count(&w), 3);

        w.entities.set_hp(0, 0.);
        w.purchase(1, BasicItem::MinionsFoot).unwrap();
        w.tally_alive_ticks();
        let score = w.player_score(1).unwrap();
        assert_eq!((score.interactions, score.alive_ticks), (3, 1));
        assert_eq!(
            PlayerScore::default().average_interactions_per_minute_alive(),
            0.
        );
    }

    #[test]
    fn uncredited_deaths_leave_the_bounty_intact_until_a_credited_kill() {
        let mut scores = [PlayerScore::default(); 10];
        let death = |id, killer| crate::LifecycleEvent::Death { id, killer }.into();
        let last_hit = |id| ProgressionEvent::CreepScore { id, ambient: false }.into();
        // A tower alone gets no streak credit. The next hero death must
        // still clear the victim's last hit, kill and assist streaks.
        tally_combat_counters(
            &mut scores,
            &[
                death(2, 5),
                last_hit(5),
                ProgressionEvent::Assist {
                    id: 5,
                    share: crate::AssistShare::Half,
                    gold: None,
                }
                .into(),
                death(5, 7),
            ],
            6,
        );
        assert_eq!(scores[4].combat_counters.death_streak, 0);
        assert_eq!(scores[4].combat_counters.kill_streak, 1);
        assert_eq!(scores[4].combat_counters.creep_score_streak, 1);
        assert_eq!(scores[4].combat_counters.assist_streak_value(), 0.5);
        assert!(scores[4].defeat.is_none());
        assert_eq!(scores[4].cleared_streaks, Streaks::default());
        // ff8a37e1, row 38008: actor 1504 clears resources 9, 12, 15
        // and the credited killer 1501 clears resource 10 only once.
        tally_combat_counters(&mut scores, &[death(5, 2), death(3, 2)], 6);
        assert_eq!(
            scores[4].cleared_streaks,
            Streaks {
                kills: true,
                deaths: true,
                assists: true,
                creeps: true,
            }
        );
        assert_eq!(scores[2].cleared_streaks, Streaks::default());
        assert_eq!(scores[1].combat_counters.kill_streak, 2);
        assert_eq!(scores[4].combat_counters.death_streak, 1);
        tally_combat_counters(&mut scores, &[], 6);
        assert_eq!(scores[4].cleared_streaks, Streaks::default());
    }

    #[test]
    fn aral_shared_assists_are_scoped_to_each_victim() {
        let mut world = World::new(15, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
        world.use_aral_lane().unwrap();
        for i in 0..6 {
            world
                .entities
                .set_position(i, crate::Position { x: 0., y: 0. });
        }
        let mut events = Vec::new();
        // 041D/6,11,12 follow the first hits on this victim. The
        // subsequent XP awards still use descending seat order.
        for helper in [3, 5] {
            world.hurt(helper, 1, 0, 1., DamageSchool::True, &mut events);
        }
        world.hurt(6, 1, 0, 100_000., DamageSchool::True, &mut events);
        // Only #3 damaged the second victim. #5 is still in XP range.
        world.hurt(3, 1, 1, 1., DamageSchool::True, &mut events);
        world.hurt(6, 1, 1, 100_000., DamageSchool::True, &mut events);
        let assists = events
            .iter()
            .filter_map(|event| match event {
                Event::Progression(ProgressionEvent::Assist { id, share, gold }) => {
                    Some((*id, share.weight(), *gold))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            assists,
            [
                (3, 0.5, Some(93.75)),
                (5, 0.5, Some(93.75)),
                (3, 1., Some(125.))
            ]
        );
        let xp = events
            .iter()
            .filter_map(|event| match event {
                Event::Progression(ProgressionEvent::XpGain { id, .. }) => Some(*id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(xp, [6, 5, 3, 6, 5, 3]);
        assert_eq!(world.entities.gold(2), 2218);
        assert_eq!(world.entities.gold(4), 2093);
        assert_eq!(
            world
                .player_score(3)
                .unwrap()
                .gold_income
                .assist_quarter_coins,
            875
        );
        // Spending whole coins leaves the three quarters in the account.
        world.entities.set_gold(2, 0);
        assert_eq!(
            world.pay_assist_gold(2, HeroBounty::whole(115), crate::AssistShare::Half),
            28.75
        );
        assert_eq!(world.entities.gold(2), 29);
        let income = world.player_score(3).unwrap().gold_income;
        assert_eq!(income.assist_quarter_coins, 990);
        assert_eq!(income.assist_fraction(), 0.5);
    }

    #[test]
    fn native_resource_counters_keep_totals_and_reset_only_the_observed_streaks() {
        use crate::LifecycleEvent;

        let mut scores = [PlayerScore::default(); 10];
        let death = |id, killer| LifecycleEvent::Death { id, killer }.into();
        tally_combat_counters(
            &mut scores,
            &[
                death(2, 1),
                ProgressionEvent::Assist {
                    id: 1,
                    share: crate::AssistShare::Full,
                    gold: None,
                }
                .into(),
                ProgressionEvent::CreepScore {
                    id: 1,
                    ambient: false,
                }
                .into(),
                ProgressionEvent::CreepScore {
                    id: 1,
                    ambient: true,
                }
                .into(),
            ],
            10,
        );
        assert_eq!(
            scores[0].combat_counters,
            CombatCounters {
                kill_streak: 1,
                assists: 1,
                assist_streak: 1,
                ambient_minion_kills: 1,
                creep_score: 1,
                creep_score_streak: 1,
                ..CombatCounters::default()
            }
        );
        tally_combat_counters(&mut scores, &[death(1, 2), death(12, 1), death(1, 1)], 10);
        assert_eq!(
            scores[0].combat_counters,
            CombatCounters {
                death_streak: 1,
                assists: 1,
                ambient_minion_kills: 1,
                creep_score: 1,
                ..CombatCounters::default()
            }
        );
        assert_eq!(scores[1].combat_counters.kill_streak, 1);
        assert_eq!(scores[1].combat_counters.death_streak, 0);
    }

    #[test]
    fn actual_hp_removed_is_attributed_by_source_actor_and_target_kind() {
        let mut world = World::new(13, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[1, 1, 1, 0, 0, 0]).unwrap();
        let mut events = Vec::new();
        let attacker = world.entities[2].id;
        let victim = 4;
        world.entities.set_hp(victim, 30.);
        for (amount, school) in [
            (10., DamageSchool::Weapon),
            (11., DamageSchool::Crystal),
            (90., DamageSchool::True),
        ] {
            world.hurt(attacker, 1, victim, amount, school, &mut events);
        }
        let tower = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.team == 0)
            .unwrap();
        world.hurt(attacker, 1, tower, 7., DamageSchool::Weapon, &mut events);
        let minion = world.spawn(0, Kind::Minion, 4, base(0), false);
        let i = world.index(minion).unwrap();
        world.hurt(attacker, 1, i, 1., DamageSchool::Weapon, &mut events);
        assert_eq!(world.player_score(attacker).unwrap().lane_last_hits, 0);
        world.hurt(attacker, 1, i, 9999., DamageSchool::Weapon, &mut events);
        world.hurt(attacker, 1, i, 9999., DamageSchool::Weapon, &mut events);
        let score = world.player_score(attacker).unwrap();
        assert_eq!(
            (
                score.damage_to_heroes,
                score.damage_to_structures,
                score.lane_last_hits
            ),
            (30., 7., 1)
        );
        assert_eq!(
            (
                score.weapon_damage_to_heroes,
                score.crystal_damage_to_heroes,
                score.true_damage_to_heroes
            ),
            (10., 11., 9.)
        );
        assert_eq!(world.player_score(1).unwrap().lane_last_hits, 0);
        assert!(world.player_score(minion).is_none());
    }

    #[test]
    fn team_milestones_use_actual_roster_and_count_the_terminal_impact() {
        for seats in [6, 10] {
            let mut w = World::new(1, seats);
            if seats == 6 {
                w.use_six_human_roster().unwrap();
            }
            w.entities.set_gold(0, 1001);
            w.entities.set_level(0, 3);
            w.purchase(1, BasicItem::SixSins).unwrap();
            let other_tower = w
                .entities
                .iter()
                .find(|e| e.kind == Kind::Tower && e.team == 1)
                .unwrap()
                .id;
            let own_tower = w
                .entities
                .iter()
                .position(|e| e.kind == Kind::Tower && e.team == 0)
                .unwrap();
            let crystal = w
                .entities
                .iter()
                .find(|e| e.kind == Kind::Crystal && e.team == 0)
                .unwrap()
                .id;
            let mut events = vec![];
            w.hurt(other_tower, 1, 0, 10000., DamageSchool::Weapon, &mut events);
            w.hurt(2, 1, 2, 10000., DamageSchool::Weapon, &mut events);
            w.tick = 300 * TICK_HZ - 1;
            w.step();
            let denom = f64::from(seats / 2);
            let sample = w.team_scores()[0].at_five.unwrap();
            assert_eq!(sample.average_net_worth, 1001. / denom);
            assert_eq!(sample.average_level, (denom + 2.) / denom);
            assert_eq!(w.team_scores()[1].at_five.unwrap().hero_kills, 1);
            assert_eq!(w.team_scores()[1].turret_hero_kills, 1);
            assert_eq!(w.player_score(1).unwrap().turret_deaths, 1);
            assert!(w.team_scores()[1].at_ten.is_none());
            let minion = w.spawn(1, Kind::Minion, 4, base(1), false);
            w.hurt(
                minion,
                1,
                own_tower,
                100000.,
                DamageSchool::Weapon,
                &mut events,
            );
            w.tick = 600 * TICK_HZ - 1;
            w.entities.spawn_spell(SpellEffect::impact(
                w.tick + 1,
                2,
                1,
                crystal,
                100000.,
                DamageSchool::Weapon,
            ));
            w.step();
            assert_eq!(w.winner, Some(1));
            let team = &w.team_scores()[1];
            assert_eq!(
                team.structure_kills_at_five.unwrap(),
                StructureKills::default()
            );
            assert_eq!(
                team.structure_kills_at_ten.unwrap(),
                StructureKills {
                    towers: 1,
                    crystals: 1
                }
            );
            assert_eq!(team.at_ten.unwrap().hero_kills, 1);
        }
    }

    #[test]
    fn aral_team_averages_keep_fractional_gold_after_the_boundary_income() {
        // ARAL 04, 048D+0x220. Player 1505 has another half coin from
        // ambient payouts. Team 1's average at +0x5DC reads 7909.1665.
        let mut w = World::new(1, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 1, 1, 0, 0]).unwrap();
        w.use_aral_lane().unwrap();
        let balances = [8610, 9170, 6800, 9085, 8540, 6577];
        for (i, balance) in balances.into_iter().enumerate() {
            let coins = balance - 15 - if i == 5 { 52 } else { 0 };
            w.entities.set_gold(i, coins);
            let income = &mut w.scores[i].gold_income;
            income.passive_awards = 269 * 15;
            income.last_hit_bounties = u64::from(coins) - income.cumulative_coins(false);
        }
        w.award_ambient_gold(5, 105);
        w.tick = 300 * TICK_HZ - 1;
        assert!(w.team_scores()[0].at_five.is_none());
        w.step();
        for (i, balance) in balances.into_iter().enumerate() {
            assert_eq!(w.scores[i].net_worth_at_five, Some(u64::from(balance)));
            assert_eq!(w.entities.gold(i), balance);
        }
        let team = &w.team_scores()[0];
        assert_eq!(team.at_five.unwrap().average_net_worth, 23727.5 / 3.);
        assert!(team.at_ten.is_none());
        // Sales change the wallet and inventory but never reset earnings.
        let held = w.purchase(1, BasicItem::Stormcrown).unwrap().granted;
        w.sell_item(1, held.instance).unwrap();
        assert!(w.entities.gold(0) < balances[0]);
        w.tick = 600 * TICK_HZ - 1;
        w.step();
        let team = &w.team_scores()[0];
        assert_eq!(team.at_five.unwrap().average_net_worth, 23727.5 / 3.);
        assert_eq!(team.at_ten.unwrap().average_net_worth, 23772.5 / 3.);
        assert_eq!(w.entities.gold(5), 6592);
    }

    #[test]
    fn aral_milestones_include_due_kills_and_passive_income_then_freeze() {
        let mut w = World::new(1, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        w.use_aral_lane().unwrap();
        // Both targets must be out of the protected spawn area when
        // the five-minute tick refreshes platform effect 121.
        for i in [3, 4] {
            w.entities.set_position(i, crate::Position::default());
        }
        let outer = w
            .entities
            .iter()
            .enumerate()
            .find(|(i, actor)| actor.team == 1 && w.is_outer_tower(*i))
            .unwrap()
            .1
            .id;
        let due = 300 * TICK_HZ;
        for (target, tick) in [(outer, due), (4, due), (5, due + 1)] {
            w.entities.spawn_spell(SpellEffect::impact(
                tick,
                1,
                0,
                target,
                100_000.,
                DamageSchool::True,
            ));
        }
        w.tick = due - 1;
        let events = w.step();
        let income = events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    Event::Progression(ProgressionEvent::GoldAward {
                        id: 1,
                        amount: 15,
                        ..
                    })
                )
            })
            .unwrap();
        for target in [outer, 4] {
            assert!(
                events[..income].contains(
                    &crate::LifecycleEvent::Death {
                        id: target,
                        killer: 1
                    }
                    .into()
                )
            );
        }
        // 2,000 starting coins, 300 team award, 375 first blood, 15 passive.
        assert_eq!(w.scores[0].net_worth_at_five, Some(2690));
        assert_eq!(w.entities.gold(0), 2690);
        w.step();
        let team = &w.team_scores()[0];
        assert_eq!(team.hero_kills, 2);
        assert_eq!(team.at_five.unwrap().hero_kills, 1);
        assert_eq!(team.structure_kills_at_five.unwrap().towers, 1);
        assert_eq!(w.scores[0].net_worth_at_five, Some(2690));
    }

    #[test]
    fn aral_scout_trap_impact_counts_only_towards_total_hero_damage() {
        // ARAL 01 #18519: 1504's trap 6163 hits 1503 for 0xc364556b.
        let mut w = World::new(13, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        let impact = f32::from_bits(0x4364_556b);
        let mut events = vec![];
        w.hurt(5, 0, 3, 100., DamageSchool::Crystal, &mut events);
        w.hurt_item_with_effect(
            5,
            0,
            3,
            impact,
            (DamageSchool::Crystal, crate::ImpactEffect::ScoutTrap),
            &mut events,
        );
        let score = w.player_score(5).unwrap();
        assert_eq!(score.damage_to_heroes, impact + 100.);
        assert_eq!(score.crystal_damage_to_heroes, 100.);
        assert_eq!(score.weapon_damage_to_heroes, 0.);
        assert_eq!(score.true_damage_to_heroes, 0.);
    }

    #[test]
    fn rise_lethal_impacts_keep_the_reported_amount_without_spending_extra_hp() {
        // Solo c65272bb. 1522 opens checkpoint #9060 at 287.3 HP. Three
        // heals of 5.5 and hits of 66, 7.2, 100 and 66 leave 64.6 before
        // #9773. Varya's #10649 likewise spends the last 81.905 of 1523.
        for (school, left, full) in [
            (DamageSchool::Weapon, 64.6, 66.),
            (DamageSchool::Crystal, 81.905, f32::from_bits(0x42c0_2614)),
        ] {
            let mut world = World::new(13, 10);
            world.use_sovereigns_rise_5v5(None).unwrap();
            let source = world.entities[0].id;
            let team = world.entities[0].team;
            let target = world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Hero && e.team != team)
                .unwrap();
            world.entities.set_hp(target, left);
            let mut events = Vec::new();
            world.hurt_basic(source, team, target, full, school, &mut events);
            let (amount, presentation) = events
                .iter()
                .find_map(|event| match *event {
                    Event::Combat(crate::CombatEvent::Damage {
                        amount,
                        presentation: Some(p),
                        target: id,
                        ..
                    }) if id == world.entities[target].id => Some((amount, p)),
                    _ => None,
                })
                .unwrap();
            assert_eq!(amount, left);
            assert_eq!(world.entities.hp(target), 0.);
            assert_eq!(world.impact_damage(presentation, amount), full);
            let score = world.player_score(source).unwrap();
            assert_eq!(score.damage_to_heroes, full);
            assert_eq!(
                score.weapon_damage_to_heroes,
                if school == DamageSchool::Weapon {
                    full
                } else {
                    0.
                }
            );
            assert_eq!(
                score.crystal_damage_to_heroes,
                if school == DamageSchool::Crystal {
                    full
                } else {
                    0.
                }
            );
        }
    }

    #[test]
    fn aral_report_keeps_full_impacts_and_excludes_crystals_from_personal_turret_damage() {
        // ARAL 00, tower 2015 at #43643 and crystal 2001 at #98475.
        let mut w = World::new(13, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        w.use_aral_lane().unwrap();
        let mut events = Vec::new();
        let source = w.entities[0].id;
        // Leave only the final turret alive so both it and the crystal
        // can take their real killing blows in succession.
        for i in 0..w.entities.len() {
            if w.entities[i].kind == Kind::Tower && w.entities[i].team == 1 {
                w.entities.set_hp(i, 0.);
            }
        }
        let tower_hit = f32::from_bits(0x4337_76d5);
        let crystal_hit = f32::from_bits(0x434a_c5d9);
        for (kind, hit) in [
            (Kind::Hero, 90.),
            (Kind::Tower, tower_hit),
            (Kind::Crystal, crystal_hit),
        ] {
            let target = w
                .entities
                .iter()
                .position(|e| e.kind == kind && e.team == 1)
                .unwrap();
            w.entities.set_hp(target, 2.);
            w.hurt(source, 0, target, hit, DamageSchool::Crystal, &mut events);
            let removed = events.iter().find_map(|e| match e {
                Event::Combat(crate::CombatEvent::Damage {
                    amount, target: id, ..
                }) if *id == w.entities[target].id => Some(*amount),
                _ => None,
            });
            assert_eq!(removed, Some(2.), "{kind:?}");
        }
        let score = w.player_score(source).unwrap();
        assert_eq!(score.damage_to_structures, tower_hit);
        assert_eq!(score.damage_to_heroes, 90.);
        assert_eq!(score.crystal_damage_to_heroes, 90.);
        assert_eq!(w.structure_damage().towers.others, tower_hit);
        assert_eq!(w.structure_damage().crystals.others, crystal_hit);
    }

    #[test]
    fn structure_damage_splits_sources_and_targets_and_keeps_first_kill_time() {
        let mut w = World::new(1, 10);
        let minion = w.spawn(0, Kind::Minion, 4, base(1), false);
        let tower = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.team == 1)
            .unwrap();
        let crystal = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Crystal && e.team == 1)
            .unwrap();
        let mut events = vec![];
        w.entities.set_hp(tower, 12.);
        w.entities.set_hp(crystal, 10.);
        w.tick = 121;
        w.hurt(minion, 0, tower, 5., DamageSchool::Weapon, &mut events);
        assert!(
            w.team_scores()[0]
                .first_enemy_outer_tower_kill_seconds
                .is_none()
        );
        w.hurt(1, 0, tower, 40., DamageSchool::Weapon, &mut events);
        w.tick = 140;
        let second = w.spawn(1, Kind::Tower, 1, base(1), false);
        let index = w.index(second).unwrap();
        w.entities.set_hp(index, 1.);
        w.hurt(minion, 0, index, 20., DamageSchool::Weapon, &mut events);
        w.hurt(1, 0, crystal, 2., DamageSchool::Weapon, &mut events);
        w.hurt(minion, 0, crystal, 35., DamageSchool::Weapon, &mut events);
        w.hurt(minion, 0, crystal, 35., DamageSchool::Weapon, &mut events);
        let score = &w.team_scores()[0];
        assert_eq!(score.first_enemy_outer_tower_kill_seconds, Some(6.05));
        assert_eq!(
            score.structure_damage.towers,
            SourceDamage {
                minions: 6.,
                others: 7.
            }
        );
        assert_eq!(
            score.structure_damage.crystals,
            SourceDamage {
                minions: 8.,
                others: 2.
            }
        );
        assert_eq!(
            w.team_scores()[1].structure_damage.towers,
            SourceDamage::default()
        );
    }

    #[test]
    fn jungle_farm_at_five_freezes_after_the_boundary_hit() {
        let mut world = World::new(5, 10);
        let due = 300 * TICK_HZ;
        for tick in [due, due + 1] {
            let neutral = world.spawn(
                crate::maps::native_camps::NEUTRAL_TEAM,
                Kind::Neutral,
                0,
                base(0),
                false,
            );
            world.entities.spawn_spell(SpellEffect::impact(
                tick,
                1,
                0,
                neutral,
                100000.,
                DamageSchool::Weapon,
            ));
        }
        world.tick = due - 1;
        world.step();
        assert_eq!(world.player_score(1).unwrap().jungle_last_hits_at_five, 1);
        world.step();
        let hero = world.player_score(1).unwrap();
        assert_eq!(
            (hero.jungle_last_hits, hero.jungle_last_hits_at_five),
            (2, 1)
        );
        assert_eq!(hero.lane_last_hits, 0);
        assert_eq!(world.player_score(2).unwrap().jungle_last_hits, 0);
    }

    #[test]
    fn five_minute_snapshot_includes_boundary_impacts_and_upgrade_component_once() {
        let mut world = World::new(0, 10);
        for actor in [1, 3] {
            world.entities.set_gold((actor - 1) as usize, 2000);
        }
        world.purchase(1, BasicItem::WeaponBlade).unwrap();
        world.purchase(1, BasicItem::HeavySteel).unwrap();
        world.purchase(3, BasicItem::HeavySteel).unwrap();
        let minion = world.spawn(1, Kind::Minion, 4, base(1), false);
        let due = 300 * TICK_HZ;
        world.entities.spawn_spell(SpellEffect::impact(
            due,
            1,
            0,
            minion,
            100000.,
            DamageSchool::Weapon,
        ));
        world.tick = due - 2;
        world.step();
        assert!(
            serde_json::to_value(world.player_score(1))
                .unwrap()
                .get("netWorthAtFive")
                .is_none()
        );
        world.step();
        let worth = world.player_score(1).unwrap().net_worth_at_five;
        assert_eq!(worth, Some(1150 + u64::from(world.entities.gold(0))));
        assert_eq!(
            world.player_score(3).unwrap().net_worth_at_five,
            Some(1150 + u64::from(world.entities.gold(2)))
        );
        assert_eq!(
            world.player_score(1).unwrap().lane_last_hits_at_five,
            Some(1)
        );
        let g0 = world.entities.gold(0);
        world.entities.set_gold(0, g0 + 99);
        world.step();
        assert_eq!(world.player_score(1).unwrap().net_worth_at_five, worth);
        let mut early = World::new(0, 10);
        early.tick = due - 1;
        early.winner = Some(1);
        early.step();
        assert!(
            early
                .player_score(1)
                .unwrap()
                .lane_last_hits_at_five
                .is_none()
        );
    }
}

#[cfg(test)]
mod native_income_tests {
    use crate::ProgressionEvent;
    use halcyon_data::EntityTemplate;

    use super::*;
    use crate::World;

    fn rise_pulse_world(name: &str, items: &[BasicItem], xp: f32) -> World {
        let data = halcyon_data::GameData::builtin();
        let mut w = World::from_data(11, 10, data).unwrap();
        w.enable_builtin_hero_kits();
        w.select_hero(0, name, data).unwrap();
        w.use_sovereigns_rise_5v5(Some(data)).unwrap();
        for i in 0..10 {
            w.entities[i].bot = false;
        }
        w.configure_solo_rise_owner(0);
        w.entities.set_gold(0, 1000);
        let actor = w.entities[0].id;
        for &item in items {
            w.purchase(actor, item).unwrap();
        }
        w.entities.set_position(0, crate::Position { x: 0., y: 0. });
        w.entities.set_hp(0, 300.);
        w.entities.set_energy(0, 50.);
        w.entities.set_xp(0, xp);
        w.tick = 798;
        w
    }

    fn regen_bits(w: &mut World) -> Vec<u32> {
        let actor = w.entities[0].id;
        w.step()
            .iter()
            .filter_map(|e| match *e {
                Event::Progression(
                    ProgressionEvent::HealthRegenerated { id, delta }
                    | ProgressionEvent::EnergyRestored {
                        id, amount: delta, ..
                    },
                ) if id == actor => Some(delta.to_bits()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rise_baron_regen_matches_c65272bb_10579_to_10582() {
        let mut w = rise_pulse_world("Baron", &[], 0.);
        assert!(regen_bits(&mut w).is_empty());
        assert_eq!(regen_bits(&mut w), [0x408947ae, 0x40f570a4]);
    }

    #[test]
    fn rise_varya_regen_matches_c65272bb_10342_to_10345_across_settlement() {
        let mut w = rise_pulse_world("Varya", &[BasicItem::CrystalBit; 2], 0.);
        for tick in [800, 802] {
            assert!(regen_bits(&mut w).is_empty());
            assert_eq!(regen_bits(&mut w), [0x3e8fdf3b, 0x40666667]);
            assert_eq!(w.tick, tick);
        }
    }

    #[test]
    fn rise_inara_regen_matches_c65272bb_24514_to_24519_before_growth() {
        let mut w = rise_pulse_world("Inara", &[BasicItem::StormguardBanner], 68.);
        assert!(regen_bits(&mut w).is_empty());
        assert_eq!(regen_bits(&mut w), [0x40700000, 0x4021eb85]);
        assert_eq!(w.entities.level(0), 2);
    }

    fn aral_world() -> World {
        let mut world = World::new(11, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.use_aral_lane().unwrap();
        for i in 0..6 {
            world.entities[i].type_id = EntityTemplate::Ringo.as_raw();
        }
        world
    }

    #[test]
    fn aral_first_payments_follow_the_loading_clock_only_after_thirty_seconds() {
        // ARAL 00, 01, 02, 04, 06, 07, 08. Last 045A timestamp and time
        // remaining, 03EF timestamp, first 041D/6 after 03EF for 1505
        // and (when present) Varya. ARAL 07's 1500 has a different phase.
        for (draft, remaining, start, ordinary, varya) in [
            (20.03486, 0.07757, 54.21536, 30.9438, Some((4, 30.15133))),
            (20.03768, 0.09205, 47.52502, 30.6343, None),
            (20.04380, 0.07732, 43.17108, 30.9771, None),
            (4.09439, 0.09257, 18.04832, 30.2425, None),
            (4.86882, 0.06151, 26.19815, 30.8474, None),
            (3.71187, 0.07654, 15.11693, 30.7071, Some((2, 30.112415))),
            (9.35144, 0.06805, 39.40704, 30.1259, None),
        ] {
            let mut world = aral_world();
            let loading = ((start - draft - remaining) * TICK_HZ as f64) as u64;
            world.set_aral_income_phase(loading);
            if let Some((seat, _)) = varya {
                world.entities[seat].type_id = EntityTemplate::Varya.as_raw();
            }
            let mut payments = Vec::new();
            let mut pulses = Vec::new();
            let mut events = Vec::new();
            for tick in 29 * TICK_HZ..=32 * TICK_HZ {
                world.tick = tick;
                events.clear();
                world.native_passive_income(&mut events);
                if tick <= 30 * TICK_HZ {
                    assert!(events.is_empty());
                    if let Some((seat, _)) = varya {
                        assert_eq!(
                            world.pending_passive_income(world.entities.view(seat)),
                            (0., 0.)
                        );
                    }
                }
                let mut recipients = Vec::new();
                for event in &events {
                    match *event {
                        Event::Progression(ProgressionEvent::GoldAward {
                            id, amount: 15, ..
                        }) => {
                            recipients.push(id);
                            if id == 6 {
                                payments.push(tick);
                            }
                        }
                        Event::Progression(ProgressionEvent::PassiveIncomePulse { id, .. }) => {
                            recipients.push(id);
                            pulses.push(tick);
                        }
                        _ => {}
                    }
                }
                if recipients.contains(&6) {
                    assert_eq!(recipients, [6, 5, 4, 3, 2, 1]);
                }
            }
            assert_eq!(payments.len(), 2);
            assert!((payments[0] as f64 / TICK_HZ as f64 - ordinary).abs() < 0.07);
            assert_eq!(payments[1] - payments[0], TICK_HZ);
            if let Some((_, first)) = varya {
                assert_eq!(pulses.len(), 20);
                assert!((pulses[0] as f64 / TICK_HZ as f64 - first).abs() < 0.07);
            } else {
                assert!(pulses.is_empty());
            }
        }
    }

    #[test]
    fn aral_income_phase_is_part_of_replay_state_and_latched_only_at_start() {
        let mut world = aral_world();
        let mut other = aral_world();
        world.set_aral_income_phase(34 * TICK_HZ + 2);
        assert_ne!(world.state_digest(), other.state_digest());
        other.set_aral_income_phase(12 * TICK_HZ + 3);
        assert_eq!(world.state_digest(), other.state_digest());
        world.set_aral_income_phase(0);
        assert_eq!(world.state_digest(), other.state_digest());
        let mut running = aral_world();
        running.tick = 1;
        let before = running.state_digest();
        running.set_aral_income_phase(9);
        assert_eq!(before, running.state_digest());
    }

    #[test]
    fn aral_milestones_include_every_due_pulse_for_both_payment_intervals() {
        for loading in [0, 34 * TICK_HZ + 2, 29 * TICK_HZ + 19] {
            let mut world = aral_world();
            world.set_aral_income_phase(loading);
            world.entities[4].type_id = EntityTemplate::Varya.as_raw();
            // ARAL 00, 1504. 3,215 non-passive gold by the five-minute mark.
            world.scores[4].gold_income.last_hit_bounties = 3215;
            let mut events = Vec::new();
            for (second, payments) in [(300, 270), (600, 570)] {
                for tick in world.tick + 1..second * TICK_HZ {
                    world.tick = tick;
                    events.clear();
                    world.native_passive_income(&mut events);
                }
                world.step();
                for score in &world.scores[..6] {
                    assert_eq!(score.gold_income.passive_awards, payments * 15);
                }
                assert_eq!(world.scores[4].net_worth_at_five, Some(9265));
                assert_eq!(world.scores[5].net_worth_at_five, Some(6050));
                let team = &world.team_scores()[1];
                let sample = if second == 300 {
                    team.at_five
                } else {
                    team.at_ten
                }
                .unwrap();
                assert_eq!(
                    sample.average_net_worth,
                    ((2000 + payments * 15) * 3 + 3215) as f64 / 3.
                );
            }
        }
    }

    #[test]
    fn native_level_uses_the_balance_before_the_next_passive_pair() {
        for (aral, first, threshold, payment, level) in
            [(false, 40, 68., 0.6, 1), (true, 31, 90., 1.8, 4)]
        {
            let mut world = World::new(11, if aral { 6 } else { 10 });
            if aral {
                world.use_six_human_roster().unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_sovereigns_rise_5v5(None).unwrap();
            }
            world.entities[0].type_id = EntityTemplate::Ringo.as_raw();
            world.entities.set_xp(0, threshold - payment);
            let mut events = Vec::new();
            world.tick = first * TICK_HZ;
            world.native_passive_income(&mut events);
            assert_eq!(world.entities.xp(0), threshold);
            assert_eq!(world.entities.level(0), level);
            world.award_xp(0, 4.8, &mut events);
            assert_eq!(world.entities.level(0), level);
            events.clear();
            world.tick += TICK_HZ;
            world.native_passive_income(&mut events);
            assert!(matches!(
                &events[events.len() - 3..],
                [
                    Event::Progression(ProgressionEvent::GoldAward { id: 1, .. }),
                    Event::Progression(ProgressionEvent::XpGain { id: 1, .. }),
                    Event::Progression(ProgressionEvent::Level { id: 1, .. })
                ]
            ));
            assert_eq!(world.entities.level(0), level + 1);
            assert!((world.entities.xp(0) - 4.8 - payment).abs() < 1e-5);
            let bonuses = world.award_mode_pace(0, 200.);
            assert!(
                bonuses.iter().any(|e| matches!(
                    e,
                    Event::Progression(ProgressionEvent::Level { id: 1, .. })
                ))
            );
        }
    }

    #[test]
    fn varya_levels_between_settlements_and_keeps_unspent_xp_on_redeclaration() {
        let mut world = World::new(11, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.entities[0].type_id = EntityTemplate::Varya.as_raw();
        world.entities.set_xp(0, 67.9);
        let mut events = Vec::new();
        for pulse in 1..=INCOME_PARTS {
            world.tick = 39 * TICK_HZ + pulse * PULSE_TICKS;
            events.clear();
            world.native_passive_income(&mut events);
            assert_eq!(world.entities.level(0), if pulse < 3 { 1 } else { 2 });
            if pulse == 3 {
                assert!(matches!(
                    &events[..2],
                    [
                        Event::Progression(ProgressionEvent::PassiveIncomePulse { id: 1, .. }),
                        Event::Progression(ProgressionEvent::Level { id: 1, level: 2 })
                    ]
                ));
            }
            let pending = world.pending_passive_income(world.entities.view(0)).1;
            assert!(world.entities.xp(0) >= 0.);
            let expected = if pulse < 3 { 67.9 } else { -0.1 } + pulse as f32 * 0.06;
            assert!((world.entities.xp(0) + pending - expected).abs() < 1e-5);
        }
        assert!((world.entities.xp(0) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn aral_varya_waits_for_the_first_eligible_pulse_at_an_exact_decimal_boundary() {
        let mut w = World::new(11, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[]).unwrap();
        w.use_aral_lane().unwrap();
        w.entities[0].type_id = EntityTemplate::Varya.as_raw();
        // 500 * 3E3851EB is just below 90. A rounded ledger can make
        // the 501st pulse advance the hero one pulse too early.
        let delta = f64::from(f32::from_bits(0x3e38_51eb));
        assert!(500. * delta < 90.);
        for pulse in 1..=502 {
            w.tick = 30 * TICK_HZ + pulse * PULSE_TICKS;
            let mut events = Vec::new();
            w.native_passive_income(&mut events);
            assert_eq!(w.entities.level(0), if pulse <= 501 { 4 } else { 5 });
            let pending = w.pending_passive_income(w.entities.view(0)).1;
            let total = delta * pulse as f64 - if pulse <= 501 { 0. } else { 90. };
            assert_eq!(w.entities.xp(0) + pending, total as f32);
        }
    }

    #[test]
    fn varya_pulses_do_not_round_or_double_settle_the_economy() {
        for (aral, first, amount) in [(true, 31, 15), (false, 40, 3)] {
            let mut world = World::new(11, if aral { 6 } else { 10 });
            if aral {
                world.use_six_human_roster().unwrap();
                world.assign_teams(&[]).unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_sovereigns_rise_5v5(None).unwrap();
            }
            world.entities[0].type_id = EntityTemplate::Varya.as_raw();
            world.entities[1].type_id = EntityTemplate::Ringo.as_raw();
            let id = world.entities[0].id;
            let mut events = Vec::new();
            let start = (first - 1) * TICK_HZ;
            for tick in start - TICK_HZ..=start + 300 * TICK_HZ {
                world.tick = tick;
                events.clear();
                world.team_upkeep(&mut events);
                let pulses = events.iter().filter(|e| matches!(e,
                    Event::Progression(ProgressionEvent::PassiveIncomePulse { id: hero, .. }) if *hero == id
                )).count();
                assert_eq!(pulses, usize::from(tick > start && tick.is_multiple_of(2)));
                assert!(!events.iter().any(|e| matches!(e,
                    Event::Progression(ProgressionEvent::GoldAward { id: hero, .. }
                        | ProgressionEvent::XpGain { id: hero, .. }) if *hero == id
                )));
                assert_eq!(world.entities.gold(0), world.entities.gold(1));
                // Varya may have spent a threshold before the regular hero's
                // next payment. Compare lifetime XP at every settlement.
                if tick.is_multiple_of(TICK_HZ) {
                    let total = |i| {
                        let start_level = if aral { 4 } else { 1 };
                        let spent = (start_level..world.entities.level(i))
                            .map(|l| world.native_xp_required(l).unwrap())
                            .sum::<f32>();
                        spent + world.entities.xp(i)
                    };
                    assert_eq!(total(0), total(1), "settlement {tick}");
                }
                let earned = world.player_score(id).unwrap().gold_income.passive_awards;
                assert_eq!(earned, tick.saturating_sub(start) / TICK_HZ * amount);
            }
            let bonuses = world.award_mode_pace(19, 5.);
            assert!(bonuses.iter().any(|e| matches!(e,
                Event::Progression(ProgressionEvent::GoldAward { id: hero, amount: 19, reward: RewardSource::Passive }) if *hero == id
            )));
            assert!(bonuses.iter().any(|e| matches!(e,
                Event::Progression(ProgressionEvent::XpGain { id: hero, amount: 5., reward: RewardSource::Passive }) if *hero == id
            )));
        }
    }

    #[test]
    fn unobserved_layouts_keep_whole_second_varya_income() {
        let mut solo = World::new(11, 1);
        solo.use_solo_mid_lane().unwrap();
        let mut fold = World::new(11, 6);
        fold.use_six_human_roster().unwrap();
        fold.use_halcyon_fold().unwrap();
        let mut blitz = World::new(11, 6);
        blitz.use_six_human_roster().unwrap();
        blitz.use_blitz().unwrap();
        let mut revamp = World::new(11, 6);
        revamp.use_six_human_roster().unwrap();
        revamp
            .use_blitz_variant(crate::map_blitz::BlitzVariant::Revamp)
            .unwrap();
        for (mut world, first) in [(solo, 40), (fold, 35), (blitz, 26), (revamp, 5)] {
            world.entities[0].type_id = EntityTemplate::Varya.as_raw();
            let mut events = Vec::new();
            world.tick = first * TICK_HZ - 2;
            world.team_upkeep(&mut events);
            assert!(events.is_empty());
            assert_eq!(
                world.pending_passive_income(world.entities.view(0)),
                (0., 0.)
            );
            world.tick += 2;
            world.team_upkeep(&mut events);
            assert!(events.iter().any(|e| matches!(
                e,
                Event::Progression(ProgressionEvent::XpGain {
                    id: 1,
                    reward: RewardSource::Passive,
                    ..
                })
            )));
        }
    }

    #[test]
    fn native_modes_pay_each_hero_at_the_measured_simulation_second() {
        for (aral, starting_gold, first, amount, xp) in
            [(true, 2000, 31, 15, 1.8), (false, 600, 40, 3, 0.6)]
        {
            let mut world = World::new(11, if aral { 6 } else { 1 });
            if aral {
                world.use_six_human_roster().unwrap();
                world.assign_teams(&[]).unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
            }
            let count = if aral { 6 } else { 10 };
            world.entities.set_hp(0, 0.);
            world.entities.set_respawn(0, u64::MAX);
            let mut events = Vec::new();
            world.tick = (first - 1) * TICK_HZ;
            world.native_passive_income(&mut events);
            assert!(events.is_empty());
            world.tick += TICK_HZ;
            world.native_passive_income(&mut events);
            for (idx, hero) in world.entities.iter().take(count).enumerate() {
                assert_eq!(world.entities.gold(idx), starting_gold + amount);
                assert_eq!(world.entities.xp(idx), xp);
                assert!(events.iter().any(
                    |e| matches!(e, Event::Progression(ProgressionEvent::GoldAward {id,amount:n, .. }) if *id==hero.id && *n==amount)
                ));
                assert!(
                    events.iter().any(
                        |e| matches!(e, Event::Progression(ProgressionEvent::XpGain {id,amount:n, .. }) if *id==hero.id && *n==xp)
                    )
                );
            }
            let income = world.player_score(1).unwrap().gold_income;
            assert_eq!(income.starting_balance, starting_gold);
            assert_eq!(income.passive_awards, u64::from(amount));
        }
    }
}
