//! Lane rewards keep last hits, damage contributors, proximity gold and XP distinct.
use super::GoldIncome;
use crate::{Event, Kind, ProgressionEvent, RewardSource, Room, TICK_HZ};
use serde::{Deserialize, Serialize};

/// One lane proximity award. The two effects have distinct instances even when the
/// recipient already has the persistent ambient-gold counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbientPayout {
    pub instance: u32,
    pub stack_instance: u32,
    /// Nominal for active buffs, credited for the wallet event.
    pub half_coins: u32,
    pub expires: u64,
}

impl AmbientPayout {
    pub const DURATION_TICKS: u64 = TICK_HZ / 4;

    pub fn gold(self) -> f32 {
        self.half_coins as f32 * 0.5
    }

    pub fn credited_half_coins(self) -> u32 {
        self.half_coins
    }

    pub fn stacks(self) -> u16 {
        u16::try_from(self.half_coins.div_ceil(2)).unwrap_or(u16::MAX)
    }
}

#[derive(Clone, Default, Serialize)]
pub struct AmbientGold {
    /// Nominal 043F/44 half-coins reported in 048D, excluding camp proximity awards.
    nominal_half_coins: u64,
    pub half_coin: bool,
    pub first_instance: u32,
    pub stacks: u16,
    payouts: Vec<AmbientPayout>,
}

impl AmbientGold {
    pub fn total(&self) -> f32 {
        self.nominal_half_coins as f32 * 0.5
    }

    /// Recover the grant paired with this wallet event, even when several
    /// kills shared a tick. A checkpoint reads the grants directly.
    pub fn nominal(&self, credit: AmbientPayout) -> Option<AmbientPayout> {
        self.payouts
            .iter()
            .copied()
            .find(|p| p.instance == credit.instance)
    }

    pub fn active(&self, tick: u64) -> impl Iterator<Item = AmbientPayout> + '_ {
        self.payouts
            .iter()
            .copied()
            .filter(move |p| p.expires > tick)
    }
}

impl Room<'_> {
    /// All 702 ARAL and 79 Solo Rise lane deaths reveal the fallen unit
    /// once after any modifier reversals and effect cancellations.
    pub(crate) fn reveal_lane_death(&mut self, actor: u32, events: &mut Vec<Event>) {
        let instance = if self.is_solo_rise() {
            // Each lane unit falls once. Keep this visual event out of the
            // Rise actor allocator, which also determines AI scan phases.
            const SOLO_DEATH_REVEAL_BASE: u32 = 0x3300_0000;
            SOLO_DEATH_REVEAL_BASE + actor
        } else {
            let instance = self.state.next_id;
            self.state.next_id += 1;
            instance
        };
        events.push(
            crate::CombatEvent::Feedback {
                actor,
                feedback: crate::CombatFeedback::DeathReveal { instance },
            }
            .into(),
        );
    }

    pub fn ambient_gold(&self, id: u32) -> Option<&AmbientGold> {
        self.state.ambient_gold.get(&id)
    }

    /// Carry fractional coins between awards. Each 45 contribution rounds up separately.
    pub(crate) fn award_ambient_gold(&mut self, index: usize, half_coins: u32) -> AmbientPayout {
        let id = self.entities[index].id;
        let tick = self.tick;
        let aral = self.is_aral_lane();
        let nominal = AmbientPayout {
            instance: self.state.next_id,
            stack_instance: self.state.next_id + 1,
            half_coins,
            expires: tick + AmbientPayout::DURATION_TICKS,
        };
        self.state.next_id += 2;
        let account = self.state.ambient_gold.entry(id).or_default();
        account.payouts.retain(|p| p.expires > tick);
        account.payouts.push(nominal);
        // 8033dd36 #37973 and ff8a37e1 #86505: only 041D reads
        // the oldest live 44. The next lookup must still see this grant's
        // nominal value when the older instance expires.
        let payout = AmbientPayout {
            half_coins: if aral {
                account.payouts[0].half_coins
            } else {
                half_coins
            },
            ..nominal
        };
        if account.stacks == 0 {
            account.first_instance = payout.stack_instance;
        }
        account.stacks = account.stacks.saturating_add(nominal.stacks());
        // ff8a37e1 actor 1505 (048D=1875.0 == sum 44 != 2212.5) and
        // 8033dd36 actor 1502 (048D=780.0 == sum 44 != 712.5): 048D sums
        // the nominal 043F/44 awards, while 041D and wallet carry use credit.
        account.nominal_half_coins += u64::from(nominal.half_coins);
        let previous = account.half_coin;
        let half_coins = payout.credited_half_coins() + u32::from(previous);
        account.half_coin = !half_coins.is_multiple_of(2);
        let current = account.half_coin;
        let income = &mut self.state.scores[index].gold_income;
        let before = income.cumulative_coins(previous);
        income.lane_proximity_awards += u64::from(half_coins / 2);
        let coins = (income.cumulative_coins(current) - before) as u32;
        let next_gold = self.entities.gold(index).saturating_add(coins);
        self.entities.set_gold_accounted(
            index,
            next_gold,
            crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
        );
        payout
    }
}

const SHARE_RADIUS: f32 = 10.0;

pub(crate) struct LaneDefeat {
    pub victim: usize,
    pub finisher: u32,
    pub team: u8,
    pub bounty: u32,
    pub xp: f32,
    pub contributors: [u8; 5],
}

impl Room<'_> {
    pub(crate) fn record_lane_hit(&mut self, victim: usize, source: u32) {
        let Ok(id) = u8::try_from(source) else {
            return;
        };
        let hits = self
            .entities
            .combat_clock_mut(victim)
            .lane_contributors
            .get_or_insert_default();
        if !hits.contains(&id)
            && let Some(slot) = hits.iter_mut().find(|slot| **slot == 0)
        {
            *slot = id;
        }
    }

    fn earned_gold(&self, seat: usize) -> u64 {
        let half = self
            .ambient_gold(self.entities[seat].id)
            .is_some_and(|a| a.half_coin);
        let income = self.scores[seat].gold_income;
        income.cumulative_coins(half) * GoldIncome::PARTS_PER_COIN + income.wallet_parts(half)
    }

    pub(crate) fn award_lane_defeat(&mut self, death: LaneDefeat, events: &mut Vec<Event>) {
        let LaneDefeat {
            victim,
            finisher,
            team,
            bounty,
            xp,
            contributors,
        } = death;
        let killer = self
            .index(finisher)
            .filter(|&j| self.entities[j].kind == Kind::Hero);
        if let Some(j) = killer
            && bounty > 0
        {
            let next_gold = self.entities.gold(j).saturating_add(bounty);
            self.entities.set_gold_accounted(
                j,
                next_gold,
                crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
            );
            self.scores[j].gold_income.last_hit_bounties += u64::from(bounty);
            events.push(
                ProgressionEvent::GoldAward {
                    id: finisher,
                    amount: bounty,
                    reward: RewardSource::LaneLastHit,
                }
                .into(),
            );
            events.push(
                ProgressionEvent::CreepScore {
                    id: finisher,
                    ambient: false,
                }
                .into(),
            );
        }

        // The last hitter always receives XP. Other seats, even fallen heroes,
        // share it in descending order. Only living allies can receive gold.
        let pos = self.entities.position(victim);
        let mut recipients = [0; 10];
        let mut count = 0;
        if let Some(j) = killer {
            recipients[0] = j;
            count += 1;
        }
        let mut poorest = None;
        for j in (0..self.native_counter_seats().min(self.entities.len())).rev() {
            let hero = &self.entities[j];
            if hero.kind != Kind::Hero
                || hero.team != team
                || Some(j) == killer
                || self.entities.position(j).dist(pos) > SHARE_RADIUS
            {
                continue;
            }
            recipients[count] = j;
            count += 1;
            if killer.is_some() && bounty > 0 && self.entities.hp(j) > 0.0 {
                let worth = self.earned_gold(j);
                if poorest.is_none_or(|(_, previous)| worth < previous) {
                    poorest = Some((j, worth));
                }
            }
        }
        if let Some((index, _)) = poorest {
            // ARAL #6853 pays 52.5 out of 70. Rise c65272bb pays 17.5 out of 35.
            let half_coins = if self.is_aral_lane() {
                bounty * 3 / 2
            } else {
                bounty
            };
            let payout = self.award_ambient_gold(index, half_coins);
            events.push(
                ProgressionEvent::AmbientGold {
                    id: self.entities[index].id,
                    payout,
                }
                .into(),
            );
        }
        // 041D/13 follows first damage order, independent of proximity or life.
        let helpers = contributors
            .into_iter()
            .take_while(|&id| id != 0)
            .map(u32::from)
            .filter(|&id| id != finisher);
        for id in helpers.clone() {
            events.push(ProgressionEvent::CreepScore { id, ambient: true }.into());
        }
        if count > 0 {
            let share = if count == 1 {
                xp
            } else {
                let multiplier = if killer.is_some() { 1.2 } else { 1.1 };
                (xp * multiplier) / count as f32
            };
            for &j in &recipients[..count] {
                self.award_xp(j, share, events);
            }
        }
        if self.hero_kit_enabled() {
            if let Some(j) = killer
                && self.entities.hp(j) > 0.
            {
                self.kit_on_kill_assist(j, victim, true, events);
            }
            for id in helpers {
                if let Some(j) = self.index(id)
                    && self.entities.hp(j) > 0.
                {
                    self.kit_on_kill_assist(j, victim, false, events);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{ARAL_PREP_TICKS, DamageSchool, Event, Position, ProgressionEvent, TICK_HZ, World};
    use halcyon_data::{EntityTemplate, GameData};

    fn aral() -> World {
        let mut w = World::from_data(17, 6, GameData::builtin()).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
        w.use_aral_lane().unwrap();
        for i in [2, 4, 5] {
            w.entities.set_position(i, Position::default());
        }
        w
    }

    fn spawn(w: &mut World, second: u64) -> usize {
        w.tick = ARAL_PREP_TICKS + second * TICK_HZ;
        let index = w.entities.len();
        w.spawn_aral_wave(&mut Vec::new());
        w.entities.set_position(index, Position::default());
        index
    }

    fn xp(events: &[Event]) -> Vec<(u32, u32)> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Progression(ProgressionEvent::XpGain { id, amount, .. }) => {
                    Some((*id, amount.to_bits()))
                }
                _ => None,
            })
            .collect()
    }

    fn awards(sequence: &[(u64, u32, u32)], stacks: u16) {
        let mut w = aral();
        let initial = w.entities.gold(5);
        let mut nominal_total = 0;
        let mut credited_total = 0;
        for &(tick, nominal, credit) in sequence {
            w.tick = ARAL_PREP_TICKS + tick;
            let payout = w.award_ambient_gold(5, nominal);
            let account = w.ambient_gold(6).unwrap();
            assert_eq!(account.nominal(payout).unwrap().half_coins, nominal);
            assert_eq!(payout.credited_half_coins(), credit);
            nominal_total += nominal;
            credited_total += credit;
            assert_eq!(account.total(), nominal_total as f32 * 0.5);
            assert_eq!(account.half_coin, credited_total % 2 == 1);
            assert_eq!(w.entities.gold(5), initial + credited_total / 2);
            assert_eq!(
                w.player_score(6).unwrap().gold_income.lane_proximity_awards,
                u64::from(credited_total / 2)
            );
        }
        assert_eq!(w.ambient_gold(6).unwrap().stacks, stacks);
    }

    #[test]
    fn celeste_8033dd36_siege_four_ticks_after_a_tank_completes_the_half_coin() {
        // #37924..26 then #37973..75. Amounts below are in half-coins.
        awards(&[(0, 105, 105), (4, 240, 105)], 173);
    }

    #[test]
    fn lance_ff8a37e1_siege_precedes_multiple_smaller_shares() {
        // #86494..518 share one frame. #76279..370 span two frames.
        awards(&[(0, 240, 240), (0, 105, 240), (0, 105, 240)], 226);
        awards(
            &[(0, 240, 240), (0, 105, 240), (2, 105, 240), (2, 105, 240)],
            279,
        );
    }

    #[test]
    fn aral_oldest_surviving_nominal_grant_takes_over_at_expiry() {
        awards(
            &[(0, 105, 105), (4, 240, 105), (5, 105, 240), (9, 105, 105)],
            279,
        );
    }

    #[test]
    fn aral_five_ticks_separate_independent_credits() {
        awards(&[(0, 240, 240), (5, 105, 105), (11, 240, 240)], 293);
    }

    #[test]
    fn aral_active_grants_never_cross_wallets() {
        let mut w = aral();
        w.award_ambient_gold(5, 105);
        w.award_ambient_gold(2, 240);
        assert_eq!(w.award_ambient_gold(5, 240).gold(), 52.5);
        assert_eq!(w.award_ambient_gold(2, 105).gold(), 120.);
    }

    #[test]
    fn aral_minion_gold_selects_one_ally_by_earnings_and_keeps_half_coins() {
        let mut w = aral();
        let start = w.entities.gold(5);
        // #6853: equal earnings favour the higher seat. Buying kit cannot
        // turn it back into the poorest seat on the following last hit.
        for (second, expected, amount, stacks) in [
            (0, 6, 52.5, 53),
            (1, 3, 52.5, 53),
            (2, 6, 120., 120),
            (3, 3, 52.5, 53),
        ] {
            let victim = spawn(&mut w, second);
            let mut events = Vec::new();
            w.hurt(5, 1, victim, 10_000., DamageSchool::True, &mut events);
            let payouts: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Progression(ProgressionEvent::AmbientGold { id, payout }) => {
                        Some((*id, payout.gold(), payout.stacks()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(payouts, [(expected, amount, stacks)]);
            if second == 0 {
                assert_eq!(w.entities.gold(5), start + 52);
                w.entities.set_gold(5, 0);
            }
        }
        assert_eq!(w.entities.gold(5), 120);
        assert_eq!(w.ambient_gold(6).unwrap().total(), 172.5);
        assert_eq!(w.ambient_gold(6).unwrap().stacks, 173);
        assert!(w.ambient_gold(6).unwrap().half_coin);
        assert_eq!(w.ambient_gold(3).unwrap().stacks, 106);
        assert!(!w.ambient_gold(3).unwrap().half_coin);
        assert_eq!(
            w.player_score(3).unwrap().gold_income.lane_proximity_awards,
            105
        );
        assert_eq!(
            w.player_score(5).unwrap().gold_income.last_hit_bounties,
            370
        );
    }

    #[test]
    fn aral_minion_assists_remember_first_hit_order_even_after_death_and_departure() {
        let mut w = aral();
        let victim = spawn(&mut w, 3);
        assert_eq!(
            w.entities[victim].type_id,
            EntityTemplate::RangedMinion.as_raw()
        );
        let mut events = Vec::new();
        for attacker in [6, 3, 6] {
            w.hurt(attacker, 1, victim, 1., DamageSchool::True, &mut events);
        }
        w.tick += 35 * TICK_HZ;
        w.entities.set_hp(5, 0.);
        w.entities.set_position(2, Position { x: 63., y: 0. });
        w.entities.set_position(4, Position { x: 15., y: 0. });
        w.hurt(5, 1, victim, 10_000., DamageSchool::True, &mut events);
        let counters: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Progression(ProgressionEvent::CreepScore { id, ambient }) => {
                    Some((*id, *ambient))
                }
                _ => None,
            })
            .collect();
        assert_eq!(counters, [(5, false), (6, true), (3, true)]);
        assert_eq!(xp(&events), [(5, 0x40e66667), (6, 0x40e66667)]);
        assert!(w.ambient_gold.is_empty());
    }

    #[test]
    fn aral_minion_npc_finisher_gives_no_gold_and_shares_110_percent_xp() {
        for (near, word) in [(1, 0x41400000), (2, 0x40d33334), (3, 0x408ccccd)] {
            let mut w = aral();
            let victim = spawn(&mut w, 0);
            let npc = w.entities[victim + 1].id;
            for &index in &[5, 4, 2][near..] {
                w.entities.set_position(index, Position { x: 10.5, y: 0. });
            }
            let mut events = Vec::new();
            w.hurt(3, 1, victim, 1., DamageSchool::True, &mut events);
            w.hurt(npc, 1, victim, 10_000., DamageSchool::True, &mut events);
            assert_eq!(xp(&events), &[(6, word), (5, word), (3, word)][..near]);
            assert!(events.iter().any(|ev| matches!(
                ev,
                Event::Progression(ProgressionEvent::CreepScore {
                    id: 3,
                    ambient: true
                })
            )));
            assert!(!events.iter().any(|ev| matches!(
                ev,
                Event::Progression(
                    ProgressionEvent::GoldAward { .. }
                        | ProgressionEvent::AmbientGold { .. }
                        | ProgressionEvent::CreepScore { ambient: false, .. }
                )
            )));
        }
    }
}
