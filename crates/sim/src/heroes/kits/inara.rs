//! Inara. Capture each cast's stats and target order before resolving it.
use super::{S, T, slot, sub, variant};
use crate::combat::{AbilitySlot, CastTarget};
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{
    BuffStatKind, CastGate, CastTargeting, HeroKitContext, HeroKitSpec, HeroSlot, HeroicPerkSpec,
    PrimitiveEffect, ValueSpec, marks,
};
use crate::{ImpactEffect, Kind};

mod dance;
mod kick;

#[cfg(test)]
mod tests;

const INARA_TREANT_LEAP_RANGE: f32 = 8.0;

fn is_inara_treant(type_id: u16) -> bool {
    matches!(
        T::from_raw(type_id),
        Some(
            T::HealingTreant
                | T::GoldTreant
                | T::WeaponTreant
                | T::CrystalTreant
                | T::HfTreant
                | T::HfElderTreant
        )
    )
}

fn inara_perk_tick(ctx: &mut HeroKitContext<'_, '_>) {
    if !ctx.tick.is_multiple_of(5) {
        return;
    }
    let team = ctx.caster_team();
    for victim in ctx.enemies_in_radius(ctx.caster_pos(), INARA_TREANT_LEAP_RANGE, false) {
        if is_inara_treant(ctx.room.entities[victim].type_id) {
            ctx.room.reveal_attacker_to_team(victim, team);
            ctx.add_mark(victim, marks::INARA_TREANT, 1, 1, 0.35);
        }
    }
}

pub(crate) fn inara_treant_leap(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    if ctx.mark_stacks(victim, marks::INARA_TREANT) == 0
        || ctx.room.entities.hp(victim) <= 0.0
        || ctx.room.is_untargetable(victim)
        || ctx.tick < ctx.room.entities.combat_clock(ctx.caster).next_attack
    {
        return;
    }
    let origin = ctx.caster_pos();
    let target = ctx.room.entities.position(victim);
    let distance = origin.dist(target);
    let reach = ctx.room.entities[ctx.caster].stats.range;
    if distance > reach + 0.5 && distance <= INARA_TREANT_LEAP_RANGE {
        let goal = super::lerp_pos(origin, target, (distance - reach * 0.5) / distance);
        ctx.move_self_forced(goal, crate::ForcedMoveKind::Dash, 24.0, 0.5);
    }
}

fn inara_on_kill_assist(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    killed: bool,
    _hero: bool,
) {
    if killed && is_inara_treant(ctx.room.entities[victim].type_id) {
        ctx.add_buff(ctx.caster, BuffStatKind::MoveSpeedFlat, 1.5, 4.0);
    }
}

/// Both ARAL sweeps snapshot damage once, halve it against the lane and
/// deliver controls to admitted contacts in the original damage order.
fn lane_wave<'w, R>(
    ctx: &mut HeroKitContext<'_, 'w>,
    mut victims: Vec<usize>,
    damage: f32,
    effect: ImpactEffect,
    after: impl FnOnce(&mut HeroKitContext<'_, 'w>, Vec<usize>) -> R,
) -> R {
    ctx.units_before_heroes(&mut victims);
    ctx.spell_wave(
        victims,
        DamageSchool::Crystal,
        effect,
        |room, i| {
            if room.entities[i].kind == Kind::Minion {
                damage * 0.5
            } else {
                damage
            }
        },
        after,
    )
}

fn inara_c_rally(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    _target: CastTarget,
) -> Result<bool, &'static str> {
    let vars = ctx.vars("Ability__Inara__C", rank);
    let range = vars.var3("RANGE", [14.0; 3]);
    let speed = vars.var3("DECAYING_MSPD_STRENGTH", [2.5; 3]);
    let duration = vars.var3("MSPD_DURATION", [7.0, 8.0, 9.0]);
    let recast = vars.var3("DASH_AVAILABLE_DURATION", [10.0; 3]);
    if ctx.room.is_aral_lane() {
        use crate::TICK_HZ;
        use crate::heroes::engine::over_time::Repeating;
        // 02 #17380 and #17472..18701. The 7s controller survives C2.
        // The first 0.1s pulse is followed by 34 more at 0.2s intervals.
        Repeating::speed_aura(
            slot,
            marks::INARA_RALLY,
            marks::INARA_RALLY_SPEED,
            range,
            speed,
            duration,
        )
        .every(TICK_HZ / 5)
        .attach_after(ctx, ctx.caster, duration, TICK_HZ / 10);
    } else {
        for ally in ctx.allies_in_radius(ctx.caster_pos(), range, true, true) {
            ctx.add_decaying_buff(ally, BuffStatKind::MoveSpeedFlat, speed, duration);
        }
    }
    ctx.open_recast(slot, 1, 0, recast);
    Ok(true)
}

pub(super) static INARA: HeroKitSpec = HeroKitSpec::new(
    T::Inara,
    HeroicPerkSpec::new("Sacred Grove")
        .on_tick(inara_perk_tick)
        .on_kill(inara_on_kill_assist),
    slot(T::Inara, S::A, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var("RANGE", [5.0; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [30.0, 35.0, 40.0, 45.0, 0.0]))
        .with_exec(dance::cast),
    slot(T::Inara, S::B, CastTargeting::Directional)
        .with_range(ValueSpec::var("RANGE", [5.0; 5]))
        .with_cost(ValueSpec::var("ENERGY COST", [60.0; 5]))
        .with_exec(kick::cast),
    slot(T::Inara, S::C, CastTargeting::InstantSelf)
        .with_range(ValueSpec::var3("RANGE", [14.0; 3]))
        .with_cost(ValueSpec::var3("ENERGY COST", [100.0; 3]))
        .with_exec(inara_c_rally),
)
.with_variants(&[
    variant(
        HeroSlot::B2,
        sub("Ability__Inara__B", CastTargeting::TargetEnemy)
            .with_gate(CastGate::RequiresSelectedMark(marks::BANISHING_MARK))
            .with_range(ValueSpec::constant(15.0))
            .with_exec(kick::leap),
    ),
    variant(
        HeroSlot::C2,
        sub("Ability__Inara__C2", CastTargeting::Directional)
            .with_range(ValueSpec::constant(8.0))
            .with_cd(ValueSpec::var3("COOLDOWN", [90.0, 75.0, 60.0]))
            .with_effects(&[PrimitiveEffect::dash(
                ValueSpec::constant(8.0),
                // ARAL b98d3255, 0403 at 17615 and the following 042E.
                ValueSpec::constant(0.2),
                false,
            )
            .with_path(
                2.2,
                ValueSpec::dmg3(0, [200.0, 300.0, 400.0], 1.5, 1.2, 0.0),
            )
            .with_arrival(2.5, ValueSpec::zero())]),
    ),
]);
