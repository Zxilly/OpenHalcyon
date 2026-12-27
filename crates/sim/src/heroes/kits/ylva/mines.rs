//! Binding Mine and Shattered Fang consume one HP each second and twenty
//! on a hero basic attack. Both paths shorten the same trap lifetime.

use crate::ecs::world::{BASIC_ATTACK_WINDUP_TICKS, basic_attack_travel_ticks};
use crate::heroes::engine::{EvalInputs, KitEffect, KitEffectKind, ValueSpec, seconds_to_ticks};
use crate::{Event, HeroAbilityEvent, Kind, Position, Room};
use bevy_ecs::entity::Entity;

impl Room<'_> {
    /// A mine has one HP per second of lifetime. Its hit packet and its
    /// expiration deadline must debit the same number of simulation ticks.
    pub fn ylva_mine_hit_ticks(&self, owner: u32) -> u64 {
        let rank = self.entities.gameplay_index(owner).map_or(1, |i| {
            self.entities.ability_ranks(i)[crate::AbilitySlot::C.idx()].max(1)
        });
        seconds_to_ticks(ValueSpec::var3("TrapDurationLostPerHit", [20.; 3]).resolve(
            self.abilities.hero_kits.as_ref(),
            halcyon_data::EntityTemplate::Ylva.as_raw(),
            super::MINE,
            rank,
            EvalInputs::default(),
        ))
    }

    pub fn skye_locks_mine(&self, index: usize, mine: u32) -> bool {
        self.entities
            .hero_kit(index)
            .is_some_and(|kit| kit.lock_target_id == mine && self.tick < kit.lock_target_until)
    }

    pub fn ylva_mine_actor(&self, child: u64) -> Option<u32> {
        self.entities
            .spells_with_handles::<KitEffect>()
            .find(|(handle, _)| handle.to_bits() == child)?
            .1
            .child?
            .actor
    }

    /// Both command validation and replication use the mine's own point.
    /// The owner can be visible while the armed trap needs true sight.
    pub fn sees_ylva_mine(&self, team: u8, owner_team: u8, point: Position, armed_at: u64) -> bool {
        team == owner_team
            || (self.tick < armed_at && self.sees_position(team, point))
            || self.sees_stealth(team, point)
            || self.has_scout_cam_sight(team, point)
    }

    fn mine_target(&self, i: usize, id: u32, committed: bool) -> Option<(Entity, Position, u32)> {
        let hero = &self.entities[i];
        if !self.is_aral_lane() || hero.kind != Kind::Hero {
            return None;
        }
        self.entities
            .spells_with_handles::<KitEffect>()
            .find_map(|(handle, effect)| {
                let visual = effect.child?;
                if visual.actor != Some(id)
                    || hero.team == effect.team
                    || self.tick < visual.visible_from
                    || self.tick >= visual.until
                {
                    return None;
                }
                let KitEffectKind::TrapZone { armed_at, .. } = effect.kind else {
                    // The fuse and aftermath retain their actor but cannot be hit.
                    return None;
                };
                (committed
                    || self.sees_ylva_mine(hero.team, effect.team, effect.position, armed_at))
                .then_some((handle, effect.position, effect.owner_id))
            })
    }

    pub(crate) fn attackable_ylva_mine(&self, i: usize, id: u32) -> Option<Position> {
        self.mine_target(i, id, false).map(|(_, point, _)| point)
    }

    pub(crate) fn advance_ylva_mine_attack(
        &mut self,
        i: usize,
        id: u32,
        events: &mut Vec<Event>,
    ) -> bool {
        // 07 #37568 starts before arming (#37616). Its hit (#37646)
        // still kills the mine, even though team 1 lacks true sight.
        let clock = self.entities.combat_clock(i);
        let committed = clock.winding.is_some_and(|(_, target)| target == id);
        let Some((handle, point, owner)) = self.mine_target(i, id, committed) else {
            return false;
        };
        let distance = self.entities.position(i).dist(point);
        if distance > self.entity_attack_range(i) {
            self.entities.combat_clock_mut(i).winding = None;
            self.walk(i, point, events);
            return true;
        }
        if self.tick < clock.next_attack || self.entities.status(i).stun.active(self.tick) {
            return true;
        }
        let source = self.entities[i].id;
        let windup = BASIC_ATTACK_WINDUP_TICKS + basic_attack_travel_ticks(distance);
        let Some((release, target)) = clock.winding else {
            let face = clock.next_attack < self.tick;
            self.entities.combat_clock_mut(i).winding = Some((self.tick + windup, id));
            events.push(Event::HeroAbility(HeroAbilityEvent::YlvaMineAttack {
                source,
                mine: id,
                face,
            }));
            return true;
        };
        if target != id {
            self.entities.combat_clock_mut(i).winding = None;
            return true;
        }
        if self.tick < release {
            return true;
        }
        let next =
            (release.saturating_sub(windup) + self.basic_attack_interval(i, 0.)).max(self.tick + 1);
        let clock = self.entities.combat_clock_mut(i);
        clock.winding = None;
        clock.next_attack = next;
        let tick = self.tick;
        let lost = self.ylva_mine_hit_ticks(owner);
        let mut effect = self
            .entities
            .ecs
            .get_mut::<KitEffect>(handle)
            .expect("live mine");
        let KitEffectKind::TrapZone { end_tick, .. } = &mut effect.kind else {
            unreachable!("only a live mine can be attacked")
        };
        let until = end_tick.saturating_sub(lost);
        *end_tick = until;
        let killed = until <= tick;
        if killed {
            self.entities.remove_spell_handle::<KitEffect>(handle);
            self.entities.set_order(i, crate::Command::Stop);
        } else if let Some(visual) = &mut effect.child {
            visual.until = until;
        }
        let skye_lock_ticks =
            (self.entities[i].type_id == halcyon_data::EntityTemplate::Skye.as_raw()).then(|| {
                let mut ctx = super::HeroKitContext::new(self, events, i);
                super::super::mages::skye_mine_lock(&mut ctx, id)
            });
        events.push(Event::HeroAbility(HeroAbilityEvent::YlvaMineHit {
            source,
            mine: id,
            killed,
            skye_lock_ticks,
        }));
        true
    }
}
