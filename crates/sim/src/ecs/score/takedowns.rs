//! Native hero kill credit, assist window and fractional bounties.
use super::{CombatCounters, GoldIncome, Layout, Room, TICK_HZ};
use crate::AssistShare;

const DAMAGE_WINDOW: u64 = 10 * TICK_HZ;
const MAX_HERO_SEATS: usize = 10;
const BASE: i64 = 250;
const KILL_BONUS: i64 = 125;
const ASSIST_BONUS: i64 = 75;
const ARAL_CREEP_BONUS: i64 = 5;
const STANDARD_CREEP_BONUS: i64 = 3;
const DEATH_PENALTY: i64 = 75;
const MIN_BOUNTY: i64 = BASE - 3 * DEATH_PENALTY;
const MAX_BOUNTY: i64 = 1000;
pub const FIRST_BLOOD_GOLD: u32 = 125;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeroDefeat {
    /// Credited hero. The final damaging actor remains in LifecycleEvent::Death.
    pub killer: u32,
    pub kill_streak: u32,
    pub victim_streak: u32,
}

/// The last damaging hero can still be credited after dying or leaving vision.
/// Per-victim history also distinguishes simultaneous tower and projectile hits.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Contributors {
    last: Option<u32>,
    expires: [u64; MAX_HERO_SEATS],
}

impl Contributors {
    pub(crate) fn hit(&mut self, hero: u32, tick: u64) {
        if let Some(expiry) = self.expires.get_mut(hero.wrapping_sub(1) as usize) {
            *expiry = tick.saturating_add(DAMAGE_WINDOW);
            self.last = Some(hero);
        }
    }

    pub(crate) fn contains(self, hero: u32, tick: u64) -> bool {
        self.expires
            .get(hero.wrapping_sub(1) as usize)
            .is_some_and(|&end| tick < end)
    }

    pub(crate) fn last_hit(self, tick: u64) -> Option<u32> {
        self.last.filter(|&actor| self.contains(actor, tick))
    }
}

/// One quarter of a coin is the smallest bounty step (75 / four helpers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HeroBounty(u32);

impl HeroBounty {
    #[cfg(test)]
    pub(super) fn whole(coins: u32) -> Self {
        Self(coins * 4)
    }

    // Android 147219 0xc9f0c4 and Windows 102405 0x93903c use resources
    // 9, 10, 12, 15. The +0x90 coefficient differs between Standard_5v5 /
    // Standard_HF and BattleRoyale_3v3. The minimum is base - 3 * 75.
    pub(crate) fn for_victim(streaks: CombatCounters, first_blood: bool, layout: &Layout) -> Self {
        let creep_bonus = if matches!(layout, Layout::Aral { .. }) {
            ARAL_CREEP_BONUS
        } else {
            STANDARD_CREEP_BONUS
        };
        let assists =
            i64::from(streaks.assist_streak) * 12 + i64::from(streaks.assist_streak_twelfths);
        let coins = BASE
            + i64::from(streaks.kill_streak.saturating_sub(1)) * KILL_BONUS
            + i64::from(streaks.creep_score_streak) * creep_bonus
            - i64::from(streaks.death_streak) * DEATH_PENALTY;
        let quarters =
            (4 * coins + assists * ASSIST_BONUS / 3).clamp(4 * MIN_BOUNTY, 4 * MAX_BOUNTY);
        Self(quarters as u32 + if first_blood { 4 * FIRST_BLOOD_GOLD } else { 0 })
    }

    pub(crate) fn coins(self) -> u32 {
        self.0 / 4
    }

    pub(crate) fn extra_quarters(self) -> u8 {
        (self.0 % 4) as u8
    }
}

impl Room<'_> {
    pub(crate) fn pay_assist_gold(
        &mut self,
        index: usize,
        bounty: HeroBounty,
        share: AssistShare,
    ) -> f32 {
        let balance = self.entities.gold(index);
        let lane_half = self
            .ambient_gold(self.entities[index].id)
            .is_some_and(|a| a.half_coin);
        let income = &mut self.state.scores[index].gold_income;
        let before = income.cumulative_coins(lane_half);
        let remaining = (GoldIncome::PARTS_PER_COIN * u64::from(u32::MAX - balance))
            .saturating_sub(income.wallet_parts(lane_half));
        // A quarter coin times one half times a twelfth is exactly 1/96.
        let parts = u64::from(bounty.0) * u64::from(share.twelfths());
        let paid = parts.min(remaining);
        let pending = u64::from(income.assist_remainder_96ths) + paid;
        income.assist_quarter_coins += pending / GoldIncome::PARTS_PER_QUARTER;
        income.assist_remainder_96ths = (pending % GoldIncome::PARTS_PER_QUARTER) as u8;
        self.entities.set_gold(
            index,
            balance + (income.cumulative_coins(lane_half) - before) as u32,
        );
        paid as f32 / GoldIncome::PARTS_PER_COIN as f32
    }

    pub(crate) fn pay_kill_gold(&mut self, index: usize, bounty: HeroBounty) {
        let balance = self.entities.gold(index);
        let lane_half = self
            .ambient_gold(self.entities[index].id)
            .is_some_and(|a| a.half_coin);
        let income = &mut self.state.scores[index].gold_income;
        let before = income.cumulative_coins(lane_half);
        let quarters = u64::from(bounty.0) + u64::from(income.last_hit_quarters);
        income.last_hit_bounties += quarters / 4;
        income.last_hit_quarters = (quarters % 4) as u8;
        self.entities.set_gold(
            index,
            balance.saturating_add((income.cumulative_coins(lane_half) - before) as u32),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DamageSchool, Event, LifecycleEvent, ProgressionEvent, RewardSource, World};

    fn world(teams: &[u8]) -> World {
        let mut world = World::new(15, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(teams).unwrap();
        world.use_aral_lane().unwrap();
        world
    }

    fn payments(events: &[Event]) -> Vec<(u32, f32)> {
        events
            .iter()
            .filter_map(|e| match *e {
                Event::Progression(ProgressionEvent::GoldAward {
                    id,
                    amount,
                    reward: RewardSource::HeroKill { extra_quarters, .. },
                }) => Some((id, amount as f32 + f32::from(extra_quarters) / 4.)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rise_tower_finish_credits_the_last_attacker_and_divides_only_between_helpers() {
        for n in 1..=4 {
            let mut world = World::new(15, 10);
            world.use_sovereigns_rise_5v5(None).unwrap();
            let tower = world
                .entities
                .iter()
                .find(|a| a.kind == crate::Kind::Tower && a.team == 0)
                .unwrap()
                .id;
            let mut events = Vec::new();
            for i in 0..10 {
                world.entities.set_position(i, crate::Position::default());
            }
            for helper in [1, 3, 5, 7].into_iter().take(n) {
                world.hurt(helper, 0, 1, 1., DamageSchool::True, &mut events);
            }
            let last = 9;
            world.hurt(last, 0, 1, 1., DamageSchool::True, &mut events);
            // The killer is dead by the time a tower lands the finishing shot.
            world.entities.set_hp(8, 0.);
            world.hurt(tower, 0, 1, 100_000., DamageSchool::True, &mut events);
            super::super::tally_combat_counters(&mut world.state.scores, &events, 10);
            assert_eq!(payments(&events), [(last, 375.)]);
            assert_eq!(world.player_score(2).unwrap().defeat.unwrap().killer, last);
            assert!(
                events.contains(
                    &LifecycleEvent::Death {
                        id: 2,
                        killer: tower
                    }
                    .into()
                )
            );
            for (index, id) in [1, 3, 5, 7].into_iter().enumerate() {
                let score = world.player_score(id).unwrap();
                let assist = index < n;
                assert_eq!(score.combat_counters.assists, u32::from(assist));
                let weight = if assist { 1. / n as f32 } else { 0. };
                assert_eq!(score.combat_counters.assist_streak_value(), weight);
                let income = score.gold_income;
                let gold = income.bounty_income() as f32 + income.bounty_fraction();
                assert_eq!(gold, 187.5 * weight);
                let next = HeroBounty::for_victim(score.combat_counters, false, &world.layout);
                assert_eq!(next.0 as f32 / 4., 250. + 75. * weight);
            }
        }
    }

    #[test]
    fn rise_anka_refresh_follows_credit_even_outside_the_xp_radius() {
        use crate::{AbilitySlot, HeroAbilityEvent, Position};
        for (hit, nearby, killer_is_tower, reset, xp) in [
            (false, true, false, false, true),
            (true, false, false, true, false),
            (false, true, true, false, false),
        ] {
            let mut world = World::new(15, 10);
            world.use_sovereigns_rise_5v5(None).unwrap();
            world.enable_builtin_hero_kits();
            world.entities[0].type_id = halcyon_data::EntityTemplate::Anka.as_raw();
            world.entities.set_position(0, Position::default());
            world.entities.set_position(1, Position::default());
            world.entities.set_position(2, Position::default());
            world.tick = 12;
            world.entities.cooldown_mut(0)[0] = 200;
            let mut events = Vec::new();
            if hit {
                world.hurt(1, 0, 1, 1., DamageSchool::True, &mut events);
            }
            if !nearby {
                world.entities.set_position(0, Position { x: 30., y: 0. });
            }
            let killer = if killer_is_tower {
                world
                    .entities
                    .iter()
                    .find(|a| a.kind == crate::Kind::Tower && a.team == 0)
                    .unwrap()
                    .id
            } else {
                3
            };
            world.hurt(killer, 0, 1, 100_000., DamageSchool::True, &mut events);
            assert_eq!(world.entities.cooldown(0)[0], if reset { 12 } else { 200 });
            assert_eq!(
                events.contains(
                    &HeroAbilityEvent::TakedownCooldownReset {
                        source: 1,
                        slot: AbilitySlot::A
                    }
                    .into()
                ),
                reset
            );
            assert_eq!(
                events.iter().any(|e| matches!(
                    e,
                    Event::Progression(ProgressionEvent::Assist { id: 1, .. })
                )),
                reset
            );
            assert_eq!(
                events.iter().any(|e| matches!(
                    e,
                    Event::Progression(ProgressionEvent::XpGain { id: 1, .. })
                )),
                xp
            );
            if killer_is_tower {
                assert!(payments(&events).is_empty());
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, Event::Progression(ProgressionEvent::XpGain { .. })))
                );
            }
        }
    }

    #[test]
    fn fractions_from_three_and_four_assisters_carry_after_spending() {
        let mut world = World::new(15, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let mut total = 0.;
        for share in [AssistShare::Third, AssistShare::Quarter] {
            let count = if share == AssistShare::Third { 6 } else { 8 };
            world.entities.set_gold(0, 0);
            for _ in 0..count {
                total += world.pay_assist_gold(0, HeroBounty::whole(251), share);
            }
            let income = world.player_score(1).unwrap().gold_income;
            assert_eq!(world.entities.gold(0), 251);
            assert_eq!(income.bounty_fraction(), 0.);
        }
        assert!((total - 502.).abs() < 0.001);
    }

    #[test]
    fn rise_replays_the_four_kill_bounties_and_two_tower_finishes() {
        let mut world = World::new(15, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        // c65272bb chunks 4, 5, 8 and 9. Map 1515/1518 to 1/3 and
        // their opponents 1522/1523/1520 to 2/4/6 respectively.
        let tower = world
            .entities
            .iter()
            .find(|a| a.kind == crate::Kind::Tower && a.team == 0)
            .unwrap()
            .id;
        for (source, victim, cs, gold) in [
            (1, 2, 0, Some(375.)),
            (3, 4, 0, Some(250.)),
            (tower, 6, 0, None),
            (3, 4, 0, Some(175.)),
            (1, 2, 2, Some(181.)),
            (tower, 6, 0, None),
        ] {
            let index = victim as usize - 1;
            world.entities.set_hp(index, 100.);
            let mut events = Vec::new();
            for _ in 0..cs {
                events.push(
                    ProgressionEvent::CreepScore {
                        id: victim,
                        ambient: false,
                    }
                    .into(),
                );
            }
            world.hurt(source, 0, index, 100_000., DamageSchool::True, &mut events);
            assert_eq!(
                payments(&events),
                gold.map(|amount| (source, amount)).as_slice()
            );
            super::super::tally_combat_counters(&mut world.state.scores, &events, 10);
            world.tick += 10 * TICK_HZ;
        }
        assert_eq!(
            world.player_score(6).unwrap().combat_counters.death_streak,
            0
        );
        assert_eq!(
            world.player_score(2).unwrap().combat_counters.death_streak,
            2
        );
        assert_eq!(
            world.player_score(2).unwrap().combat_counters.creep_score,
            2
        );
    }

    #[test]
    fn replay_seven_aral_damage_histories_against_all_pre_crystal_payments() {
        // The fixture contains independent observations of health impacts (041E),
        // death source (0430), pre-death resources (041D), credited kill (041C/41)
        // and payments (041D/6, 041D/8). Frame numbers are local to each stream.
        const WIRE_BASE: u32 = 1499;
        let id = |wire: &str| wire.parse::<u32>().unwrap() - WIRE_BASE;
        let mut previous = None;
        let mut checked = [0; 3];
        let mut npc_finishes = 0;
        let mut xp_awards = 0;
        for line in include_str!("aral_takedowns.tsv").lines().skip(1) {
            let columns = line.split_whitespace().collect::<Vec<_>>();
            let [
                capture,
                _,
                teams,
                victim,
                source,
                hits,
                kills,
                deaths,
                assists,
                cs,
                killer,
                gold,
                helpers,
                victim_level,
                xp,
            ] = columns[..]
            else {
                panic!("{line}")
            };
            let roster = teams.bytes().map(|b| b - b'1').collect::<Vec<_>>();
            let mut world = world(&roster);
            let victim = id(victim);
            let source = id(source);
            let killer = id(killer);
            let idx = victim as usize - 1;
            let team = 1 - roster[idx];
            let mut events = Vec::new();
            let at = 60 * TICK_HZ;
            world.first_blood = previous == Some(capture);
            previous = Some(capture);
            // The archive establishes who received XP, independently
            // of the damage history. Reproduce that eligibility here,
            // then check order, shares and every binary32 payment.
            for seat in 0..6 {
                world
                    .entities
                    .set_position(seat, crate::Position { x: 40., y: 0. });
            }
            world.entities.set_level(idx, victim_level.parse().unwrap());
            world.entities.set_position(idx, crate::Position::default());
            let expected_xp = xp
                .split(',')
                .map(|row| {
                    let mut fields = row.split(':');
                    let hero = id(fields.next().unwrap());
                    let seat = hero as usize - 1;
                    world
                        .entities
                        .set_level(seat, fields.next().unwrap().parse().unwrap());
                    world
                        .entities
                        .set_position(seat, crate::Position::default());
                    (
                        hero,
                        u32::from_str_radix(fields.next().unwrap(), 16).unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            let weight: f32 = assists.parse().unwrap();
            world.state.scores[idx].combat_counters = CombatCounters {
                kill_streak: kills.parse().unwrap(),
                death_streak: deaths.parse().unwrap(),
                assist_streak: weight.trunc() as u32,
                assist_streak_twelfths: (weight.fract() * 12.) as u8,
                creep_score_streak: cs.parse().unwrap(),
                ..Default::default()
            };
            for hit in hits.split(',') {
                let (hero, age) = hit.split_once(':').unwrap();
                world.tick = at - age.parse::<u64>().unwrap();
                world.hurt(id(hero), team, idx, 1., DamageSchool::True, &mut events);
            }
            world.tick = at;
            world.hurt(source, team, idx, 100_000., DamageSchool::True, &mut events);
            assert!(
                events.contains(
                    &LifecycleEvent::Death {
                        id: victim,
                        killer: source
                    }
                    .into()
                ),
                "{line}"
            );
            let observed_xp = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Progression(ProgressionEvent::XpGain { id, amount, .. }) => {
                        Some((id, amount.to_bits()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(observed_xp, expected_xp, "{line}");
            xp_awards += observed_xp.len();
            let coins = gold.parse::<f32>().unwrap();
            assert_eq!(payments(&events), [(killer, coins)], "{line}");
            super::super::tally_combat_counters(&mut world.state.scores, &events, 6);
            let defeat = world.player_score(victim).unwrap().defeat.unwrap();
            assert_eq!(
                (defeat.killer, defeat.victim_streak),
                (killer, kills.parse().unwrap()),
                "{line}"
            );
            let mut actual = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Progression(ProgressionEvent::Assist { id, share, gold }) => {
                        Some((id, gold.unwrap(), share.weight()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let mut expected = helpers
                .split(',')
                .filter(|row| *row != "-")
                .map(|row| {
                    let mut values = row.split(':');
                    (
                        id(values.next().unwrap()),
                        values.next().unwrap().parse::<f32>().unwrap(),
                        values.next().unwrap().parse::<f32>().unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            actual.sort_by_key(|row| row.0);
            expected.sort_by_key(|row| row.0);
            assert_eq!(actual, expected, "{line}");
            for (actor, amount) in
                std::iter::once((killer, coins)).chain(actual.iter().map(|row| (row.0, row.1)))
            {
                let income = world.player_score(actor).unwrap().gold_income;
                let balance = world.entities.gold(actor as usize - 1) - income.starting_balance;
                assert_eq!(balance as f32 + income.bounty_fraction(), amount, "{line}");
            }
            checked[actual.len()] += 1;
            npc_finishes += usize::from(source != killer);
        }
        assert_eq!(checked, [29, 26, 17]);
        assert_eq!(xp_awards, 139);
        assert_eq!(npc_finishes, 7);
    }

    #[test]
    fn assists_expire_at_ten_seconds_survive_a_helpers_death_and_end_with_the_victims_life() {
        let mut world = world(&[0, 0, 0, 1, 1, 1]);
        let mut events = Vec::new();
        world.hurt(1, 0, 3, 1., DamageSchool::True, &mut events);
        world.tick += 1;
        world.hurt(2, 0, 3, 1., DamageSchool::True, &mut events);
        world.entities.set_hp(1, 0.);
        world.tick = 10 * TICK_HZ;
        world.hurt(3, 0, 3, 100_000., DamageSchool::True, &mut events);
        assert!(
            events.contains(
                &ProgressionEvent::Assist {
                    id: 2,
                    share: AssistShare::Full,
                    gold: Some(187.5)
                }
                .into()
            )
        );
        assert_eq!(
            events
                .iter()
                .filter(|ev| matches!(ev, Event::Progression(ProgressionEvent::Assist { .. })))
                .count(),
            1
        );
        assert_eq!(
            world.state.scores[3].contributors.last_hit(world.tick),
            None
        );
        assert_eq!(
            world.state.scores[4].contributors.last_hit(world.tick),
            None
        );
    }

    #[test]
    fn same_tick_retaliation_counts_the_previous_kill_and_pays_first_blood_once() {
        let mut world = world(&[0, 0, 0, 1, 1, 1]);
        world.state.scores[0].combat_counters.kill_streak = 2;
        let mut events = Vec::new();
        world.hurt(1, 0, 3, 100_000., DamageSchool::True, &mut events);
        world.hurt(5, 1, 0, 100_000., DamageSchool::True, &mut events);
        assert_eq!(payments(&events), [(1, 375.), (5, 500.)]);
        super::super::tally_combat_counters(&mut world.state.scores, &events, 6);
        assert_eq!(
            world.player_score(4).unwrap().defeat.unwrap().kill_streak,
            3
        );
        assert_eq!(
            world.player_score(1).unwrap().defeat.unwrap().victim_streak,
            3
        );
        assert_eq!(
            world.player_score(1).unwrap().combat_counters.kill_streak,
            0
        );
    }

    #[test]
    fn rise_shares_one_spendable_wallet_between_ambient_and_hero_awards() {
        for ambient_first in [true, false] {
            let mut world = World::new(15, 10);
            world.use_sovereigns_rise_5v5(None).unwrap();
            let start = world.entities.gold(0);
            let assist = |world: &mut World| {
                assert_eq!(
                    world.pay_assist_gold(0, HeroBounty::whole(175), AssistShare::Full),
                    87.5
                );
            };
            let ambient = |world: &mut World| {
                let payout = world.award_ambient_gold(0, 35);
                assert_eq!((payout.gold(), payout.stacks()), (17.5, 18));
            };
            if ambient_first {
                ambient(&mut world);
                assert_eq!(world.entities.gold(0), start + 17);
                assist(&mut world);
            } else {
                assist(&mut world);
                assert_eq!(world.entities.gold(0), start + 87);
                ambient(&mut world);
            }
            let mut income = world.player_score(1).unwrap().gold_income;
            assert_eq!(world.entities.gold(0), start + 105);
            assert_eq!(income.cumulative_coins(true), u64::from(start + 105));
            assert_eq!(income.wallet_fraction(true), 0.);
            assert_eq!(income.lane_proximity_awards, 17);
            // Spend the carry itself. A later half-coin must not restore it.
            world.entities.set_gold(0, 0);
            ambient(&mut world);
            assert_eq!(world.entities.gold(0), 17);
            assert!(!world.ambient_gold_5v5(1).unwrap().half_coin);
            world.pay_kill_gold(0, HeroBounty(4 * 287 + 2));
            assert_eq!(world.entities.gold(0), 305);
            income = world.player_score(1).unwrap().gold_income;
            assert_eq!(income.lane_proximity_awards, 35);
            assert_eq!(income.cumulative_coins(false), u64::from(start + 410));
            assert_eq!(income.wallet_fraction(false), 0.);
        }
    }

    #[test]
    fn single_eighth_carries_across_assist_and_half_coin_kill() {
        let mut world = world(&[0, 0, 0, 1, 1, 1]);
        let starting = world.entities.gold(0);
        let bounty = HeroBounty::for_victim(
            CombatCounters {
                assist_streak_twelfths: 6,
                ..Default::default()
            },
            false,
            &world.layout,
        );
        assert_eq!(world.pay_assist_gold(0, bounty, AssistShare::Half), 71.875);
        world.pay_kill_gold(0, bounty);
        assert_eq!(world.entities.gold(0), starting + 359);
        assert_eq!(
            world.player_score(1).unwrap().gold_income.bounty_fraction(),
            0.375
        );
        assert_eq!(
            HeroBounty::for_victim(
                CombatCounters {
                    kill_streak: 20,
                    ..Default::default()
                },
                false,
                &world.layout
            )
            .coins(),
            1000
        );
    }
}
