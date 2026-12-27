//! ARAL 04 Red Mist. The opening debit pays for the first half second.
//! Each boundary settles an already paid hit, even on exhaustion.
use crate::ecs::score::DamageSchool;
use crate::ecs::world::basic_attack_collision_radius;
use crate::heroes::engine::{HeroKitContext, seconds_to_ticks};
use crate::{AbilitySlot, ImpactEffect, Kind, TICK_HZ};

#[cfg(test)]
mod tests;

// Resolve both sides of each prepaid interval from the cast rank. The
// tick-rounded interval also determines the damage and cancellation tail.
pub(crate) fn interval(ctx: &HeroKitContext<'_, '_>, rank: u8) -> (u64, f32) {
    let v = ctx.vars("Ability__Rona__C", rank);
    let rate = v.var3("TickPerSecond", [2.; 3]).max(1.);
    let ticks = seconds_to_ticks(1. / rate).max(1);
    let cost = v.var3("RageCostPerSecond", [25.; 3]) * ticks as f32 / TICK_HZ as f32;
    (ticks, cost)
}

pub(crate) fn active_interval(ctx: &HeroKitContext<'_, '_>) -> (u64, f32) {
    let rank = ctx
        .kit()
        .and_then(|k| k.rona_whirlwind_fortification.as_ref())
        .map_or_else(
            || ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::C.idx()].max(1),
            |s| s.rank,
        );
    interval(ctx, rank)
}

pub(crate) fn start_cooldown(ctx: &mut HeroKitContext<'_, '_>) -> f32 {
    // #25929 and #71812: 10.625 with 15% CDR and 10 with 20% CDR.
    const BASE_SECONDS: f32 = 12.5;
    let cdr = ctx.room.entities[ctx.caster].item_stats.cooldown
        + ctx.room.kit_bonus_stats(ctx.caster).cooldown_accel;
    let seconds = ctx.room.adjusted_cooldown_seconds(
        ctx.caster,
        AbilitySlot::C,
        BASE_SECONDS,
        ctx.eval_inputs(),
        cdr,
    );
    ctx.room.entities.cooldown_mut(ctx.caster)[AbilitySlot::C.idx()] =
        ctx.tick + seconds_to_ticks(seconds);
    seconds
}

fn pulse_damage(ctx: &HeroKitContext<'_, '_>) -> f32 {
    let Some(state) = ctx
        .kit()
        .and_then(|k| k.rona_whirlwind_fortification.as_ref())
    else {
        return 0.;
    };
    // #84721 adds 5 weapon power after hitting Ardan. The crystal still
    // takes 327 at #84728, then 331.25 one half second later (#84833).
    ctx.vars("Ability__Rona__C", state.rank)
        .dmg3(0, [250., 350., 450.], 1.2, 0., 1.7)
        * ctx.talent_dmg_mult(AbilitySlot::C)
}

fn hit(ctx: &mut HeroKitContext<'_, '_>, radius: f32, dps: f32, ticks: u64) {
    if ticks == 0 {
        return;
    }
    let damage = dps * (ticks as f32 / TICK_HZ as f32);
    let center = ctx.caster_pos();
    let team = ctx.caster_team();
    // Lane minions precede heroes (#25475..80), then structures (#84721..28).
    // Guarded structures do not become eligible halfway through a pulse.
    let mut targets = Vec::new();
    for (index, entity) in ctx.room.entities.iter().enumerate() {
        if entity.team == team
            || ctx.room.entities.hp(index) <= 0.
            || ctx.room.entities.position(index).dist(center)
                > radius + basic_attack_collision_radius(entity)
            || ctx.room.is_untargetable(index)
        {
            continue;
        }
        let order = match entity.kind {
            Kind::Minion | Kind::Neutral => 0,
            Kind::Hero => 1,
            Kind::Tower | Kind::Crystal if !ctx.room.structure_protected(entity) => 2,
            _ => continue,
        };
        targets.push((order, index));
    }
    targets.sort_by_key(|&(order, _)| order);
    for (_, target) in targets {
        let scale = if matches!(ctx.room.entities[target].kind, Kind::Minion | Kind::Neutral) {
            0.5
        } else {
            1.
        };
        ctx.deal_scaled_damage_with_effect(
            target,
            (damage, scale),
            DamageSchool::Weapon,
            0.,
            false,
            ImpactEffect::RonaRedMist,
        );
    }
}

pub(crate) fn cancel(ctx: &mut HeroKitContext<'_, '_>, next_tick: u64, radius: f32) {
    // #51087..93 (cancel) and #60275..82 (B) leave the remaining rage intact.
    let (period, _) = active_interval(ctx);
    let since = next_tick.saturating_sub(period);
    let elapsed = ctx.tick.saturating_sub(since).min(period);
    hit(ctx, radius, pulse_damage(ctx), elapsed);
}

pub(crate) fn pulse(ctx: &mut HeroKitContext<'_, '_>, next_tick: &mut u64, radius: f32) -> bool {
    let (period, cost) = active_interval(ctx);
    while ctx.tick >= *next_tick {
        let due = *next_tick;
        *next_tick += period;
        ctx.pulse_rona_fortification(due);
        let dps = pulse_damage(ctx);
        if ctx.resource() < cost {
            ctx.finish_rona_whirlwind();
            // #71811..38: only the elapsed fraction beyond the boundary
            // precedes SET 0. An exact 20 Hz boundary has no extra impact.
            hit(ctx, radius, dps, (ctx.tick - due) % period);
            ctx.clear_rona_bloodrage();
            hit(ctx, radius, dps, period);
            return false;
        }
        ctx.spend_resource(cost);
        hit(ctx, radius, dps, period);
    }
    true
}
