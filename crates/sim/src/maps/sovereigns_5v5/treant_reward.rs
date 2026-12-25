//! Solo c65272bb #42069, #42188 and #42456. A defeated treant pays its last
//! hitter with an orb. The recovery starts when the orb arrives, not when the
//! camp dies, and every pulse follows the hero's current level.

use super::{
    CombatEvent, Deserialize, EntityTemplate, Event, ObjectiveEvent, Room, Serialize, TICK_HZ,
};
use crate::ActorShieldState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TreantOrb {
    /// Weapon, Gold and Crystal Treants fire on the lethal tick.
    Recovery,
    /// The Healing Treant fires later and also grants a barrier.
    HealingBarrier,
}

impl TreantOrb {
    fn from_template(template: u16) -> Option<Self> {
        match EntityTemplate::from_raw(template)? {
            EntityTemplate::WeaponTreant
            | EntityTemplate::GoldTreant
            | EntityTemplate::CrystalTreant => Some(Self::Recovery),
            EntityTemplate::HealingTreant => Some(Self::HealingBarrier),
            _ => None,
        }
    }

    const fn launch_delay(self) -> u64 {
        match self {
            Self::Recovery => 0,
            Self::HealingBarrier => 28,
        }
    }

    const fn flight(self) -> u64 {
        match self {
            Self::Recovery => 18,
            Self::HealingBarrier => 14,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum TreantRewardChange {
    Launched {
        orb: TreantOrb,
    },
    Granted {
        recovery: u32,
        barrier: Option<TreantBarrier>,
    },
    /// Adjusted amounts before capping at the hero's maximum.
    Pulse {
        hp: f32,
        energy: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreantBarrier {
    pub instance: u32,
    pub shields: ActorShieldState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreantBuff {
    Recovery,
    Barrier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveTreantBuff {
    pub source: u32,
    pub instance: u32,
    pub buff: TreantBuff,
    pub remaining_ticks: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Grant {
    recovery: u32,
    barrier: Option<u32>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(super) struct TreantReward {
    source: u32,
    target: u32,
    orb: TreantOrb,
    launch: u64,
    grant: Option<Grant>,
}

impl TreantReward {
    pub const DURATION: u64 = 15 * TICK_HZ;
    const PULSES: f64 = 15.;

    const fn landing(self) -> u64 {
        self.launch + self.orb.flight()
    }

    /// Totals grow linearly from level 1 to level 12.
    fn scaled(level: u8, first: f64, growth: f64) -> f64 {
        first + growth / 11. * f64::from(level.clamp(1, 12) - 1)
    }

    fn pulse(level: u8) -> (f32, f32) {
        (
            (Self::scaled(level, 100., 300.) / Self::PULSES) as f32,
            (Self::scaled(level, 75., 225.) / Self::PULSES) as f32,
        )
    }

    fn barrier(level: u8) -> f32 {
        Self::scaled(level, 100., 150.) as f32
    }
}

impl Room<'_> {
    pub(super) fn queue_treant_reward(
        &mut self,
        source: u32,
        target: u32,
        template: u16,
        events: &mut Vec<Event>,
    ) {
        let Some(orb) = TreantOrb::from_template(template) else {
            return;
        };
        let reward = TreantReward {
            source,
            target,
            orb,
            launch: self.tick + orb.launch_delay(),
            grant: None,
        };
        // The map phase of this tick may already be over.
        if reward.launch == self.tick {
            reward.publish(TreantRewardChange::Launched { orb }, events);
        }
        if let Some(map) = self.map_5v5.as_mut() {
            map.treant_rewards.push(reward);
        }
    }

    fn treant_recipient(&self, target: u32) -> Option<usize> {
        self.index(target).filter(|&hero| {
            self.entities.hp(hero) > 0.
                && self.entities.lifecycle(hero).alive
                && !self.entities.is_rebooting(hero)
        })
    }

    /// Landed rewards of one hero, each recovery before its barrier.
    pub fn active_treant_buffs(&self, target: u32) -> impl Iterator<Item = ActiveTreantBuff> + '_ {
        let tick = self.tick;
        self.map_5v5
            .iter()
            .filter(move |_| self.treant_recipient(target).is_some())
            .flat_map(|map| &map.treant_rewards)
            .filter(move |reward| reward.target == target)
            .filter_map(move |reward| {
                let end = reward.landing() + TreantReward::DURATION;
                let remaining = end.checked_sub(tick).filter(|&left| left > 0)?;
                Some((reward.source, reward.grant?, remaining))
            })
            .flat_map(|(source, grant, remaining_ticks)| {
                let active = move |instance, buff| ActiveTreantBuff {
                    source,
                    instance,
                    buff,
                    remaining_ticks,
                };
                std::iter::once(active(grant.recovery, TreantBuff::Recovery)).chain(
                    grant
                        .barrier
                        .map(|instance| active(instance, TreantBuff::Barrier)),
                )
            })
    }

    pub(super) fn advance_treant_rewards(&mut self, events: &mut Vec<Event>) {
        let Some(map) = self.map_5v5.as_mut() else {
            return;
        };
        if map.treant_rewards.is_empty() {
            return;
        }
        let mut rewards = std::mem::take(&mut map.treant_rewards);
        rewards.retain_mut(|reward| self.advance_treant_reward(reward, events));
        if let Some(map) = self.map_5v5.as_mut() {
            map.treant_rewards = rewards;
        }
    }

    fn advance_treant_reward(
        &mut self,
        reward: &mut TreantReward,
        events: &mut Vec<Event>,
    ) -> bool {
        let tick = self.tick;
        let landing = reward.landing();
        if tick < landing {
            if tick == reward.launch && reward.orb.launch_delay() > 0 {
                let orb = reward.orb;
                reward.publish(TreantRewardChange::Launched { orb }, events);
            }
            return true;
        }
        let Some(hero) = self.treant_recipient(reward.target) else {
            return false;
        };
        let age = tick - landing;
        if age >= TreantReward::DURATION {
            return false;
        }
        if reward.grant.is_some() && !age.is_multiple_of(TICK_HZ) {
            return true;
        }
        let level = self.entities.level(hero);
        let wounds =
            crate::items::actives::mortal_wounds_multiplier(self.entities.item_runtime(hero), tick);
        let recovery_multiplier = self.entities.recovery_multiplier(hero);
        let adjusted = |amount: f32| amount * wounds * recovery_multiplier;
        if reward.grant.is_none() {
            let recovery = self.next_effect_instance();
            let barrier = (reward.orb == TreantOrb::HealingBarrier).then(|| TreantBarrier {
                instance: self.next_effect_instance(),
                shields: self.grant_treant_barrier(hero, adjusted(TreantReward::barrier(level))),
            });
            reward.grant = Some(Grant {
                recovery,
                barrier: barrier.map(|barrier| barrier.instance),
            });
            reward.publish(TreantRewardChange::Granted { recovery, barrier }, events);
        }
        if age.is_multiple_of(TICK_HZ) {
            let (hp, energy) = TreantReward::pulse(level);
            let hp = adjusted(hp);
            let mut vitals = self.entities.vitals(hero);
            let before = vitals.hp;
            vitals.hp = (before + hp).min(vitals.max_hp);
            vitals.energy = (vitals.energy + energy).min(vitals.max_energy);
            let after = vitals.hp;
            self.entities.set_vitals_accounted(
                hero,
                vitals,
                crate::ecs::actors::SilentVitalsReason::ExplicitEventEmitted,
            );
            reward.publish(TreantRewardChange::Pulse { hp, energy }, events);
            if after > before {
                events.push(
                    CombatEvent::Heal {
                        source: reward.source,
                        target: reward.target,
                        amount: after - before,
                        hp: after,
                        kind: crate::HealKind::TreantRecovery,
                    }
                    .into(),
                );
            }
        }
        true
    }

    fn grant_treant_barrier(&mut self, hero: usize, amount: f32) -> ActorShieldState {
        let tick = self.tick;
        let status = self.entities.status_mut(hero);
        let current = if status.barrier_until > tick {
            status.barrier
        } else {
            0.
        };
        status.barrier = current.max(amount);
        status.barrier_until = status.barrier_until.max(tick + TreantReward::DURATION);
        self.entities.sync_shield_state(hero, tick);
        self.entities.shield_state(hero)
    }
}

impl TreantReward {
    fn publish(&self, change: TreantRewardChange, events: &mut Vec<Event>) {
        events.push(
            ObjectiveEvent::TreantReward {
                actor: self.target,
                source: self.source,
                change,
            }
            .into(),
        );
    }
}

#[cfg(test)]
mod tests;
