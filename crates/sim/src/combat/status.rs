//! Timed actor state. Movement, AI and the semantic buff snapshot all
//! query the same active effects, including independent expiration times.
use super::CaptainEffects;
use serde::Serialize;

/// One ordinary movement penalty. Named effects with their own wire
/// instances keep their separate lifetimes and join at speed evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Slow {
    pub source: u32,
    // Derived from the source kind at application.
    #[serde(skip)]
    crystal: bool,
    pub factor: f32,
    pub until: u64,
}

/// A controller is locked until the latest accepted deadline. Ties keep
/// the incumbent. Each successful application can still own a distinct
/// presentation, even when it does not change the effective lock.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub(crate) struct Control {
    until: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transition {
    Inactive,
    Entered,
    Extended,
    Covered,
}

impl Control {
    pub(crate) fn apply(&mut self, source: u32, until: u64, tick: u64) -> Transition {
        if until <= tick {
            return Transition::Inactive;
        }
        if until <= self.until {
            return Transition::Covered;
        }
        let entered = !self.active(tick);
        *self = Self {
            until,
            source: Some(source),
        };
        if entered {
            Transition::Entered
        } else {
            Transition::Extended
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn active(self, tick: u64) -> bool {
        tick < self.until
    }

    pub(crate) fn remaining(self, tick: u64) -> u64 {
        self.until.saturating_sub(tick)
    }

    #[cfg(test)]
    pub(crate) fn until(self) -> u64 {
        self.until
    }

    pub(crate) fn source(self) -> Option<u32> {
        self.source
    }

    #[cfg(test)]
    pub(crate) fn set_unattributed(&mut self, until: u64) {
        *self = Self {
            until,
            source: None,
        };
    }
}

/// Concurrent, independently expiring applications on a shared lock.
/// A normal refresh has only the lock. In ARAL each accepted stun also
/// has an instance that survives a reconnect until its own deadline.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Stun {
    #[serde(flatten)]
    lock: Control,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    grants: Vec<Grant>,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Grant {
    source: u32,
    instance: u32,
    until: u64,
}

impl Stun {
    pub(crate) fn has_expired_grant(&self, tick: u64) -> bool {
        self.grants.iter().any(|grant| grant.until <= tick)
    }

    /// Reconcile instance state even when this actor never receives another
    /// application. The ledger still owns the final cancellation or timeout.
    pub(crate) fn expire(&mut self, tick: u64) {
        self.grants.retain(|grant| grant.until > tick);
        if !self.active(tick) {
            self.lock.clear();
        }
    }

    pub(crate) fn apply(&mut self, source: u32, until: u64, tick: u64) -> Transition {
        self.lock.apply(source, until, tick)
    }

    pub(crate) fn grant(
        &mut self,
        source: u32,
        until: u64,
        tick: u64,
        instance: u32,
    ) -> Transition {
        let change = self.apply(source, until, tick);
        if change != Transition::Inactive {
            self.expire(tick);
            self.grants.push(Grant {
                source,
                until,
                instance,
            });
        }
        change
    }

    pub(crate) fn snapshot(&self, target: u32, tick: u64, out: &mut Vec<crate::ActiveSimBuff>) {
        use crate::{ActiveSimBuff, SimBuffKind, TICK_HZ};
        if !self.active(tick) {
            return;
        }
        let mut push = |source, instance, until| {
            out.push(ActiveSimBuff {
                target,
                source,
                instance,
                kind: SimBuffKind::Stun,
                remaining_seconds: (until - tick) as f32 / TICK_HZ as f32,
                stacks: 1,
            });
        };
        if self.grants.is_empty() {
            push(
                self.lock.source().unwrap_or(target),
                crate::ecs::world::sim_buff_instance(target, SimBuffKind::Stun),
                self.lock.until,
            );
        } else {
            for &grant in &self.grants {
                if grant.until > tick {
                    push(grant.source, grant.instance, grant.until);
                }
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.lock.clear();
        self.grants.clear();
    }

    pub(crate) fn active(&self, tick: u64) -> bool {
        self.lock.active(tick)
    }

    pub(crate) fn effective(&self) -> Control {
        self.lock
    }

    #[cfg(test)]
    pub(crate) fn source(&self) -> Option<u32> {
        self.lock.source()
    }

    #[cfg(test)]
    pub(crate) fn until(&self) -> u64 {
        self.lock.until()
    }

    #[cfg(test)]
    pub(crate) fn set_unattributed(&mut self, until: u64) {
        self.grants.clear();
        self.lock.set_unattributed(until);
    }
}

#[derive(Clone, Default, Debug, Serialize)]
pub(crate) struct Status {
    /// The motion continues through a cleanse, but its pending stun does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) displacement: Option<Box<crate::ecs::control::Displacement>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ace: Option<crate::ecs::ace::ActiveAce>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) captain: Option<crate::maps::rise_lane::CaptainEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) inspired: Option<crate::maps::rise_lane::CaptainEffect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) feedback: Option<crate::ecs::feedback::ActiveFeedback>,
    pub(crate) sigil_speed: f32,
    pub(crate) sigil_speed_until: u64,
    pub(crate) sigil_speed_duration: u64,
    /// Independent of the longer lock applied when a portal is traversed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bulwark_portal_until: Option<u64>,
    pub(crate) silence: Control,
    pub(crate) reveal_until: u64,
    #[serde(flatten)]
    pub(crate) captain_effects: CaptainEffects,
    pub(crate) double_down: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) alpha_detonation: Option<crate::heroes::native::reboot::Detonation>,
    pub(crate) stamina_spent: f32,
    pub(crate) stamina_spent_at: u64,
    pub(crate) stun: Stun,
    pub(crate) root: Control,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) skedaddle: Option<crate::heroes::native::skedaddle::Active>,
    #[serde(rename = "reim_heading")]
    pub(crate) motion_heading: Option<f32>,
    pub(crate) water_speed_until: u64,
    pub(crate) water_speed_bonus: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) waterwall_until: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reflex: Option<crate::heroes::native::reflex::Active>,
    pub(crate) flask_until: u64,
    pub(crate) flask_barrier: f32,
    pub(crate) flask_heal_per_tick: f32,
    pub(crate) flask_energy_per_tick: f32,
    pub(crate) barrier: f32,
    pub(crate) barrier_until: u64,
    /// Only an ability whose deadline owns the shared pool can name a caster.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ability_barrier: Option<AbilityBarrier>,
    /// Earliest tick at which a Solo structure may rebuild its backdoor barrier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) backdoor_return: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    slows: Vec<Slow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) ability_slows: Vec<crate::heroes::engine::slows::ActiveSlow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) item_slows: Vec<crate::items::slows::TimedSlow>,
    pub haste_until: u64,
    pub(crate) twirl_rank: Option<usize>,
    pub empowered: u8,
    pub empower_damage: f32,
    pub(crate) agent_burn_bonus: f32,
    pub(crate) agent_source: u32,
    pub(crate) agent_crystal_until: Option<u64>,
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub(crate) spell_shield_up: bool,
    pub(crate) channel: u64,
    pub(crate) channel_until: u64,
    // The replicated visibility mask is derived. Two currently visible
    // attackers may still be scheduled to disappear on different ticks.
    pub(crate) attack_reveal_until: [u64; 2],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct AbilityBarrier {
    pub caster: u32,
    pub until: u64,
}

impl Status {
    pub(crate) fn record_ability_barrier(&mut self, caster: u32, until: u64) {
        if until >= self.barrier_until {
            self.ability_barrier = Some(AbilityBarrier { caster, until });
            self.barrier_until = until;
        }
    }

    pub(crate) fn clear_movement_impairments(&mut self) {
        if let Some(grant) = self.displacement.as_mut() {
            grant.lock.stun = None;
        }
        self.stun.clear();
        self.root.clear();
        self.clear_slow();
    }

    pub(crate) fn cleanse_controls(&mut self) {
        self.clear_movement_impairments();
        self.silence.clear();
    }

    pub(crate) fn slow_from_crystal(&mut self, source: u32, tick: u64) {
        const CRYSTAL_SPEED_FACTOR: f32 = 0.4;
        if !self.blocks_movement_impairment(tick) {
            self.insert_slow(
                Slow {
                    source,
                    factor: CRYSTAL_SPEED_FACTOR,
                    until: tick + crate::TICK_HZ,
                    crystal: true,
                },
                tick,
            );
        }
    }

    pub(crate) fn slow_from(&mut self, source: u32, factor: f32, until: u64, tick: u64) {
        if until <= tick || !(0. < factor && factor < 1.) {
            return;
        }
        self.insert_slow(
            Slow {
                source,
                factor,
                until,
                crystal: false,
            },
            tick,
        );
    }

    /// Keep only slows that can still win. Crystal hits compete for the
    /// simulation minimum but cannot displace a client movement correction.
    fn insert_slow(&mut self, slow: Slow, tick: u64) {
        self.slows.retain(|s| s.until > tick);
        let dominates = |a: &Slow, b: &Slow| {
            a.crystal == b.crystal && a.factor <= b.factor && a.until >= b.until
        };
        if self.slows.iter().any(|s| dominates(s, &slow)) {
            return;
        }
        self.slows.retain(|s| !dominates(&slow, s));
        // Strongest first. Ties favor the later deadline, then the incumbent.
        let index = self.slows.partition_point(|s| {
            s.factor < slow.factor || (s.factor == slow.factor && s.until >= slow.until)
        });
        self.slows.insert(index, slow);
    }

    pub(crate) fn generic_slows(&self, tick: u64) -> impl Iterator<Item = Slow> + '_ {
        self.slows
            .iter()
            .copied()
            .filter(move |slow| slow.until > tick)
    }

    pub(crate) fn generic_slow(&self, tick: u64) -> Option<Slow> {
        self.generic_slows(tick).next()
    }

    pub(crate) fn generic_slow_until(&self) -> u64 {
        self.slows.iter().map(|s| s.until).max().unwrap_or_default()
    }

    pub(crate) fn generic_slow_remaining(&self, tick: u64) -> u64 {
        self.generic_slow_until().saturating_sub(tick)
    }

    /// Only the strongest active modifier affects movement. Cleansing
    /// or expiring a named effect must leave other sources intact.
    pub(crate) fn active_slow_factor(&self, tick: u64) -> f32 {
        let ordinary = self.generic_slow(tick).map_or(1., |s| s.factor);
        self.ability_slows
            .iter()
            .map(|s| (s.until, s.factor))
            .chain(self.item_slows.iter().map(|s| (s.until, s.factor)))
            .filter_map(|(until, factor)| (until > tick).then_some(factor))
            .fold(ordinary, f32::min)
    }

    pub(crate) fn active_slow_remaining(&self, tick: u64) -> u64 {
        self.item_slows
            .iter()
            .map(|s| s.until)
            .chain(self.ability_slows.iter().map(|s| s.until))
            .fold(self.generic_slow_remaining(tick), |ticks, until| {
                ticks.max(until.saturating_sub(tick))
            })
    }

    pub(crate) fn clear_slow(&mut self) {
        self.item_slows.clear();
        self.ability_slows.clear();
        self.slows.clear();
    }
}
