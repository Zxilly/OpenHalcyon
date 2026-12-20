//! An actor can have one interruptible basic in progress. An order, control
//! or reset revokes it immediately, even if no spell step sees the change.
//! Retiring a stale action must leave its replacement and all flights alone.
use super::{Area, SpellEffect};
use crate::ecs::components::ActorCombatClock;
use crate::{Command, ProjectileId, Room};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum Attempt {
    Weapon(ProjectileId),
    Channel { first: ProjectileId, target: u32 },
    // There can be only one normal swing per actor per simulation step.
    Melee { played: u64 },
}

impl ActorCombatClock {
    pub(crate) fn interrupt_attack(&mut self) {
        self.winding = None;
        self.attempt = None;
    }

    pub(crate) fn holds_target(&self, id: u32) -> bool {
        matches!(self.attempt, Some(Attempt::Channel {target,..}) if target == id)
    }

    pub(crate) fn swinging(&self) -> bool {
        matches!(self.attempt, Some(Attempt::Melee { .. }))
    }
}

impl SpellEffect {
    fn attempt(&self) -> Option<Attempt> {
        match self.area {
            Area::HeroWindup(attack) if attack.interruptible() => Some(Attempt::Weapon(attack.id)),
            Area::LyraWindup(windup) => Some(Attempt::Channel {
                first: windup.first,
                target: windup.target,
            }),
            Area::MeleeSwing {
                played: Some(played),
                ..
            } => Some(Attempt::Melee { played }),
            _ => None,
        }
    }

    pub(super) fn reserve_attempt(&self, world: &mut Room<'_>, actor: usize) {
        if let Some(attempt) = self.attempt() {
            world.entities.combat_clock_mut(actor).attempt = Some(attempt);
        }
    }

    pub(super) fn retire_attempt(&self, world: &mut Room<'_>) {
        if let Some(attempt) = self.attempt()
            && let Some(source) = world.index(self.src)
        {
            let clock = world.entities.combat_clock_mut(source);
            if clock.attempt == Some(attempt) {
                clock.attempt = None;
            }
        }
    }

    pub(super) fn basic_windup_interrupted(&self, world: &Room<'_>, target: u32) -> bool {
        let Some(source) = world.index(self.src) else {
            return true;
        };
        let attempt = self.attempt();
        if attempt.is_some() && world.entities.combat_clock(source).attempt != attempt {
            return true;
        }
        let victim = world.index(target).filter(|&i| world.entities.hp(i) > 0.);
        // Death can clear an attack order before a committed weapon fires.
        // The weapon still launches and ends immediately with TargetLost.
        if victim.is_none() && !matches!(attempt, Some(Attempt::Weapon(_))) {
            return true;
        }
        let tick = world.tick;
        let kit_cc = world.entities.hero_kit(source).is_some_and(|k| {
            tick < k.fear_until
                || tick < k.sleep_until
                || (tick < k.taunt_until && k.taunt_target != target)
        });
        let recalling = self
            .src
            .checked_sub(1)
            .and_then(|s| world.state.recall_states.get(s as usize))
            .is_some_and(Option::is_some);
        world.entities.hp(source) <= 0.
            || world.entities.is_rebooting(source)
            || world.entities.status(source).stun.active(tick)
            || kit_cc
            || world.entities.cast(source).is_some()
            || recalling
            || victim.is_some_and(|i| {
                world.is_untargetable(i)
                    || (attempt.is_some()
                        && world.entities.order(source) != Command::Attack(target))
            })
    }
}
