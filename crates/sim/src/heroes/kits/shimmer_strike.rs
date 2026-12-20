//! Shimmer Strike is a hosted spell with a delayed jump. In ARAL 00
//! #38451..38613 the victim moves between latch and leap. The sweep is
//! centered on the last host position, before the dash, including #84710.
use super::{FixedDashKind, fixed_dash};
use crate::heroes::engine::{HeroKitContext, seconds_to_ticks};
use crate::heroes::talents::TalentSpecial;
use crate::{
    AbilitySlot, CastTarget, DamageSchool, HealKind, HeroAbilityEvent as Event, ImpactEffect, Kind,
    Position, TICK_HZ,
};

const ABILITY: &str = "Ability__Idris__C";
const LATCH_DAMAGE: f32 = 1.;
// The final portion is applied on detach, even on an early directed leap.
const DAMAGE_PORTIONS: f32 = 4.;
const PULSE_TICKS: u64 = 2 * TICK_HZ / 5;
const DELAY: f32 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub(crate) enum ShimmerStrike {
    Blink {
        host: u32,
        origin: Position,
        attach_at: u64,
    },
    Attached {
        host: u32,
        origin: Position,
        pulse: f32,
        next_pulse: u64,
        ready: u64,
        end: u64,
    },
    Leaping {
        center: Position,
        aim: Position,
        launch_at: u64,
    },
}

impl ShimmerStrike {
    pub(crate) fn attached(self) -> bool {
        matches!(self, Self::Attached { .. })
    }
}

fn rank(ctx: &HeroKitContext<'_, '_>) -> u8 {
    ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::C.idx()].max(1)
}

pub(super) fn check_host(
    room: &crate::Room<'_>,
    caster: usize,
    target: CastTarget,
) -> Result<(), &'static str> {
    host_index(room, caster, target).map(|_| ())
}

fn host_index(
    room: &crate::Room<'_>,
    caster: usize,
    target: CastTarget,
) -> Result<usize, &'static str> {
    let CastTarget::Entity(id) = target else {
        return Err("another hero required");
    };
    let j = room.index(id).ok_or("target required")?;
    if j == caster || room.entities[j].kind != Kind::Hero || room.is_untargetable(j) {
        return Err("another targetable hero required");
    }
    Ok(j)
}

pub(super) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let j = host_index(ctx.room, ctx.caster, target)?;
    let host = ctx.room.entities[j].id;
    let hostile = ctx.room.entities[j].team != ctx.caster_team();
    let origin = ctx.caster_pos();
    let v = ctx.vars(ABILITY, rank);
    let pre = v.var3("Pre Blink Delay", [DELAY; 3]);
    let post = v.var3("Post Blink Delay", [DELAY; 3]);
    let window = if hostile {
        v.var3("Leap Off Enemy Time Window", [1.2; 3])
    } else {
        v.var3("Leap Off Ally Time Window", [2.8; 3])
    };
    let attach_at = ctx.tick + seconds_to_ticks(pre);
    ctx.open_recast_with_delay(
        slot,
        1,
        host,
        pre + post + window,
        seconds_to_ticks(pre) + seconds_to_ticks(post),
    );
    ctx.kit_or_insert().shimmer_strike = Some(ShimmerStrike::Blink {
        host,
        origin,
        attach_at,
    });
    ctx.events.push(
        Event::IdrisBlink {
            source: ctx.caster_id(),
            host,
            origin,
            hostile,
        }
        .into(),
    );
    Ok(true)
}

fn attach(ctx: &mut HeroKitContext<'_, '_>, host: u32, origin: Position) {
    let Some(j) = ctx
        .room
        .index(host)
        .filter(|&j| ctx.room.entities.hp(j) > 0. && !ctx.room.is_untargetable(j))
    else {
        finish(ctx, host, None);
        return;
    };
    let slot = AbilitySlot::C.idx();
    let Some(kit) = ctx.kit() else { return };
    let (ready, end) = (kit.recast_ready_at[slot], kit.recast_until[slot]);
    let source = ctx.caster_id();
    let hostile = ctx.room.entities[j].team != ctx.caster_team();
    let center = ctx.room.entities.position(j);
    let duration = end.saturating_sub(ctx.tick) as f32 / TICK_HZ as f32;
    let pulse = if hostile {
        ctx.vars(ABILITY, rank(ctx))
            .var3_cp("Damage Over Time", [250., 425., 600.], 1.5)
            / DAMAGE_PORTIONS
    } else {
        0.
    };
    let heal_fraction = if ctx.talent_special() == TalentSpecial::IdrisShimmerHeal {
        ctx.talent_mod("HEAL_PERCENT_MAX_HEALTH").unwrap_or(0.4)
    } else {
        0.
    };
    let next_pulse = ctx.tick + PULSE_TICKS;
    ctx.kit_or_insert().shimmer_strike = Some(ShimmerStrike::Attached {
        host,
        origin,
        pulse,
        next_pulse,
        ready,
        end,
    });
    ctx.events.push(
        Event::IdrisAttach {
            source,
            host,
            origin,
            center,
            hostile,
            duration,
            heal_fraction,
        }
        .into(),
    );
    if hostile {
        ctx.deal_damage_with_effect(
            j,
            LATCH_DAMAGE,
            DamageSchool::True,
            0.,
            false,
            ImpactEffect::IdrisLatch,
        );
    } else if heal_fraction > 0. {
        ctx.heal_unit_with_kind(
            j,
            ctx.room.entities.max_hp(j) * heal_fraction,
            HealKind::ShimmerStrike,
        );
    }
    if heal_fraction > 0. {
        ctx.heal_unit_with_kind(
            ctx.caster,
            ctx.room.entities.max_hp(ctx.caster) * heal_fraction,
            HealKind::ShimmerStrike,
        );
    }
    ctx.cleanse_cc(ctx.caster);
    ctx.set_untargetable(ctx.caster, duration);
    ctx.room.place_spell_actor(ctx.caster, center, ctx.events);
    crate::heroes::native::chakram::pause(ctx.room, ctx.caster);
}

fn hit_host(ctx: &mut HeroKitContext<'_, '_>, host: u32, pulse: f32) {
    if pulse > 0.
        && let Some(j) = ctx
            .room
            .index(host)
            .filter(|&j| ctx.room.entities.hp(j) > 0.)
    {
        ctx.deal_damage_with_effect(
            j,
            pulse,
            DamageSchool::Crystal,
            0.,
            false,
            ImpactEffect::IdrisPulse,
        );
    }
}

fn finish(ctx: &mut HeroKitContext<'_, '_>, host: u32, aim: Option<Position>) {
    let state = ctx.kit_or_insert().shimmer_strike.take();
    let source = ctx.caster_id();
    let slot = AbilitySlot::C;
    let base = ctx
        .vars(ABILITY, rank(ctx))
        .var3("Cooldown", [110., 90., 70.]);
    let cdr = ctx.room.entities[ctx.caster].item_stats.cooldown
        + ctx.room.kit_bonus_stats(ctx.caster).cooldown_accel;
    let cooldown =
        ctx.room
            .adjusted_cooldown_seconds(ctx.caster, slot, base, ctx.eval_inputs(), cdr);
    ctx.room.entities.cooldown_mut(ctx.caster)[slot.idx()] = ctx.tick + seconds_to_ticks(cooldown);
    ctx.clear_recast(slot);
    let center = ctx
        .room
        .index(host)
        .map_or_else(|| ctx.caster_pos(), |j| ctx.room.entities.position(j));
    ctx.events.push(
        Event::IdrisDetach {
            source,
            host,
            center,
            aim,
            cooldown,
        }
        .into(),
    );
    let Some(ShimmerStrike::Attached {
        origin,
        pulse,
        end,
        next_pulse,
        ..
    }) = state
    else {
        return;
    };
    if ctx.kit_or_insert().untargetable_until == end {
        ctx.kit_or_insert().untargetable_until = 0;
    }
    ctx.room
        .entities
        .sync_visibility_flags(ctx.caster, ctx.tick);
    if ctx.caster_pos() != center {
        ctx.room.place_spell_actor(ctx.caster, center, ctx.events);
    }
    // Recast may run immediately after the periodic tick. The last
    // portion belongs to the detach, never twice at the same instant.
    if next_pulse != ctx.tick + PULSE_TICKS {
        hit_host(ctx, host, pulse);
    }
    if ctx.room.entities.hp(ctx.caster) <= 0. {
        return;
    }
    let startup = ctx
        .vars(ABILITY, rank(ctx))
        .var3("Leap Startup Duration", [DELAY; 3]);
    let launch_at = ctx.tick + seconds_to_ticks(startup);
    ctx.kit_or_insert().shimmer_strike = Some(ShimmerStrike::Leaping {
        center,
        aim: aim.unwrap_or(origin),
        launch_at,
    });
    crate::heroes::native::chakram::pause(ctx.room, ctx.caster);
    crate::heroes::native::chakram::defer_catch(ctx, 0.8);
}

pub(super) fn check_leap(
    room: &crate::Room<'_>,
    caster: usize,
    target: CastTarget,
) -> Result<(), &'static str> {
    leap_target(room, caster, target).map(|_| ())
}

fn leap_target(
    room: &crate::Room<'_>,
    caster: usize,
    target: CastTarget,
) -> Result<(u32, Position), &'static str> {
    let CastTarget::Point(aim) = target else {
        return Err("leap direction required");
    };
    let Some(ShimmerStrike::Attached { host, .. }) = room
        .entities
        .hero_kit(caster)
        .and_then(|k| k.shimmer_strike)
    else {
        return Err("not attached");
    };
    Ok((host, aim))
}

pub(super) fn leap(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    _rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let (host, aim) = leap_target(ctx.room, ctx.caster, target)?;
    finish(ctx, host, Some(aim));
    Ok(true)
}

fn launch(ctx: &mut HeroKitContext<'_, '_>, center: Position, aim: Position) {
    ctx.kit_or_insert().shimmer_strike = None;
    let v = ctx.vars(ABILITY, rank(ctx));
    let radius = v.var3("Sweep Radius", [4.; 3]);
    let damage = v.dmg3(0, [150., 250., 350.], 0., 1.25, 0.) * ctx.talent_dmg_mult(AbilitySlot::C);
    let (distance, seconds) = if ctx.room.idris_unlocked_paths_index(ctx.caster).1 {
        (
            v.var3("Crystal Path Leap Off Distance", [6.; 3]),
            v.var3("Crystal Path Leap Off Duration", [0.5; 3]),
        )
    } else {
        (
            v.var3("Weapon Path Leap Off Distance", [3.5; 3]),
            v.var3("Weapon Path Leap Off Duration", [0.4; 3]),
        )
    };
    let source = ctx.caster_id();
    ctx.events.push(Event::IdrisSweep { source, center }.into());
    let mut targets = ctx.enemies_in_radius(center, radius, false);
    let team = ctx.caster_team();
    targets.extend(ctx.room.entities.iter().enumerate().filter_map(|(i, e)| {
        (e.kind == Kind::Tower
            && e.team != team
            && ctx.room.entities.hp(i) > 0.
            && center.dist(ctx.room.entities.position(i)) <= radius)
            .then_some(i)
    }));
    for j in targets {
        ctx.deal_damage_with_effect(
            j,
            damage,
            DamageSchool::Weapon,
            0.,
            false,
            ImpactEffect::IdrisSweep,
        );
    }
    if ctx.room.entities.hp(ctx.caster) > 0. {
        crate::heroes::native::chakram::after_movement(ctx, seconds);
        fixed_dash(
            ctx,
            CastTarget::Point(aim),
            distance,
            seconds,
            FixedDashKind::ShimmerStrike,
        );
    }
}

pub(crate) fn advance(ctx: &mut HeroKitContext<'_, '_>) {
    match ctx.kit().and_then(|k| k.shimmer_strike) {
        Some(ShimmerStrike::Blink {
            host,
            origin,
            attach_at,
        }) if ctx.tick >= attach_at => attach(ctx, host, origin),
        Some(ShimmerStrike::Attached {
            host,
            pulse,
            next_pulse,
            ready,
            end,
            ..
        }) => {
            let Some(j) = ctx
                .room
                .index(host)
                .filter(|&j| ctx.room.entities.hp(j) > 0.)
            else {
                finish(ctx, host, None);
                return;
            };
            let center = ctx.room.entities.position(j);
            if ctx.caster_pos() != center {
                ctx.room.place_spell_actor(ctx.caster, center, ctx.events);
            }
            if ctx.tick >= end {
                finish(ctx, host, None);
                return;
            }
            if ctx.tick == ready {
                ctx.events.push(
                    Event::IdrisLeapReady {
                        source: ctx.caster_id(),
                        host,
                    }
                    .into(),
                );
            }
            if ctx.tick >= next_pulse && pulse > 0. {
                if let Some(ShimmerStrike::Attached { next_pulse, .. }) =
                    &mut ctx.kit_or_insert().shimmer_strike
                {
                    *next_pulse += PULSE_TICKS;
                }
                hit_host(ctx, host, pulse);
                if ctx.room.entities.hp(j) <= 0. {
                    finish(ctx, host, None);
                }
            }
        }
        Some(ShimmerStrike::Leaping {
            center,
            aim,
            launch_at,
        }) if ctx.tick >= launch_at => launch(ctx, center, aim),
        _ => {}
    }
}
