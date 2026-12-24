//! A targeted strike snapshots offensive values at release. Its route
//! selects the clock and lifetime. Defense, health and CC immunity are
//! always sampled on contact, including a hit on the release tick.
use super::{HeroKitContext, HomingImpact, slows::AbilitySlow};
use crate::{
    AbilitySlot, CastTarget, DamageSchool, ImpactEffect, ProjectileDefinition, Room, TICK_HZ,
};
use serde::Serialize;

/// Static kit policy. Only the resolved strike goes into timed state.
pub(crate) type Route = fn(&Room<'_>) -> Delivery;

pub(crate) enum Delivery {
    Now(ImpactEffect),
    /// Bound to the actor, with a deadline based on the launch distance.
    Timed {
        speed: f32,
        effect: ImpactEffect,
    },
    /// Follows the actor. The flight controller checks both endpoints.
    Homing {
        speed: f32,
        projectile: ProjectileDefinition,
        effect: ImpactEffect,
        slow: Option<AbilitySlow>,
    },
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Strike {
    pub damage: f32,
    pub school: DamageSchool,
    pub basic: bool,
    pub stun: f32,
    pub strength: f32,
    pub duration: f32,
}

impl Strike {
    pub fn deliver(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        slot: AbilitySlot,
        victim: usize,
        route: Option<Route>,
    ) {
        match route.map_or(Delivery::Now(ImpactEffect::Standard), |select| {
            select(ctx.room)
        }) {
            Delivery::Now(effect) => self.apply(ctx, victim, effect, None),
            Delivery::Timed { speed, effect } => {
                let target = ctx.room.entities[victim].id;
                let distance = ctx.caster_pos().dist(ctx.room.entities.position(victim));
                let flight = (distance * TICK_HZ as f32 / speed).ceil() as u64;
                let impact = crate::combat::SpellEffect::impact(
                    ctx.tick + flight.max(1),
                    ctx.caster_id(),
                    ctx.caster_team(),
                    target,
                    self.damage,
                    self.school,
                )
                .targeted_impact(self, effect);
                let projectile = ctx.room.launch_ability_projectile(
                    ctx.caster_id(),
                    slot,
                    CastTarget::Entity(target),
                    ctx.events,
                );
                ctx.room
                    .entities
                    .spawn_spell(impact.launched(projectile, target));
            }
            Delivery::Homing {
                speed,
                projectile,
                effect,
                slow,
            } => {
                ctx.launch_homing(
                    victim,
                    None,
                    Some(slot),
                    projectile,
                    speed,
                    HomingImpact::Strike {
                        contact: self,
                        effect,
                        slow,
                    },
                );
            }
        }
    }

    pub(crate) fn apply(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        victim: usize,
        effect: ImpactEffect,
        slow: Option<AbilitySlow>,
    ) {
        ctx.deal_damage_with_effect(victim, self.damage, self.school, 0., self.basic, effect);
        if effect != ImpactEffect::Standard && ctx.room.entities.hp(victim) <= 0. {
            return;
        }
        if self.stun > 0. {
            ctx.apply_stun(victim, self.stun);
        }
        if self.strength > 0. && self.duration > 0. {
            if let Some(rule) = slow {
                rule.apply(ctx, victim, self.strength, self.duration);
            } else {
                ctx.apply_slow(victim, self.strength, self.duration);
            }
        }
    }
}
