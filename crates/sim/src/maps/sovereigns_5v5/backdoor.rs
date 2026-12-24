//! Backdoor barrier of the Solo turrets and VainNodes (buffs 199 and 207).

use super::{Kind, Room, TICK_HZ};

/// c65272bb raises the 0x041D barrier resource every half second and takes the
/// whole balance back on the same half-second grid. Across 225 contacts between
/// the three contested outer turrets and lane minions, protection never coexists
/// with a minion in turret range beyond the next check. All nine returns follow
/// the last contact by the same delay.
struct BackdoorBarrier {
    step: f32,
    cap: f32,
}

impl BackdoorBarrier {
    const PERIOD: u64 = TICK_HZ / 2;
    /// First pulse of the match: 900 is present at the 5 s checkpoint.
    const OPENING: u64 = 5 * Self::PERIOD;
    /// First pulse after the last check that saw an enemy lane minion.
    const RETURN: u64 = 6 * Self::PERIOD;

    /// The recording contains no contested VainNode. Its separate amounts are
    /// measured; its removal follows the turret rule.
    fn of(kind: Kind) -> Option<Self> {
        match kind {
            Kind::Tower => Some(Self {
                step: 150.,
                cap: 1_500.,
            }),
            Kind::Armory => Some(Self {
                step: 100.,
                cap: 800.,
            }),
            _ => None,
        }
    }
}

impl Room<'_> {
    pub(super) fn advance_backdoor_barriers(&mut self) {
        let tick = self.tick;
        if !tick.is_multiple_of(BackdoorBarrier::PERIOD) {
            return;
        }
        for i in 0..self.entities.len() {
            let Some(rule) = BackdoorBarrier::of(self.entities[i].kind) else {
                continue;
            };
            if self.entities.hp(i) <= 0. {
                continue;
            }
            let contested = self.enemy_lane_minion_in_range(i);
            let status = self.entities.status_mut(i);
            if contested {
                status.backdoor_return = Some(tick + BackdoorBarrier::RETURN);
                status.barrier = 0.;
                status.barrier_until = 0;
            } else if tick >= status.backdoor_return.unwrap_or(BackdoorBarrier::OPENING) {
                status.barrier = (status.barrier + rule.step).min(rule.cap);
                status.barrier_until = u64::MAX;
            }
            self.entities.sync_shield_state(i, tick);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CombatEvent, DamageSchool, Event, Position, TurretEffect, World};
    use halcyon_data::{EntityTemplate, GameData};

    fn rise(solo: bool) -> World {
        let mut world = World::new(42, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world
            .use_sovereigns_rise_5v5(Some(GameData::builtin()))
            .unwrap();
        if solo {
            world.configure_solo_rise_owner(0);
        }
        world
    }

    fn advance(world: &mut World, ticks: std::ops::RangeInclusive<u64>) {
        for tick in ticks {
            world.tick = tick;
            world.advance_backdoor_barriers();
        }
    }

    fn barriers(world: &World, kind: Kind) -> Vec<f32> {
        world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == kind)
            .map(|(i, _)| world.entities.shield_state(i).barrier)
            .collect()
    }

    fn outer_enemy_tower(world: &World) -> usize {
        world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.type_id == 340 && e.team == 1)
            .unwrap()
    }

    #[test]
    fn backdoor_resource_never_grants_or_cancels_an_item_barrier() {
        let mut world = rise(true);
        advance(&mut world, 1..=BackdoorBarrier::OPENING);
        let mut events = Vec::new();
        world.reconcile_sim_buffs(&mut events);
        for kind in [Kind::Tower, Kind::Armory] {
            let i = world.entities.iter().position(|e| e.kind == kind).unwrap();
            let id = world.entities[i].id;
            assert!(world.entities.shield_state(i).barrier > 0.);
            assert!(
                !world
                    .active_actor_buffs(id)
                    .iter()
                    .any(|b| b.kind == crate::SimBuffKind::Barrier)
            );
            world.spawn_lane_minion(
                1 - world.entities[i].team,
                crate::ecs::world::Stats::new(
                    EntityTemplate::MinionRange5v5,
                    475.,
                    0.,
                    100.,
                    0.,
                    0.,
                ),
                world.entities.position(i),
                &mut events,
            );
            world.tick += BackdoorBarrier::PERIOD;
            world.advance_backdoor_barriers();
            assert_eq!(world.entities.shield_state(i).barrier, 0.);
            world.reconcile_sim_buffs(&mut events);
            assert!(!events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::BuffRemoved { target, .. }) if *target == id)));
        }
    }

    #[test]
    fn opening_growth_matches_the_recorded_checkpoints() {
        // c65272bb keyframes at 0, 5 and 15 seconds.
        let mut world = rise(true);
        advance(&mut world, 1..=49);
        assert_eq!(barriers(&world, Kind::Tower), [0.; 18]);
        advance(&mut world, 50..=5 * TICK_HZ);
        assert_eq!(barriers(&world, Kind::Tower), [900.; 18]);
        assert_eq!(barriers(&world, Kind::Armory), [600.; 6]);
        advance(&mut world, 5 * TICK_HZ + 1..=15 * TICK_HZ);
        assert_eq!(barriers(&world, Kind::Tower), [1_500.; 18]);
        assert_eq!(barriers(&world, Kind::Armory), [800.; 6]);
        assert!(barriers(&world, Kind::Crystal).iter().all(|b| *b == 0.));
    }

    #[test]
    fn a_lane_minion_removes_the_barrier_until_three_seconds_after_it_leaves() {
        let mut world = rise(true);
        advance(&mut world, 1..=200);
        let tower = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.type_id == 340 && e.team == 1)
            .unwrap();
        let (position, range) = (
            world.entities.position(tower),
            world.entities[tower].stats.range,
        );
        let stats =
            crate::ecs::world::Stats::new(EntityTemplate::MinionRange5v5, 475., 0., 100., 0., 0.);
        world.spawn_lane_minion(
            0,
            stats,
            Position {
                x: position.x - range + 0.5,
                y: position.y,
            },
            &mut Vec::new(),
        );
        let minion = world.entities.len() - 1;
        advance(&mut world, 201..=209);
        assert_eq!(world.entities.shield_state(tower).barrier, 1_500.);
        advance(&mut world, 210..=210);
        assert_eq!(world.entities.shield_state(tower).barrier, 0.);
        let others = barriers(&world, Kind::Tower);
        assert_eq!(others.iter().filter(|b| **b == 1_500.).count(), 17);

        world.entities.set_hp(minion, 0.);
        advance(&mut world, 211..=269);
        assert_eq!(world.entities.shield_state(tower).barrier, 0.);
        advance(&mut world, 270..=270);
        assert_eq!(world.entities.shield_state(tower).barrier, 150.);
        advance(&mut world, 271..=280);
        assert_eq!(world.entities.shield_state(tower).barrier, 300.);
    }

    #[test]
    fn the_barrier_absorbs_damage_before_health() {
        let mut world = rise(true);
        advance(&mut world, 1..=200);
        let tower = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Tower && e.type_id == 340 && e.team == 1)
            .unwrap();
        let hp = world.entities.hp(tower);
        world.hurt(1, 0, tower, 200., DamageSchool::True, &mut Vec::new());
        assert_eq!(world.entities.hp(tower), hp);
        assert_eq!(world.entities.shield_state(tower).barrier, 1_300.);
    }

    #[test]
    fn the_barrier_is_the_only_backdoor_protection_in_solo_rise() {
        for school in [DamageSchool::Weapon, DamageSchool::Crystal] {
            let mut world = rise(true);
            advance(&mut world, 1..=200);
            let tower = outer_enemy_tower(&world);
            let hp = world.entities.hp(tower);
            assert!(!world.enemy_lane_minion_in_range(tower));

            // The same hit on an unprotected tower gives the post-armor amount.
            let mut exposed = rise(true);
            exposed.hurt(1, 0, tower, 200., school, &mut Vec::new());
            let mitigated = hp - exposed.entities.hp(tower);
            assert!(mitigated > 0.);

            world.hurt(1, 0, tower, 200., school, &mut Vec::new());
            let absorbed = 1_500. - world.entities.shield_state(tower).barrier;
            assert_eq!(world.entities.hp(tower), hp);
            assert!(
                (absorbed - mitigated).abs() < 0.01,
                "{school:?}: {absorbed} != {mitigated}"
            );
        }
    }

    fn turret_contacts(events: &[Event]) -> Vec<(u32, TurretEffect)> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::AralTurret { tower, change }) => Some((*tower, *change)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn hero_hits_mark_rise_towers_without_the_aral_effects() {
        for solo in [true, false] {
            let mut world = rise(solo);
            advance(&mut world, 1..=200);
            let tower = outer_enemy_tower(&world);
            let tower_id = world.entities[tower].id;
            let mut events = Vec::new();
            if solo {
                // A hit the barrier absorbs whole has no 041E to follow.
                world.hurt(1, 0, tower, 100., DamageSchool::Weapon, &mut events);
                assert_eq!(turret_contacts(&events), []);
            }
            world.entities.status_mut(tower).barrier = 0.;
            for _ in 0..3 {
                world.hurt(1, 0, tower, 100., DamageSchool::Weapon, &mut events);
            }
            let marks = turret_contacts(&events);
            assert_eq!(marks.len(), 3, "solo {solo}");
            let mut instances = std::collections::BTreeSet::new();
            for (actor, change) in marks {
                assert_eq!(actor, tower_id);
                let TurretEffect::Attackable {
                    attacker: 1,
                    instance,
                    ticks,
                } = change
                else {
                    panic!("{change:?}");
                };
                assert_eq!(ticks, 3 * TICK_HZ);
                assert!(instances.insert(instance));
            }

            // Neither a lane minion's hit nor other tower damage adds an effect.
            let stats = crate::ecs::world::Stats::new(
                EntityTemplate::MinionRange5v5,
                475.,
                0.,
                100.,
                0.,
                0.,
            );
            let position = world.entities.position(tower);
            world.spawn_lane_minion(0, stats, position, &mut Vec::new());
            let minion = world.entities[world.entities.len() - 1].id;
            events.clear();
            world.hurt(minion, 0, tower, 50., DamageSchool::Weapon, &mut events);
            world.hurt(tower_id, 1, 0, 50., DamageSchool::Weapon, &mut events);
            assert!(!events.is_empty());
            assert_eq!(turret_contacts(&events), []);
            assert!(world.active_turret_effects().is_empty());
        }
    }

    #[test]
    fn rise_tower_ramps_outlast_minion_shots_and_end_on_expiry_or_fall() {
        // Solo #14789, #15218 and #16038: minions neither add to the ramp nor
        // end it. It expires 4 s after the last 041E on a hero.
        let amplify = |delta| {
            move |change: &TurretEffect| {
                matches!(*change, TurretEffect::Amplify { ticks, delta: d, .. }
                if ticks == 4 * TICK_HZ && d == delta)
            }
        };
        for solo in [true, false] {
            let mut world = rise(solo);
            advance(&mut world, 1..=200);
            let tower = outer_enemy_tower(&world);
            let id = world.entities[tower].id;
            let shoot = |world: &mut World, target| {
                let mut events = Vec::new();
                world.hurt_basic(id, 1, target, 10., DamageSchool::Weapon, &mut events);
                turret_contacts(&events)
                    .into_iter()
                    .map(|(actor, change)| {
                        assert_eq!(actor, id);
                        change
                    })
                    .collect::<Vec<_>>()
            };
            // Publishing the ramp must leave later spawn ids unchanged.
            let actors = world.next_id;
            for delta in [0.625, 0.625, 0.] {
                let changes = shoot(&mut world, 0);
                assert_eq!(changes.len(), 1);
                assert!(changes.iter().all(amplify(delta)), "{changes:?}");
            }
            assert_eq!(world.next_id, actors);
            let stats = crate::ecs::world::Stats::new(
                EntityTemplate::MinionRange5v5,
                475.,
                0.,
                100.,
                0.,
                0.,
            );
            let position = world.entities.position(tower);
            world.spawn_lane_minion(0, stats, position, &mut Vec::new());
            let minion = world.entities.len() - 1;
            let actors = world.next_id;
            assert_eq!(shoot(&mut world, minion), []);

            world.tick += 4 * TICK_HZ - 1;
            let mut events = Vec::new();
            world.advance_turrets(&mut events);
            assert!(events.is_empty());
            let active = world.active_turret_effects();
            assert!(matches!(
                active[..],
                [(actor, TurretEffect::Amplify { ticks: 1, delta: 1.25, .. })] if actor == id
            ));
            world.tick += 1;
            world.advance_turrets(&mut events);
            let reset = |delta| [(id, TurretEffect::Reset { delta })];
            assert_eq!(turret_contacts(&events), reset(-1.25));
            assert!(world.active_turret_effects().is_empty());

            assert!(shoot(&mut world, 0).iter().all(amplify(0.625)));
            events.clear();
            world.turret_fall(id, &mut events);
            assert_eq!(turret_contacts(&events), reset(-0.625));
            assert!(world.active_turret_effects().is_empty());
            assert_eq!(world.next_id, actors);
        }
    }

    #[test]
    fn other_rise_queues_keep_the_backdoor_damage_reduction() {
        let world = rise(false);
        assert!(world.turret_backdoor_active(outer_enemy_tower(&world)));
    }

    #[test]
    fn other_rise_queues_have_no_recorded_barrier() {
        let mut world = rise(false);
        for tick in 1..=200 {
            world.tick = tick;
            world.advance_5v5(&mut Vec::new());
        }
        assert_eq!(barriers(&world, Kind::Tower), [0.; 18]);
    }
}
