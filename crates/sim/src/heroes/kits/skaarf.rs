//! Goop and Fan the Flames. ARAL 07 #5510..5890 has one impact,
//! a Flaming Sludge pool, then an ordinary cast caught in its fire.
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::over_time::{Amount, Damage, Repeating, Tail};
use crate::heroes::engine::{
    HeroKitContext, KitEffect, KitEffectKind, SkaarfPool, marks, point_to_segment_dist,
    seconds_to_ticks,
};
use crate::{AbilitySlot, HeroAbilityEvent, Kind, Position, SimBuffKind, TICK_HZ};
use halcyon_data::CombatChildTemplate;

pub(crate) const RADIUS: f32 = 3.2;
const CONTACT_DELAY: u64 = TICK_HZ / 10;
const PULSE: u64 = TICK_HZ / 5;
const CONTACT_SECONDS: f32 = 0.4;
const BURN_DURATION: f32 = 4.;
const BURN_PERIOD: u64 = TICK_HZ / 2;
const GOOP_TRAVEL: u64 = TICK_HZ / 4;
const BURN_STRUCTURE_REDUCTION: f32 = 0.33;

fn lane_contacts(ctx: &HeroKitContext<'_, '_>) -> bool {
    ctx.room.is_aral_lane() || ctx.room.halcyon_fold_state().is_some()
}

fn structure(kind: Kind) -> bool {
    matches!(kind, Kind::Tower | Kind::Crystal | Kind::Armory)
}

// 2becf48d #25259: Skaarf levels up after the last refresh on 6644
// and 6619. Their very next pulses (#25287, #25319) gain one damage.
pub(crate) fn burn_damage(ctx: &HeroKitContext<'_, '_>, seconds: f32) -> f32 {
    let level = f32::from(ctx.room.entities.level(ctx.caster).max(1));
    let dps = 12. + 2. * (level - 1.) + 0.15 * ctx.eval_inputs().cp;
    dps * seconds
}

pub(crate) fn burn(ctx: &mut HeroKitContext<'_, '_>, target: usize) {
    if ctx.room.entities.hp(target) <= 0. {
        return;
    }
    // libGameKindred.so D3A0BC installs a 0.5 s timer. C48BF0 pays a
    // full period and C48A94 pays period minus time left on removal.
    // A refresh keeps each victim's phase (#5637..5951). The fixed
    // room clock can represent partial periods in whole ticks only.
    let mut burn = Damage::new(DamageSchool::Crystal).impact(crate::ImpactEffect::SkaarfBurn, 0.);
    if structure(ctx.room.entities[target].kind) {
        burn = burn.non_hero(1. - BURN_STRUCTURE_REDUCTION);
    }
    Repeating::damage(AbilitySlot::A, Amount::FanTheFlames, burn, Tail::Prorate)
        .every(BURN_PERIOD)
        .refresh_or_attach(ctx, target, BURN_DURATION);
    ctx.add_mark(target, marks::GOOP, 1, 1, BURN_DURATION);
}

fn targets(ctx: &HeroKitContext<'_, '_>, center: Position, radius: f32) -> Vec<usize> {
    let mut candidates = ctx.enemies_in_radius(center, radius, false);
    candidates.extend(ctx.room.entities.iter().enumerate().filter_map(|(j, e)| {
        (e.team != ctx.caster_team()
            && structure(e.kind)
            && ctx.room.entities.hp(j) > 0.
            && !ctx.room.is_untargetable(j)
            && ctx.room.entities.position(j).dist(center)
                <= radius + crate::ecs::world::basic_attack_collision_radius(e))
        .then_some(j)
    }));
    candidates
}

fn damage(ctx: &mut HeroKitContext<'_, '_>, target: usize, amount: f32, pool: SkaarfPool) {
    let scale = if matches!(ctx.room.entities[target].kind, Kind::Minion | Kind::Neutral) {
        pool.minion_mult
    } else {
        1.
    };
    ctx.deal_damage(target, amount * scale, DamageSchool::Crystal, 0., false);
}

fn explode(ctx: &mut HeroKitContext<'_, '_>, center: Position, pool: SkaarfPool) {
    for j in targets(ctx, center, RADIUS + 0.3) {
        damage(ctx, j, pool.burst, pool);
        if !structure(ctx.room.entities[j].kind) && ctx.mark_stacks(j, marks::GOOP) == 0 {
            burn(ctx, j);
        }
    }
}

pub(crate) fn place(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    center: Position,
    rank: u8,
    sludge: bool,
) {
    let v = ctx.vars("Ability__Skaarf__B", rank);
    let arrives = ctx.tick + if sludge { 0 } else { GOOP_TRAVEL };
    let burn_ticks = seconds_to_ticks(v.var("DurationOnFire", [5., 5., 5., 5., 7.]));
    let scale = if sludge {
        ctx.talent_mod("GOOP_DAMAGE_MODIFIER").unwrap_or(0.6)
    } else {
        ctx.talent_dmg_mult(AbilitySlot::B)
    };
    let slow_scale = if sludge {
        ctx.talent_mod("SLOW_MODIFIER").unwrap_or(0.25)
    } else {
        1.
    };
    let pool = SkaarfPool {
        arrives,
        // 2becf48d #9585..89 and #53895..53905: in lane play
        // ordinary oil contacts on arrival. Sludge waits a frame.
        next_tick: if !sludge && lane_contacts(ctx) {
            arrives
        } else {
            arrives + CONTACT_DELAY
        },
        end_tick: arrives
            + if sludge {
                burn_ticks
            } else {
                seconds_to_ticks(v.var("Duration", [8., 8., 8., 8., 10.]))
            },
        burn_ticks,
        burst: v.var_cp("Damage", [60., 105., 150., 195., 240.], 0.7) * scale,
        dps: v.var_cp("DamageOverTime", [40., 70., 100., 130., 160.], 0.5) * scale,
        slow: v.var("Slow", [0.4; 5]) * slow_scale,
        burn_slow: v.var("SlowOnFire", [0.2; 5]) * slow_scale,
        minion_mult: v.var("MinionDmgReduce", [0.5; 5]),
        burning: sludge,
        last_flame: sludge.then_some(ctx.tick),
    };
    ctx.spawn_child_effect(
        KitEffectKind::SkaarfGoop(pool),
        center,
        origin,
        CombatChildTemplate::SkaarfGoop,
        arrives,
        pool.end_tick,
    );
    if sludge {
        explode(ctx, center, pool);
    }
}

fn set_fire(pool: &mut SkaarfPool, now: u64) -> bool {
    pool.last_flame = Some(now);
    if pool.burning {
        return false;
    }
    pool.burning = true;
    pool.end_tick = now + pool.burn_ticks;
    pool.next_tick = now + PULSE;
    true
}

pub(crate) fn ignite(ctx: &mut HeroKitContext<'_, '_>, from: Position, to: Position, width: f32) {
    let tick = ctx.tick;
    let sampled = lane_contacts(ctx);
    let handles = ctx.owned_effect_handles(|e| {
        matches!(e.kind,
        KitEffectKind::SkaarfGoop(pool) if tick>=pool.arrives && tick<pool.end_tick
            && point_to_segment_dist(e.position,from,to)<=RADIUS+width)
    });
    for handle in handles {
        let Some(mut effect) = ctx.room.entities.ecs.get_mut::<KitEffect>(handle) else {
            continue;
        };
        let center = effect.position;
        let KitEffectKind::SkaarfGoop(pool) = &mut effect.kind else {
            continue;
        };
        // A flame can cross between two 100 ms field samples. Latch
        // contact even if the projectile is gone by the next sample.
        if sampled && !pool.burning && !(tick - pool.arrives).is_multiple_of(CONTACT_DELAY) {
            pool.last_flame = Some(tick);
            continue;
        }
        let first = set_fire(pool, tick);
        let config = *pool;
        if let Some(child) = &mut effect.child {
            child.until = config.end_tick;
        }
        if first {
            explode(ctx, center, config);
        }
    }
}

pub(crate) fn advance(ctx: &mut HeroKitContext<'_, '_>, center: Position, pool: &mut SkaarfPool) {
    if !pool.burning
        && pool.last_flame.is_some()
        && (ctx.tick - pool.arrives).is_multiple_of(CONTACT_DELAY)
        && set_fire(pool, ctx.tick)
    {
        explode(ctx, center, *pool);
    }
    if ctx.tick < pool.next_tick {
        return;
    }
    pool.next_tick = ctx.tick + PULSE;
    // A newly dropped pool still has its oil marker. ARAL 07
    // #5659..5661 displaces it and applies 488, then #5706..5708
    // apply damage, 493 and 489. A nearby pool catches fire at #5805.
    let first = pool.arrives + CONTACT_DELAY == ctx.tick;
    let hot = pool.burning && !first;
    let mut light = false;
    for j in targets(ctx, center, RADIUS) {
        let fixed = structure(ctx.room.entities[j].kind);
        if hot {
            damage(ctx, j, pool.dps * PULSE as f32 / TICK_HZ as f32, *pool);
            if fixed || ctx.room.entities.hp(j) <= 0. {
                continue;
            }
            burn(ctx, j);
        } else {
            light |= ctx.mark_stacks(j, marks::GOOP) > 0;
        }
        let amount = if hot { pool.burn_slow } else { pool.slow };
        let target = ctx.room.entities[j].id;
        if fixed || ctx.try_slow_ticks(j, amount, seconds_to_ticks(CONTACT_SECONDS)) {
            ctx.events.push(
                HeroAbilityEvent::SkaarfPoolContact {
                    source: ctx.caster_id(),
                    target,
                    duration: CONTACT_SECONDS,
                    burning: hot,
                    movement_instance: (!fixed)
                        .then(|| crate::ecs::world::sim_buff_instance(target, SimBuffKind::Slow)),
                }
                .into(),
            );
        }
    }
    if light && set_fire(pool, ctx.tick) {
        explode(ctx, center, *pool);
    }
    if hot {
        ignite(ctx, center, center, 0.);
    }
}
