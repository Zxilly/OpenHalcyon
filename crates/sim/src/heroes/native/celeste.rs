//! Heliogenesis, Core Collapse and Solar Storm. ARAL 01.
use crate::heroes::engine::{HeroKitContext, KitEffectKind, ProjectileImpact, seconds_to_ticks};
use crate::{
    AbilitySlot, CastTarget, DamageSchool, ImpactEffect, Kind, Position, ProjectileDefinition,
    TICK_HZ,
};

const STORM_RANGE: f32 = 150.;
const STAR_SPEED: f32 = 20.;
const LAUNCH_SECONDS: f32 = 0.8;
const RECOVERY_SECONDS: f32 = 1.5;
// Project the two 0410 positions back onto the 040F flight axis.
// Both are 13.452 units forward at 700 ms and 0.675 off center.
const TRAIL_SETBACK: f32 = 0.55;
const TRAIL_SPACING: f32 = 1.35;
const STAR_RADIUS: f32 = 1.35;
const NON_HERO_MULTIPLIER: f32 = 0.5;

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(crate) enum Blast {
    Star {
        nova: bool,
        minion_mult: f32,
        structure_reduction: f32,
    },
    Collapse {
        stun_ticks: u64,
    },
}

impl Blast {
    pub(crate) fn resolve(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        center: Position,
        radius: f32,
        damage: f32,
    ) {
        let team = ctx.caster_team();
        for target in 0..ctx.room.entities.len() {
            let actor = &ctx.room.entities[target];
            let pos = ctx.room.entities.position(target);
            if actor.team == team
                || ctx.room.entities.hp(target) <= 0.
                || ctx.room.is_untargetable(target)
                || center.dist(pos) > radius
            {
                continue;
            }
            let structure = matches!(actor.kind, Kind::Tower | Kind::Armory | Kind::Crystal);
            let (slot, amount, nova_angle) = match self {
                // #11475 and #12231: ordinary stars and novas both hit
                // towers. Only minions receive the minion reduction.
                Self::Star {
                    nova,
                    minion_mult,
                    structure_reduction,
                } => {
                    let mult = if actor.kind == Kind::Minion {
                        minion_mult
                    } else if structure
                        && ctx.caster_pos().dist(pos) > ctx.room.entity_attack_range(target)
                    {
                        1. - structure_reduction
                    } else {
                        1.
                    };
                    // #5862/64/66 and #14491: the extended 532 points
                    // from each victim back at the original star.
                    let angle = nova.then(|| (center.y - pos.y).atan2(center.x - pos.x));
                    (AbilitySlot::A, damage * mult, angle)
                }
                Self::Collapse { .. } if structure => continue,
                Self::Collapse { .. } => (AbilitySlot::B, damage, None),
            };
            let reveal = ctx.room.state.next_id;
            ctx.room.state.next_id += 2;
            ctx.deal_damage_with_effect(
                target,
                amount,
                DamageSchool::Crystal,
                0.,
                false,
                ImpactEffect::CelesteField { reveal },
            );
            if let Self::Collapse { stun_ticks } = self {
                ctx.apply_stun_ticks(target, stun_ticks);
            }
            ctx.apply_reveal(target, if slot == AbilitySlot::A { 2. } else { 1.5 });
            ctx.events.push(
                crate::HeroAbilityEvent::CelesteImpact {
                    source: ctx.caster_id(),
                    target: ctx.room.entities[target].id,
                    slot,
                    nova_angle,
                }
                .into(),
            );
        }
    }
}

pub(crate) fn solar_storm(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let v = ctx.vars("Ability__Celeste__C", rank);
    let lead = v.dmg3_cp(0, [300., 325., 350.], 0.9);
    let trail = v.dmg3_cp(1, [150., 160., 170.], 0.2);
    // Tail Comets is the number of attachments INCLUDING C_Lead.
    let per_side = (v.var3("Tail Comets", [3., 5., 7.]) as i8 / 2).clamp(0, 3);
    let splash = v.var3("Tail AOE Range", [2.2; 3]);
    let (origin, (x, y), _) = ctx.aim_ray(target, STORM_RANGE);
    let launch_tick = ctx.tick + seconds_to_ticks(LAUNCH_SECONDS);
    let until = ctx.tick + seconds_to_ticks(RECOVERY_SECONDS);
    ctx.room.entities.status_mut(ctx.caster).channel_until = until;
    let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
    clock.next_attack = clock.next_attack.max(until);
    ctx.room
        .reveal_attacker_for(ctx.caster, 1 - ctx.caster_team(), until - ctx.tick);

    for lane in std::iter::once(0).chain((1..=per_side).flat_map(|n| [n, -n])) {
        let (start, damage, definition) = if lane == 0 {
            (origin, lead, ProjectileDefinition::CelesteLeadStar)
        } else {
            let lateral = (f32::from(lane.abs()) - 0.5) * f32::from(lane.signum()) * TRAIL_SPACING;
            let start = Position {
                x: origin.x - x * TRAIL_SETBACK - y * lateral,
                y: origin.y - y * TRAIL_SETBACK + x * lateral,
            };
            (start, trail, ProjectileDefinition::CelesteTrailStar)
        };
        // A map-edge clamp would turn diagonal shots away from the aim.
        let goal = Position {
            x: start.x + x * STORM_RANGE,
            y: start.y + y * STORM_RANGE,
        };
        let shot = KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            STAR_SPEED / TICK_HZ as f32,
            STAR_RADIUS,
            damage,
            DamageSchool::Crystal,
        )
        .with_minion_mult(NON_HERO_MULTIPLIER)
        .with_impact(ProjectileImpact::CelesteSolarStar {
            launch_tick,
            origin,
            direction: [x, y],
            lane,
        });
        let shot = if lane == 0 {
            shot.with_piercing()
        } else {
            shot.with_splash(trail, splash)
        };
        ctx.spawn_effect(
            KitEffectKind::ScheduledProjectile {
                release_tick: launch_tick,
                shot: Box::new(shot),
                definition,
            },
            start,
            goal,
        );
    }
    Ok(true)
}

pub(crate) fn solar_hit(ctx: &mut HeroKitContext<'_, '_>, target: usize, amount: f32) {
    // #17510..17523: all three stars hit one actor, each with its
    // own sight events. The lead star hits another hero at #17623.
    let reveal = ctx.room.state.next_id;
    ctx.room.state.next_id += 3;
    ctx.apply_reveal(target, 1.);
    ctx.deal_damage_with_effect(
        target,
        amount,
        DamageSchool::Crystal,
        0.,
        false,
        ImpactEffect::CelesteSolarStorm { reveal },
    );
}
