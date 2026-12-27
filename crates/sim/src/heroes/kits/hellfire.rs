//! Ringo C in ARAL 02 and 04. The initial target and the optional
//! Spiked Brew target each carry a moving area for four seconds.
use crate::heroes::engine::over_time::{Damage, Repeating, Splash, Tail};
use crate::heroes::engine::{HeroKitContext, HomingImpact, marks};
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, DamageSchool, ImpactEffect, Kind, ProjectileDefinition, TICK_HZ};
use serde::Serialize;

const ABILITY: &str = "Ability__Ringo__C";
const SPEED: f32 = 7.5;
const LAUNCH_SIGHT: u64 = 3 * TICK_HZ;

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Flight {
    impact: f32,
    multiplier: f32,
    splash_radius: f32,
    burn_radius: f32,
    burn: f32,
    duration: f32,
    interval: u64,
    from: Option<u32>,
}

pub(super) fn interval(ctx: &HeroKitContext<'_, '_>, rank: u8) -> u64 {
    let frequency = ctx.var3(ABILITY, rank, "TicksPerSecond", [1.; 3]);
    (TICK_HZ as f32 / frequency.max(0.01)).round().max(1.) as u64
}

pub(super) fn cast(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: usize) {
    let vars = ctx.vars(ABILITY, rank);
    let flight = Flight {
        impact: vars.dmg3_cp(0, [250., 400., 550.], 0.75),
        multiplier: ctx.talent_dmg_mult(AbilitySlot::C),
        splash_radius: vars.var3("ImpactSplashRadius", [3.5; 3]),
        burn_radius: vars.var3("BurnRadius", [3.; 3]),
        burn: vars.dmg3_cp(1, [55., 90., 125.], 0.4),
        duration: vars.var3("Burn_Duration", [4.; 3]),
        interval: interval(ctx, rank),
        from: None,
    };
    ctx.room
        .reveal_attacker_for(ctx.caster, ctx.room.entities[target].team, LAUNCH_SIGHT);
    ctx.launch_homing(
        target,
        None,
        Some(AbilitySlot::C),
        ProjectileDefinition::RingoHellfire,
        SPEED,
        HomingImpact::Brew(flight),
    );
}

fn sight(ctx: &mut HeroKitContext<'_, '_>, source: u32, victim: usize) {
    let actor = &ctx.room.entities[victim];
    if matches!(actor.kind, Kind::Hero | Kind::Tower | Kind::Crystal) {
        let instance = ctx.room.state.next_id;
        ctx.room.state.next_id += 2;
        ctx.events.push(
            crate::HeroAbilityEvent::HellfireSight {
                source,
                target: actor.id,
                instance,
            }
            .into(),
        );
    }
}

impl Flight {
    pub(crate) fn contact_distance(self) -> f32 {
        // Estimated combined muzzle offset and contact radius at 7.5/s.
        // 04 #24875..25189: 12.52 units in 1.25 s. #96699..96740:
        // 3.37 units in 0.30 s, this time fired from the first target.
        if self.from.is_some() { 1. } else { 3. }
    }

    fn hit(self, ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
        // A blocked contact still deals damage. #96682 and #96691
        // precede the two hits, #96698 rejects the direct target's mark.
        sight(ctx, ctx.caster_id(), victim);
        ctx.reject_debuff(victim, false);
        ctx.deal_scaled_damage_with_effect(
            victim,
            (self.impact, self.multiplier),
            DamageSchool::Crystal,
            1.,
            false,
            ImpactEffect::RingoHellfireImpact,
        );
    }

    pub(crate) fn arrive(self, ctx: &mut HeroKitContext<'_, '_>, target: usize) {
        let splash = Splash::new(self.splash_radius).surrounding(ctx, target);
        self.hit(ctx, target);
        for victim in splash {
            if let Some(origin) = self.from {
                // #25686 and #38451: on the second leg only, the shooter
                // of the splash is the previous victim. No talent scale.
                if let Some(i) = ctx.room.index(origin) {
                    sight(ctx, origin, victim);
                    ctx.room.hurt_with_effect(
                        origin,
                        ctx.room.entities[i].team,
                        victim,
                        self.impact,
                        (DamageSchool::Crystal, ImpactEffect::SpikedBrewSplash),
                        ctx.events,
                    );
                }
            } else {
                self.hit(ctx, victim);
            }
        }
        if ctx.room.entities.hp(target) > 0. && !ctx.reject_debuff(target, false) {
            ctx.add_mark(target, marks::RINGO_HELLFIRE_BURN, 1, 1, self.duration);
            // #25425, #25629, #25884 reselect the surrounding units before
            // paying the carrier. The last payment coincides with mark expiry.
            let burn = Damage::new(DamageSchool::Crystal)
                .impact(ImpactEffect::RingoHellfireBurn, 1.)
                .splash(Splash::new(self.burn_radius));
            Repeating::damage(
                AbilitySlot::C,
                self.burn * self.multiplier,
                burn,
                Tail::FullOnly,
            )
            .every(self.interval)
            .attach(ctx, target, self.duration);
        }
        if self.from.is_some() || ctx.talent_special() != TalentSpecial::RingoSpikedBrewBounce {
            return;
        }
        // #25191..95 passes over three nearer minions to reach Karas.
        let center = ctx.room.entities.position(target);
        let range = ctx.talent_mod("BOUNCE_RANGE").unwrap_or(8.);
        let distance = |j| ctx.room.entities.position(j).dist(center);
        let next = ctx
            .enemies_in_radius(center, range, true)
            .into_iter()
            .filter(|&j| j != target && !ctx.room.is_untargetable(j))
            .min_by(|&a, &b| distance(a).total_cmp(&distance(b)));
        if let Some(next) = next {
            ctx.launch_homing(
                next,
                Some(target),
                None,
                ProjectileDefinition::RingoHellfire,
                SPEED,
                HomingImpact::Brew(Self {
                    from: Some(ctx.room.entities[target].id),
                    ..self
                }),
            );
        }
    }
}
