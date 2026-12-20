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

use crate::heroes::engine::{HeroKitContext, seconds_to_ticks};
use crate::heroes::kits::shimmer_strike::ShimmerStrike;
use halcyon_data::ability_profiles::IDRIS_POST_ABILITY_SECONDS;

pub(crate) const STAMINA_PAUSE: usize = 0;
pub(crate) const DONT_CATCH: usize = 1;
pub(crate) const POST_ABILITY: usize = 2;
pub(crate) const AFTER_MOVEMENT: usize = 3;
const ATTACK_RECOVERY: f32 = 0.21;

pub(crate) fn after_movement(ctx: &mut HeroKitContext<'_, '_>, seconds: f32) {
    let tick = ctx.tick + seconds_to_ticks(seconds);
    ctx.kit_or_insert().timers[AFTER_MOVEMENT] = tick;
}

pub(crate) fn advance(world: &mut Room<'_>, index: usize) {
    if world
        .entities
        .hero_kit(index)
        .is_some_and(|k| k.timers[AFTER_MOVEMENT] == world.tick)
    {
        let until = world.tick + seconds_to_ticks(IDRIS_POST_ABILITY_SECONDS);
        let k = world.entities.hero_kit_or_insert(index);
        k.timers[POST_ABILITY] = until;
        k.timers[AFTER_MOVEMENT] = 0;
    }
}

impl Room<'_> {
    /// Shared 825 expiry and the attack timer to apply when throwing.
    pub fn idris_post_ability(&self, i: usize) -> Option<(u64, f32)> {
        if self.entities[i].type_id != halcyon_data::EntityTemplate::Idris.as_raw() {
            return None;
        }
        let k = self.entities.hero_kit(i)?;
        let until = k.timers[POST_ABILITY];
        (until > self.tick).then(|| {
            let hero = &self.entities[i];
            let speed = hero.base_attack_speed(self.entities.level(i)).unwrap_or(1.)
                + hero.item_stats.attack_speed
                + self.kit_bonus_stats(i).attack_speed;
            (until, ATTACK_RECOVERY / speed.max(0.01))
        })
    }
}

pub(crate) fn pause(world: &mut Room<'_>, i: usize) {
    let until = world.tick + seconds_to_ticks(2.2);
    world.entities.hero_kit_or_insert(i).timers[STAMINA_PAUSE] = until;
}

pub(crate) fn defer_catch(ctx: &mut HeroKitContext<'_, '_>, duration: f32) {
    let until = ctx.tick + seconds_to_ticks(duration);
    ctx.kit_or_insert().timers[DONT_CATCH] = until;
}

/// Only the minimal World::new simulation without a hero kit uses this pool.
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
    native: Option<u32>,
    launch_at: Option<u64>,
    fallen: Option<Position>,
    primary: bool,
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
}

const RELEASE_TICKS: u64 = 3 * TICK_HZ / 10;
// Short and long taps have the same turnaround. ARAL 00 #64024
// and 08 #33947 both come back to a stationary thrower in ~1.7 s.
const FLIGHT_RANGE: f32 = 11.;
const LEG_SECONDS: f32 = 0.85;
const WIDTH: f32 = 1.1;
const MINION_SCALE: f32 = 0.5;

/// ARAL 00 #43298..43300 and #99023..99029. Each pass marks the
/// victim after the tower response or vampirism, before stamina returns.
pub(crate) fn landed(
    _: &mut Room<'_>,
    _: usize,
    hit: &crate::ecs::progression::Receipt,
    output: &mut crate::ecs::progression::ImpactSpan<'_>,
) {
    if hit.contact.effect == crate::ImpactEffect::IdrisChakram {
        output.tail().push(
            HeroAbilityEvent::ChakramHit {
                source: hit.contact.src,
                target: hit.target,
            }
            .into(),
        );
    }
}

pub(crate) fn throw(
    world: &mut Room<'_>,
    events: &mut Vec<Event>,
    caster: usize,
    aim: Position,
    damage: f32,
    refund: Option<f32>,
    spread: Option<f32>,
) {
    let source = world.entities[caster].id;
    let team = world.entities[caster].team;
    let position = world.entities.position(caster);
    let pending = world.is_aral_lane() || world.hero_kit_enabled();
    let native = world.is_aral_lane().then(|| {
        let id = world.next_id;
        world.next_id += 2;
        events.push(HeroAbilityEvent::ChakramApplied { source, id }.into());
        id + 2
    });
    let angle = spread.unwrap_or_default();
    for (ordinal, degrees) in [0., -angle, angle].into_iter().enumerate() {
        if ordinal != 0 && spread.is_none() {
            break;
        }
        let aim = if ordinal == 0 {
            aim
        } else {
            let dx = aim.x - position.x;
            let dy = aim.y - position.y;
            let (sin, cos) = degrees.to_radians().sin_cos();
            Position {
                x: position.x + dx * cos - dy * sin,
                y: position.y + dx * sin + dy * cos,
            }
        };
        let projectile = if pending {
            world.next_hero_projectile()
        } else {
            world.launch_ability_projectile(
                source,
                crate::AbilitySlot::B,
                crate::CastTarget::Point(aim),
                events,
            )
        };
        let native = native.map(|first| {
            world.next_id += 1;
            first + ordinal as u32
        });
        let launch_at = pending.then_some(world.tick + RELEASE_TICKS);
        world.entities.spawn_spell(Chakram {
            projectile,
            source,
            team,
            position,
            aim,
            native,
            launch_at,
            fallen: None,
            primary: ordinal == 0,
            returning: false,
            hit: Vec::new(),
            damage,
            stamina_refund: refund,
        });
    }
}

fn stamina_target(kind: Kind, template: u16) -> bool {
    use halcyon_data::EntityTemplate::*;
    kind == Kind::Hero
        || matches!(
            halcyon_data::EntityTemplate::from_raw(template),
            Some(
                JungleMinionGoldMiner
                    | JungleMinionCrystalMiner
                    | HfGoldMiner
                    | HfCrystalMiner
                    | KrakenJungle
                    | KrakenCaptured
                    | HfKrakenJungle
                    | HfKrakenCaptured
                    | Ghostwing
                    | BlackclawUncaptured
                    | BlackclawCaptured
            )
        )
}

fn ray(origin: Position, towards: Position) -> Position {
    let scale = FLIGHT_RANGE / origin.dist(towards).max(0.001);
    Position {
        x: origin.x + (towards.x - origin.x) * scale,
        y: origin.y + (towards.y - origin.y) * scale,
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
    fn advance(
        &mut self,
        _: bevy_ecs::entity::Entity,
        world: &mut Room<'_>,
        events: &mut Vec<Event>,
    ) -> bool {
        let source = self.source;
        let reason = if world.winner.is_some() {
            crate::ProjectileEnd::MatchEnded
        } else if let Some(owner) = world.index(source).filter(|&i| {
            world.entities.hp(i) > 0. || world.hero_kit_enabled() && self.launch_at.is_none()
        }) {
            // ARAL 08 #34094: Idris dies 80 ms after launch. 0410 still
            // follows 1.55 s later at his last position.
            if world.entities.hp(owner) <= 0. {
                self.fallen.get_or_insert(world.entities.position(owner));
            }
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
        let kit = world.hero_kit_enabled();
        if let Some(due) = self.launch_at {
            // ARAL 00 #8866: stun before release, payment and no 040F.
            if world.entities.status(owner).stun.active(world.tick) {
                return Err(crate::ProjectileEnd::SourceLost);
            }
            if world.tick < due {
                return Ok(());
            }
            self.launch_at = None;
            events.push(
                crate::CombatEvent::AbilityProjectile {
                    projectile: self.projectile,
                    source: self.source,
                    slot: crate::AbilitySlot::B,
                    target: crate::CastTarget::Point(self.aim),
                }
                .into(),
            );
            if let Some(id) = self.native {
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
            if kit {
                if self.primary {
                    let until = world.tick + seconds_to_ticks(IDRIS_POST_ABILITY_SECONDS);
                    let tick = world.tick;
                    let k = world.entities.hero_kit_or_insert(owner);
                    k.timers[POST_ABILITY] = until;
                    if let Some((_, delay)) = world.idris_post_ability(owner) {
                        world.entities.combat_clock_mut(owner).next_attack =
                            tick + seconds_to_ticks(delay);
                    }
                }
                self.aim = ray(self.position, self.aim);
                return Ok(());
            }
        }
        let goal = if self.returning {
            self.fallen
                .unwrap_or_else(|| world.entities.position(owner))
        } else {
            self.aim
        };
        let speed = if kit { FLIGHT_RANGE / LEG_SECONDS } else { 18. };
        let next = self.position.advance(goal, speed / TICK_HZ as f32);
        if !kit && !world.layout.clear(self.position, next) {
            return Err(crate::ProjectileEnd::Obstructed);
        }
        let width = if kit { WIDTH } else { 0.75 };
        for i in 0..world.entities.len() {
            let target = &world.entities[i];
            let t_pos = world.entities.position(i);
            if world.entities.hp(i) <= 0.
                || target.team == self.team
                || !(matches!(target.kind, Kind::Hero | Kind::Minion)
                    || kit && matches!(target.kind, Kind::Tower | Kind::Neutral))
                || self.hit.contains(&target.id)
                || crate::combat::line_distance(t_pos, self.position, next)
                    > width + target.stats.physiology.map_or(0., |p| p.collision_radius)
                || (!kit && !world.layout.clear(self.position, t_pos))
                || world.is_untargetable(i)
            {
                continue;
            }
            self.hit.push(target.id);
            let grants_stamina = stamina_target(target.kind, target.type_id);
            let scale = if kit && target.kind == Kind::Minion {
                MINION_SCALE
            } else {
                1.
            };
            if kit {
                HeroKitContext::new(world, events, owner).deal_damage_with_effect(
                    i,
                    self.damage * scale,
                    DamageSchool::Crystal,
                    0.,
                    false,
                    crate::ImpactEffect::IdrisChakram,
                );
            } else {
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
            }
            if grants_stamina
                && self.fallen.is_none()
                && let Some(refund) = self.stamina_refund
            {
                if kit {
                    let next = (world.kit_resource_value(owner) + refund)
                        .min(world.kit_resource_max(owner));
                    // ADD is the raw grant even at the cap, just like regen.
                    world.set_kit_resource(owner, next, refund, events);
                } else {
                    let tick = world.state.tick;
                    let available = stamina(world.entities.status(owner), tick);
                    let status = world.entities.status_mut(owner);
                    status.stamina_spent = (100. - available - refund).max(0.);
                    status.stamina_spent_at = tick;
                }
            }
        }
        let last = self.position;
        self.position = next;
        if next == goal {
            if self.returning {
                // Shroudstep / Shimmer Strike can let the returning blade
                // pass through its thrower for another outward leg (#98844).
                if world.entities.hero_kit(owner).is_some_and(|k| {
                    world.tick < k.timers[DONT_CATCH]
                        || matches!(k.shimmer_strike, Some(ShimmerStrike::Attached { .. }))
                }) && last.dist(goal) > 0.001
                {
                    self.aim = ray(last, goal);
                    self.returning = false;
                    self.hit.clear();
                    return Ok(());
                }
                if let Some(id) = self.native {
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
