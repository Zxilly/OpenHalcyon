//! ARAL 04. The gust and the ultimate have separate release clocks.
use crate::heroes::engine::{HeroKitContext, KitEffectKind, ProjectileImpact};
use crate::{DamageSchool, ImpactEffect, Kind, Position, ProjectileDefinition, TICK_HZ};

const PULSE: u64 = TICK_HZ / 10;
pub(crate) const WINDUP: u64 = 2 * PULSE;

/// The blade keeps its heading when Twister moves Karas during Devil's
/// Dust. #18244 and #18319 have different origins and identical headings.
pub(crate) fn launch(
    ctx: &mut HeroKitContext<'_, '_>,
    shot: KitEffectKind,
    definition: ProjectileDefinition,
    index: u64,
    start: Position,
    end: Position,
) {
    let delay = match definition {
        // ARAL 04 #5470 to #5521 and 27 subsequent casts.
        ProjectileDefinition::KarasGust => 3 * PULSE,
        // #18214, #18244, #18291. Two combat frames between repetitions.
        _ => (1 + index * 2) * PULSE,
    };
    let release_tick = ctx.tick + delay;
    if matches!(
        definition,
        ProjectileDefinition::KarasDustBlade | ProjectileDefinition::KarasDustBurst
    ) {
        // 8454884c #57418..57746: Karas can move during the channel,
        // but his next basic follows the tenth blade (#57737). Each
        // scheduled blade extends the lock without shortening recovery.
        let clock = ctx.room.entities.combat_clock_mut(ctx.caster);
        clock.next_attack = clock.next_attack.max(release_tick);
    }
    ctx.spawn_effect(
        KitEffectKind::ScheduledProjectile {
            release_tick,
            shot: Box::new(shot.with_impact(ProjectileImpact::KarasWind {
                launch_tick: release_tick,
            })),
            definition,
        },
        start,
        end,
    );
}

pub(crate) fn contact(
    ctx: &mut HeroKitContext<'_, '_>,
    target: usize,
    raw: f32,
    slow_pct: f32,
    slow_ticks: u64,
) {
    let movement_instance = if slow_ticks > 0
        && ctx.room.entities[target].kind == Kind::Hero
        && ctx.try_slow_ticks(target, slow_pct, slow_ticks)
    {
        Some(crate::ecs::world::sim_buff_instance(
            ctx.room.entities[target].id,
            crate::SimBuffKind::Slow,
        ))
    } else {
        None
    };
    ctx.deal_damage_with_effect(
        target,
        raw,
        DamageSchool::Crystal,
        0.,
        false,
        ImpactEffect::KarasWind {
            gust_ticks: movement_instance.map_or(0, |_| slow_ticks),
            movement_instance,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AbilitySlot, CastTarget, CombatEvent, Command, Event, World, ecs::world::Stats};
    use halcyon_data::{EntityTemplate, GameData};
    use std::num::NonZeroU8;

    fn world() -> World {
        let data = GameData::builtin();
        let mut w = World::from_data(77, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Karas", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.use_aral_lane().unwrap();
        w.set_named_talent(1, Some(("Talent_Karas_TalentC", NonZeroU8::MIN)), data)
            .unwrap();
        w.set_external_bot_driver(true);
        w.tick = 30 * TICK_HZ;
        w.entities.set_position(0, Position { x: 0., y: 4. });
        w.entities.set_ability_ranks(0, [2, 2, 1]);
        w.entities.set_energy(0, 500.);
        w
    }

    fn minion(w: &mut World, x: f32, y: f32) -> u32 {
        w.spawn_lane_minion(
            1,
            Stats::new(EntityTemplate::RangedMinion, 2000., 0., 0., 0., 0.),
            Position { x, y },
            &mut Vec::new(),
        );
        w.entities[w.entities.len() - 1].id
    }

    fn cast(w: &mut World, slot: AbilitySlot) {
        w.command(
            1,
            Command::Cast {
                slot,
                target: CastTarget::Point(Position { x: 6., y: 4. }),
            },
        )
        .unwrap();
    }

    fn hits(events: &[Event]) -> Vec<(u32, f32, u64)> {
        events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    amount,
                    effect: ImpactEffect::KarasWind { gust_ticks, .. },
                    ..
                }) => Some((target, amount, gust_ticks)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn karas_gust_pierces_for_full_lane_damage_and_only_slows_the_hero() {
        let mut w = world();
        w.entities[0].item_stats.crystal = 15.;
        w.entities.set_position(1, Position { x: 3., y: 4. });
        w.entities[1].stats.shield = 0.;
        let first = minion(&mut w, 1., 4.);
        let last = minion(&mut w, 6., 4.);
        cast(&mut w, AbilitySlot::A);
        let events: Vec<_> = (0..TICK_HZ).flat_map(|_| w.step()).collect();
        // #5545 and #5551 are 158 on the lane. #5552 applies 1.75s.
        assert_eq!(
            hits(&events),
            [(first, 158., 0), (2, 158., 35), (last, 158., 0)]
        );
    }

    #[test]
    fn devils_dust_blocks_basics_through_the_last_scheduled_blade() {
        let mut w = world();
        let mut events = Vec::new();
        let origin = w.entities.position(0);
        let goal = Position { x: 6., y: 4. };
        let now = w.tick;
        for (index, pulses) in [(7, 15), (9, 19), (11, 23)] {
            launch(
                &mut HeroKitContext::new(&mut w, &mut events, 0),
                KitEffectKind::projectile(2, 3, 1., 0.8, 100., DamageSchool::Crystal),
                ProjectileDefinition::KarasDustBlade,
                index,
                origin,
                goal,
            );
            assert_eq!(w.entities.combat_clock(0).next_attack, now + pulses * PULSE);
        }
    }

    #[test]
    fn karas_typhoon_stops_at_the_front_line_and_splashes_a_single_time() {
        let mut w = world();
        w.entities[0].item_stats.crystal = 45.;
        let first = minion(&mut w, 4., 4.);
        let side = minion(&mut w, 4., 6.);
        minion(&mut w, 9., 4.);
        cast(&mut w, AbilitySlot::C);
        let events: Vec<_> = (0..TICK_HZ / 2).flat_map(|_| w.step()).collect();
        // #33081..84: (225 + 0.5 * 45) * 0.8 for a level-one Typhoon.
        assert_eq!(hits(&events), [(first, 198., 0), (side, 198., 0)].repeat(2));
    }
}
