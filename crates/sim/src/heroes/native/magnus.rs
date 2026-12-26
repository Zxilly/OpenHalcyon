//! Magnus in ARAL 06. Resolve the mark present on contact before refreshing
//! it. The returning disc checks the refreshed mark a second time.
use crate::heroes::engine::{
    HeroKitContext, HomingImpact, KitEffectKind, ProjectileImpact, marks, seconds_to_ticks,
};
use crate::heroes::talents::TalentSpecial;
use crate::{
    AbilitySlot, CastTarget, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind, MagnusTrigger,
    Position, ProjectileDefinition, TICK_HZ,
};

const MARK_SECONDS: f32 = 4.;
const MISSILE_RADIUS: f32 = 0.9;
const DISC_RADIUS: f32 = 1.4;
const SPREAD_RANGE: f32 = 7.;
const DISC_SPEED: f32 = 13.;

impl crate::ecs::world::Room<'_> {
    /// A structure can have a spell mark, but it keeps the ordinary
    /// attack selector on both sides (#12196 and #12346).
    pub fn magnus_can_consume_mark(&self, source: u32, target: u32) -> bool {
        let Some(i) = self.entities.gameplay_index(target) else {
            return false;
        };
        !matches!(
            self.entities[i].kind,
            Kind::Tower | Kind::Armory | Kind::Crystal
        ) && self
            .entities
            .hero_kit(i)
            .and_then(|k| k.marks.get(&marks::ARCANE_MARK))
            .is_some_and(|m| self.tick < m.until && m.source_id == source && m.stacks > 0)
    }
}

pub(crate) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    slot: AbilitySlot,
    rank: u8,
    target: CastTarget,
) {
    let (id, definition) = match slot {
        AbilitySlot::A => (
            "Ability__Magnus__A",
            ProjectileDefinition::MagnusMysticMissile,
        ),
        AbilitySlot::B => ("Ability__Magnus__B", ProjectileDefinition::MagnusBinding),
        AbilitySlot::C => unreachable!(),
    };
    let v = ctx.vars(id, rank);
    let range = v.var("RANGE", [10.; 5]);
    let (origin, _, end) = ctx.aim_ray(target, range);
    // 19 launches after 0416. Both 0.1 and 0.2 second boundaries occur.
    let release_tick = ctx.tick + seconds_to_ticks(v.var("CAST_DELAY", [0.3; 5]) * 0.5);
    let shot = if slot == AbilitySlot::A {
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            v.var("MAIN_SHOTSPEED", [20.; 5]) / TICK_HZ as f32,
            MISSILE_RADIUS,
            v.dmg_cp(0, [80., 140., 200., 260., 320.], 1.),
            DamageSchool::Crystal,
        )
    } else {
        let stun = v.var("STUN_DURATION", [0.4, 0.5, 0.6, 0.7, 1.]);
        KitEffectKind::projectile(
            slot.idx() as u8,
            rank,
            DISC_SPEED / TICK_HZ as f32,
            DISC_RADIUS,
            v.dmg_cp(0, [60., 100., 140., 180., 220.], 0.5),
            DamageSchool::Crystal,
        )
        .with_piercing()
        .with_return_to_caster(1.)
        .with_cc(seconds_to_ticks(stun), 0, 0)
        .with_minion_mult(0.5)
    };
    ctx.spawn_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick,
            shot: Box::new(shot.with_impact(ProjectileImpact::MagnusAral {
                launch_tick: release_tick,
            })),
            definition,
        },
        origin,
        end,
    );
}

fn targets(ctx: &HeroKitContext<'_, '_>, center: Position, range: f32) -> Vec<usize> {
    let mut out = ctx.enemies_in_radius(center, range, false);
    out.extend(ctx.room.entities.iter().enumerate().filter_map(|(i, e)| {
        (e.team != ctx.caster_team()
            && matches!(e.kind, Kind::Tower | Kind::Armory | Kind::Crystal)
            && ctx.room.entities.hp(i) > 0.
            && ctx.room.entities.position(i).dist(center) <= range)
            .then_some(i)
    }));
    out.retain(|&i| !ctx.room.is_untargetable(i));
    out
}

pub(crate) fn spread(ctx: &mut HeroKitContext<'_, '_>, primary: usize) {
    // #8198..8202 includes nearby heroes, lane minions and tower 2015.
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[0].max(1);
    let v = ctx.vars("Ability__Magnus__A", rank);
    let speed = v.var("SPREAD_SHOTSPEED", [12.; 5]);
    let damage = v.dmg_cp(1, [60., 110., 160., 210., 260.], 0.8);
    let center = ctx.room.entities.position(primary);
    let mut near = targets(ctx, center, SPREAD_RANGE);
    near.sort_by(|&a, &b| {
        ctx.room
            .entities
            .position(a)
            .dist(center)
            .total_cmp(&ctx.room.entities.position(b).dist(center))
            .then_with(|| ctx.room.entities[a].id.cmp(&ctx.room.entities[b].id))
    });
    for target in near {
        if target != primary {
            ctx.launch_homing(
                target,
                Some(primary),
                Some(AbilitySlot::A),
                ProjectileDefinition::MagnusSecondaryMissile,
                speed,
                HomingImpact::MagnusSecondaryMissile { damage },
            );
        }
    }
}

fn reduce(ctx: &mut HeroKitContext<'_, '_>, trigger: MagnusTrigger) -> Option<[f32; 3]> {
    if ctx.talent_special() != TalentSpecial::MagnusHitReducesAllCdr {
        return None;
    }
    let amount = ctx.talent_mod("COOLDOWN_ON_HIT").unwrap_or(0.1);
    let ranks = ctx.room.entities.ability_ranks(ctx.caster);
    let mut deltas = [-0.; 3];
    // At #14950..14955 the releasing ultimate is still outside its cooldown.
    for (slot, id) in [
        (AbilitySlot::A, "Ability__Magnus__A"),
        (AbilitySlot::B, "Ability__Magnus__B"),
        (AbilitySlot::C, "Ability__Magnus__C"),
    ] {
        let i = slot.idx();
        if ranks[i] == 0
            || ctx.room.entities.cooldown(ctx.caster)[i] <= ctx.tick
            || (trigger == MagnusTrigger::Oblivion && slot == AbilitySlot::C)
        {
            continue;
        }
        // The recording uses -1.31 for rank two B and -0.61 for A,
        // including repeated contacts (#4758, #4833, #5174).
        let seconds = ctx.vars(id, ranks[i]).var("COOLDOWN", [0.; 5]) * amount + 0.01;
        ctx.reduce_slot_cd_for_event(slot, seconds);
        deltas[i] = -seconds;
    }
    Some(deltas)
}

fn resolve(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    trigger: MagnusTrigger,
    damage: f32,
) -> f32 {
    let hero = ctx.room.entities[target].kind == Kind::Hero;
    let cooldowns = if hero { reduce(ctx, trigger) } else { None };
    let marked = ctx.mark_stacks(target, marks::ARCANE_MARK) > 0;
    ctx.deal_damage_with_effect(
        target,
        damage,
        DamageSchool::Crystal,
        0.,
        false,
        ImpactEffect::Magnus { trigger, cooldowns },
    );
    // #14327..14330 and #14751..14754. The turret's attackability
    // response belongs to the hit. Only then check and refresh the mark.
    if matches!(
        trigger,
        MagnusTrigger::MysticMissile | MagnusTrigger::Binding
    ) {
        ctx.events.push(
            HeroAbilityEvent::MagnusCheck {
                source: ctx.caster_id(),
                target: ctx.room.entities[target].id,
                trigger,
            }
            .into(),
        );
    }
    let reveal = ctx.talent_special() == TalentSpecial::MagnusMarkReveals;
    let duration = MARK_SECONDS
        + if reveal {
            ctx.talent_mod("MARK_BONUS_DURATION").unwrap_or(0.)
        } else {
            0.
        };
    let alive = ctx.room.entities.hp(target) > 0.;
    if alive {
        ctx.add_mark(target, marks::ARCANE_MARK, 1, 1, duration);
        if reveal {
            ctx.apply_reveal(target, duration);
        }
    }
    match trigger {
        MagnusTrigger::MysticMissile if marked => spread(ctx, target),
        MagnusTrigger::Oblivion if hero => {
            if alive {
                ctx.add_mark(target, marks::MAGNUS_OBLIVION_HIT, 1, 1, 0.3);
            } else {
                spread(ctx, target);
            }
        }
        _ => {}
    }
    duration
}

pub(crate) fn contact(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    trigger: MagnusTrigger,
    damage: f32,
    stun_ticks: u64,
) {
    let duration = resolve(ctx, target, trigger, damage);
    let victim = ctx.room.entities[target].id;
    let source = ctx.caster_id();
    let start = ctx.events.len();
    if stun_ticks > 0 {
        ctx.apply_stun_ticks(target, stun_ticks);
    }
    // A resisted stun, an extension of a previous instance or a
    // downgrade to silence has no new interruption to wait for.
    let after_stun = ctx.events[start..].iter().find_map(|event| match *event {
        crate::Event::Combat(crate::CombatEvent::BuffApplied { buff, .. })
            if buff.kind == crate::SimBuffKind::Stun
                && buff.target == victim
                && buff.source == source =>
        {
            Some(buff.instance)
        }
        _ => None,
    });
    ctx.events.push(
        HeroAbilityEvent::MagnusMark {
            source,
            target: victim,
            duration,
            after_stun,
        }
        .into(),
    );
}

pub(crate) fn perk(ctx: &mut HeroKitContext<'_, '_>, target: usize) {
    let retained = ctx.talent_special() == TalentSpecial::MagnusMarkNotConsumed;
    ctx.events.push(
        HeroAbilityEvent::MagnusPerk {
            source: ctx.caster_id(),
            target: ctx.room.entities[target].id,
            consumed: !retained,
        }
        .into(),
    );
}

pub(crate) fn oblivion(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    end: Position,
    rank: u8,
) {
    let vars = ctx.vars("Ability__Magnus__C", rank);
    let damage = vars.var_cp("DAMAGE", [250., 375., 500., 500., 500.], 1.2);
    let bonus = 1. + vars.var3("MARKED_MULTIPLIER", [0.5; 3]);
    let mut contacts = Vec::new();
    for target in targets(ctx, origin, origin.dist(end) + 2.) {
        let pos = ctx.room.entities.position(target);
        if crate::heroes::engine::point_to_segment_dist(pos, origin, end) > 2. {
            continue;
        }
        // Tower 2013 was marked by both disc contacts. #14961 is
        // exactly 340 / 1.32, the unmodified 250 + 1.2 * 75.
        let factor = match ctx.room.entities[target].kind {
            Kind::Minion | Kind::Neutral => 0.5,
            Kind::Hero if ctx.mark_stacks(target, marks::ARCANE_MARK) > 0 => bonus,
            _ => 1.,
        };
        let duration = resolve(ctx, target, MagnusTrigger::Oblivion, damage * factor);
        contacts.push((ctx.room.entities[target].id, duration));
    }
    if !contacts.is_empty() {
        ctx.events.push(
            HeroAbilityEvent::MagnusOblivion {
                source: ctx.caster_id(),
                targets: contacts,
            }
            .into(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CombatEvent, Event, World, ecs::world::Stats};
    use halcyon_data::{EntityTemplate, GameData};
    use std::num::NonZeroU8;

    fn world() -> World {
        let data = GameData::builtin();
        let mut w = World::from_data(77, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Magnus", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.use_aral_lane().unwrap();
        w.set_named_talent(1, Some(("Talent_Magnus_TalentC", NonZeroU8::MIN)), data)
            .unwrap();
        w.entities.set_position(0, Position { x: 0., y: 4. });
        w.entities.set_ability_ranks(0, [2, 2, 1]);
        w.entities[0].item_stats.crystal = 75.;
        w
    }

    fn target(w: &mut World, x: f32) -> usize {
        w.spawn_lane_minion(
            1,
            Stats::new(EntityTemplate::RangedMinion, 2000., 0., 0., 0., 0.),
            Position { x, y: 4. },
            &mut Vec::new(),
        );
        w.entities.len() - 1
    }

    #[test]
    fn magnus_missile_keeps_the_mark_and_spread_uses_half_damage_on_lane_minions() {
        let mut w = world();
        let primary = target(&mut w, 3.);
        let secondary = target(&mut w, 2.);
        let id = w.entities[primary].id;
        let other = w.entities[secondary].id;
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        // #7393, #8196, #8210. The disc and secondary missile have
        // reduced lane damage. The narrow primary retains all 215.
        contact(&mut ctx, primary, MagnusTrigger::Binding, 68.75, 0);
        contact(&mut ctx, primary, MagnusTrigger::MysticMissile, 215., 0);
        for _ in 0..5 {
            events.extend(w.step());
        }
        let hits: Vec<_> = events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    amount,
                    effect: ImpactEffect::Magnus { .. },
                    ..
                }) => Some((target, amount)),
                _ => None,
            })
            .collect();
        assert_eq!(hits, [(id, 68.75), (id, 215.), (other, 85.)]);
        assert!(w.magnus_can_consume_mark(1, id));
        assert!(w.magnus_can_consume_mark(1, other));
        assert!(!w.magnus_can_consume_mark(3, id));
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Damage {
                effect: ImpactEffect::Magnus {
                    cooldowns: Some(_),
                    ..
                },
                ..
            })
        )));
    }

    #[test]
    fn magnus_oblivion_spreads_once_on_a_prompt_assist_without_discounting_itself() {
        let mut w = world();
        w.entities.set_position(1, Position { x: 3., y: 4. });
        target(&mut w, 5.);
        let tick = w.tick;
        let original = [6, 13, 90].map(|seconds| tick + seconds * TICK_HZ);
        *w.entities.cooldown_mut(0) = original;
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        resolve(&mut ctx, 1, MagnusTrigger::Oblivion, 25.);
        let remaining = *w.entities.cooldown(0);
        assert_eq!(remaining[0], original[0] - seconds_to_ticks(0.61));
        assert_eq!(remaining[1], original[1] - seconds_to_ticks(1.31));
        assert_eq!(remaining[2], original[2]);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileSpawned { .. })))
        );
        w.tick += TICK_HZ / 5;
        w.entities.set_hp(1, 0.);
        w.kit_on_kill_assist(0, 1, false, &mut events);
        w.kit_on_kill_assist(0, 1, false, &mut events);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        source: 1,
                        origin_actor: Some(2),
                        def_override: Some(ProjectileDefinition::MagnusSecondaryMissile),
                        ..
                    })
                ))
                .count(),
            1
        );
    }
}
