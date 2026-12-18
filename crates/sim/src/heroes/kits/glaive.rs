//! Glaive's Bloodsong, ARAL 02. An incoming hero basic attack and an
//! outgoing basic hit each grant one persistent stack, after damage.
use crate::ecs::score::DamageSchool;
use crate::heroes::engine::{HeroKitContext, KitEffectKind, marks, seconds_to_ticks};
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, Event, HeroAbilityEvent, ImpactEffect, Kind, Room};
use halcyon_data::EntityTemplate;
use serde::Serialize;

const ABILITY: &str = "Ability__Glaive__C";
const STACK_LIMIT: u8 = 20;
const LIFESTEAL: f32 = 0.012;

fn vamp(w: &Room<'_>, attacker: usize) -> f32 {
    let stacks = w.kit_mark_stacks(w.entities[attacker].id, marks::BLOODSONG);
    w.entities[attacker].item_stats.attack_vamp() + f32::from(stacks) * LIFESTEAL
}

/// #12155..12163, #13611..13629 and #16366..16381. Twisted Stroke is
/// one attack with two components. The physical component can take all
/// remaining HP. The crystal component still appears and grants vamp,
/// but cannot kill, award XP, or proc on-hit effects a second time.
pub(crate) fn finish_minion_strike(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    bonus: f32,
    effect: ImpactEffect,
) {
    use crate::{CombatEvent, LifecycleEvent};
    if !ctx.room.is_aral_lane() || ctx.room.entities[victim].kind != Kind::Minion {
        return;
    }
    let target = ctx.room.entities[victim].id;
    let source = ctx.caster_id();
    let Some(death)=ctx.events.iter().rposition(|e|matches!(e,Event::Lifecycle(LifecycleEvent::Death{id,killer}) if (*id,*killer)==(target,source))) else { return };
    let Some(mut hit) = ctx.events[..death]
        .iter()
        .rev()
        .find_map(|event| match *event {
            Event::Combat(CombatEvent::Damage {
                source: caster,
                target: id,
                effect: ImpactEffect::GlaiveTwistedStroke | ImpactEffect::GlaiveTwistedCleave,
                hp: 0.,
                presentation,
                ..
            }) if (caster, id) == (source, target) => presentation,
            _ => None,
        })
    else {
        return;
    };
    hit.origin = crate::DamageOrigin::Ability;
    hit.school = DamageSchool::Crystal;
    hit.unclamped_hp_damage = bonus;
    hit.absorbed = 0.;
    hit.shield_before = hit.shield_after;
    hit.critical = false;
    let start = ctx.events.len();
    ctx.events.push(
        CombatEvent::Damage {
            projectile: None,
            effect,
            presentation: Some(hit),
            source,
            target,
            amount: 0.,
            hp: 0.,
        }
        .into(),
    );
    let rate = vamp(ctx.room, ctx.caster);
    ctx.room.heal_with_kind(
        source,
        ctx.caster,
        bonus * rate,
        crate::HealKind::Lifesteal,
        ctx.events,
    );
    ctx.events[death..].rotate_left(start - death);
}

pub(crate) fn on_impact(
    w: &mut Room<'_>,
    attacker: usize,
    victim: usize,
    damage: crate::DamagePresentation,
    effect: ImpactEffect,
    amount: f32,
    events: &mut Vec<Event>,
) {
    if w.entities[attacker].team == w.entities[victim].team
        || !matches!(
            w.entities[victim].kind,
            Kind::Hero | Kind::Neutral | Kind::Minion
        )
    {
        return;
    }
    let basic = damage.origin == crate::DamageOrigin::BasicAttack;
    let glaive = w.entities[attacker].type_id == EntityTemplate::Glaive.as_raw();
    // The hit that grants a stack uses the old rate (#14389-14393).
    // Twisted Stroke's bonus is a second hit at the new rate (#16371).
    let rate = if glaive { vamp(w, attacker) } else { 0. };
    if basic {
        basic_hit(w, attacker, victim, events);
    }
    if !glaive
        || !matches!(
            damage.origin,
            crate::DamageOrigin::BasicAttack | crate::DamageOrigin::Ability
        )
    {
        return;
    }
    if rate > 0. && effect != ImpactEffect::GlaiveCleave {
        w.heal_with_kind(
            w.entities[attacker].id,
            attacker,
            amount * rate,
            crate::HealKind::Lifesteal,
            events,
        );
    }
    if basic && damage.critical && effect != ImpactEffect::GlaiveTwistedStroke {
        let mut ctx = HeroKitContext::new(w, events, attacker);
        let weapon = crit_damage(&ctx);
        for (idx, scale) in cleave_targets(&ctx, victim) {
            let hp = ctx.room.entities.hp(idx);
            ctx.deal_damage_with_effect(
                idx,
                weapon * scale,
                DamageSchool::Weapon,
                0.,
                false,
                ImpactEffect::GlaiveCleave,
            );
            // The ordinary crit and its splash share one rate (#17676-17683).
            let lost = hp - ctx.room.entities.hp(idx);
            if lost > 0. && rate > 0. {
                ctx.room.heal_with_kind(
                    ctx.caster_id(),
                    attacker,
                    lost * rate,
                    crate::HealKind::Lifesteal,
                    ctx.events,
                );
            }
        }
    }
}

pub(crate) fn land(ctx: &mut HeroKitContext<'_, '_>) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[AbilitySlot::A as usize].max(1);
    let v = ctx.vars("Ability__Glaive__A", rank);
    let duration = v.var("AfterburnBuffDuration", [5.; 5]);
    let stun = v.var("StunDuration", [0.8; 5]);
    let distance = v.var("Knockback_Distance", [5.5; 5]);
    ctx.empower_next_attacks(1, 0., false, stun, 0., 0., distance, duration);
}

fn crit_damage(ctx: &HeroKitContext<'_, '_>) -> f32 {
    let caster = &ctx.room.entities[ctx.caster];
    let stat = ctx.room.kit_bonus_stats(ctx.caster);
    (caster.stats.weapon + stat.weapon_flat)
        * (1. + stat.weapon_pct)
        * (1.5 + caster.item_stats.crit_damage + stat.crit_damage)
}

fn cleave_targets(ctx: &HeroKitContext<'_, '_>, victim: usize) -> Vec<(usize, f32)> {
    // Preserve the 3-unit search around the primary hit, clipped to
    // Glaive's forward arc. PvE hits are half strength (#5650, #5725).
    let center = ctx.caster_pos();
    let aim = ctx.room.entities.position(victim);
    ctx.enemies_in_radius(aim, 3., false)
        .into_iter()
        .filter_map(|idx| {
            let pos = ctx.room.entities.position(idx);
            if idx == victim
                || (aim.x - center.x) * (pos.x - center.x) + (aim.y - center.y) * (pos.y - center.y)
                    < 0.
            {
                return None;
            }
            Some((
                idx,
                if ctx.room.entities[idx].kind == Kind::Hero {
                    1.
                } else {
                    0.5
                },
            ))
        })
        .collect()
}

pub(super) fn wind_up(ctx: &mut HeroKitContext<'_, '_>, rank: u8, victim: usize) {
    // Seven plays in ARAL 02. Selector 2 precedes the hit by 92..114 ms.
    let impact = ctx.tick + crate::TICK_HZ / 10;
    ctx.room.entities.combat_clock_mut(ctx.caster).next_attack = impact;
    ctx.spawn_effect(
        KitEffectKind::TwistedStroke {
            victim: ctx.room.entities[victim].id,
            rank,
            impact,
        },
        ctx.caster_pos(),
        ctx.room.entities.position(victim),
    );
}

pub(crate) fn twisted_stroke(ctx: &mut HeroKitContext<'_, '_>, rank: u8, victim: usize) {
    const STROKE: &str = "Ability__Glaive__B";
    let scale = ctx.talent_dmg_mult(AbilitySlot::B);
    let weapon = crit_damage(ctx) * scale;
    // The CFF damage record contains the basic attack (f6=1) as
    // well as the rank/CP bonus. Only the latter is a crystal hit.
    let mut inputs = ctx.eval_inputs();
    inputs.wp = 0.;
    let bonus = ctx.eval_with_inputs(
        STROKE,
        rank,
        crate::heroes::engine::ValueSpec::dmg(0, [10., 20., 30., 40., 50.], 1.2, 0., 0.),
        inputs,
    ) * scale;
    let cleave = ctx
        .vars(STROKE, rank)
        .var("CleaveDamage", [0.3, 0.35, 0.4, 0.45, 0.65]);
    let others = cleave_targets(ctx, victim);
    ctx.deal_damage_with_effect(
        victim,
        weapon,
        DamageSchool::Weapon,
        0.,
        true,
        ImpactEffect::GlaiveTwistedStroke,
    );
    ctx.deal_damage_with_effect(
        victim,
        bonus,
        DamageSchool::Crystal,
        0.,
        false,
        ImpactEffect::GlaiveTwistedBonus,
    );
    for (idx, scale) in others {
        let fraction = scale * cleave;
        ctx.deal_damage_with_effect(
            idx,
            weapon * fraction,
            DamageSchool::Weapon,
            0.,
            false,
            ImpactEffect::GlaiveTwistedCleave,
        );
        ctx.deal_damage_with_effect(
            idx,
            bonus * fraction,
            DamageSchool::Crystal,
            0.,
            false,
            ImpactEffect::GlaiveTwistedBonusCleave,
        );
    }
}

fn basic_hit(w: &mut Room<'_>, attacker: usize, victim: usize, events: &mut Vec<Event>) {
    let attack_source = w.entities[attacker].id;
    let attack_target = w.entities[victim].id;
    for seat in [attacker, victim] {
        if w.entities[seat].type_id != EntityTemplate::Glaive.as_raw()
            || w.entities.ability_ranks(seat)[AbilitySlot::C as usize] == 0
        {
            continue;
        }
        let mut ctx = HeroKitContext::new(w, events, seat);
        if ctx.mark_stacks(seat, marks::BLOODSONG) >= STACK_LIMIT {
            continue;
        }
        let stacks =
            ctx.add_mark_ticks(seat, marks::BLOODSONG, 1, STACK_LIMIT, u64::MAX - ctx.tick);
        ctx.events.push(
            HeroAbilityEvent::BloodsongStack {
                source: ctx.caster_id(),
                attack_source,
                attack_target,
                stacks,
                lifesteal: LIFESTEAL,
            }
            .into(),
        );
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Bloodsong {
    damage: [f32; 2],
    swings: [u64; 2],
    radius: f32,
    pub(crate) end: u64,
}

pub(super) fn cast(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    let v = ctx.vars(ABILITY, rank);
    let stacks = ctx.mark_stacks(ctx.caster, marks::BLOODSONG);
    let amount = (v.var3("Damage", [100., 200., 300.])
        + f32::from(stacks) * v.var3("DamagePerStack", [15., 20., 25.]))
        * ctx.talent_dmg_mult(AbilitySlot::C);
    let radius = v.var3("Damage_Radius", [5.4; 3]);
    // #14642/14673/14692: 115 * 0.85 becomes 68, 20, 10.
    // Round each part before per-target mitigation.
    let first = (amount * v.var3("FirstSwingDamageMult", [0.7; 3])).round();
    let damage = [
        (amount * v.var3("SecondSwingDamageMult", [0.2; 3])).round(),
        (amount * v.var3("ThirdSwingDamageMult", [0.1; 3])).round(),
    ];
    let second = ctx.tick + seconds_to_ticks(v.var3("SecondSwingDelay", [0.2; 3]));
    let third = second + seconds_to_ticks(v.var3("ThirdSwingDelay", [0.1; 3]));
    let end = third + seconds_to_ticks(v.var3("PostCastLock", [0.2; 3]));
    let origin = ctx.caster_pos();
    let targets = ctx.enemies_in_radius(origin, radius, false);
    if ctx.talent_special() == TalentSpecial::GlaiveBloodsongStun {
        let stun = ctx.talent_mod("STUN_DURATION").unwrap_or(0.75);
        for &target in &targets {
            ctx.apply_stun(target, stun);
        }
    }
    for target in targets {
        ctx.deal_damage(target, first, DamageSchool::Crystal, 0., false);
    }
    let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
    clock.next_attack = clock.next_attack.max(end);
    ctx.spawn_effect(
        KitEffectKind::Bloodsong(Bloodsong {
            damage,
            swings: [second, third],
            radius,
            end,
        }),
        origin,
        origin,
    );
}

impl Bloodsong {
    pub(crate) fn advance(&self, ctx: &mut HeroKitContext<'_, '_>) -> bool {
        if ctx.tick >= self.end {
            let stacks = ctx.consume_mark(ctx.caster, marks::BLOODSONG);
            if stacks > 0 {
                ctx.events.push(
                    HeroAbilityEvent::BloodsongSpent {
                        source: ctx.caster_id(),
                        stacks,
                        lifesteal: LIFESTEAL,
                    }
                    .into(),
                );
            }
            return false;
        }
        if let Some(index) = self.swings.iter().position(|tick| *tick == ctx.tick) {
            // #27818 hits 1501 on the first swing only.
            for target in ctx.enemies_in_radius(ctx.caster_pos(), self.radius, false) {
                ctx.deal_damage(target, self.damage[index], DamageSchool::Crystal, 0., false);
            }
        }
        true
    }
}
