//! Jump Jets. Ability__Baron__B provides the speed and the landing
//! bonus. The bounce height is an estimate pending a recorded B launch.
use super::{FixedDashKind, HeroKitContext, Travel};
use crate::heroes::engine::{BuffStatKind, DistanceDelay, ValueSpec};
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, CastTarget};

const ABILITY: &str = "Ability__Baron__B";
const BOUNCE_HEIGHT: f32 = 3.5;

pub(super) static STARTUP: DistanceDelay = DistanceDelay {
    after: ValueSpec::var("Min Distance", [5.; 5]),
    per_meter: ValueSpec::var_scaled("Delay Per Addtl Meter", [0.08; 5], -0.0004, -0.0004, 0., 0.),
    power_cap: ValueSpec::var("BONUS_WPCP_MAX", [200.; 5]),
    movement_slow: ValueSpec::var("Startup Slow Amount", [0.35; 5]),
};

pub(super) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    _slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars(ABILITY, rank);
    let goal = ctx.resolve_target_pos(target, vars.var("Range", [10.; 5]));
    let Some(landing) = ctx.room.project_spell_landing(goal) else {
        return Ok(true);
    };
    if ctx.room.bulwark_blocks_leap(ctx.caster, landing) {
        return Ok(true);
    }
    let speed = vars.var("Jump Speed", [13.; 5]);
    let travel = Travel::arc(ctx.caster_pos(), landing, speed, BOUNCE_HEIGHT);
    if rank >= 5 && travel.ticks() > 0 {
        let until = ctx.tick + travel.ticks();
        let kit = ctx.kit_or_insert();
        kit.unstoppable_until = kit.unstoppable_until.max(until);
    }
    travel.launch(ctx, FixedDashKind::JumpJets { rank });
    Ok(true)
}

pub(crate) fn land(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    let v = ctx.vars(ABILITY, rank);
    // The ability's short description labels Quick Attack Speed as BWR.
    let spd = v.var_scaled(
        "Quick Attack Speed",
        [0.5, 0.6, 0.7, 0.8, 1.0],
        0.,
        0.,
        0.003,
        0.,
    );
    let dur = v.var("Quick Attack Duration", [2.1; 5]);
    ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, spd, dur);
    // Landing from Jump Jets immediately reloads Baron's rocket launcher so his
    // next basic attack fires a rapid 2-rocket volley (3 rockets with Talent_Baron_TurboJets).
    ctx.reset_attack_cd();
    let is_turbo_jets = ctx.talent_special() == TalentSpecial::BaronTurboJetsTripleShot;
    let total_rockets: u8 = if is_turbo_jets { 3 } else { 2 };
    let shot_mult = if is_turbo_jets {
        ctx.talent_mod("TRIPLE_SHOT_DAMAGE").unwrap_or(0.70)
    } else {
        1.0
    };
    ctx.empower_next_attacks(total_rockets, 0.0, false, 0.0, 0.0, 0.0, 0.0, dur);
    let kit = ctx.kit_or_insert();
    kit.counters[0] = 0;
    kit.counters[1] = 0;
    kit.timers[0] = 0;
    kit.values[0] = shot_mult;
}

#[cfg(test)]
mod tests;
