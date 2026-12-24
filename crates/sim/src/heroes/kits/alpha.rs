//! ARAL 00. The scan chooses one actor. The delayed sword strike can hit
//! multiple units, even if Alpha starts rebooting between these two events.
//! Both A and B sample the current attack speed at the end of recovery.

use super::{
    FixedDashKind, HeroKitContext, KitEffectKind, Travel, launch_fixed_dash, seconds_to_ticks,
};
use crate::heroes::engine::{ProjectileImpact, ValueSpec, effects::first_contact, marks};
use crate::{
    AbilitySlot, CastTarget, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind, Position,
    ProjectileDefinition, TICK_HZ,
};

const ABILITY: &str = "Ability__Alpha__A";

/// Index 15 layer 1 receives a separate increment per stack and a single
/// subtraction on expiry. Keep the rounded layer even after the grant
/// disappears. Recombining item and buff totals loses a bit at #55912.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
pub(crate) struct Overclock {
    layer: f32,
    items: f32,
    grant: f32,
}

impl Overclock {
    fn speed(self, items: f32, active: bool) -> f32 {
        let previous = if active {
            self.layer
        } else {
            self.layer - self.grant
        };
        previous + (items - self.items)
    }
}

pub(super) fn grant_speed(ctx: &mut HeroKitContext<'_, '_>, previous: u8, per_stack: f32) {
    let items = ctx.room.entities[ctx.caster].item_stats.attack_speed;
    let bonus = ctx.kit_or_insert().overclock.get_or_insert_default();
    *bonus = Overclock {
        layer: bonus.speed(items, previous > 0) + per_stack,
        items,
        grant: per_stack * f32::from(previous + 1),
    };
}

fn recovery(ctx: &mut HeroKitContext<'_, '_>, base: f32) {
    let e = &ctx.room.entities[ctx.caster];
    let growth = f32::from(ctx.room.entities.level(ctx.caster).saturating_sub(1));
    let speed = e.stats.physiology.map_or(1., |p| {
        p.attack_speed_growth.mul_add(growth, p.attack_speed)
    });
    let items = e.item_stats.attack_speed;
    let extra = ctx.room.kit_bonus_stats(ctx.caster).attack_speed;
    let bonus = ctx
        .kit()
        .and_then(|k| k.overclock)
        .map_or(items + extra, |clock| {
            let active = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD) > 0;
            let grant = if active { clock.grant } else { 0. };
            clock.speed(items, active) + (extra - grant)
        });
    let atlas = crate::items::actives::atlas_attack_speed_multiplier(
        ctx.room.entities.item_runtime(ctx.caster),
        ctx.tick,
    );
    let rate = (f64::from(speed) + f64::from(bonus)) * f64::from(atlas);
    let seconds = (f64::from(base) / rate.max(0.01)) as f32;
    ctx.room.entities.combat_clock_mut(ctx.caster).next_attack =
        ctx.tick + seconds_to_ticks(seconds);
    ctx.events.push(
        HeroAbilityEvent::AlphaCoreRecovery {
            source: ctx.caster_id(),
            seconds,
        }
        .into(),
    );
}

pub(super) fn charge_recovery(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    // #8423..68. The shared timer is armed 200 ms after the new grant.
    let delay = ctx
        .vars("Ability__Alpha__B", rank)
        .var("Post Damage Delay", [0.2; 5]);
    let tick = ctx.tick + seconds_to_ticks(delay);
    let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
    clock.next_attack = clock.next_attack.max(tick);
    let position = ctx.caster_pos();
    let charging = ctx
        .room
        .alpha_detonation_deadline(ctx.caster_id())
        .is_some();
    ctx.spawn_effect(
        KitEffectKind::Alpha(Phase::ChargeRecovery { tick, charging }),
        position,
        position,
    );
}

fn endpoint(ctx: &HeroKitContext<'_, '_>, target: usize, offset: f32) -> Position {
    let start = ctx.caster_pos();
    let aim = ctx.room.entities.position(target);
    // In both #65647 and #66182 the offset is normalized in 3D.
    // The structure reference at #43080 uses zero elevation.
    let elevation = if ctx.room.entities[target].kind == Kind::Tower {
        0.
    } else {
        ctx.room.ground_height(aim).unwrap_or_default()
    };
    let norm = start.dist(aim).hypot(elevation);
    if norm <= f32::EPSILON {
        return start;
    }
    let desired = Position {
        x: aim.x + (aim.x - start.x) / norm * offset,
        y: aim.y + (aim.y - start.y) / norm * offset,
    };
    ctx.room.project_lane_endpoint(desired, 0.25).unwrap_or(aim)
}

pub(super) fn core_charge(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: u32) {
    let Some(index) = ctx.resolve_target_idx(CastTarget::Entity(target)) else {
        return;
    };
    let start = ctx.caster_pos();
    let aim = ctx.room.entities.position(index);
    let distance = start.dist(aim);
    let speed = ctx
        .vars("Ability__Alpha__B", rank)
        .var("Dash Speed", [16.; 5]);
    let landing = FixedDashKind::CoreCharge { rank, target };
    if !ctx.room.is_aral_lane() {
        // Rise and Blitz stop 1.9 m short, including against camp units.
        // c65272bb: even a standing charge hits at least one tick after release.
        const TARGET_STANDOFF: f32 = 1.9;
        let mut goal = start;
        if distance > TARGET_STANDOFF {
            let end = start.advance(aim, distance - TARGET_STANDOFF);
            if ctx.room.spell_motion_clear(start, end) {
                goal = end;
            }
        }
        Travel::dash(start, goal, speed, 1).launch(ctx, landing);
        return;
    }
    let kind = ctx.room.entities[index].kind;
    // #9507, #40899 and #83836 approach a hero, lane minion and turret.
    // At #43250 and #43579 Alpha stays 4 m from turret 2015.
    let reach = match kind {
        Kind::Hero => 1.6,
        Kind::Tower => 2.6,
        _ => 1.9,
    };
    let goal = if distance <= reach || (kind == Kind::Tower && distance <= 4.) {
        start
    } else {
        endpoint(ctx, index, -reach)
    };
    // The 693 timer is shorter than travel on long dashes. #62313
    // distinguishes a planar distance for this timer from the 3D offset.
    const EFFECT_REACH: f32 = 2.6;
    let seconds = ((distance - EFFECT_REACH) / speed).max(0.1);
    ctx.events.push(
        HeroAbilityEvent::AlphaThruster {
            source: ctx.caster_id(),
            seconds,
        }
        .into(),
    );
    // Fourteen of the 18 standing grants arrive within 90-115 ms.
    // Check for Bulwark interruption before each step and the landing.
    Travel::dash(start, goal, speed, TICK_HZ / 10).launch(ctx, landing);
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(crate) enum Phase {
    ChargeRecovery { tick: u64, charging: bool },
    Launch { rank: u8, tick: u64 },
    Dash { rank: u8, tick: u64 },
    Strike { rank: u8, tick: u64 },
}

fn startup(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    ctx.vars(ABILITY, rank)
        .var("Startup Animation Delay", [0.1; 5])
}

fn range(ctx: &HeroKitContext<'_, '_>, rank: u8) -> f32 {
    ctx.vars(ABILITY, rank)
        .var("Range", [10., 10., 10., 10., 12.])
}

pub(super) fn prime_directive(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: CastTarget) {
    let range = range(ctx, rank);
    let (origin, _, end) = ctx.aim_ray(target, range);
    let tick = ctx.tick + seconds_to_ticks(startup(ctx, rank));
    ctx.spawn_effect(
        KitEffectKind::Alpha(Phase::Launch { rank, tick }),
        origin,
        end,
    );
}

impl Phase {
    pub(crate) fn advance(
        &mut self,
        ctx: &mut HeroKitContext<'_, '_>,
        origin: Position,
        goal: Position,
    ) -> bool {
        // #57824 is a stun without a later strike. Reboot itself leaves an
        // already launched strike intact (#55815..19, #55864..912).
        if ctx.room.entities.is_rebooting(ctx.caster) {
            if !matches!(self, Self::Strike { .. }) {
                return false;
            }
        } else if ctx.room.entities.status(ctx.caster).stun.active(ctx.tick) {
            return false;
        }
        match *self {
            Self::ChargeRecovery { tick, charging } if ctx.tick >= tick => {
                // #88835 is followed by a detonation, with no Core timer.
                if !charging
                    || ctx
                        .room
                        .alpha_detonation_deadline(ctx.caster_id())
                        .is_some()
                {
                    recovery(ctx, 0.35);
                }
                false
            }
            Self::Launch { rank, tick } if ctx.tick >= tick => {
                let speed = ctx.vars(ABILITY, rank).var("Shot Speed", [30.; 5]);
                let seconds = range(ctx, rank) / speed + startup(ctx, rank);
                // The first nine stops are at ~1 + 3n metres or the range
                // limit. Reuse the initial offset as the sweep padding.
                const MUZZLE_OFFSET: f32 = 1.;
                let shot = KitEffectKind::projectile(
                    AbilitySlot::A.idx() as u8,
                    rank,
                    speed / TICK_HZ as f32,
                    MUZZLE_OFFSET,
                    0.,
                    DamageSchool::Crystal,
                )
                .with_impact(ProjectileImpact::PrimeDirective {
                    launch_tick: ctx.tick,
                });
                ctx.spawn_effect_with_projectile(
                    shot,
                    origin,
                    goal,
                    Some(ProjectileDefinition::AlphaPrimeDirective),
                );
                ctx.events.push(
                    HeroAbilityEvent::AlphaScan {
                        source: ctx.caster_id(),
                        seconds,
                    }
                    .into(),
                );
                false
            }
            Self::Dash { rank, tick } if ctx.tick >= tick => {
                let vars = ctx.vars(ABILITY, rank);
                let seconds = vars.var("Movement Animation Delay", [0.2; 5]);
                let recovery = vars.var("Recovery Animation Delay", [0.4; 5]);
                ctx.events.push(
                    HeroAbilityEvent::AlphaThruster {
                        source: ctx.caster_id(),
                        seconds,
                    }
                    .into(),
                );
                launch_fixed_dash(ctx, goal, seconds, FixedDashKind::PrimeDirective, None);
                *self = Self::Strike {
                    rank,
                    tick: ctx.tick + seconds_to_ticks(recovery),
                };
                true
            }
            Self::Strike { rank, tick } if ctx.tick >= tick => {
                strike(ctx, rank);
                false
            }
            _ => true,
        }
    }
}

pub(crate) fn scan(
    ctx: &mut HeroKitContext<'_, '_>,
    rank: u8,
    from: Position,
    to: Position,
    radius: f32,
) -> Option<u32> {
    // Eight heroes and one turret, including scans through lane minions.
    let (_, target, index) = ctx
        .room
        .entities
        .iter()
        .enumerate()
        .filter_map(|(index, actor)| {
            if !matches!(actor.kind, Kind::Hero | Kind::Tower)
                || actor.team == ctx.caster_team()
                || ctx.room.entities.hp(index) <= 0.
                || ctx.room.is_untargetable(index)
            {
                return None;
            }
            let center = ctx.room.entities.position(index);
            // The swept circle also covers the space behind its origin.
            // Prime Directive only scans forward.
            if (center.x - from.x) * (to.x - from.x) + (center.y - from.y) * (to.y - from.y) < 0. {
                return None;
            }
            let distance = first_contact(
                from,
                to,
                center,
                radius + crate::ecs::world::basic_attack_collision_radius(actor),
            );
            distance.is_finite().then_some((distance, actor.id, index))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)))?;
    let origin = ctx.caster_pos();
    // #57777 and #66182 end 2 m beyond a stationary hero. At #43080
    // the end is 4 m beyond the center of turret 2015 at (17.06, 1.93).
    let through = if ctx.room.entities[index].kind == Kind::Tower {
        4.
    } else {
        2.
    };
    let goal = endpoint(ctx, index, through);
    let vars = ctx.vars(ABILITY, rank);
    let strength = vars.var("Slow", [0.4, 0.5, 0.6, 0.7, 0.8]);
    let seconds = vars.var("Slow Duration", [1.5; 5]);
    let tick = ctx.tick + seconds_to_ticks(startup(ctx, rank));
    ctx.events.push(
        HeroAbilityEvent::AlphaDash {
            source: ctx.caster_id(),
            target,
        }
        .into(),
    );
    ctx.apply_slow(index, strength, seconds);
    ctx.spawn_effect(
        KitEffectKind::Alpha(Phase::Dash { rank, tick }),
        origin,
        goal,
    );
    Some(target)
}

fn components(ctx: &HeroKitContext<'_, '_>, rank: u8, stacks: u8) -> (f32, f32) {
    // #23684..87 and #28050..53 isolate two weapon inputs. Core
    // Overclock increases the first term but not Damage Per Stack.
    const BASE_BONUS_WEAPON: f32 = 0.6;
    const STACK_FLAT_WEAPON: f32 = 0.4;
    let mut inputs = ctx.eval_inputs();
    let weapon = BASE_BONUS_WEAPON * inputs.bonus_wp
        + STACK_FLAT_WEAPON
            * ctx.room.entities[ctx.caster].item_stats.bonus_weapon
            * f32::from(stacks);
    inputs.wp = 0.;
    inputs.bonus_wp = 0.;
    let base = ctx.eval_with_inputs(
        ABILITY,
        rank,
        ValueSpec::dmg(0, [80., 100., 120., 140., 160.], 1.8, BASE_BONUS_WEAPON, 0.),
        inputs,
    );
    let extra = ctx.eval_with_inputs(
        ABILITY,
        rank,
        ValueSpec::var_scaled(
            "Damage Per Stack",
            [40., 60., 80., 100., 120.],
            0.3,
            STACK_FLAT_WEAPON,
            0.,
            0.,
        ),
        inputs,
    );
    (weapon, base + extra * f32::from(stacks))
}

fn strike(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    let stacks = ctx.mark_stacks(ctx.caster, marks::CORE_OVERLOAD);
    let (weapon, crystal) = components(ctx, rank, stacks);
    let radius = ctx.vars(ABILITY, rank).var("AOE Radius", [4.5; 5]);
    let center = ctx.caster_pos();
    let mut targets: Vec<_> = ctx
        .room
        .entities
        .iter()
        .enumerate()
        .filter_map(|(index, actor)| {
            (actor.team != ctx.caster_team()
                && ctx.room.entities.hp(index) > 0.
                && matches!(
                    actor.kind,
                    Kind::Hero | Kind::Tower | Kind::Minion | Kind::Neutral
                )
                && !ctx.room.is_untargetable(index)
                && center.dist(ctx.room.entities.position(index)) <= radius)
                .then_some(index)
        })
        .collect();
    // #28050..95 and #55864..911 hit lane units before hero contacts.
    targets.sort_by_key(|&i| {
        let actor = &ctx.room.entities[i];
        (actor.kind == Kind::Hero, std::cmp::Reverse(actor.id))
    });
    for victim in targets {
        let scale = if ctx.room.entities[victim].kind == Kind::Minion {
            0.5
        } else {
            1.
        };
        ctx.committed_strike(victim, ImpactEffect::AlphaDirectiveCrystal, |ctx| {
            ctx.deal_damage_with_effect(
                victim,
                weapon * scale,
                DamageSchool::Weapon,
                0.,
                false,
                ImpactEffect::AlphaDirectiveWeapon,
            );
            ctx.deal_damage_with_effect(
                victim,
                crystal * scale,
                DamageSchool::Crystal,
                0.,
                false,
                ImpactEffect::AlphaDirectiveCrystal,
            );
        });
    }
    // Prime Time counts the negative stacks expended by this strike.
    // The positive stacks can persist through several casts.
    let spent = ctx.consume_mark(ctx.caster, marks::CORE_OVERLOAD_COST);
    super::warriors_brawlers::prime_fortification(ctx, spent);
    recovery(ctx, 0.7);
}
