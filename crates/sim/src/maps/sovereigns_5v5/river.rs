//! River effects in Solo Rise. A live refresh allocates a fresh application
//! but the server keeps the first handle until expiry or explicit cancellation.

use super::{Event, ObjectiveEvent, Position, RIVER_SHOP_RIGHT, Room, TICK_HZ};
use serde::{Deserialize, Serialize};

const FIRST_RIVER_INSTANCE: u32 = 0x51_0000;
const CHECK_INTERVAL: u64 = 3 * TICK_HZ / 10;
const HALF_WIDTH: f32 = 6.;
const SIDE_LANE: f32 = 57.;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RiverSide {
    North,
    South,
}

impl RiverSide {
    pub const fn direction(self) -> f32 {
        match self {
            Self::North => 1.,
            Self::South => -1.,
        }
    }

    fn at(pos: Position) -> Self {
        if pos.y.is_sign_negative() {
            Self::South
        } else {
            Self::North
        }
    }

    /// The F002 mesh lacks a river-area flag. Approximate each channel
    /// with the existing half-width, bending from the river shop to the
    /// side lane. c65272bb has 171 signed pulses at the two lane mouths
    /// and the north shop, none in the mid-lane crossing.
    fn channel(self, pos: Position) -> (Position, bool) {
        let sign = self.direction();
        let p = Position {
            x: pos.x * sign,
            y: pos.y * sign,
        };
        let (a, b) = if p.y <= RIVER_SHOP_RIGHT.y {
            (Position { x: 0., y: 0. }, RIVER_SHOP_RIGHT)
        } else {
            (
                RIVER_SHOP_RIGHT,
                Position {
                    x: 0.,
                    y: SIDE_LANE,
                },
            )
        };
        let len = a.dist(b);
        let ux = (b.x - a.x) / len;
        let uy = (b.y - a.y) / len;
        let along = ((p.x - a.x) * ux + (p.y - a.y) * uy).clamp(0., len);
        let nearest = Position {
            x: a.x + along * ux,
            y: a.y + along * uy,
        };
        (
            Position {
                x: ux * sign,
                y: uy * sign,
            },
            p.y >= HALF_WIDTH && nearest.dist(p) <= HALF_WIDTH,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RiverBuff {
    CombatLockout,
    Bonus(RiverSide),
}

impl RiverBuff {
    pub const LOCKOUT_TICKS: u64 = 5 * TICK_HZ;
    pub const BONUS_TICKS: u64 = TICK_HZ / 2;

    pub const fn duration(self) -> u64 {
        match self {
            Self::CombatLockout => Self::LOCKOUT_TICKS,
            Self::Bonus(_) => Self::BONUS_TICKS,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RiverEffect {
    pub instance: u32,
    pub buff: RiverBuff,
    pub until: u64,
}

#[derive(Clone, Default, Serialize)]
pub(super) struct River {
    active: [Option<RiverEffect>; 10],
    next: u32,
}

impl River {
    fn current(&self, seat: usize, tick: u64) -> Option<RiverEffect> {
        self.active
            .get(seat)
            .copied()
            .flatten()
            .filter(|e| tick < e.until)
    }

    fn apply(&mut self, actor: u32, seat: usize, tick: u64, buff: RiverBuff) -> ObjectiveEvent {
        let prior = self.current(seat, tick);
        let effect = RiverEffect {
            instance: FIRST_RIVER_INSTANCE + self.next,
            buff,
            until: tick + buff.duration(),
        };
        self.next += 1;
        self.active[seat] = Some(match prior {
            Some(active) if active.buff == buff => RiverEffect {
                until: effect.until,
                ..active
            },
            _ => effect,
        });
        let cancel = prior.filter(|old| old.buff != buff).map(|old| old.instance);
        ObjectiveEvent::RiverEffect {
            actor,
            effect,
            cancel,
        }
    }

    pub(super) fn advance(
        &mut self,
        actor: u32,
        seat: usize,
        tick: u64,
        pos: Position,
        events: &mut Vec<Event>,
    ) -> Option<Position> {
        let side = RiverSide::at(pos);
        if self
            .current(seat, tick)
            .is_some_and(|e| e.buff == RiverBuff::CombatLockout)
        {
            return None;
        }
        let (flow, inside) = side.channel(pos);
        if inside && tick.is_multiple_of(CHECK_INTERVAL) {
            events.push(self.apply(actor, seat, tick, RiverBuff::Bonus(side)).into());
        }
        let RiverBuff::Bonus(active) = self.current(seat, tick)?.buff else {
            return None;
        };
        // The last half-second application expires naturally outside the
        // zone. A hit explicitly cancels it instead (#8410..8414).
        Some(if active == side {
            flow
        } else {
            active.channel(pos).0
        })
    }
}

impl Room<'_> {
    pub fn river_effect(&self, actor: u32) -> Option<RiverEffect> {
        let river = self.map_5v5.as_ref()?.river.as_ref()?;
        river.current(actor.checked_sub(1)? as usize, self.tick)
    }

    /// All 418 negative hero impacts in c65272bb have a preceding
    /// five-second lock. Outgoing damage still affects Homeguard separately.
    pub(crate) fn river_hit(&mut self, actor: u32) -> Option<ObjectiveEvent> {
        let tick = self.tick;
        let map = self.map_5v5.as_mut()?;
        let river = map.river.as_mut()?;
        let seat = actor.checked_sub(1)? as usize;
        map.heroes.get_mut(seat)?.river_bonus_speed = 0.;
        Some(river.apply(actor, seat, tick, RiverBuff::CombatLockout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CombatEvent, DamageSchool, ImpactEffect, World};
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
        world
    }

    #[test]
    fn both_lane_mouths_and_the_north_shop_agree_with_signed_checkpoints() {
        // c65272bb #9333, #9362, #12220, #19108, #37661 and #37705.
        for (x, y, expected) in [
            (-1.9, -56.2, -1.),
            (3.9, -55.5, -1.),
            (2., 57.3, 1.),
            (1.6, 58.1, 1.),
            (-4., 58.1, 1.),
            (13.12, 35.72, 1.),
        ] {
            let pos = Position { x, y };
            let side = RiverSide::at(pos);
            assert_eq!(side.direction(), expected);
            assert!(side.channel(pos).1);
        }
        for (x, y) in [
            (0.99, 0.33),
            (3.78, 0.73),
            (-4.74, 1.55),
            (16.43, -31.74),
            (-15.67, 32.24),
        ] {
            let pos = Position { x, y };
            assert!(!RiverSide::at(pos).channel(pos).1);
        }
    }

    #[test]
    fn pulse_refreshes_keep_the_first_id_and_leave_naturally_after_ten_ticks() {
        let mut river = River::default();
        let mut events = Vec::new();
        let p = Position { x: 2., y: 57.3 };
        assert!(river.advance(1, 0, 600, p, &mut events).is_some());
        assert!(river.advance(1, 0, 606, p, &mut events).is_some());
        let [
            Event::Objective(ObjectiveEvent::RiverEffect { effect: first, .. }),
            Event::Objective(ObjectiveEvent::RiverEffect { effect: second, .. }),
        ] = events.as_slice()
        else {
            panic!("expected two pulses");
        };
        assert_ne!(first.instance, second.instance);
        assert_eq!(river.current(0, 610).unwrap().instance, first.instance);
        let dry = Position { x: 40., y: 57. };
        assert!(river.advance(1, 0, 615, dry, &mut events).is_some());
        assert!(river.advance(1, 0, 616, dry, &mut events).is_none());
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn a_hit_precedes_damage_cancels_the_first_bonus_and_refreshes_only_the_victim() {
        let mut world = rise(true);
        let point = Position { x: 2., y: 57.3 };
        for i in [0, 5] {
            world.entities.set_position(i, point);
        }
        let baseline = world.actor_move_speed_snapshot(0);
        world.tick = 600;
        world.advance_5v5(&mut Vec::new());
        let first = world.river_effect(1).unwrap().instance;
        let active = world.actor_move_speed_snapshot(0);
        assert_eq!(baseline.flat_bonus, active.flat_bonus);
        assert!(active.effective > baseline.base);
        world.tick = 606;
        world.advance_5v5(&mut Vec::new());
        let mut events = Vec::new();
        let hit = |world: &mut World, events: &mut Vec<Event>| {
            world.apply_damage(
                6,
                1,
                0,
                1.,
                (DamageSchool::True, ImpactEffect::Standard),
                events,
            )
        };
        hit(&mut world, &mut events);
        let at = events
            .iter()
            .position(|e| matches!(e, Event::Combat(CombatEvent::Damage { target: 1, .. })))
            .unwrap();
        assert!(
            matches!(events[at-1],Event::Objective(ObjectiveEvent::RiverEffect{actor:1, effect:RiverEffect{buff:RiverBuff::CombatLockout,until:706,..},cancel:Some(id)})if id==first)
        );
        let lock = world.river_effect(1).unwrap();
        assert_eq!(world.hero_5v5_status(1).unwrap().river_bonus_speed, 0.);
        assert!(world.hero_5v5_status(6).unwrap().river_bonus_speed > 0.);
        world.tick = 614;
        hit(&mut world, &mut events);
        assert_eq!(
            world.river_effect(1),
            Some(RiverEffect { until: 714, ..lock })
        );
        world.tick = 708;
        world.advance_5v5(&mut Vec::new());
        assert_eq!(world.hero_5v5_status(1).unwrap().river_bonus_speed, 0.);
        world.tick = 714;
        world.advance_5v5(&mut Vec::new());
        assert!(matches!(
            world.river_effect(1).unwrap().buff,
            RiverBuff::Bonus(RiverSide::North)
        ));
        let mut other = rise(false);
        assert!(other.river_hit(1).is_none());
    }
}
