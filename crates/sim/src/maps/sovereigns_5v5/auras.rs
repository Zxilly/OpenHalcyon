//! Map-owned effects shared by the simulation, live stream and rejoin.

use super::{CombatEvent, EntityTemplate, Event, Kind, Room, TICK_HZ};
use crate::NativeItemStat;

/// c65272bb #3458..3481. Only the six outer turrets have a 480 s
/// controller. Its two witnessed rounds are 59.96 seconds apart.
pub struct OuterTurretPower;

impl OuterTurretPower {
    pub const PERIOD: u64 = 60 * TICK_HZ;
    pub const DURATION: u64 = 480 * TICK_HZ;
    pub const INCREASE: f32 = 10.;

    pub fn stacks(tick: u64) -> u16 {
        (tick.min(Self::DURATION) / Self::PERIOD) as u16
    }

    pub fn advances(tick: u64) -> bool {
        tick > 0 && tick <= Self::DURATION && tick.is_multiple_of(Self::PERIOD)
    }
}

impl Room<'_> {
    pub(super) fn advance_outer_turret_power(&mut self, events: &mut Vec<Event>) {
        if !OuterTurretPower::advances(self.tick) {
            return;
        }
        for i in 0..self.entities.len() {
            let tower = &self.entities[i];
            if tower.kind != Kind::Tower
                || tower.type_id != EntityTemplate::OuterTurret5v5.as_raw()
                || self.entities.hp(i) <= 0.
            {
                continue;
            }
            let actor = tower.id;
            self.entities[i].stats.weapon += OuterTurretPower::INCREASE;
            events.push(
                CombatEvent::DynamicStatDelta {
                    actor,
                    source: actor,
                    stat: NativeItemStat::WeaponPower,
                    delta: OuterTurretPower::INCREASE,
                }
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::World;
    use halcyon_data::GameData;

    fn rise(solo: bool) -> World {
        let mut world = World::new(42, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world
            .use_sovereigns_rise_5v5(Some(GameData::builtin()))
            .unwrap();
        if solo {
            world.configure_solo_rise_owner(0);
        }
        assert_eq!(world.is_solo_rise(), solo);
        world
    }

    fn growth(world: &mut World, tick: u64) -> Vec<u32> {
        world.tick = tick;
        let mut events = Vec::new();
        world.advance_5v5(&mut events);
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::DynamicStatDelta {
                    actor,
                    source,
                    stat: NativeItemStat::WeaponPower,
                    delta,
                }) => {
                    assert_eq!(source, actor);
                    assert_eq!(delta, 10.);
                    Some(actor)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn solo_only_grows_the_six_live_outer_towers_at_each_minute() {
        let mut world = rise(true);
        let before: Vec<_> = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Tower)
            .map(|(i, e)| (i, e.id, e.type_id, e.weapon_power()))
            .collect();
        assert_eq!(before.len(), 18);
        let mut outer: Vec<_> = before
            .iter()
            .filter(|row| row.2 == 340)
            .map(|row| row.1)
            .collect();
        assert_eq!(outer.len(), 6);
        assert!(growth(&mut world, 60 * TICK_HZ - 1).is_empty());
        assert_eq!(growth(&mut world, 60 * TICK_HZ), outer);
        assert!(growth(&mut world, 64 * TICK_HZ).is_empty());
        let dead = outer.remove(0);
        world
            .entities
            .set_hp(world.entities.gameplay_index(dead).unwrap(), 0.);
        assert_eq!(growth(&mut world, 120 * TICK_HZ), outer);
        for (i, id, kind, initial) in before {
            let bonus = if kind != 340 {
                0.
            } else if id == dead {
                10.
            } else {
                20.
            };
            assert_eq!(world.entities[i].weapon_power(), initial + bonus);
        }
        assert!(growth(&mut rise(false), 60 * TICK_HZ).is_empty());
    }

    #[test]
    fn growth_clock_and_restored_count_have_the_same_end() {
        let mut n = 0;
        for tick in 0..=540 * TICK_HZ {
            n += u16::from(OuterTurretPower::advances(tick));
            assert_eq!(OuterTurretPower::stacks(tick), n);
        }
        assert_eq!(n, 8);
    }
}
