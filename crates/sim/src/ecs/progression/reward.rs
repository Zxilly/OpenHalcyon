//! Pricing and payment follow a confirmed defeat. The actor in 0430
//! and the hero credited for a contributed kill can differ.
use super::{ImpactSpan, Rule, defeat::Defeat};
use crate::ecs::rules::Layout;
use crate::ecs::score::HeroBounty;
use crate::{Event, HeroAbilityEvent, Kind, LifecycleEvent, ProgressionEvent, Room};
use halcyon_data::EntityTemplate;

struct Reward {
    bounty: u32,
    xp: f32,
}

const ON_CREDIT: &[Rule<Defeat>] = &[Rule::Hero(EntityTemplate::Ringo, double_down)];

fn double_down(room: &mut Room<'_>, index: usize, defeat: &Defeat, output: &mut ImpactSpan<'_>) {
    if room.entities.hp(index) > 0.
        && room.entities[index].team == defeat.team
        && room.entities.status(index).double_down.is_none()
    {
        let instance = room.state.next_id;
        room.state.next_id += 1;
        room.entities.status_mut(index).double_down = Some(instance);
        output.tail().push(
            HeroAbilityEvent::DoubleDown {
                source: defeat.credit,
                instance,
                attack_target: None,
            }
            .into(),
        );
    }
}

impl Room<'_> {
    fn price(&self, defeat: &Defeat) -> Reward {
        let Defeat {
            index: i,
            kind,
            hero_bounty,
            contributors,
            after_crystal,
            ..
        } = *defeat;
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
        Reward { bounty, xp }
    }

    pub(super) fn reward(&mut self, defeat: Defeat, output: &mut ImpactSpan<'_>) {
        let start = output.tail().len();
        let (kind, id, credit) = (defeat.kind, defeat.id, defeat.credit);
        self.distribute(defeat, output);
        if !self.is_aral_lane() {
            return;
        }
        // Preserve the allocator order of ON_CREDIT. All 62 ARAL Double
        // Down grants follow this defeat's awards, including XP. In 04
        // #80403..80410 the grant comes just before the guard changes.
        let events = output.tail();
        let awards = &mut events[start..];
        if matches!(awards.first(), Some(Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source, attack_target: None, ..
        })) if *source == credit)
        {
            awards.rotate_left(1);
        }
        if kind == Kind::Hero {
            events.push(ProgressionEvent::HeroDefeatSettled { id }.into());
        } else if matches!(kind, Kind::Tower | Kind::Crystal) {
            events.push(ProgressionEvent::AralStructureLost { id }.into());
        }
    }

    fn distribute(&mut self, defeat: Defeat, output: &mut ImpactSpan<'_>) {
        let Reward { bounty, xp } = self.price(&defeat);
        let Defeat {
            index: i,
            id,
            kind,
            owner: dead_owner,
            template: dead_type_id,
            pos,
            level: dead_level,
            team,
            enemy,
            after_crystal,
            finisher,
            credit: src,
            contributors,
            lane_contributors,
            score_index,
            hero_bounty,
            publish_native_counters,
        } = defeat;
        let tick = self.state.tick;
        let events = output.tail();
        if self.handle_5v5_neutral_death(
            crate::maps::sovereigns_5v5::NeutralDeath5v5 {
                dead_id: id,
                dead_pos: pos,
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
        if enemy
            && (self.hero_kit_enabled() || self.is_aral_lane())
            && let Some(killer_index) = self.index(src)
        {
            Rule::run(ON_CREDIT, self, killer_index, &defeat, output);
        }
        let events = output.tail();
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
                crate::ecs::score::LaneDefeat {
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
        let killer_kind = self.index(src).map(|j| self.entities[j].kind);
        let hero_kill = killer_kind == Some(Kind::Hero);
        let credited_kill =
            kind == Kind::Hero && hero_kill && src != id && self.uses_incremental_counters();
        if kind == Kind::Hero && team < 2 && self.entities[i].team != team && !after_crystal {
            // 048D counts the 0430 finisher independently of the hero
            // whose 041C/41 credit and bounty follow a turret's last hit.
            if hero_kill {
                self.team_scores[usize::from(team)].hero_kills += 1;
            }
            if self
                .index(finisher)
                .is_some_and(|j| self.entities[j].kind == Kind::Tower)
            {
                self.team_scores[usize::from(team)].turret_hero_kills += 1;
                self.scores[(id - 1) as usize].turret_deaths += 1;
            }
        }
        // ARAL 00 #55265 pays a fallen finisher. ARAL 08 #30797 pays
        // two fallen heroes near a minion's final hit. The prior damage
        // window determines credit independently of these XP recipients.
        let fallen_share_xp = credited_kill && enemy && self.is_aral_lane();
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
            // Only the actor in 0430 bypasses the distance check. A hero
            // credited after a turret finish can receive gold alone.
            let nearby = (a_hp > 0. || fallen_share_xp)
                && (a_id == finisher || kind != Kind::Neutral && a_pos.dist(pos) <= 10.);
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
                    self.entities.set_gold_accounted(
                        j,
                        gold,
                        crate::ecs::actors::SilentProgressionReason::ExplicitEventEmitted,
                    );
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
            // A hero that actually dealt damage can assist even if already
            // dead or too far away to share the XP pool.
            for j in (0..self.native_counter_seats()).rev() {
                let hero = &self.entities[j];
                if hero.team == team && hero.id != src && hits.contains(hero.id, tick) {
                    helpers[helper_count] = j;
                    helper_count += 1;
                }
            }
            if let Some(share) = crate::AssistShare::for_helpers(helper_count) {
                if self.is_aral_lane() {
                    hits.sort_helpers(&mut helpers[..helper_count]);
                }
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

    pub(super) fn award_hero_kill_xp(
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
