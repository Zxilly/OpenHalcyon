//! Cooldowns use the authored duration in seconds through every modifier.
//! Only the final simulation deadline uses a discrete clock. Animation and
//! movement have their own timing rules.
use super::{AbilitySlot, CooldownAt, Hero, Room, Route};
use crate::TICK_HZ;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CooldownClock {
    Ceiling,
    Nearest,
}

impl CooldownClock {
    pub(super) fn for_route(
        route: Route,
        hero: Option<Hero>,
        slot: AbilitySlot,
        aral: bool,
    ) -> Self {
        match (route, hero, slot) {
            (Route::Legacy(_), ..) => Self::Ceiling,
            // Keep the authored timer when an ARAL controller moves to a kit.
            (Route::Kit, Some(Hero::Ringo), _) if aral => Self::Ceiling,
            (Route::Kit, Some(Hero::Lyra), AbilitySlot::A) => Self::Ceiling,
            _ => Self::Nearest,
        }
    }

    pub(crate) fn ticks(self, seconds: f32) -> u64 {
        match self {
            Self::Ceiling => (seconds * TICK_HZ as f32).ceil() as u64,
            Self::Nearest => crate::heroes::engine::seconds_to_ticks(seconds),
        }
    }
}

impl Room<'_> {
    pub(crate) fn cooldown_clock(&self, i: usize, slot: AbilitySlot) -> CooldownClock {
        self.cast_policy(self.entities[i].type_id, slot).clock
    }

    /// While the button is open, the projected deadline assumes a timeout.
    /// Move that same timer when a window opens, advances or closes. This
    /// retains the paid rank and existing adjustments across all stages.
    pub(crate) fn move_recast_cooldown(&mut self, i: usize, slot: AbilitySlot, end: u64) {
        if self.cast_policy(self.entities[i].type_id, slot).cooldown != CooldownAt::RecastEnd {
            return;
        }
        let idx = slot.idx();
        let previous = self
            .entities
            .hero_kit(i)
            .filter(|kit| kit.step_stage[idx] > 0 && kit.recast_until[idx] > self.tick)
            .map_or(self.tick, |kit| kit.recast_until[idx]);
        let deadline = self.entities.cooldown_mut(i);
        if deadline[idx] > previous {
            deadline[idx] = end.saturating_add(deadline[idx] - previous);
        }
    }

    /// Full cooldown of a learned ability at the actor's current rank, after
    /// linear cooldown reduction. Some moves only start the client's timer
    /// once their effect window ends, so no cast is available to read it from.
    pub fn reduced_rank_cooldown(&self, actor: u32, slot: AbilitySlot) -> Option<f32> {
        let index = self.index(actor)?;
        let rank = self.entities.ability_ranks(index)[slot as usize];
        let cooldowns = self.kit_wire_cooldowns(self.entities[index].type_id, slot, 0);
        let base = *cooldowns.get(usize::from(rank.checked_sub(1)?))?;
        let reduction = self.hero_stat_layers(index).cdr;
        Some(crate::combat::apply_linear_cdr(base, reduction))
    }

    /// ARAL 0428 carries the unrounded duration. Only a fresh, unchanged
    /// deadline can be identified this way. A recast, refund, snapshot or
    /// controller-owned timer must keep its actual remaining duration.
    pub fn cast_cooldown_seconds(
        &self,
        actor: u32,
        slot: AbilitySlot,
        remaining: u64,
    ) -> Option<f32> {
        if !self.is_aral_lane() || remaining == 0 {
            return None;
        }
        let i = self.index(actor)?;
        if self.entities.cooldown(i)[slot.idx()].checked_sub(self.tick) != Some(remaining) {
            return None;
        }
        let policy = self.cast_policy(self.entities[i].type_id, slot);
        if policy.clock != CooldownClock::Ceiling || policy.cooldown != CooldownAt::Release {
            return None;
        }
        let rank = self.entities.ability_ranks(i)[slot.idx()].checked_sub(1)?;
        let seconds = match policy.route {
            Route::Legacy(skill) => {
                let rules = self.legacy_rules(i, slot, skill, usize::from(rank));
                self.legacy_cooldown_seconds(i, policy.cooldown, rules)
            }
            Route::Kit => self.kit_cooldown_seconds(i, slot, &self.kit_bonus_stats(i))?,
        };
        (policy.clock.ticks(seconds) == remaining).then_some(seconds)
    }
}
