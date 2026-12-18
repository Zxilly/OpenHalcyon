//! Sovereign's Rise lane combat. Both CE asset sets store the hero,
//! structure and minion attack values separately on the four lane units.
use crate::ecs::rules::Layout;
use crate::{Entity, Event, Kind, ObjectiveEvent, Room, TICK_HZ};
use halcyon_data::EntityTemplate;
use serde::{Deserialize, Serialize};

pub const CAPTAIN_AURA_TICKS: u64 = 24;
// 043E/043F carry a 32-bit instance. Charging each pulse to the 16-bit
// actor allocator would run through the slot-independent IDs in a long match.
const CAPTAIN_INSTANCE_BASE: u32 = 0x50_0000;
const CAPTAIN_PULSE_TICKS: u64 = TICK_HZ;
// Approximation from c65272bb checkpoint distances (up to 13.4 units).
const CAPTAIN_RADIUS: f32 = 14.;
const CAPTAIN_BONUS: f32 = 1.2;
const FRONTLINE_DEFENSE: f32 = 80.;

// Standard_5v5_MinionSettings +0x10..0x1c. As in ARAL, accrue
// full intervals after the delay, locking each minion's level at birth.
pub const MAX_LEVEL: u8 = 12;
pub(crate) fn lane_level(tick: u64) -> u8 {
    const DELAY: u64 = 240 * TICK_HZ;
    const STEP: u64 = 120 * TICK_HZ;
    (1 + tick.saturating_sub(DELAY) / STEP).min(u64::from(MAX_LEVEL)) as u8
}

// CFF unit entries +0x108 (structure) and +0x180 (lane peer).
// Both clients have the same stats for the three ranged templates.
pub fn ranged_weapon(kind: Kind, level: u8) -> Option<f32> {
    let extra = f32::from(level.saturating_sub(1));
    match kind {
        Kind::Hero => Some(15. + 5. * extra),
        Kind::Tower | Kind::Armory | Kind::Crystal => Some(25. + 5. * extra),
        Kind::Minion => Some(50. + 8.1818 * extra),
        _ => None,
    }
}

pub(crate) fn lane_template(entity: &Entity) -> Option<EntityTemplate> {
    if entity.kind != Kind::Minion || entity.owner.is_some() {
        return None;
    }
    EntityTemplate::from_raw(entity.type_id).filter(|template| template.is_solo_lane_minion())
}

/// The same unmodified value goes into 040D and the damage calculation.
/// 217 increases damage without changing the projectile's raw operand.
pub fn weapon(source: &Entity, target: &Entity, level: u8) -> Option<f32> {
    let melee = lane_template(source)? == EntityTemplate::MinionMelee5v5;
    if target.kind == Kind::Hero {
        return Some(source.weapon_power());
    }
    if target.kind == Kind::Minion {
        lane_template(target)?;
    }
    if !melee {
        return ranged_weapon(target.kind, level);
    }
    let extra = f32::from(level.saturating_sub(1));
    match target.kind {
        Kind::Minion => Some(35. + 5. * extra),
        Kind::Tower | Kind::Armory | Kind::Crystal => Some(20. + 4. * extra),
        _ => None,
    }
}

pub(crate) fn minion_defense(target: &Entity) -> f32 {
    match lane_template(target) {
        Some(
            EntityTemplate::MinionMelee5v5
            | EntityTemplate::MinionSiege5v5
            | EntityTemplate::MinionCaptain5v5,
        ) => FRONTLINE_DEFENSE,
        _ => 0.,
    }
}

// The outer-turret 041E values below are the unstacked observations from
// c65272bb. No captain or inner-turret impacts were recorded there.
pub(crate) fn outer_turret_damage(source: &Entity, target: &Entity) -> Option<f32> {
    if source.kind != Kind::Tower || source.type_id != EntityTemplate::OuterTurret5v5.as_raw() {
        return None;
    }
    let base = match lane_template(target)? {
        EntityTemplate::MinionRange5v5 => 380.,
        EntityTemplate::MinionMelee5v5 => 300.2611,
        EntityTemplate::MinionSiege5v5 => 250.35562,
        _ => return None,
    };
    const OUTER_TURRET_WEAPON: f32 = 190.;
    Some(base * (source.weapon_power() / OUTER_TURRET_WEAPON))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptainEffect {
    pub instance: u32,
    pub source: u32,
    pub started: u64,
}

impl CaptainEffect {
    pub fn remaining(self, tick: u64) -> u64 {
        CAPTAIN_AURA_TICKS.saturating_sub(tick.saturating_sub(self.started))
    }
}

impl Room<'_> {
    pub fn captain_effects(&self, id: u32) -> (Option<CaptainEffect>, Option<CaptainEffect>) {
        let Some(index) = self.index(id).filter(|&i| self.entities.hp(i) > 0.) else {
            return (None, None);
        };
        let state = self.entities.status(index);
        (
            state.captain,
            state.inspired.filter(|a| a.remaining(self.tick) > 0),
        )
    }

    pub(crate) fn captain_multiplier(&self, index: usize) -> f32 {
        if self.inspired(index) {
            CAPTAIN_BONUS
        } else {
            1.
        }
    }

    pub(crate) fn inspired(&self, index: usize) -> bool {
        self.entities
            .status(index)
            .inspired
            .is_some_and(|a| a.remaining(self.tick) > 0)
    }

    pub(crate) fn advance_captains(&mut self, events: &mut Vec<Event>) {
        if !matches!(self.layout, Layout::SoloMid { .. }) {
            return;
        }
        let tick = self.tick;
        for i in 0..self.entities.len() {
            if self.entities[i].type_id != EntityTemplate::MinionCaptain5v5.as_raw()
                || self.entities.hp(i) <= 0.
                || lane_template(&self.entities[i]).is_none()
            {
                continue;
            }
            let source = self.entities[i].id;
            let Some(passive) = self.entities.status(i).captain else {
                let effect = self.new_captain_effect(source);
                self.entities.status_mut(i).captain = Some(effect);
                events.push(
                    ObjectiveEvent::CaptainEffect {
                        actor: source,
                        effect,
                    }
                    .into(),
                );
                continue;
            };
            if tick == passive.started
                || !(tick - passive.started).is_multiple_of(CAPTAIN_PULSE_TICKS)
            {
                continue;
            }
            let position = self.entities.position(i);
            let team = self.entities[i].team;
            for j in 0..self.entities.len() {
                let actor = &self.entities[j];
                if i == j
                    || actor.team != team
                    || self.entities.hp(j) <= 0.
                    || lane_template(actor).is_none()
                    || self.entities.position(j).dist(position) > CAPTAIN_RADIUS
                {
                    continue;
                }
                let actor = actor.id;
                let effect = self.new_captain_effect(source);
                self.entities.status_mut(j).inspired = Some(effect);
                events.push(ObjectiveEvent::CaptainEffect { actor, effect }.into());
            }
        }
    }

    fn new_captain_effect(&mut self, source: u32) -> CaptainEffect {
        let instance = CAPTAIN_INSTANCE_BASE + self.state.captain_instances;
        self.state.captain_instances += 1;
        CaptainEffect {
            instance,
            source,
            started: self.tick,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CombatEvent, Command, Position, World};

    fn spawn(world: &mut World, template: u16, team: u8, x: f32) -> u32 {
        let slot = world.stats.iter().position(|s| s.id == template).unwrap();
        let kind = if template == EntityTemplate::OuterTurret5v5.as_raw() {
            Kind::Tower
        } else {
            Kind::Minion
        };
        world.spawn(team, kind, slot, Position { x, y: 0. }, false)
    }

    #[test]
    fn rise_lane_growth_is_fixed_at_birth_for_all_four_templates() {
        assert_eq!(lane_level(360 * TICK_HZ - 1), 1);
        assert_eq!(lane_level(360 * TICK_HZ), 2);
        assert_eq!(lane_level(480 * TICK_HZ - 1), 2);
        assert_eq!(lane_level(480 * TICK_HZ), 3);
        assert_eq!(lane_level(1560 * TICK_HZ - 1), 11);
        assert_eq!(lane_level(1560 * TICK_HZ), 12);
        assert_eq!(lane_level(3600 * TICK_HZ), 12);

        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(2, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        // Unit base and growth at +0xe0/+0xe4 and +0x100/+0x104 in
        // both 102405 and 147219. The two other damage columns are
        // against structures and lane peers at level two.
        for (template, hp, power, structure, lane) in [
            (EntityTemplate::MinionRange5v5, 505., 20., 30., 58.1818),
            (EntityTemplate::MinionMelee5v5, 628., 17., 24., 40.),
            (EntityTemplate::MinionSiege5v5, 1022., 20., 30., 58.1818),
            (EntityTemplate::MinionCaptain5v5, 1119., 20., 30., 58.1818),
        ] {
            let stats = *world
                .stats
                .iter()
                .find(|s| s.id == template.as_raw())
                .unwrap();
            let first = world.entities.len();
            for (team, time) in [(0, 360), (1, 480)] {
                world.tick = time * TICK_HZ;
                world.spawn_lane_minion(team, stats, world.layout.wave(team, 0), &mut Vec::new());
            }
            let actor = &world.entities[first];
            let tower = world
                .entities
                .iter()
                .find(|e| e.kind == Kind::Tower)
                .unwrap();
            assert_eq!(world.entities.level(first), 2);
            assert_eq!(world.entities.level(first + 1), 3);
            assert_eq!(world.entities.hp(first), hp);
            assert_eq!(weapon(actor, &world.entities[1], 2), Some(power));
            assert_eq!(weapon(actor, tower, 2), Some(structure));
            let peer = &world.entities[first + 1];
            assert!((weapon(actor, peer, 2).unwrap() - lane).abs() < 0.0001);
        }
    }

    #[test]
    fn rise_shoulder_allows_marching_and_reacquiring_an_enemy() {
        let data = halcyon_data::GameData::builtin();
        let mut room = World::from_data(2, 10, data).unwrap();
        room.use_sovereigns_rise_5v5(Some(data)).unwrap();
        room.tick = 120 * TICK_HZ;
        room.first_wave = u64::MAX;
        // A diverted minion in the ten-player test stopped near this bend.
        // The F002 mesh continues beyond the approximate lane corridor.
        let p = Position { x: -20.6, y: -53.1 };
        let here = room
            .native_navigation
            .as_ref()
            .unwrap()
            .project_within(p, 1.)
            .unwrap();
        let id = spawn(
            &mut room,
            EntityTemplate::MinionMelee5v5.as_raw(),
            1,
            here.x,
        );
        let i = room.index(id).unwrap();
        room.entities.set_position(i, here);
        room.entities.set_solo_side(i, -1);
        room.entities.navigation_mut(i).solo_route_index = 26;
        let goal = room.layout.objective(0);
        room.entities.set_order(i, crate::Command::MoveTo(goal));
        for _ in 0..3 * TICK_HZ {
            room.nav_budget = 6;
            room.walk(i, goal, &mut Vec::new());
            room.tick += 1;
        }
        let end = room.entities.position(i);
        assert!(end.dist(here) > 3., "stalled at {end:?} near {here:?}");
        room.entities.set_position(i, here);
        // Do not let the nearby outer turret take precedence over the peer.
        for tower in 0..room.entities.len() {
            if room.entities[tower].kind == Kind::Tower {
                room.entities.set_hp(tower, 0.);
            }
        }
        let opponent = spawn(&mut room, EntityTemplate::MinionMelee5v5.as_raw(), 0, -20.5);
        room.entities.set_position(
            room.index(opponent).unwrap(),
            Position { x: -20.5, y: -55. },
        );
        assert_eq!(room.choose_target(i), room.index(opponent));
    }

    #[test]
    fn rise_lane_impacts_match_recorded_source_target_and_captain_states() {
        let mut count = 0;
        for row in include_str!("fixtures/rise_impacts.tsv").lines().skip(1) {
            let [_, source, target, aura, bits]: [&str; 5] = row
                .split_whitespace()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            let expected = -f32::from_bits(u32::from_str_radix(bits, 16).unwrap());
            let mut room = World::new(5, 10);
            room.use_solo_mid_lane().unwrap();
            room.tick = 60 * TICK_HZ;
            room.first_wave = u64::MAX;
            let src = spawn(&mut room, source.parse().unwrap(), 0, -0.8);
            let dst = spawn(&mut room, target.parse().unwrap(), 1, 0.);
            let i = room.index(src).unwrap();
            let j = room.index(dst).unwrap();
            let buff = CaptainEffect {
                source: src,
                instance: 1,
                started: room.tick,
            };
            match aura {
                "source" => room.entities.status_mut(i).inspired = Some(buff),
                "target" => room.entities.status_mut(j).inspired = Some(buff),
                "normal" => {}
                _ => unreachable!(),
            }
            room.order(i, Command::Attack(dst)).unwrap();
            let actual = (0..2 * TICK_HZ)
                .find_map(|_| {
                    room.step().into_iter().find_map(|event| match event {
                        Event::Combat(CombatEvent::Damage {
                            source,
                            target,
                            amount,
                            ..
                        }) if source == src && target == dst => Some(amount),
                        _ => None,
                    })
                })
                .unwrap_or_else(|| panic!("missing {row}"));
            assert!(
                (actual - expected).abs() < 0.0001,
                "{row}: got {actual}, expected {expected}"
            );
            count += 1;
        }
        assert_eq!(count, 26);
    }

    #[test]
    fn captain_aura_reaches_nearby_allies_and_expires_without_the_source() {
        let mut room = World::new(2, 10);
        room.use_solo_mid_lane().unwrap();
        let captain = spawn(&mut room, EntityTemplate::MinionCaptain5v5.as_raw(), 0, 0.);
        let ally = spawn(&mut room, EntityTemplate::MinionRange5v5.as_raw(), 0, 2.);
        let enemy = spawn(&mut room, EntityTemplate::MinionMelee5v5.as_raw(), 1, 1.);
        let far = spawn(&mut room, EntityTemplate::MinionSiege5v5.as_raw(), 0, 20.);
        let next_actor = room.next_id;
        let mut events = Vec::new();
        room.advance_captains(&mut events);
        assert!(room.captain_effects(captain).0.is_some());
        assert!(room.captain_effects(ally).1.is_none());
        room.tick += TICK_HZ;
        room.advance_captains(&mut events);
        for id in [captain, enemy, far] {
            assert!(room.captain_effects(id).1.is_none());
        }
        let first = room.captain_effects(ally).1.unwrap();
        assert_eq!(first.source, captain);
        room.tick += TICK_HZ;
        room.advance_captains(&mut events);
        assert_eq!(room.next_id, next_actor);
        assert_ne!(
            first.instance,
            room.captain_effects(ally).1.unwrap().instance
        );
        let i = room.index(captain).unwrap();
        room.entities.set_hp(i, 0.);
        room.tick += CAPTAIN_AURA_TICKS - 1;
        room.advance_captains(&mut events);
        assert!(room.captain_effects(ally).1.is_some());
        room.tick += 1;
        assert!(room.captain_effects(ally).1.is_none());
    }
}
