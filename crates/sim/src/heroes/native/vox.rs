//! ARAL 06. A pulse expands on the combat clock. A resonating attack
//! can emit two bolts, each of which may produce one final Echo Chamber volley.
use crate::heroes::engine::{HeroKitContext, HomingImpact, KitEffectKind, marks, seconds_to_ticks};
use crate::heroes::talents::TalentSpecial;
use crate::{
    AbilitySlot, DamageSchool, HeroAbilityEvent, ImpactEffect, Kind, Position,
    ProjectileDefinition, TICK_HZ, VoxResonanceTrigger as Trigger,
};
use halcyon_data::CombatChildTemplate;

const PULSE_STEP: u64 = TICK_HZ / 10;
const RESONANCE_SECONDS: f32 = 3.;
const BOLT_SPEED: f32 = 8.;
const SHOT_SPEED: f32 = 10.;

pub(crate) fn dash(ctx: &mut HeroKitContext<'_, '_>, end: Position, speed: f32) -> bool {
    let origin = ctx.caster_pos();
    if origin == end || ctx.room.bulwark_blocks_leap(ctx.caster, end) {
        return false;
    }
    if ctx.room.project_lane_endpoint(end, 0.25).is_none() {
        return ctx.move_self_forced(end, crate::ForcedMoveKind::Dash, speed, 0.);
    }
    ctx.room.place_spell_actor(ctx.caster, end, ctx.events);
    let seconds = origin.dist(end) / speed.max(1.);
    let until = ctx.tick + seconds_to_ticks(seconds);
    let kit = ctx.kit_or_insert();
    kit.forced_move_lock_until = kit.forced_move_lock_until.max(until);
    ctx.emit_forced_move(
        ctx.caster_id(),
        crate::ForcedMoveKind::Dash,
        origin,
        end,
        speed,
        0.,
        seconds,
    );
    true
}

pub(crate) struct WavePair {
    pub initial: f32,
    pub shockwave: f32,
    pub silence: f32,
    pub delay: f32,
    pub speed: f32,
}

pub(crate) fn wait_for_it(
    ctx: &mut HeroKitContext<'_, '_>,
    rank: u8,
    origin: Position,
    end: Position,
    waves: WavePair,
) {
    // #17782 at 150.423 s, #17796/7 at 150.519 and #17916 at
    // 151.439. Keep both waves on their original line while Vox moves.
    let first = ctx.tick + TICK_HZ / 10;
    let second = ctx.tick + seconds_to_ticks(waves.delay);
    let projectile = |radius, damage| {
        KitEffectKind::projectile(
            AbilitySlot::C.idx() as u8,
            rank,
            waves.speed / TICK_HZ as f32,
            radius,
            damage,
            DamageSchool::Crystal,
        )
        .with_piercing()
    };
    ctx.spawn_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick: first,
            shot: Box::new(projectile(0.3, waves.initial)),
            definition: ProjectileDefinition::VoxInitialWave,
        },
        origin,
        end,
    );
    ctx.spawn_child_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick: second,
            shot: Box::new(projectile(1., waves.shockwave).with_cc(
                0,
                0,
                seconds_to_ticks(waves.silence),
            )),
            definition: ProjectileDefinition::VoxShockwave,
        },
        origin,
        end,
        CombatChildTemplate::GenericLocator,
        first,
        second,
    );
}

pub(crate) fn wave_contact(
    ctx: &mut HeroKitContext<'_, '_>,
    victim: usize,
    damage: f32,
    shockwave: bool,
) {
    if !shockwave {
        resonate(ctx, victim, Trigger::Wave);
    }
    ctx.deal_damage_with_effect(
        victim,
        damage,
        DamageSchool::Crystal,
        0.,
        false,
        ImpactEffect::VoxWave,
    );
    // HERO_ABILITY_VOX_C_DESC: the wider wave itself can start a
    // bounce from a hero outside the narrow beam.
    if shockwave && ctx.room.entities[victim].kind == Kind::Hero {
        launch(ctx, victim, false);
    }
}

pub(crate) fn pulse(ctx: &mut HeroKitContext<'_, '_>, rank: u8) {
    let duration = ctx
        .vars("Ability__Vox__B", rank)
        .var("Pulse Time Till Max Range", [1.; 5]);
    let started = ctx.tick;
    let until = started + seconds_to_ticks(duration);
    let origin = ctx.caster_pos();
    ctx.spawn_child_effect(
        KitEffectKind::VoxPulse {
            rank,
            started,
            until,
            contacts: Vec::new(),
        },
        origin,
        origin,
        CombatChildTemplate::GenericLocator,
        started,
        until,
    );
}

fn nearby(ctx: &HeroKitContext<'_, '_>, origin: Position, range: f32) -> Vec<usize> {
    let mut targets = ctx.enemies_in_radius(origin, range, false);
    // #6279 and #7399 are slows on the opposing tower (2015).
    targets.extend(ctx.room.entities.iter().enumerate().filter_map(|(i, e)| {
        (matches!(e.kind, Kind::Tower | Kind::Crystal | Kind::Armory)
            && e.team != ctx.caster_team()
            && ctx.room.entities.hp(i) > 0.
            && ctx.room.entities.position(i).dist(origin) <= range)
            .then_some(i)
    }));
    targets.retain(|&target| !ctx.room.is_untargetable(target));
    targets
}

pub(crate) fn tick_pulse(
    ctx: &mut HeroKitContext<'_, '_>,
    origin: Position,
    rank: u8,
    started: u64,
    until: u64,
    contacts: &mut Vec<u32>,
) -> bool {
    let elapsed = ctx.tick.saturating_sub(started);
    if !elapsed.is_multiple_of(PULSE_STEP) {
        return ctx.tick < until;
    }
    let v = ctx.vars("Ability__Vox__B", rank);
    let radius = v.var("Pulse Max Range Radius", [10.; 5]);
    let center = v.var("SlowAtCenter", [0.15, 0.17, 0.19, 0.21, 0.25]);
    let edge = v.var("SlowAtEdge", [0.10, 0.12, 0.14, 0.16, 0.20]);
    let duration = v.var("Slow Duration", [1.2; 5]);
    // Every 544 in the capture satisfies
    // (center - slow) / (center - edge) + duration(548) = 1.1.
    let phase = ((elapsed + PULSE_STEP) as f32 / (until - started).max(1) as f32).min(1.);
    let slow = center + (edge - center) * phase;
    let remaining = until.saturating_sub(ctx.tick).max(PULSE_STEP) as f32 / TICK_HZ as f32;
    let mut targets = nearby(ctx, origin, radius * phase);
    targets.sort_unstable_by_key(|&i| std::cmp::Reverse(ctx.room.entities[i].id));
    let mut slowed = Vec::new();
    for target in targets {
        let actor = ctx.room.entities[target].id;
        if contacts.contains(&actor) {
            continue;
        }
        contacts.push(actor);
        resonate(ctx, target, Trigger::Pulse);
        if ctx.try_slow_ticks(target, slow, seconds_to_ticks(duration)) {
            slowed.push((
                actor,
                crate::ecs::world::sim_buff_instance(actor, crate::SimBuffKind::Slow),
            ));
        }
    }
    if !contacts.is_empty() {
        let mut active = contacts.clone();
        active.sort_unstable_by(|a, b| b.cmp(a));
        ctx.events.push(
            HeroAbilityEvent::VoxPulse {
                source: ctx.caster_id(),
                contacts: active,
                slowed,
                slow,
                duration,
                remaining,
            }
            .into(),
        );
    }
    ctx.tick + PULSE_STEP < until
}

pub(crate) fn resonate(ctx: &mut HeroKitContext<'_, '_>, target: usize, trigger: Trigger) {
    if ctx.room.entities.hp(target) <= 0. {
        return;
    }
    ctx.add_mark(target, marks::RESONANCE, 1, 1, RESONANCE_SECONDS);
    ctx.events.push(
        HeroAbilityEvent::VoxResonance {
            source: ctx.caster_id(),
            target: ctx.room.entities[target].id,
            trigger,
        }
        .into(),
    );
}

fn launch(ctx: &mut HeroKitContext<'_, '_>, from: usize, silent: bool) {
    let rank = ctx.room.entities.ability_ranks(ctx.caster)[1];
    let (bonus, range) = if rank > 0 {
        let vars = ctx.vars("Ability__Vox__B", rank);
        (
            vars.var("BounceBonusDamage", [15., 30., 45., 60., 90.]),
            vars.var("BONUS_RESONANCE_RANGE", [0., 0., 0., 0., 2.]),
        )
    } else {
        (0., 0.)
    };
    let echo = ctx.talent_special() == TalentSpecial::VoxExtraBounce;
    let mult = if echo {
        ctx.talent_mod("DAMAGE_MODIFIER").unwrap_or(0.8)
    } else {
        1.
    };
    // #4649 and #22535, 15 CP, B ranks 3/4 and Echo Chamber level 1:
    // (20 + 0.7 * 15 + 45/60) * 0.8 / 2 = 30.2/36.2 against minions.
    let damage = (20. + 0.7 * ctx.eval_inputs().cp + bonus) * mult;
    let definition = if silent {
        ProjectileDefinition::VoxResonanceSilent
    } else {
        ProjectileDefinition::VoxResonance
    };
    let origin = ctx.room.entities.position(from);
    let mut candidates = nearby(ctx, origin, 5.5 + range);
    candidates.retain(|&i| i != from);
    candidates.sort_by(|&a, &b| {
        ctx.room
            .entities
            .position(a)
            .dist(origin)
            .total_cmp(&ctx.room.entities.position(b).dist(origin))
            .then_with(|| ctx.room.entities[a].id.cmp(&ctx.room.entities[b].id))
    });
    for target in candidates.into_iter().take(2) {
        ctx.launch_homing(
            target,
            Some(from),
            None,
            definition,
            BOLT_SPEED,
            HomingImpact::VoxBolt {
                damage,
                echo: echo && !silent,
            },
        );
    }
}

pub(crate) fn bolt(ctx: &mut HeroKitContext<'_, '_>, target: usize, damage: f32, echo: bool) {
    let amount = if ctx.room.entities[target].kind == Kind::Minion {
        damage * 0.5
    } else {
        damage
    };
    ctx.deal_damage_with_effect(
        target,
        amount,
        DamageSchool::Crystal,
        0.,
        false,
        ImpactEffect::VoxBolt,
    );
    if ctx.room.entities.hp(target) <= 0. {
        return;
    }
    resonate(
        ctx,
        target,
        if echo { Trigger::Echo } else { Trigger::Bolt },
    );
    if echo {
        launch(ctx, target, true);
    }
}

pub(crate) fn attack(ctx: &mut HeroKitContext<'_, '_>, target: usize, scale: Option<f32>) {
    let (trigger, effect) = if scale.is_some() {
        (Trigger::Zoom, ImpactEffect::VoxZoomCrystal)
    } else {
        (Trigger::Attack, ImpactEffect::VoxPerk)
    };
    // #6278 marks tower 2015. Its subsequent three attacks (#6420,
    // #6538, #6666) all retain the bonus damage but never trigger 546.
    if ctx.mark_stacks(target, marks::RESONANCE) > 0
        && !matches!(
            ctx.room.entities[target].kind,
            Kind::Tower | Kind::Crystal | Kind::Armory
        )
    {
        resonate(ctx, target, trigger);
        launch(ctx, target, false);
    }
    // #4638, #8717 and #13965: 32, 34, 36 at levels 4..6 with 15 CP.
    let level = ctx.room.entities.level(ctx.caster).saturating_sub(1);
    let damage = (20. + 2. * f32::from(level) + 0.4 * ctx.eval_inputs().cp) * scale.unwrap_or(1.);
    ctx.deal_damage_with_effect(target, damage, DamageSchool::Crystal, 0., false, effect);
}

pub(crate) fn zoom(ctx: &mut HeroKitContext<'_, '_>, target: usize, rank: u8, first: bool) {
    let scale = ctx
        .vars("Ability__Vox__A", rank)
        .var("Damage Scaling", [0.5, 0.6, 0.7, 0.8, 1.])
        * ctx.talent_dmg_mult(AbilitySlot::A);
    let damage = ctx.eval_inputs().wp * scale;
    ctx.launch_homing(
        target,
        None,
        Some(AbilitySlot::A),
        ProjectileDefinition::VoxSonicZoom,
        SHOT_SPEED,
        HomingImpact::VoxZoom { damage, scale },
    );
    if first {
        // #5204 / #5235, #7857 / #7876. Two shots, one target play.
        let origin = ctx.caster_pos();
        ctx.spawn_effect(
            KitEffectKind::VoxZoomFollowup {
                target: ctx.room.entities[target].id,
                rank,
                due: ctx.tick + TICK_HZ / 5,
            },
            origin,
            origin,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CombatEvent, Event, World, ecs::world::Stats};
    use halcyon_data::{EntityTemplate, GameData};
    use std::num::NonZeroU8;

    fn world(rank: u8) -> World {
        let data = GameData::builtin();
        let mut w = World::from_data(77, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Vox", data).unwrap();
        w.use_aral_lane().unwrap();
        w.set_named_talent(1, Some(("Talent_Vox_EchoChamber", NonZeroU8::MIN)), data)
            .unwrap();
        w.entities.set_position(0, Position { x: 0., y: 4. });
        w.entities.set_ability_ranks(0, [1, rank, 1]);
        w.entities[0].item_stats.crystal = 15.;
        w
    }

    fn minion(w: &mut World, x: f32) -> usize {
        w.spawn_lane_minion(
            1,
            Stats::new(EntityTemplate::RangedMinion, 1000., 0., 0., 0., 0.),
            Position { x, y: 4. },
            &mut Vec::new(),
        );
        w.entities.len() - 1
    }

    #[test]
    fn vox_primary_and_each_echo_use_their_own_crystal_scaling() {
        for (level, rank, perk, bounce) in [(4, 3, 32., 30.2), (5, 3, 34., 30.2), (6, 4, 36., 36.2)]
        {
            let mut w = world(rank);
            w.entities.set_level(0, level);
            let target = minion(&mut w, 2.);
            minion(&mut w, 3.);
            minion(&mut w, 4.);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            resonate(&mut ctx, target, Trigger::Pulse);
            attack(&mut ctx, target, None);
            for _ in 0..16 {
                events.extend(w.step());
            }
            let damage = |kind| {
                events
                    .iter()
                    .filter_map(move |e| match *e {
                        Event::Combat(CombatEvent::Damage {
                            source: 1,
                            amount,
                            effect,
                            ..
                        }) if effect == kind => Some(amount),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(damage(ImpactEffect::VoxPerk), [perk]);
            let hits = damage(ImpactEffect::VoxBolt);
            assert_eq!(hits.len(), 6, "level {level}, {hits:?}");
            assert!(hits.iter().all(|n| (*n - bounce).abs() < 0.001), "{hits:?}");
        }
    }

    #[test]
    fn vox_tower_marks_do_not_proc_and_zoom_prioritizes_a_marked_hero() {
        let mut w = world(3);
        let tower = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.team == 1)
            .unwrap();
        w.entities.set_position(1, Position { x: 6., y: 4. });
        let close = minion(&mut w, 3.9);
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        resonate(&mut ctx, tower, Trigger::Pulse);
        attack(&mut ctx, tower, None);
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::HeroAbility(HeroAbilityEvent::VoxResonance {
                trigger: Trigger::Attack,
                ..
            })
        )));
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        resonate(&mut ctx, close, Trigger::Pulse);
        resonate(&mut ctx, 1, Trigger::Pulse);
        w.kit_execute_release(
            0,
            AbilitySlot::A,
            1,
            crate::CastTarget::Point(Position { x: 1., y: 4. }),
            &mut events,
        )
        .unwrap();
        let mut launches = Vec::new();
        for tick in 0..8 {
            for event in events.drain(..) {
                if let Event::Combat(CombatEvent::ProjectileSpawned {
                    kind: crate::ProjectileLaunchKind::Tracked { target },
                    def_override: Some(ProjectileDefinition::VoxSonicZoom),
                    ..
                }) = event
                {
                    launches.push((tick, target));
                }
            }
            events.extend(w.step());
        }
        assert_eq!(launches, [(0, 2), (TICK_HZ / 5, 2)]);
    }
}
