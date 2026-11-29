//! Idris B for the hosted lane. Local evidence and assumptions are documented in idris.md.

use crate::Event;
use crate::HeroAbilityEvent;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::Status;
use crate::ecs::score::DamageSchool;
use serde::Serialize;

/// Idris has zero native mana. This project's stamina pool recharges lazily at 4 units/s.
pub(crate) fn stamina(status: &Status, tick: u64) -> f32 {
    let recovery = tick.saturating_sub(status.stamina_spent_at) as f32 * 4. / TICK_HZ as f32;
    100. - (status.stamina_spent - recovery).max(0.)
}

#[derive(bevy_ecs::prelude::Component, Clone, Debug, Serialize)]
pub(crate) struct Chakram {
    projectile: crate::ProjectileId,
    source: u32,
    team: u8,
    position: Position,
    aim: Position,
    #[serde(skip_serializing_if = "Option::is_none")]
    native: Option<(u32, u64)>,
    returning: bool,
    hit: Vec<u32>,
    damage: f32,
    stamina_refund: Option<f32>,
}

impl Chakram {
    pub(crate) fn intersects_wave(
        &self,
        team: u8,
        start: Position,
        end: Position,
        radius: f32,
    ) -> bool {
        self.team != team && crate::combat::line_distance(self.position, start, end) <= radius
    }

    pub(crate) fn end_event(&self, reason: crate::ProjectileEnd) -> Event {
        crate::CombatEvent::ProjectileEnded {
            projectile: self.projectile,
            source: self.source,
            target: None,
            position: Some(self.position),
            reason,
        }
        .into()
    }

    pub(crate) fn arm_native(&mut self, id: u32, due: u64) {
        self.native = Some((id, due));
    }
    pub fn new(
        projectile: crate::ProjectileId,
        source: u32,
        team: u8,
        position: Position,
        aim: Position,
        damage: f32,
        stamina_refund: Option<f32>,
    ) -> Self {
        Self {
            projectile,
            source,
            team,
            position,
            aim,
            native: None,
            returning: false,
            hit: Vec::new(),
            damage,
            stamina_refund,
        }
    }
}

impl crate::combat::persistent_spells::TimedSpell for Chakram {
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
    fn advance(&mut self, world: &mut Room<'_>, events: &mut Vec<Event>) -> bool {
        let source = self.source;
        let reason = if world.winner.is_some() {
            crate::ProjectileEnd::MatchEnded
        } else if let Some(owner) = world.index(source).filter(|&i| world.entities.hp(i) > 0.) {
            match world.resolve_projectile(self.projectile, events, |world, events| {
                self.fly(world, owner, events)
            }) {
                Ok(()) => return true,
                Err(reason) => reason,
            }
        } else {
            crate::ProjectileEnd::SourceLost
        };
        events.push(self.end_event(reason));
        false
    }
}

impl Chakram {
    fn fly(
        &mut self,
        world: &mut Room<'_>,
        owner: usize,
        events: &mut Vec<Event>,
    ) -> Result<(), crate::ProjectileEnd> {
        if let Some((id, due)) = self.native {
            if world.tick < due {
                return Ok(());
            }
            if world.tick == due {
                events.push(
                    crate::CombatEvent::AbilityProjectile {
                        projectile: self.projectile,
                        source: self.source,
                        slot: crate::AbilitySlot::B,
                        target: crate::CastTarget::Point(self.aim),
                    }
                    .into(),
                );
                events.push(
                    HeroAbilityEvent::ChakramLaunch {
                        source: self.source,
                        id,
                        origin: self.position,
                        aim: self.aim,
                    }
                    .into(),
                );
            }
        }
        let goal = if self.returning {
            world.entities.position(owner)
        } else {
            self.aim
        };
        let next = self.position.advance(goal, 18. / TICK_HZ as f32);
        if !world.layout.clear(self.position, next) {
            return Err(crate::ProjectileEnd::Obstructed);
        }
        for i in 0..world.entities.len() {
            let target = &world.entities[i];
            let t_pos = world.entities.position(i);
            if world.entities.hp(i) <= 0.
                || target.team == self.team
                || !matches!(target.kind, Kind::Hero | Kind::Minion)
                || self.hit.contains(&target.id)
                || crate::combat::line_distance(t_pos, self.position, next)
                    > 0.75 + target.stats.physiology.map_or(0., |p| p.collision_radius)
                || !world.layout.clear(self.position, t_pos)
            {
                continue;
            }
            self.hit.push(target.id);
            let hero = target.kind == Kind::Hero;
            let (resist, pierce, school) = if self.stamina_refund.is_some() {
                (
                    target.stats.shield,
                    world.entities[owner].item_stats.shield_pierce,
                    DamageSchool::Crystal,
                )
            } else {
                (
                    target.stats.armor,
                    world.entities[owner].item_stats.armor_pierce,
                    DamageSchool::Weapon,
                )
            };
            let damage = crate::items::shop::mitigated(self.damage, resist, pierce);
            world.hurt(self.source, self.team, i, damage, school, events);
            if hero && let Some(refund) = self.stamina_refund {
                let tick = world.state.tick;
                let available = stamina(world.entities.status(owner), tick);
                let status = world.entities.status_mut(owner);
                status.stamina_spent = (100. - available - refund).max(0.);
                status.stamina_spent_at = tick;
            }
        }
        self.position = next;
        if next == goal {
            if self.returning {
                if let Some((id, _)) = self.native {
                    events.push(
                        HeroAbilityEvent::ChakramCatch {
                            source: self.source,
                            id,
                            position: goal,
                        }
                        .into(),
                    );
                }
                return Err(crate::ProjectileEnd::Arrived);
            }
            self.returning = true;
            self.hit.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, HeroAbilityEvent};

    use super::*;
    use crate::AbilitySlot;
    use crate::CastTarget;
    use crate::Command;
    use crate::World;
    fn setup() -> World {
        let mut w = World::new(8, 10);
        w.entities[0].type_id = 273;
        w.entities.set_position(0, Position { x: 28., y: 0. });
        let mut vitals = w.entities.vitals(0);
        vitals.energy = 0.;
        vitals.max_energy = 0.;
        w.entities.set_vitals(0, vitals);
        w.entities.set_position(1, Position { x: 31., y: 0. });
        w
    }
    fn cast(p: Position) -> Command {
        Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::Point(p),
        }
    }
    #[test]
    fn human_point_cast_hits_once_per_leg_and_uses_stamina_with_zero_mana() {
        let mut w = setup();
        let ability = cast(Position { x: 35., y: 0. });
        assert!(w.command(1, ability).is_err());
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        assert!(w.command(1, cast(Position { x: 40., y: 0. })).is_err());
        assert!(w.command(1, cast(w.entities.position(0))).is_err());
        w.entities.status_mut(0).stamina_spent = 99.;
        assert!(w.command(1, ability).is_err());
        w.entities.status_mut(0).stamina_spent = 0.;
        w.command(1, ability).unwrap();
        w.command(1, Command::Stop).unwrap();
        assert_eq!(stamina(w.entities.status(0), w.tick), 100.);
        w.command(1, ability).unwrap();
        let mut hits = vec![];
        let mut releases = 0;
        for _ in 0..30 {
            for event in w.step() {
                match event {
                    Event::Combat(CombatEvent::Cast {
                        source: 1,
                        slot: AbilitySlot::B,
                        ..
                    }) => {
                        releases += 1;
                        assert_eq!(stamina(w.entities.status(0), w.tick), 90.);
                        assert_eq!(w.entities.energy(0), 0.);
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 2,
                        amount,
                        ..
                    }) => hits.push(amount),
                    _ => {}
                }
            }
        }
        assert_eq!(releases, 1);
        let expected = w.entities[0].weapon_power() * 0.8 * 100. / (100. + w.entities[1].armor());
        assert_eq!(hits, [expected, expected]);
        assert!(w.entities.spells::<Chakram>().next().is_none() && w.command(1, ability).is_err());
    }

    #[test]
    fn aral_chakram_launch_and_catch_follow_one_authoritative_flight() {
        let mut w = World::new(8, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.entities[0].type_id = 273;
        let origin = Position {
            x: -38.417,
            y: 0.785,
        };
        let aim = Position {
            x: -40.8939,
            y: 1.4944,
        };
        w.entities.set_position(0, origin);
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(1, cast(aim)).unwrap();
        let mut release = None;
        let mut launch = None;
        let mut catches = 0;
        for _ in 0..40 {
            for event in w.step() {
                match event {
                    Event::HeroAbility(HeroAbilityEvent::ChakramApplied { source: 1, id }) => {
                        assert!(release.replace((w.tick, id)).is_none());
                    }
                    Event::HeroAbility(HeroAbilityEvent::ChakramLaunch {
                        source: 1,
                        id,
                        origin: p,
                        aim: q,
                    }) => {
                        assert_eq!((p, q), (origin, aim));
                        let (at, buff) = release.unwrap();
                        assert_eq!((w.tick, id), (at + 6, buff + 2));
                        assert!(launch.replace(id).is_none());
                    }
                    Event::HeroAbility(HeroAbilityEvent::ChakramCatch {
                        source: 1,
                        id,
                        position,
                    }) => {
                        assert_eq!(Some(id), launch);
                        assert_eq!(position, origin);
                        catches += 1;
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(catches, 1);
    }

    #[test]
    fn bot_aims_at_visible_enemy_and_wall_or_owner_death_ends_flight() {
        let mut w = setup();
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        assert_eq!(w.decide(0), cast(w.entities.position(1)));
        w.entities.set_position(0, Position { x: 17., y: 3. });
        assert!(w.command(1, cast(Position { x: 24., y: 3. })).is_err());
        w.entities.set_position(0, Position { x: 28., y: 0. });
        w.command(1, cast(Position { x: 35., y: 0. })).unwrap();
        for _ in 0..4 {
            w.step();
        }
        assert_eq!(w.entities.spells::<Chakram>().count(), 1);
        w.entities.set_hp(0, 0.);
        w.entities.set_respawn(0, w.tick + 2);
        w.step();
        assert!(w.entities.spells::<Chakram>().next().is_none());
        w.step();
        assert!(w.entities.hp(0) > 0.);
        assert_eq!(stamina(w.entities.status(0), w.tick), 100.);
    }

    #[test]
    fn return_tracks_a_moving_caster_and_can_hit_a_different_enemy() {
        let mut w = setup();
        w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(1, cast(Position { x: 35., y: 0. })).unwrap();
        let mut outbound = 0;
        for _ in 0..12 {
            outbound += w
                .step()
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::Damage {
                            source: 1,
                            target: 2,
                            ..
                        })
                    )
                })
                .count();
        }
        assert_eq!(outbound, 1);
        assert!(w.entities.spells::<Chakram>().next().unwrap().returning);
        w.entities.set_position(0, Position { x: 28., y: -4. });
        w.entities.set_position(3, Position { x: 31.5, y: -2. });
        let mut back = vec![];
        for _ in 0..12 {
            back.extend(w.step().into_iter().filter_map(|e| {
                if let Event::Combat(CombatEvent::Damage {
                    source: 1, target, ..
                }) = e
                {
                    Some(target)
                } else {
                    None
                }
            }));
        }
        assert_eq!(back, [4]);
        assert!(w.entities.spells::<Chakram>().next().is_none());
    }
}
