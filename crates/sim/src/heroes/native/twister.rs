use crate::Event;
use crate::HeroAbilityEvent;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::rules::Layout;
use crate::ecs::score::DamageSchool;
use halcyon_data::GameData;
use halcyon_data::{AbilityParameter as P, DamageOperand};
use serde::Serialize;
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Rules {
    damage: Damage<5>,
    distance: [f32; 5],
    duration: [f32; 5],
}
impl Rules {
    pub fn load(d: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = d.ability("Karas", "Ability__Karas__B") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::UppercaseDamage)?,
            distance: ranks(a, P::ForwardDashDistance)?,
            duration: ranks(a, P::ForwardDashTime)?,
        }))
    }
}
#[derive(bevy_ecs::prelude::Component, Clone, Debug, Serialize)]
pub(crate) struct Dash {
    pub source: u32,
    team: u8,
    goal: Position,
    step: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_tick: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    announce: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    landing_tick: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kit_heal: Option<f32>,
    damage: f32,
    pierce: f32,
    hit: Vec<u32>,
}
impl Room<'_> {
    pub(crate) fn begin_twister(&mut self, i: usize, r: usize, point: Position) {
        let rules = self.abilities.twister.as_ref().unwrap();
        let e = &self.entities[i];
        let pos = self.entities.position(i);
        let aral = matches!(self.layout, Layout::Aral { .. });
        let goal = if aral {
            self.dash_goal(
                pos,
                point,
                rules.distance[r],
                crate::DashProjectile::Twister,
            )
        } else {
            pos.advance(point, rules.distance[r])
        };
        let distance = if aral {
            pos.dist(goal)
        } else {
            rules.distance[r]
        };
        self.entities.spawn_spell(Dash {
            source: e.id,
            team: e.team,
            goal,
            start_tick: None,
            announce: aral,
            landing_tick: None,
            kit_heal: None,
            step: distance / (rules.duration[r] * TICK_HZ as f32),
            damage: rules.damage.at(r, e.item_stats.crystal, 0.),
            pierce: e.item_stats.shield_pierce,
            hit: Vec::new(),
        });
    }
}
impl crate::heroes::engine::HeroKitContext<'_, '_> {
    pub(crate) fn launch_twister(
        &mut self,
        aim: Position,
        range: f32,
        duration: f32,
        damage: f32,
        heal_per_hero: f32,
    ) {
        let origin = self.caster_pos();
        let goal = self
            .room
            .dash_goal(origin, aim, range, crate::DashProjectile::Twister);
        if goal == origin || self.room.bulwark_blocks_leap(self.caster, goal) {
            return;
        }
        // ARAL 04 #6410 pays on input. The dash itself starts with
        // projectile 229 two combat pulses later (#6432).
        let start_tick = self
            .room
            .is_aral_lane()
            .then_some(self.tick + super::karas::WINDUP);
        let until = start_tick.unwrap_or(self.tick) + (duration * TICK_HZ as f32).ceil() as u64;
        self.kit_or_insert().forced_move_lock_until = until;
        self.room.entities.spawn_spell(Dash {
            source: self.caster_id(),
            team: self.caster_team(),
            goal,
            start_tick,
            step: origin.dist(goal) / (duration * TICK_HZ as f32),
            announce: true,
            landing_tick: Some(until),
            kit_heal: Some(heal_per_hero),
            damage,
            pierce: 0.,
            hit: Vec::new(),
        });
    }
}
impl Dash {
    fn finish(&self, world: &mut Room<'_>, i: usize) -> bool {
        if !self.announce && self.landing_tick == Some(world.entities.combat_clock(i).dashing_until)
        {
            world.entities.combat_clock_mut(i).dashing_until = 0;
        }
        false
    }
}

impl crate::combat::persistent_spells::TimedSpell for Dash {
    fn expired_before_step(&self, _: u64) -> bool {
        false
    }
    fn begin_impact(&mut self) -> Self {
        let hit = std::mem::take(&mut self.hit);
        Self {
            hit,
            ..self.clone()
        }
    }
    fn advance(
        &mut self,
        _: bevy_ecs::entity::Entity,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let Some(i) = world.index(self.source) else {
            return false;
        };
        let radius = world.entities[i]
            .stats
            .physiology
            .map_or(0., |p| p.collision_radius);
        let s = world.entities.status(i);
        if world.entities.hp(i) <= 0. || s.stun.active(world.tick) || s.root.active(world.tick) {
            return self.finish(world, i);
        }
        if self.start_tick.is_some_and(|tick| tick > world.tick) {
            return true;
        }
        let start = world.entities.position(i);
        let next = start.advance(self.goal, self.step);
        if (!world.is_aral_lane() && !world.spell_motion_clear(start, next))
            || world.bulwark_blocks_leap(i, next)
        {
            return self.finish(world, i);
        }
        if std::mem::take(&mut self.announce) && start != next {
            let height = world
                .dash_height(self.goal)
                .or_else(|| world.ground_height(start))
                .unwrap_or_default();
            let distance = start.dist(self.goal);
            let duration = distance / (self.step * TICK_HZ as f32);
            let speed = distance.hypot(height) / duration;
            // The first step runs on the announcement tick. For the native
            // path without a kit lock, count only the remaining steps.
            let landing = *self
                .landing_tick
                .get_or_insert_with(|| world.tick + (distance / self.step).ceil() as u64 - 1);
            crate::heroes::engine::HeroKitContext::new(world, events, i).emit_motion(
                self.source,
                crate::ForcedMoveKind::Dash,
                start,
                self.goal,
                speed,
                0.,
                duration,
                Some(landing),
            );
            events.push(
                HeroAbilityEvent::DashProjectile {
                    source: self.source,
                    kind: crate::DashProjectile::Twister,
                    origin: start,
                }
                .into(),
            );
            events.push(
                HeroAbilityEvent::TwisterDash {
                    source: self.source,
                    goal: self.goal,
                    speed,
                }
                .into(),
            );
        }
        world.place_spell_actor(i, next, events);
        for j in 0..world.entities.len() {
            let target = &world.entities[j];
            let target_pos = world.entities.position(j);
            if world.entities.hp(j) <= 0.
                || target.team == self.team
                || !matches!(target.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                || self.hit.contains(&target.id)
            {
                continue;
            }
            let reach = if self.kit_heal.is_some() {
                2.2
            } else {
                radius + target.stats.physiology.map_or(0., |p| p.collision_radius)
            };
            if crate::combat::line_distance(target_pos, start, next) > reach
                || !world.spell_motion_clear(next, target_pos)
            {
                continue;
            }
            self.hit.push(target.id);
            if let Some(heal) = self.kit_heal {
                let hero = target.kind == Kind::Hero;
                let mut ctx = crate::heroes::engine::HeroKitContext::new(world, events, i);
                if ctx.room.is_aral_lane() {
                    super::karas::contact(&mut ctx, j, self.damage, 0., 0);
                } else {
                    ctx.deal_damage(j, self.damage, DamageSchool::Crystal, 0., false);
                }
                if hero && heal > 0. {
                    ctx.heal_unit(i, heal);
                }
                continue;
            }
            let amount =
                crate::items::shop::mitigated(self.damage, target.stats.shield, self.pierce);
            world.hurt(
                self.source,
                self.team,
                j,
                amount,
                DamageSchool::Crystal,
                events,
            );
        }
        if next == self.goal {
            return self.finish(world, i);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::HeroAbilityEvent;

    use super::*;
    use crate::AbilitySlot;
    use crate::CastTarget;
    use crate::Command;
    use crate::World;
    #[test]
    fn knockback_interrupts_twister_and_removes_the_native_path() {
        use crate::heroes::engine::HeroKitContext;
        let mut w = World::new(12, 2);
        w.enable_builtin_hero_kits();
        w.entities.set_position(0, Position { x: 24., y: 0. });
        let goal = Position { x: 31., y: 0. };
        let mut events = vec![];
        HeroKitContext::new(&mut w, &mut events, 0).launch_twister(goal, 7., 0.32, 100., 0.);
        w.tick += 1;
        w.advance_spell_family::<Dash>(&mut events);
        assert_ne!(w.entities.position(0).x, 24.);
        HeroKitContext::new(&mut w, &mut events, 1).knockback_with_speed(
            0,
            goal,
            3.,
            0.,
            Some(20.),
        );
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(crate::CombatEvent::ForcedMoveInterrupted { actor, reason: crate::ForcedMoveInterruption::Knockback, .. })
            if *actor == w.entities[0].id)));
        assert!(w.entities.spells::<Dash>().next().is_none());
        assert!(!w.forced_motion_active(0));
        let pushed = w.entities.position(0);
        w.tick += 1;
        w.advance_spell_family::<Dash>(&mut events);
        assert_eq!(w.entities.position(0), pushed);
    }

    #[test]
    fn twister_traverses_the_requested_path_and_hits_each_crossed_body_once() {
        let data = GameData::builtin();
        let mut w = World::from_data(12, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Karas", data).unwrap();
        w.use_aral_lane().unwrap();
        for idx in 0..w.entities.len().min(6) {
            w.entities.set_position(
                idx,
                Position {
                    x: 25. + idx as f32,
                    y: 0.,
                },
            );
            let mut vitals = w.entities.vitals(idx);
            vitals.hp = 1000.;
            vitals.max_hp = 1000.;
            w.entities.set_vitals(idx, vitals);
            w.entities[idx].stats.shield = 0.;
        }
        w.entities.set_position(0, Position::default());
        w.entities.set_position(1, Position { x: 2., y: 0. });
        w.entities.set_position(3, Position { x: 7., y: 0. });
        w.entities.set_position(5, Position { x: 7., y: 1.95 });
        w.entities.set_energy(0, 200.);
        w.entities.set_skill_points(0, 1);
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        let p = Position { x: 7., y: 0. };
        let cmd = |p| Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::Point(p),
        };
        assert_eq!(w.decide(0), cmd(w.entities.position(1)));
        assert!(w.command(1, cmd(Position { x: 7.1, y: 0. })).is_err());
        w.command(1, cmd(p)).unwrap();
        let mut ev = Vec::new();
        w.tick = 5;
        w.advance_cast(0, &mut ev);
        for t in 6..13 {
            w.tick = t;
            w.advance_spell_family::<Dash>(&mut ev);
        }
        assert_eq!(ev.iter().filter(|e| matches!(e,Event::HeroAbility(HeroAbilityEvent::TwisterDash{source:1,goal,speed}) if *goal==p && (*speed-21.875).abs()<0.001)).count(),1);
        assert_eq!(w.entities.position(0), p);
        assert_eq!(w.entities.combat_clock(0).dashing_until, 0);
        assert_eq!(w.entities.energy(0), 140.);
        assert_eq!(w.entities.hp(1), 900.);
        assert_eq!(w.entities.hp(3), 900.);
        assert_eq!(w.entities.hp(5), 1000.);
        assert!(w.entities.spells::<Dash>().next().is_none());
    }
}
