//! End a tracked projectile at its actual contact boundary. ARAL 08
//! #21339..60 leaves no gap between the last cancellation and 0410.
use super::super::projectile::EndAt;
use super::{
    Ability, AbilityWireState, Batch, CombatEvent, Event, Message, SimBuffKind, View, World,
};
use halcyon_sim::{ProjectileEnd, ProjectileId};

pub(super) struct Stop {
    source: u32,
    target: Option<u32>,
    recipients: u16,
    message: Message,
}

impl Stop {
    pub(super) fn seat(&self, seat: usize, ready: bool, out: &mut Batch) {
        if ready && self.recipients & (1u16 << seat) != 0 {
            out.push(self.message.clone());
        }
    }

    pub(super) fn observer(&self, view: &View, scene: bool, out: &mut Batch) {
        if scene && view.knows(self.source) && self.target.is_none_or(|id| view.knows(id)) {
            out.push(self.message.clone());
        }
    }
}

/// A flash or a stun may open the shot before damage. The actual
/// projectile identity survives chains, nested hits and absorption.
pub(super) fn contact(event: &Event) -> Option<(ProjectileId, u32)> {
    let (projectile, source) = match event {
        Event::HeroAbility(Ability::VaryaSpearHit {
            projectile, source, ..
        })
        | Event::Combat(CombatEvent::Damage {
            projectile, source, ..
        }) => (*projectile, *source),
        Event::Combat(CombatEvent::BuffApplied { buff, projectile })
            if buff.kind == SimBuffKind::Stun =>
        {
            (*projectile, buff.source)
        }
        _ => return None,
    };
    Some((
        projectile.filter(|id| matches!(id, ProjectileId::Hero(_)))?,
        source,
    ))
}

pub(super) fn take(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[crate::Seat],
    event: &CombatEvent,
) -> Option<Stop> {
    let CombatEvent::ProjectileEnded {
        projectile,
        source,
        target,
        position,
        reason: ProjectileEnd::Arrived,
    } = *event
    else {
        return None;
    };
    let (wire, active) = state.take_shared(projectile, source, EndAt::Contact)?;
    let message = active
        .finish
        .message(world, wire, active.origin, position, target.is_some())?;
    let recipients = active.audience.recipients(seats);
    Some(Stop {
        source,
        target,
        recipients,
        message,
    })
}
