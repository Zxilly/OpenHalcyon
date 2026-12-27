//! Dance of Leaves. Capture enemies and the talent's allies before the first hit.
use super::{T, lane_wave};
use crate::heroes::engine::{HeroKitContext, ValueSpec, context::Coverage, slows::AbilitySlow};
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, CastTarget, DamageSchool, HealKind, ImpactEffect, Kind};

const INARA_A: &str = "Ability__Inara__A";
const DANCE_RANKS: [f32; 5] = [80., 140., 200., 260., 440.];

fn split_damage(ctx: &HeroKitContext<'_, '_>, rank: u8) -> (f32, f32) {
    if !ctx.room.is_5v5_enabled() {
        return (ctx.dmg(INARA_A, rank, 0, DANCE_RANKS, (1.4, 1.2, 0.)), 0.);
    }
    // The tooltip calls out CBASE, CR and BWR. In c65272bb each target
    // receives the bonus-weapon component before the base + crystal hit.
    // Resolve them independently so armor and shield each apply once.
    let mut inputs = ctx.eval_inputs();
    let bonus_wp = std::mem::take(&mut inputs.bonus_wp);
    if let Some(ability) = ctx
        .room
        .abilities
        .hero_kits
        .as_ref()
        .and_then(|book| book.hero_by_type(ctx.caster_type()))
        .and_then(|hero| hero.abilities.get(INARA_A))
        && let Some(damage) = ability.dmg_vars.first()
    {
        return (
            damage.wp_ratio * bonus_wp,
            damage.eval(rank, ability.max_rank, inputs, true),
        );
    }
    let fallback = ValueSpec::dmg(0, DANCE_RANKS, 1.4, 0., 1.2);
    (
        fallback.bonus_wp_ratio * bonus_wp,
        fallback.eval_fallback(rank, inputs),
    )
}

struct Dance {
    radius: f32,
    slow: f32,
    duration: f32,
    heal: Option<f32>,
}

impl Dance {
    fn sample(ctx: &HeroKitContext<'_, '_>, rank: u8) -> Self {
        let v = ctx.vars(INARA_A, rank);
        Self {
            radius: v.var("RANGE", [5.; 5]),
            duration: v.var("SLOW_DURATION", [1.5; 5]),
            slow: v.var("SLOW_STRENGTH", [0.3, 0.35, 0.4, 0.45, 0.5]),
            heal: (ctx.talent_special() == TalentSpecial::InaraDanceHealAllies)
                .then(|| ctx.talent_mod("HEAL_AMOUNT").unwrap_or(125.0)),
        }
    }

    fn lane(&self, ctx: &mut HeroKitContext<'_, '_>, damage: f32) {
        // 02 #7799..7822 and #27143..72. Every hit and slow precedes
        // the first heal. The defeated minion still receives its slow.
        let center = ctx.caster_pos();
        let victims = Coverage::Attackable.circle(ctx, center, self.radius);
        let heals = self.heal.map(|amount| {
            let mut allies = ctx.allies_in_radius(center, self.radius, true, false);
            // #9354..60. Hero declarations descend by seat ahead of the lane.
            ctx.heroes_first_descending(&mut allies);
            (amount, allies)
        });
        lane_wave(
            ctx,
            victims,
            damage,
            ImpactEffect::InaraDanceOfLeaves,
            |ctx, hits| {
                for victim in hits {
                    AbilitySlow::Dance.apply(ctx, victim, self.slow, self.duration);
                }
                if let Some((amount, allies)) = heals {
                    for ally in allies {
                        ctx.heal_unit_with_kind(ally, amount, HealKind::AbilityImpact);
                    }
                }
            },
        );
    }
}

pub(super) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let dance = Dance::sample(ctx, rank);
    if ctx.room.is_aral_lane() {
        let raw = ctx.dmg(INARA_A, rank, 0, DANCE_RANKS, (1.4, 0., 1.2));
        dance.lane(ctx, ctx.talent_scaled_damage(slot, raw));
        return Ok(true);
    }
    let center = ctx.caster_pos();
    let Dance {
        radius,
        slow,
        duration,
        heal,
    } = dance;
    if let Some(h) = heal {
        for aj in ctx.allies_in_radius(ctx.caster_pos(), 5.0, true, true) {
            ctx.heal_unit(aj, h);
        }
    }
    let damage_mult = ctx.talent_dmg_mult(slot);
    let (weapon, crystal) = split_damage(ctx, rank);
    let rise = ctx.room.is_5v5_enabled();
    let mut targets = ctx.enemies_in_radius(center, radius, false);
    if rise {
        // Outer turret 2013 was hit at 75.526s and 88.389s with its
        // center 6.16 and 5.51 units away, respectively.
        for (j, actor) in ctx.room.entities.iter().enumerate() {
            if actor.kind == Kind::Tower
                && actor.type_id == T::OuterTurret5v5.as_raw()
                && actor.team != ctx.caster_team()
                && ctx.room.entities.hp(j) > 0.
                && ctx.room.entities.position(j).dist(center)
                    <= radius + crate::ecs::world::basic_attack_collision_radius(actor)
            {
                targets.push(j);
            }
        }
    }
    for j in targets {
        let scale = damage_mult
            * match ctx.room.entities[j].kind {
                Kind::Hero => 1.,
                Kind::Minion | Kind::Tower if rise => 0.5,
                _ => 0.6,
            };
        for (raw, school) in [
            (weapon, DamageSchool::Weapon),
            (crystal, DamageSchool::Crystal),
        ] {
            ctx.deal_damage_with_effect(
                j,
                raw * scale,
                school,
                0.0,
                false,
                ImpactEffect::InaraDanceOfLeaves,
            );
        }
        AbilitySlow::Dance.apply(ctx, j, slow, duration);
    }
    Ok(true)
}
