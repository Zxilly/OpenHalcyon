//! Crimson Fang and Shattered Fang, ARAL 01/07/08.
//! The talent places a mine at the landing for each damage component.

use super::{HeroKitContext, KitEffectKind, TargetedStrike, seconds_to_ticks};
use crate::heroes::engine::{BuffStatKind, ValueSpec, marks};
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, CastTarget, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind, TICK_HZ};
use halcyon_data::CombatChildTemplate;

mod mines;
#[cfg(test)]
mod tests;

const FANG: &str = "Ability__Ylva__B";
const MINE: &str = "Ability__Ylva__C";
const ATTACK_RECOVERY: f32 = 0.35;

pub(crate) fn explode(
    ctx: &mut HeroKitContext<'_, '_>,
    center: crate::Position,
    radius: f32,
    damage: f32,
    root_ticks: u64,
) {
    use crate::{Event, VisionDeviceKind, YlvaMineContact};
    let source = ctx.caster_id();
    let team = ctx.caster_team();
    let touched = |target| {
        ctx.events.iter().any(|event| {
            matches!(event, Event::HeroAbility(HeroAbilityEvent::YlvaMineDetonated { contacts, .. })
            if contacts.iter().any(|c| c.target == target))
        })
    };
    // Non-damageable targets also receive both markers. ARAL 08
    // #8854..8875 includes Scout Cam 5370 and tower 2007 twice.
    let mut contacts = Vec::new();
    for device in ctx.room.vision_devices() {
        if device.kind == VisionDeviceKind::ScoutCam
            && device.team != team
            && device.point.dist(center) <= radius
        {
            contacts.push(YlvaMineContact {
                target: device.id,
                anchor: (!touched(device.id)).then_some(device.point),
                hero: false,
            });
        }
    }
    let mut victims = Vec::new();
    for (i, e) in ctx.room.entities.iter().enumerate() {
        if e.team == team || ctx.room.entities.position(i).dist(center) > radius {
            continue;
        }
        let prior = touched(e.id);
        if ctx.room.entities.hp(i) <= 0. && !prior {
            continue;
        }
        let mobile = matches!(e.kind, Kind::Hero | Kind::Minion | Kind::Neutral);
        if mobile && !prior && ctx.room.is_untargetable(i) {
            continue;
        }
        victims.push((i, mobile, prior));
    }
    // 01 #15082..15121, 07 #50142..50157: reverse spawn order
    // within each class, with structures following all mobile targets.
    victims.sort_unstable_by_key(|&(i, _, _)| {
        let e = &ctx.room.entities[i];
        let class = match e.kind {
            Kind::Minion | Kind::Neutral => 0,
            Kind::Hero => 1,
            _ => 2,
        };
        (class, std::cmp::Reverse(e.id))
    });
    for &(i, mobile, prior) in &victims {
        let mut anchor = None;
        if mobile && ctx.room.entities.hp(i) > 0. {
            let rooted = ctx.room.entities.status(i).root.active(ctx.tick);
            ctx.apply_root_ticks(i, root_ticks);
            if !rooted && !prior && ctx.room.entities.status(i).root.active(ctx.tick) {
                anchor = Some(ctx.room.entities.position(i));
            }
        }
        contacts.push(YlvaMineContact {
            target: ctx.room.entities[i].id,
            anchor,
            hero: ctx.room.entities[i].kind == Kind::Hero,
        });
    }
    ctx.events.push(
        HeroAbilityEvent::YlvaMineDetonated {
            source,
            center,
            root_seconds: root_ticks as f32 / TICK_HZ as f32,
            contacts,
        }
        .into(),
    );
    let scale = ctx.talent_dmg_mult(AbilitySlot::C);
    for (i, mobile, _) in victims {
        if mobile && ctx.room.entities.hp(i) > 0. {
            ctx.deal_scaled_damage_with_effect(
                i,
                (damage, scale),
                DamageSchool::Crystal,
                0.,
                false,
                ImpactEffect::YlvaBindingMine,
            );
        }
    }
}

pub(super) fn launch(
    ctx: &mut HeroKitContext<'_, '_>,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let victim = ctx
        .resolve_target_idx(target)
        .ok_or("missing Crimson Fang target")?;
    let target = ctx.room.entities[victim].id;
    let duration = ctx.vars(FANG, rank).var("DashTravelTime", [0.3; 5]);
    TargetedStrike::CrimsonFang { rank, target }.launch(ctx, duration);
    Ok(true)
}

// Ordinary Crimson Fang places one revealing trap at departure. ARAL
// places a trap at landing for each damage component. Both use the C rank.
pub(super) fn shattered_fang(ctx: &mut HeroKitContext<'_, '_>, goal: crate::Position) {
    if ctx.talent_special() != TalentSpecial::YlvaDropMineOnB {
        return;
    }
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[2].max(1);
    let vars = ctx.vars(MINE, rank);
    let arm = vars.var3("ArmDuration", [2.; 3]);
    let lifetime = vars.var3("TrapDuration", [60.; 3]);
    let trigger = vars.var3("TrapTriggerRadius", [2.5; 3]);
    let radius = vars.var3("ExplosionRadius", [6.; 3]);
    let damage = vars.dmg3_cp(0, [300., 450., 600.], 1.5);
    let root = vars.var3("RootDuration", [1.6, 1.8, 2.]);
    let expires = ctx.tick + seconds_to_ticks(lifetime);
    let origin = ctx.caster_pos();
    let reveal = u64::from(!ctx.room.is_aral_lane());
    ctx.spawn_child_effect(
        KitEffectKind::trap_zone(
            AbilitySlot::C.idx() as u8,
            ctx.tick + seconds_to_ticks(arm),
            expires,
            trigger,
            radius,
            damage,
            DamageSchool::Crystal,
        )
        .with_cc(0, seconds_to_ticks(root), 0)
        .with_reveal(reveal),
        origin,
        goal,
        CombatChildTemplate::YlvaShatteredFangTrap,
        ctx.tick,
        expires,
    );
}

pub(super) fn land(ctx: &mut HeroKitContext<'_, '_>, rank: u8, victim: usize) {
    let target = ctx.room.entities[victim].id;
    let v = ctx.vars(FANG, rank);
    let speed_duration = v.var("SpeedBuffDuration", [3.; 5]);
    // ARAL 01 #18313 and 07 #10046 use the interpolated rank-two
    // f32 (3ee66667), one ULP above the decimal table's 0.45.
    let speed = |rank| {
        ctx.vars(FANG, rank)
            .var("BonusAttackSpeed", [0.4, 0.45, 0.5, 0.55, 0.6])
    };
    let base = speed(1);
    let attack_speed = base + (speed(5) - base) * f32::from(rank.saturating_sub(1)) / 4.;
    let move_speed = v.var("BonusMoveSpeed", [1.5, 1.5, 1.5, 1.5, 2.]);
    let status = ctx.room.entities.status(victim);
    let immobilized = status.stun.active(ctx.tick) || status.root.active(ctx.tick);
    let mut scale = ctx.talent_dmg_mult(AbilitySlot::B);
    if immobilized {
        scale *= 1. + v.var("DamageMultiplier", [0.75; 5]);
    }
    // 08 #6241 and #6247 are 35 x 1.4 weapon and 240 crystal.
    // 07 #3399 has only 140 + 75 x 1.75 crystal. Split the same
    // loaded formula before applying armor and shield independently.
    let formula = ValueSpec::dmg(0, [140., 190., 240., 290., 390.], 1.75, 0., 1.4);
    let mut inputs = ctx.eval_inputs();
    inputs.wp = inputs.bonus_wp;
    let total = ctx.eval_with_inputs(FANG, rank, formula, inputs);
    inputs.wp = 0.;
    inputs.bonus_wp = 0.;
    let crystal = ctx.eval_with_inputs(FANG, rank, formula, inputs);
    let weapon = total - crystal;
    if ctx.talent_special() == TalentSpecial::YlvaDropMineOnB {
        // ARAL 08 #8324 removes 5001 once. Its sibling 5002 survives
        // both new components until the *next* landing at #9842.
        let owner = ctx.caster_id();
        ctx.room
            .entities
            .remove_spell::<crate::heroes::engine::KitEffect>(|e| {
                e.owner_id == owner
                    && matches!(e.kind, KitEffectKind::TrapZone { .. })
                    && e.child
                        .is_some_and(|c| c.template == CombatChildTemplate::YlvaShatteredFangTrap)
            });
    }
    if weapon > 0. {
        shattered_fang(ctx, ctx.room.entities.position(victim));
        ctx.deal_scaled_damage_with_effect(
            victim,
            (weapon, scale),
            DamageSchool::Weapon,
            0.,
            false,
            ImpactEffect::YlvaCrimsonFang,
        );
    }
    if ctx.room.entities.hp(victim) > 0. {
        shattered_fang(ctx, ctx.room.entities.position(victim));
        ctx.deal_scaled_damage_with_effect(
            victim,
            (crystal, scale),
            DamageSchool::Crystal,
            0.,
            false,
            if weapon > 0. {
                ImpactEffect::YlvaCrimsonFangFollowup
            } else {
                ImpactEffect::YlvaCrimsonFang
            },
        );
    }
    // All 35 timers use attack speed before the adrenaline bonus,
    // including the +20% in 01 and the infusion in 08.
    let seconds = ctx.strike_recovery(ATTACK_RECOVERY);
    ctx.events.push(
        HeroAbilityEvent::YlvaFangRecovery {
            source: ctx.caster_id(),
            target,
            attack_speed,
            seconds,
        }
        .into(),
    );
    ctx.add_mark(ctx.caster, marks::YLVA_ADRENALINE, 1, 1, speed_duration);
    ctx.bind_mark_stats(
        marks::YLVA_ADRENALINE,
        &[
            (BuffStatKind::AttackSpeed, attack_speed),
            (BuffStatKind::MoveSpeedFlat, move_speed),
        ],
    );
}
