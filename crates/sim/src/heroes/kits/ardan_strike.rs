//! Blood for Blood in ARAL 04, actor 1500. The dash approaches a point
//! fixed at release, while the impact still references the selected actor.

use super::strike_damage::{Base, Weapon};
use super::{FixedDashKind, HeroKitContext, Travel, lerp_pos};
use crate::heroes::engine::ValueSpec;
use crate::heroes::talents::TalentSpecial;
use crate::{AbilitySlot, CastTarget, HeroAbilityEvent, ImpactEffect, Kind, TICK_HZ};

const ABILITY: &str = "Ability__Ardan__B";
const UNIT_STANDOFF: f32 = 2.;
const MINION_STANDOFF: f32 = 2.6;
const TOWER_STANDOFF: f32 = 3.1;
const MIN_DASH: f32 = 0.3;
const PUNCH_SPEED: f32 = 20.;
// All 31 shared timers in ARAL 04 agree at levels 4..12, including
// #51428 (+30% AS) and #83462 (+65% AS).
const ATTACK_RECOVERY: f32 = 0.49;

pub(super) fn cast(
    ctx: &mut HeroKitContext<'_, '_>,
    rank: u8,
    target: CastTarget,
) -> Result<bool, &'static str> {
    let victim = ctx
        .resolve_target_idx(target)
        .ok_or("missing Blood for Blood target")?;
    let target = ctx.room.entities[victim].id;
    let start = ctx.caster_pos();
    let aim = ctx.room.entities.position(victim);
    let distance = start.dist(aim);
    let speed = ctx.vars(ABILITY, rank).var("DashSpeed", [18.; 5]);
    // #3514..16 and #3534 put the destination two units short of Rona.
    // #90463 is 3.10 from tower 2014 at (35.78, 1.17).
    let reach = match ctx.room.entities[victim].kind {
        Kind::Tower => TOWER_STANDOFF,
        // #86667 and #86715 agree on the minion's position. Only
        // one minion strike has a dash, while the Ace buff is active.
        Kind::Minion => MINION_STANDOFF,
        _ => UNIT_STANDOFF,
    };
    // Model short dashes below the smallest observed 0.40-unit slide.
    let dash = distance > reach + MIN_DASH;
    let goal = if dash {
        let desired = lerp_pos(start, aim, 1. - reach / distance);
        ctx.room
            .project_lane_endpoint(desired, 0.25)
            .unwrap_or(desired)
    } else {
        start
    };
    // Even the two melee minion hits (#31023 and #45497) arrive on the
    // following combat frame. Never deliver damage in the release batch.
    let travel = Travel::dash(start, goal, speed, TICK_HZ / 10);
    super::blood_for_blood::start(ctx, rank, travel.ticks());
    if !ctx.room.bulwark_blocks_leap(ctx.caster, goal) {
        travel.launch(ctx, FixedDashKind::ArdanStrike { rank, target });
    }
    Ok(true)
}

pub(crate) fn land(ctx: &mut HeroKitContext<'_, '_>, rank: u8, target: u32) {
    let Some(j) = ctx.resolve_target_idx(CastTarget::Entity(target)) else {
        return;
    };
    if ctx.room.entities.hp(j) <= 0.
        || ctx.room.entities[j].team == ctx.caster_team()
        || ctx.room.is_untargetable(j)
    {
        return;
    }
    let seconds = ctx.strike_recovery(ATTACK_RECOVERY);
    strike(ctx, j, rank);
    // ARAL 04 #3531..36 and #90488..89. The attack clock starts on
    // contact. Report its value after the hit and optional launch.
    ctx.events.push(
        HeroAbilityEvent::ArdanStrikeRecovery {
            source: ctx.caster_id(),
            target,
            seconds,
        }
        .into(),
    );
}

fn strike(ctx: &mut HeroKitContext<'_, '_>, j: usize, rank: u8) {
    use crate::heroes::engine::context::{Knockback, Reach, Wall};
    let v = ctx.vars(ABILITY, rank);
    // #31023..24: (133, 240) x 1.1. #45497..98: (144, 360) x 1.1 x 1.15.
    let damage = Base::Crystal.sample(
        ctx,
        ABILITY,
        rank,
        ValueSpec::dmg(0, [60., 120., 180., 240., 360.], 0.4, 1., 0.),
    );
    let mut scale = ctx.talent_dmg_mult(AbilitySlot::B);
    if rank == 5 {
        scale *= 1. + v.var("Overdrive_Bonus_Damage_Percent", [0.15; 5]);
    }
    damage.apply(
        ctx,
        j,
        scale,
        Weapon::Empowered(ImpactEffect::ArdanStrikeWeapon),
        ImpactEffect::ArdanStrikeCrystal,
    );
    if ctx.talent_special() != TalentSpecial::ArdanKnockoutPush
        || !matches!(
            ctx.room.entities[j].kind,
            Kind::Hero | Kind::Minion | Kind::Neutral
        )
    {
        return;
    }
    let distance = ctx.talent_mod("DISTANCE").unwrap_or(10.);
    let punch = Knockback::locked(Reach::Distance(distance), PUNCH_SPEED, 0., Wall::Ignore);
    if ctx.room.is_aral_lane() {
        punch.precise(ctx, j, ctx.caster_pos());
    } else {
        punch.apply(ctx, j, ctx.caster_pos());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heroes::engine::KitEffect;
    use crate::{CombatEvent, Event, Position, World};
    use halcyon_data::GameData;

    #[test]
    fn ardan_strike_ends_when_lyra_raises_a_bulwark_during_travel() {
        let data = GameData::builtin();
        let mut world = World::from_data(516, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Ardan", data).unwrap();
        world.select_hero(1, "Lyra", data).unwrap();
        world.use_aral_lane().unwrap();
        world.enable_builtin_hero_kits();
        world.entities.set_position(0, Position { x: 0., y: 4. });
        world.entities.set_position(1, Position { x: 7., y: 4. });
        world.entities.set_ability_ranks(0, [1, 3, 0]);
        let mut events = Vec::new();
        world
            .kit_execute_release(0, AbilitySlot::B, 3, CastTarget::Entity(2), &mut events)
            .unwrap();
        for tick in 1..=2 {
            world.tick = tick;
            world.advance_spell_family::<KitEffect>(&mut events);
        }
        let stopped = world.entities.position(0);
        assert!(stopped.x > 0. && stopped.x < 5.);
        let hp = world.entities.hp(1);
        world.create_bulwark(1, 0, &mut events);
        events.clear();
        for tick in 3..=10 {
            world.tick = tick;
            world.advance_spell_family::<KitEffect>(&mut events);
            assert_eq!(world.entities.position(0), stopped);
        }
        assert_eq!(world.entities.hp(1), hp);
        assert_eq!(
            world.entities.hero_kit(0).unwrap().forced_move_lock_until,
            3
        );
        assert!(
            matches!(events.as_slice(), [Event::Combat(CombatEvent::ForcedMoveInterrupted {
                actor: 1, position, reason: crate::ForcedMoveInterruption::BrightBulwark,
            })] if *position == stopped)
        );
    }
}
