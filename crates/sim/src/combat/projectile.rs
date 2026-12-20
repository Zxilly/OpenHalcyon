use crate::{CombatEvent, Event, Kind, Position, ProjectileEnd, ProjectileId, Room};
use serde::Serialize;

/// State of a targeted shot carried by its cast-ordered ECS entity.
#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct TargetedProjectile {
    pub id: ProjectileId,
    pub target: u32,
    /// A lane minion may leave the ECS before its released shot lands.
    #[serde(skip)]
    pub npc_source_kind: Option<Kind>,
    pub flight: Flight,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) enum Flight {
    Scheduled,
    /// A launched rocket still bursts when a lane minion dies in flight.
    /// Its ECS handle may have been removed before the scheduled arrival.
    RiseRocket {
        aim: Position,
    },
    Homing {
        position: Position,
        step: f32,
        #[serde(skip_serializing_if = "Option::is_none")]
        charge: Option<super::YlvaCharge>,
    },
    // Separately ordered bonus damage belongs to the same physical projectile.
    Bonus,
}

impl TargetedProjectile {
    pub fn end(
        self,
        room: &mut Room<'_>,
        source: u32,
        position: Option<Position>,
        reason: ProjectileEnd,
        events: &mut Vec<Event>,
    ) {
        if !matches!(self.flight, Flight::Bonus) {
            room.finish_basic_reservation(source, self.target, Some(self.id));
            events.push(
                CombatEvent::ProjectileEnded {
                    projectile: self.id,
                    source,
                    target: Some(self.target),
                    position,
                    reason,
                }
                .into(),
            );
        }
    }

    pub fn advance(&mut self, destination: Position) -> bool {
        if let Flight::Homing { position, step, .. } = &mut self.flight {
            if position.dist(destination) > *step + 1e-5 {
                *position = position.advance(destination, *step);
                return false;
            }
            *position = destination;
        }
        true
    }
}

/// Restore the enclosing impact even if a system unwinds. One nested
/// projectile can temporarily shadow its parent's attribution.
struct ProjectileScope<'a, 'w> {
    room: &'a mut Room<'w>,
    previous: Option<ProjectileId>,
}

impl Drop for ProjectileScope<'_, '_> {
    fn drop(&mut self) {
        self.room.impact_projectile = self.previous;
    }
}

impl Room<'_> {
    /// Called on natural victory and on host settlement (including surrender
    /// between simulation ticks). Drain only projectile entities, in cast order.
    pub fn finish_projectiles(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(effect) = self.entities.remove_spell::<super::SpellEffect>(|e| {
            e.projectile.is_some()
                || matches!(
                    e.area,
                    super::Area::HeroWindup(_) | super::Area::LyraWindup(_)
                )
        }) {
            if let Some(shot) = effect.projectile {
                let position = match shot.flight {
                    Flight::Homing { position, .. } => Some(position),
                    _ => None,
                };
                shot.end(
                    self,
                    effect.src,
                    position,
                    ProjectileEnd::MatchEnded,
                    &mut events,
                );
            } else {
                effect.cancel_windup(self, &mut events);
            }
        }
        while let Some(shot) = self
            .entities
            .remove_spell::<crate::heroes::native::chakram::Chakram>(|_| true)
        {
            events.push(shot.end_event(ProjectileEnd::MatchEnded));
        }
        while let Some(effect) = self
            .entities
            .remove_spell::<crate::heroes::engine::KitEffect>(|e| e.projectile.is_some())
        {
            events.push(
                CombatEvent::ProjectileEnded {
                    projectile: effect.projectile.expect("selected projectile"),
                    source: effect.owner_id,
                    target: None,
                    position: Some(effect.position),
                    reason: ProjectileEnd::MatchEnded,
                }
                .into(),
            );
        }
        events
    }

    pub(crate) fn destroy_projectiles_on_segment(
        &mut self,
        team: u8,
        start: Position,
        end: Position,
        radius: f32,
        events: &mut Vec<Event>,
    ) {
        use crate::heroes::engine::{KitEffect, KitEffectKind};

        let crosses_wave = |position| super::line_distance(position, start, end) <= radius;
        while let Some(effect) = self.entities.remove_spell::<KitEffect>(|effect| {
            effect.team != team
                && effect.projectile.is_some()
                && matches!(
                    effect.kind,
                    KitEffectKind::Projectile { .. }
                        | KitEffectKind::Homing { .. }
                        | KitEffectKind::KestrelGlimmerArrow { .. }
                        | KitEffectKind::PhinnHook { .. }
                )
                && crosses_wave(effect.position)
        }) {
            let target = match effect.kind {
                KitEffectKind::Homing { target, .. } => Some(target),
                _ => None,
            };
            events.push(
                CombatEvent::ProjectileEnded {
                    projectile: effect.projectile.expect("selected launched projectile"),
                    source: effect.owner_id,
                    target,
                    position: Some(effect.position),
                    reason: ProjectileEnd::Obstructed,
                }
                .into(),
            );
        }
        while let Some(effect) = self.entities.remove_spell::<super::SpellEffect>(|effect| {
            effect.team != team
                && effect.projectile.is_some_and(|shot| {
                    matches!(shot.flight,
                    Flight::Homing { position, .. } if crosses_wave(position))
                })
        }) {
            let shot = effect.projectile.expect("selected launched projectile");
            let Flight::Homing { position, .. } = shot.flight else {
                unreachable!("selected homing projectile");
            };
            shot.end(
                self,
                effect.src,
                Some(position),
                ProjectileEnd::Obstructed,
                events,
            );
            while self
                .entities
                .remove_spell::<super::SpellEffect>(|effect| {
                    effect
                        .projectile
                        .is_some_and(|p| p.id == shot.id && matches!(p.flight, Flight::Bonus))
                })
                .is_some()
            {}
        }
        while let Some(chakram) = self
            .entities
            .remove_spell::<crate::heroes::native::chakram::Chakram>(|shot| {
                shot.intersects_wave(team, start, end, radius)
            })
        {
            events.push(chakram.end_event(ProjectileEnd::Obstructed));
        }
    }

    pub(crate) fn launch_ability_projectile(
        &mut self,
        source: u32,
        slot: crate::AbilitySlot,
        target: crate::CastTarget,
        events: &mut Vec<Event>,
    ) -> ProjectileId {
        let projectile = self.next_hero_projectile();
        events.push(
            CombatEvent::AbilityProjectile {
                projectile,
                source,
                slot,
                target,
            }
            .into(),
        );
        projectile
    }

    /// Attribute synchronous damage (including splash and on-hit effects) to the
    /// projectile that caused it. Nested impacts retain their more specific ID.
    pub(crate) fn resolve_projectile<R>(
        &mut self,
        id: ProjectileId,
        events: &mut Vec<Event>,
        resolve: impl FnOnce(&mut Self, &mut Vec<Event>) -> R,
    ) -> R {
        let previous = self.impact_projectile.replace(id);
        let scope = ProjectileScope {
            room: self,
            previous,
        };
        resolve(scope.room, events)
    }
}
