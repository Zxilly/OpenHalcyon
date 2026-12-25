//! A lethal contact may be replaced by a reboot. Only confirmed defeats
//! reach the ECS observer and the subsequent reward calculation.
use super::{ImpactSpan, Receipt, Rule};
use crate::ecs::rules::Layout;
use crate::ecs::score::{Contributors, HeroBounty};
use crate::ecs::world::RESPAWN;
use crate::{Kind, LifecycleEvent, Position, ProgressionEvent, Room, TICK_HZ};
use halcyon_data::EntityTemplate;

pub(super) struct Lethal<'h>(&'h Receipt);

impl<'h> Lethal<'h> {
    pub(super) fn from_hit(
        room: &mut Room<'_>,
        hit: &'h Receipt,
        output: &mut ImpactSpan<'_>,
    ) -> Option<Self> {
        if hit.hp_after > 0. {
            return None;
        }
        if (room.hero_kit_enabled() || room.is_aral_lane())
            && room.try_alpha_reboot(hit.contact.target_idx, hit.contact.src, output.tail())
        {
            return None;
        }
        Some(Self(hit))
    }
}

/// Capture ownership, level, the true last blow and the distinct credited
/// hero before the ECS observer clears targeting and temporary status.
pub(super) struct Defeat {
    pub index: usize,
    pub id: u32,
    pub kind: Kind,
    pub owner: Option<u32>,
    pub template: u16,
    pub pos: Position,
    pub level: u8,
    pub team: u8,
    pub enemy: bool,
    pub after_crystal: bool,
    pub finisher: u32,
    pub credit: u32,
    pub contributors: Option<Contributors>,
    pub lane_contributors: Option<[u8; 5]>,
    pub score_index: usize,
    pub hero_bounty: Option<HeroBounty>,
    pub publish_native_counters: bool,
}

const ON_DEATH: &[Rule<Defeat>] = &[Rule::Hero(EntityTemplate::Lyra, |room, actor, _, out| {
    room.detach_sigil(actor, out.tail());
})];

impl Room<'_> {
    /// A due effect can still owe a marker for this life. Require both
    /// the current death clock and a confirmed defeat in this event batch.
    /// Zero HP alone also matches old corpses and pending replacements.
    pub(crate) fn fell_this_step(&self, i: usize, events: &[crate::Event]) -> bool {
        self.entities[i].kind == Kind::Hero
            && self.entities.hp(i) <= 0.
            && self.state.scores.get(i).is_some_and(|score| score.death_tick == Some(self.tick))
            && events.iter().rev().any(|event| matches!(event,
                crate::Event::Lifecycle(LifecycleEvent::Death {id,..}) if *id == self.entities[i].id))
    }

    /// Finish an exposure due in the step that retired the target. Run
    /// only the feedback phase of a blocked ability. No fresh visibility,
    /// travel, mitigation, item triggers, HP or second settlement.
    pub(crate) fn finish_exposure(
        &mut self,
        source: u32,
        team: u8,
        i: usize,
        damage: (crate::DamageSchool, crate::ImpactEffect),
        events: &mut Vec<crate::Event>,
    ) {
        debug_assert!(self.fell_this_step(i, events));
        let contact = super::Contact::new(
            source,
            team,
            i,
            0.,
            crate::DamageOrigin::Ability,
            damage.into(),
        );
        let mut out = ImpactSpan::new(events);
        out.open(&contact, self.entities[i].id, None);
        self.after_equipment(&contact, None, &mut out);
    }

    pub(super) fn defeat(&mut self, lethal: Lethal<'_>, output: &mut ImpactSpan<'_>) -> Defeat {
        let hit = lethal.0;
        let i = hit.contact.target_idx;
        let src = hit.contact.src;
        let team = hit.contact.team;
        let tick = self.state.tick;
        let id = hit.target;
        let after_crystal = hit.after_crystal;
        let is_outer_tower = hit.outer_tower;
        let shared_lane = hit.shared_lane(self);
        let events = output.tail();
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
            self.retire_actor_buffs(dead_id, events);
            crate::items::actives::clear_ephemeral_on_death(self, i, events);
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
        if kind == Kind::Hero && matches!(self.layout, Layout::Aral { .. } | Layout::SoloMid { .. })
        {
            self.state.scores[i].death_tick = Some(tick);
            self.state.scores[i].death_after_crystal = after_crystal;
        }
        let contributors = (kind == Kind::Hero && self.uses_incremental_counters())
            .then(|| self.state.scores[i].contributors.finish_life());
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
            crate::ecs::score::tally_combat_counters(
                &mut pending,
                events,
                self.native_counter_seats(),
            );
            HeroBounty::for_victim(
                pending[i].combat_counters,
                !self.state.first_blood,
                &self.layout,
            )
        });
        let publish_native_counters =
            !after_crystal && !matches!(self.state.layout, Layout::Validation);
        let lane_contributors = shared_lane.then(|| {
            self.entities
                .combat_clock_mut(i)
                .lane_contributors
                .take()
                .unwrap_or_default()
        });
        // Credit the finisher exactly once, when the defeat is final.
        // A committed wave can still owe controls and heals at zero HP.
        if enemy
            && src != id
            && !after_crystal
            && let Some(score) = src
                .checked_sub(1)
                .and_then(|slot| self.state.scores.get_mut(slot as usize))
        {
            score.last_hit(kind);
        }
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
        let credit = contributors
            .filter(|_| enemy && team < 2)
            .and_then(|hits| hits.last_hit(tick))
            .unwrap_or(src);
        let defeat = Defeat {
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
            finisher: src,
            credit,
            contributors,
            lane_contributors,
            score_index,
            hero_bounty,
            publish_native_counters,
        };
        let (respawn_ticks, initial_respawn_seconds) = match self.state.layout {
            Layout::HalcyonFold { .. } => {
                let ticks = crate::maps::fold_3v3::respawn_ticks(self.state.tick);
                (ticks, ticks as f32 / TICK_HZ as f32)
            }
            Layout::Blitz { variant, .. } => {
                let ticks = crate::maps::blitz::respawn_ticks(variant);
                (ticks, ticks as f32 / TICK_HZ as f32)
            }
            Layout::Aral { .. } => (
                crate::maps::aral::respawn_ticks(self.state.tick),
                crate::maps::aral::respawn_seconds(self.state.tick),
            ),
            Layout::SoloMid { .. } => (
                crate::maps::sovereigns_5v5::hero_respawn_ticks(self.state.tick),
                crate::maps::sovereigns_5v5::hero_respawn_seconds(self.state.tick),
            ),
            Layout::Validation => {
                let ticks = RESPAWN + (self.state.tick / 60).min(900);
                (ticks, ticks as f32 / TICK_HZ as f32)
            }
        };
        let respawn_tick = self.state.tick + respawn_ticks;
        if kind == Kind::Hero
            && let Some(score) = id
                .checked_sub(1)
                .and_then(|seat| self.state.scores.get_mut(seat as usize))
        {
            score.respawn_seconds_charged += f64::from(initial_respawn_seconds);
        }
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
        if kind == Kind::Hero {
            self.entities.combat_clock_mut(i).clear_pending_regen();
        }
        events.push(LifecycleEvent::Death { id, killer: src }.into());
        Rule::run(ON_DEATH, self, i, &defeat, output);
        let events = output.tail();
        if kind == Kind::Tower {
            self.turret_fall(id, events);
        }
        events.extend(remove);
        if self.state.independent_bonesaw_stacks {
            crate::items::bonesaw::expire(self, i, u64::MAX, events);
        }
        if shared_lane && (self.is_aral_lane() || self.is_solo_rise()) {
            self.reveal_lane_death(id, events);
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
        defeat
    }
}
