//! Ardan A. ARAL 04 #10663..10685 and #93426..93523 distinguish
//! the dash endpoint chosen at release from the recipient at landing.

use super::{FixedDashKind, HeroKitContext, Travel, lerp_pos};
use crate::heroes::engine::marks;
use crate::heroes::engine::slows::AbilitySlow;
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, CastTarget, CombatEvent, DamageSchool, ImpactEffect, VisionDeviceKind};

const ABILITY: &str = "Ability__Ardan__A";
const ALLY_STANDOFF: f32 = 2.1;

pub(super) fn check_target(
    room: &crate::Room<'_>,
    caster: usize,
    target: CastTarget,
) -> Result<(), &'static str> {
    if room.is_aral_lane() || room.is_5v5_enabled() {
        recipient(room, caster, target)?;
    }
    Ok(())
}

fn recipient(
    room: &crate::Room<'_>,
    caster: usize,
    target: CastTarget,
) -> Result<usize, &'static str> {
    let ally = match target {
        CastTarget::SelfCast => Some(caster),
        CastTarget::Entity(id) => room.index(id),
        CastTarget::Point(_) => None,
    }
    .ok_or("missing Vanguard recipient")?;
    if room.entities[ally].team != room.entities[caster].team || room.entities.hp(ally) <= 0. {
        return Err("invalid Vanguard recipient");
    }
    Ok(ally)
}

pub(super) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let ally = recipient(ctx.room, ctx.caster, target)?;
    let start = ctx.caster_pos();
    let aim = ctx.room.entities.position(ally);
    let distance = start.dist(aim);
    if ally == ctx.caster || distance <= ALLY_STANDOFF {
        apply(ctx, rank, ally);
        return Ok(true);
    }
    // The stationary target at #10619 and #10765 is 2.10 beyond #10666.
    // #93431 confirms the same offset on a moving target.
    let end = lerp_pos(start, aim, 1. - ALLY_STANDOFF / distance);
    let goal = ctx.room.project_lane_endpoint(end, 0.25).unwrap_or(end);
    if ctx.room.bulwark_blocks_leap(ctx.caster, goal) {
        return Ok(true);
    }
    let speed = ctx.vars(ABILITY, rank).var("DashSpeed", [16.; 5]);
    let target = ctx.room.entities[ally].id;
    Travel::dash(start, goal, speed, 1).launch(ctx, FixedDashKind::ArdanVanguard { rank, target });
    Ok(true)
}

pub(crate) fn land(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: u32) {
    if let Some(ally) = ctx.resolve_target_idx(CastTarget::Entity(target))
        && ctx.room.entities[ally].team == ctx.caster_team()
        && ctx.room.entities.hp(ally) > 0.
    {
        apply(ctx, rank, ally);
    }
}

pub(super) fn apply(ctx: &mut HeroKitContext<'_, '_>, rank: u8, ally_idx: usize) {
    let is_self = ally_idx == ctx.caster;
    let reduced = is_self && ctx.talent_special() != TalentSpecial::ArdanFullSelfVanguard;
    let ally_pos = ctx.room.entities.position(ally_idx);
    let bonus_hp = ctx.room.entities.bonus_hp(ctx.caster);
    let b_mult = ctx.talent_barrier_mult(AbilitySlot::A);
    let d_mult = ctx.talent_dmg_mult(AbilitySlot::A);
    let (barrier, barrier_duration, speed, speed_duration, dmg) = {
        let v = ctx.vars(ABILITY, rank);
        let self_mult = if reduced {
            v.var("BarrierStrengthOnSelf", [0.5; 5])
        } else {
            1.0
        };
        let speed = if reduced {
            v.var("SpeedBoostOnSelf", [1.0; 5])
        } else {
            v.var("SpeedBoostOnAlly", [2.0; 5])
        };
        (
            (v.var("BarrierStrength", [80.0, 120.0, 160.0, 200.0, 240.0])
                + bonus_hp * v.var("Barrier_Health_Ratio", [0.35; 5]))
                * self_mult
                * b_mult,
            v.var("Barrier_Duration", [2.0; 5]),
            speed,
            v.var("SpeedBoostDuration", [2.0; 5]),
            v.dmg_cp(0, [60.0, 100.0, 140.0, 180.0, 220.0], 1.2) * d_mult,
        )
    };
    ctx.add_action_speed_boost(ally_idx, speed, speed_duration);
    ctx.add_mark(ally_idx, marks::VANGUARD_SPEED, 1, 1, speed_duration);
    ctx.grant_barrier(ally_idx, barrier, barrier_duration, None);
    ctx.add_mark(ally_idx, marks::VANGUARD_GUARDED, 1, 1, barrier_duration);
    let v = ctx.vars(ABILITY, rank);
    let radius = v.var("DamageRadius", [5.; 5]);
    let strength = v.var("SlowStrength", [0.25; 5]);
    let duration = v.var("SlowDuration", [2.; 5]);
    let mut targets = ctx.enemies_in_radius(ally_pos, radius, false);
    if ctx.room.is_aral_lane() {
        // #33409 applies 520 to enemy Scout Cam 6553 without taking
        // one of its hit points or giving the stationary device a status.
        let source = ctx.caster_id();
        let team = ctx.caster_team();
        for device in ctx.room.vision_devices() {
            if device.kind == VisionDeviceKind::ScoutCam
                && device.team != team
                && device.point.dist(ally_pos) <= radius
            {
                ctx.events.push(
                    CombatEvent::BuffApplied {
                        projectile: None,
                        buff: AbilitySlow::Vanguard.marker(source, device.id, duration),
                    }
                    .into(),
                );
            }
        }
        // #14062..14070 and #55599..55613: all 520 applications precede
        // every damage component, including the hits that kill minions.
        targets.reverse();
        for &j in &targets {
            AbilitySlow::Vanguard.apply(ctx, j, strength, duration);
        }
        for j in targets {
            ctx.deal_damage_with_effect(
                j,
                dmg,
                DamageSchool::Crystal,
                0.,
                false,
                ImpactEffect::ArdanVanguard,
            );
        }
    } else {
        for j in targets {
            ctx.deal_damage(j, dmg, DamageSchool::Crystal, 0., false);
            ctx.apply_slow(j, strength, duration);
        }
    }
    if rank >= 5 && !is_self {
        super::blood_for_blood::vanguard_overdrive(ctx, rank);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heroes::engine::KitEffect;
    use crate::{ActiveSimBuff, Event, Position, SimBuffKind, TICK_HZ, World};
    use halcyon_data::{EntityTemplate, GameData};

    fn lane() -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(257, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        use EntityTemplate::*;
        for (i, hero) in [Ardan, Rona, Karas, Lyra, Ringo, Phinn]
            .into_iter()
            .enumerate()
        {
            world.select_hero(i, hero.hero_id().unwrap(), data).unwrap();
        }
        world.use_aral_lane().unwrap();
        world.enable_builtin_hero_kits();
        world.entities.set_ability_ranks(0, [2, 3, 0]);
        for (i, x) in [0., 12., 6.1, 2.99, -2., 9.].into_iter().enumerate() {
            world.entities.set_position(i, Position { x, y: 4. });
        }
        world
    }

    #[test]
    fn vanguardian_restores_ally_speed_and_full_barrier_before_the_rank_multiplier() {
        use std::num::NonZeroU8;
        let cast = |tick, target: usize, talent: bool| {
            let mut world = lane();
            world.tick = tick;
            world.entities.set_position(2, Position { x: 1., y: 4. });
            let equipped = talent.then_some(("Talent_Ardan_Vanguardian", NonZeroU8::MIN));
            world
                .set_named_talent(1, equipped, GameData::builtin())
                .unwrap();
            let before = world.actor_move_speed_snapshot(target).effective;
            let id = world.entities[target].id;
            world
                .kit_execute_release(
                    0,
                    AbilitySlot::A,
                    2,
                    CastTarget::Entity(id),
                    &mut Vec::new(),
                )
                .unwrap();
            let barrier = world.entities.status(target).barrier;
            let bonus = world.actor_move_speed_snapshot(target).effective - before;
            (barrier, bonus)
        };
        // The stronger opening speed wins. It does not add to Vanguard.
        assert_eq!(cast(0, 0, false), (60., 0.));
        for (target, equipped, shield, speed) in [
            (0, false, 60., 1.),
            (2, false, 120., 2.),
            (0, true, 144., 2.),
            (2, true, 144., 2.),
        ] {
            let (actual_shield, actual_speed) = cast(50 * TICK_HZ, target, equipped);
            assert!(
                (actual_shield - shield).abs() < 1e-4,
                "{actual_shield} vs {shield}"
            );
            assert!(
                (actual_speed - speed).abs() < 1e-4,
                "{actual_speed} vs {speed}"
            );
        }
    }

    #[test]
    fn ardan_vanguard_lands_on_a_fixed_path_and_checks_the_moving_recipient_at_contact() {
        let mut world = lane();
        let mut events = Vec::new();
        let hp = world.entities.hp(1);
        let untouched = world.entities.hp(3);
        world
            .kit_execute_release(0, AbilitySlot::A, 2, CastTarget::Entity(3), &mut events)
            .unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ForcedMove {
            actor: 1, kind: crate::ForcedMoveKind::Dash, destination, speed: 16., ..
        }) if (destination.x - 4.).abs() < 0.0001))
        );
        world.entities.set_position(2, Position { x: 8., y: 4. });
        for tick in 1..=5 {
            assert_eq!(world.entities.status(2).barrier, 0.);
            assert_eq!(world.entities.hp(1), hp);
            world.tick = tick;
            world.advance_spell_family::<KitEffect>(&mut events);
            assert!((world.entities.position(0).x - tick as f32 * 0.8).abs() < 0.0001);
        }
        assert_eq!(world.entities.status(2).barrier, 120.);
        assert_eq!(world.entities.status(0).barrier, 0.);
        assert_eq!(world.entities.hp(3), untouched);
        assert!(world.entities.hp(1) < hp);
        assert_eq!(world.entities.status(1).active_slow_factor(5), 0.75);
        assert_eq!(world.entities.status(5).active_slow_factor(5), 0.875);
        let guard = &world.entities.hero_kit(2).unwrap().marks[&marks::VANGUARD_GUARDED];
        assert_eq!((guard.source_id, guard.until), (1, 5 + 2 * TICK_HZ));
        let status = world.entities.status_mut(1);
        status.slow_from(1, 0.4, 10, 5);
        assert_eq!(status.active_slow_factor(9), 0.4);
        assert_eq!(status.active_slow_factor(10), 0.75);
        assert_eq!(status.active_slow_factor(5 + 2 * TICK_HZ), 1.);
        status.clear_slow();
        assert_eq!(status.active_slow_factor(10), 1.);
    }

    #[test]
    fn ardan_vanguard_lost_recipient_or_bulwark_never_transfers_the_shield() {
        for blocked in [true, false] {
            let mut world = lane();
            let mut events = Vec::new();
            world
                .kit_execute_release(0, AbilitySlot::A, 2, CastTarget::Entity(3), &mut events)
                .unwrap();
            world.tick = 1;
            world.advance_spell_family::<KitEffect>(&mut events);
            if blocked {
                world.entities.set_position(3, Position { x: 7., y: 4. });
                world.create_bulwark(3, 0, &mut events);
            } else {
                world.entities.set_hp(2, 0.);
            }
            for tick in 2..=7 {
                world.tick = tick;
                world.advance_spell_family::<KitEffect>(&mut events);
            }
            for i in [0, 2] {
                assert_eq!(world.entities.status(i).barrier, 0.);
            }
            assert!(!events.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::BuffApplied {
                    buff: ActiveSimBuff {
                        kind: SimBuffKind::ArdanVanguardSpeed
                            | SimBuffKind::ArdanVanguard
                            | SimBuffKind::ArdanVanguardSlow,
                        ..
                    },
                    ..
                })
            )));
        }
    }
}
