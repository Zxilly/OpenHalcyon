use crate::{CombatEvent, Event, Position, ProjectileEnd, ProjectileId, Room};
use serde::Serialize;

/// State of a targeted shot carried by its cast-ordered ECS entity.
#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct TargetedProjectile {
    pub id: ProjectileId,
    pub target: u32,
    pub flight: Flight,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(super) enum Flight {
    Scheduled,
    Homing { position: Position, step: f32 },
    // Separately ordered bonus damage belongs to the same physical projectile.
    Bonus,
}

impl TargetedProjectile {
    pub fn end(
        self,
        source: u32,
        position: Option<Position>,
        reason: ProjectileEnd,
        events: &mut Vec<Event>,
    ) {
        if !matches!(self.flight, Flight::Bonus) {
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
        if let Flight::Homing { position, step } = &mut self.flight {
            if position.dist(destination) > *step + 1e-5 {
                *position = position.advance(destination, *step);
                return false;
            }
            *position = destination;
        }
        true
    }
}

impl Room<'_> {
    /// Called on natural victory and on host settlement (including surrender
    /// between simulation ticks). Drain only projectile entities, in cast order.
    pub fn finish_projectiles(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(effect) = self.entities.remove_spell::<super::SpellEffect>(|e| {
            e.projectile.is_some() || matches!(e.area, super::Area::HeroWindup { .. })
        }) {
            if let Some(shot) = effect.projectile {
                let position = match shot.flight {
                    Flight::Homing { position, .. } => Some(position),
                    _ => None,
                };
                shot.end(effect.src, position, ProjectileEnd::MatchEnded, &mut events);
            } else {
                effect.cancel_windup(&mut events);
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
        let start = events.len();
        let result = resolve(self, events);
        for event in &mut events[start..] {
            if let Event::Combat(CombatEvent::Damage { projectile, .. }) = event {
                projectile.get_or_insert(id);
            }
        }
        result
    }
}
