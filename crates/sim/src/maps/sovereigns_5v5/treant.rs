//! Solo c65272bb #26137, #38325 and #40772. The point is frozen at
//! cast time. The field does not chase the hero while it is arming.

use super::{
    DamageSchool, EntityTemplate, Event, ImpactEffect, Kind, Position, Room, Serialize, TICK_HZ,
};
use crate::ecs::world::basic_attack_collision_radius;
use crate::heroes::engine::HeroKitContext;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct TreantRoot {
    pub owner: u32,
    pub target: u32,
    pub target_team: u8,
    pub cast_tick: u64,
    pub origin: Position,
    pub point: Position,
}

impl TreantRoot {
    // #26256 -> #26686 and #40955 -> #41333: the untimed marker has
    // 1.53 s left at the checkpoint about 270 ms after declaration.
    pub const FIELD_TICKS: u64 = 18 * TICK_HZ / 10;
    const WINDUP: u64 = TICK_HZ / 2;
    const IMMOBILIZE: u64 = 25 * TICK_HZ / 10;

    pub fn birth(self) -> u64 {
        self.cast_tick + Self::WINDUP
    }

    pub fn impact(self) -> u64 {
        self.birth() + Self::FIELD_TICKS
    }
}

impl Room<'_> {
    pub fn treant_roots(&self) -> &[TreantRoot] {
        self.map_5v5.as_ref().map_or(&[], |map| &map.treant_roots)
    }

    /// Both opening casts follow a surviving Healing Treant's first
    /// close basic hit. A single repeat does not establish a cooldown.
    pub(crate) fn try_treant_root(&mut self, camp: usize, target: u32) {
        let owner = &self.entities[camp];
        if owner.type_id != EntityTemplate::HealingTreant.as_raw() || !self.is_solo_rise() {
            return;
        }
        let Some(hero) = self.index(target) else {
            return;
        };
        let origin = self.entities.position(camp);
        let point = self.entities.position(hero);
        if self.entities[hero].kind != Kind::Hero
            || self.entities.hp(hero) <= 0.
            || origin.dist(point) > owner.stats.range
        {
            return;
        }
        let root = TreantRoot {
            owner: owner.id,
            target,
            target_team: self.entities[hero].team,
            cast_tick: self.tick,
            origin,
            point,
        };
        if let Some(map) = self.map_5v5.as_mut()
            && map
                .neutral_homes
                .get(&root.owner)
                .is_some_and(|h| !h.resetting)
            && !map.treant_roots.iter().any(|r| r.owner == root.owner)
        {
            map.treant_roots.push(root);
        }
    }

    pub(super) fn advance_treant_roots(&mut self, events: &mut Vec<Event>) {
        if self.treant_roots().is_empty() {
            return;
        }
        let mut roots = std::mem::take(&mut self.map_5v5.as_mut().unwrap().treant_roots);
        roots.retain(|&root| {
            let Some(camp) = self.index(root.owner) else {
                return false;
            };
            if self.entities.hp(camp) <= 0. {
                return false;
            }
            if self.tick < root.impact() {
                return true;
            }
            self.resolve_treant_root(camp, root, events);
            false
        });
        self.map_5v5.as_mut().unwrap().treant_roots = roots;
    }

    fn resolve_treant_root(&mut self, camp: usize, root: TreantRoot, events: &mut Vec<Event>) {
        let Some(hero) = self.index(root.target) else {
            return;
        };
        let victim = &self.entities[hero];
        // Only the original hero overlapping the frozen point is witnessed.
        // No measured radius for bystanders.
        if self.entities.hp(hero) <= 0.
            || self.is_untargetable(hero)
            || self.entities.position(hero).dist(root.point) > basic_attack_collision_radius(victim)
        {
            return;
        }
        let caster = &self.entities[camp];
        // #27361 / #39077 / #42149: 31 against 35 armor and 23.637
        // shield. The common damage pipeline applies Solo assistance.
        let defense = (victim.stats.armor + victim.stats.shield) * 0.5;
        let amount = crate::items::shop::mitigated(caster.stats.weapon, defense, 0.);
        self.apply_damage(
            root.owner,
            caster.team,
            hero,
            amount,
            (DamageSchool::Crystal, ImpactEffect::Standard),
            events,
        );
        if self.entities.hp(hero) > 0. {
            HeroKitContext::new(self, events, camp).apply_root_ticks(hero, TreantRoot::IMMOBILIZE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::CAMP_SPAWN_TICK;
    use super::*;
    use crate::{CombatEvent, Command, DamageOrigin, World};
    use halcyon_data::{BotDifficulty, GameData};

    fn camp(solo: bool, hero: usize) -> (World, usize) {
        let mut world = World::new(42, 10);
        world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        world
            .select_hero(hero, "Tony", GameData::builtin())
            .unwrap();
        world
            .use_sovereigns_rise_5v5(Some(GameData::builtin()))
            .unwrap();
        world.set_bot_difficulty(Some(BotDifficulty::VeryEasy));
        if solo {
            world.configure_solo_rise_owner(0);
        }
        world.tick = CAMP_SPAWN_TICK;
        world.advance_5v5(&mut Vec::new());
        let index = world
            .entities
            .iter()
            .position(|e| e.type_id == EntityTemplate::HealingTreant.as_raw())
            .unwrap();
        let origin = world.entities.position(index);
        world.entities.set_position(
            hero,
            Position {
                x: origin.x + 1.8,
                ..origin
            },
        );
        world.entities[hero].stats.armor = 35.;
        world.entities[hero].stats.shield = 23.637;
        (world, index)
    }

    fn hit(world: &mut World, index: usize, hero: usize) {
        world.hurt_basic(
            world.entities[hero].id,
            world.entities[hero].team,
            index,
            45.55,
            DamageSchool::Weapon,
            &mut Vec::new(),
        );
    }

    #[test]
    fn treant_root_matches_both_solo_sides_and_expires_once() {
        for (hero, expected) in [(0, 11.98591), (5, 23.97182)] {
            let (mut world, index) = camp(true, hero);
            hit(&mut world, index, hero);
            let root = world.treant_roots()[0];
            assert_eq!(
                (root.cast_tick, root.birth(), root.impact()),
                (world.tick, world.tick + 10, world.tick + 46)
            );
            let mut events = Vec::new();
            world.tick = root.impact() - 1;
            hit(&mut world, index, hero);
            world.advance_treant_roots(&mut events);
            assert!(events.is_empty());
            assert_eq!(world.treant_roots().len(), 1);
            world.tick += 1;
            world.advance_treant_roots(&mut events);
            world.advance_treant_roots(&mut events);
            let status = world.entities.status(hero);
            assert_eq!(
                (status.root.source(), status.root.until()),
                (Some(root.owner), world.tick + 50)
            );
            let hits: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::Combat(CombatEvent::Damage {
                        target,
                        amount,
                        presentation: Some(p),
                        ..
                    }) if *target == root.target
                        && p.origin == DamageOrigin::Ability
                        && p.school == DamageSchool::Crystal
                        && p.source_kind == Some(Kind::Neutral) =>
                    {
                        Some(*amount)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(hits.len(), 1);
            assert!((hits[0] - expected).abs() < 1e-4, "{hits:?}");
            assert!(world.treant_roots().is_empty());
        }
    }

    #[test]
    fn treant_root_requires_opening_close_contact_and_a_surviving_camp() {
        let (mut other, index) = camp(false, 0);
        hit(&mut other, index, 0);
        assert!(other.treant_roots().is_empty());
        let (mut world, index) = camp(true, 0);
        let point = world.entities.position(0);
        let id = world.entities[0].id;
        world.hurt(id, 0, index, 10., DamageSchool::Crystal, &mut Vec::new());
        assert!(world.treant_roots().is_empty());
        world.entities.set_order(index, Command::Stop);
        world.entities.set_position(0, Position::default());
        hit(&mut world, index, 0);
        assert!(world.treant_roots().is_empty());
        world.entities.set_order(index, Command::Stop);
        world.entities.set_position(0, point);
        world.entities.set_hp(index, 1.);
        hit(&mut world, index, 0);
        assert!(world.treant_roots().is_empty());
    }

    #[test]
    fn treant_root_is_retired_during_the_lethal_attack() {
        let (mut world, index) = camp(true, 0);
        hit(&mut world, index, 0);
        let root = world.treant_roots()[0];
        world.tick = root.birth();
        world.entities.set_hp(index, 1.);
        hit(&mut world, index, 0);
        assert!(world.treant_roots().is_empty());
        world.tick = root.impact();
        let mut events = Vec::new();
        world.advance_treant_roots(&mut events);
        assert!(events.is_empty());
    }

    #[test]
    fn treant_root_does_not_follow_the_target_or_outlive_its_owner() {
        for kill in [false, true] {
            let (mut world, index) = camp(true, 0);
            hit(&mut world, index, 0);
            let root = world.treant_roots()[0];
            if kill {
                world.entities.set_hp(index, 0.);
                world.tick = root.birth();
            } else {
                world.entities.set_position(0, Position::default());
                world.tick = root.impact();
            }
            let mut events = Vec::new();
            world.advance_treant_roots(&mut events);
            assert!(events.is_empty());
            assert!(world.treant_roots().is_empty());
            assert_eq!(world.entities.status(0).root.source(), None);
        }
    }
}
