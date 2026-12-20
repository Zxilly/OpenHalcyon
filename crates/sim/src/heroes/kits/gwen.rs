//! ARAL 08. Buckshot Bonanza and Aces High use the same weapon and
//! crystal presentation. The talent on #3711 affects only Buckshot.
use super::strike_damage::{Base, StrikeDamage, Weapon};
use super::{HeroKitContext, seconds_to_ticks};
use crate::heroes::engine::context::{Cone, Coverage};
use crate::heroes::engine::{KitEffectKind, ProjectileImpact, ValueSpec, slows::AbilitySlow};
use crate::heroes::talents::TalentSpecial;
use crate::{
    AbilitySlot, CastTarget, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind,
    ProjectileDefinition, TICK_HZ,
};

#[cfg(test)]
mod tests;

const BUCKSHOT: &str = "Ability__Gwen__A";
pub(super) const HALF_ANGLE: f32 = 28.;
const MINION_SCALE: f32 = 0.5;

fn hit(ctx: &mut HeroKitContext<'_, '_>, victim: usize, damage: StrikeDamage, multiplier: f32) {
    let scale = match ctx.room.entities[victim].kind {
        Kind::Minion | Kind::Neutral => multiplier * MINION_SCALE,
        _ => multiplier,
    };
    damage.apply(
        ctx,
        victim,
        scale,
        Weapon::Ability(ImpactEffect::GwenWeapon),
        ImpactEffect::GwenCrystal,
    );
}

fn victims(ctx: &HeroKitContext<'_, '_>, target: CastTarget, range: f32) -> Vec<usize> {
    let aim = ctx.resolve_target_pos(target, range);
    let cone = Cone::wave(ctx.caster_pos(), aim, range, HALF_ANGLE);
    let mut hits = cone.victims(ctx, Coverage::Attackable);
    // 08 #19298..19305, #7966..7977 and #40235..40246. Select the
    // entire cone before the first hit can open a protected structure.
    ctx.units_before_heroes(&mut hits);
    hits
}

pub(super) fn buckshot(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    if !ctx.room.is_aral_lane() {
        return Ok(false);
    }
    let vars = ctx.vars(BUCKSHOT, rank);
    let range = vars.var("Range", [10.; 5]);
    let duration = vars.var("Slow_Duration", [2.; 5]);
    let strength = vars
        .var_wp("Slow Amount", [0.; 5], 0.002)
        .min(vars.var("Slow Cap", [0.65; 5]));
    let hits = victims(ctx, target, range);
    let multiplier = if ctx.talent_special()
        == TalentSpecial::Modeled(halcyon_data::ModeledTalent::SpeedLoader)
    {
        ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(1.)
    } else {
        ctx.talent_dmg_mult(slot)
    };
    let damage = Base::Weapon.sample(
        ctx,
        BUCKSHOT,
        rank,
        ValueSpec::dmg(0, [60., 105., 150., 195., 240.], 2., 0., 0.65),
    );
    ctx.committed_sweep(
        &hits,
        ImpactEffect::GwenCrystal,
        |ctx, victim| hit(ctx, victim, damage, multiplier),
        |ctx| {
            // #7976..79. Finish every 810 before the 67/69 hero pairs.
            for &victim in &hits {
                AbilitySlow::Buckshot.apply(ctx, victim, strength, duration);
            }
            for &victim in &hits {
                if ctx.room.entities[victim].kind == Kind::Hero {
                    ctx.apply_reveal(victim, duration);
                    ctx.events.push(
                        HeroAbilityEvent::GwenBuckshotSight {
                            source: ctx.caster_id(),
                            target: ctx.room.entities[victim].id,
                            duration,
                        }
                        .into(),
                    );
                }
            }
        },
    );
    Ok(true)
}

/// Keep the authored piercing shot in other modes. ARAL 08 #21332..38
/// and #42329..31 carry separate components and only a hero stops the card.
pub(super) fn card(
    ctx: &HeroKitContext<'_, '_>,
    rank: u8,
) -> (KitEffectKind, Option<ProjectileDefinition>) {
    const ABILITY: &str = "Ability__Gwen__C";
    let v = ctx.vars(ABILITY, rank);
    let speed = v.var3("Shot Speed", [18.; 3]);
    let stun_seconds = v.var3("Stun Duration", [0.9, 1.2, 1.5]);
    let shot = |weapon| {
        KitEffectKind::projectile(
            AbilitySlot::C.idx() as u8,
            rank,
            speed / TICK_HZ as f32,
            0.9,
            weapon,
            DamageSchool::Weapon,
        )
    };
    if !ctx.room.is_aral_lane() {
        let damage = v.dmg3(0, [300., 400., 500.], 2.5, 1., 0.);
        return (
            shot(damage)
                .with_piercing()
                .with_cc(seconds_to_ticks(stun_seconds), 0, 0)
                .with_minion_mult(MINION_SCALE),
            None,
        );
    }
    let damage = Base::Weapon.sample(
        ctx,
        ABILITY,
        rank,
        ValueSpec::dmg3(0, [300., 400., 500.], 2.5, 0., 1.),
    );
    let multiplier = ctx.talent_dmg_mult(AbilitySlot::C);
    (
        shot(damage.weapon * multiplier).with_impact(ProjectileImpact::AcesHigh {
            launch_tick: ctx.tick,
            crystal: damage.crystal * multiplier,
            stun_seconds,
        }),
        Some(ProjectileDefinition::GwenAcesHigh),
    )
}

pub(crate) fn card_hit(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    weapon: f32,
    crystal: f32,
    stun_seconds: f32,
) {
    ctx.committed_strike(victim, ImpactEffect::GwenCrystal, |ctx| {
        hit(ctx, victim, StrikeDamage { weapon, crystal }, 1.);
        if ctx.room.entities[victim].kind == Kind::Hero && ctx.room.entities.hp(victim) > 0. {
            ctx.apply_precise_stun(victim, stun_seconds);
        }
    });
}
