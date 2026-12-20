//! Travel stacks for the Fold modes that grant Item_Travel at spawn.
use super::blitz::BlitzVariant;
use crate::ecs::progression::{Contact, ImpactSpan};
use crate::ecs::rules::Layout;
use crate::{Event, Kind, ProgressionEvent, Room, SimBuffKind, TICK_HZ};
use serde::Serialize;

#[cfg(test)]
mod tests;

const TRAVEL_STACK_SPEED: f32 = 1. / 6.;
const TRAVEL_MAX_STACKS: u8 = 3;
const TRAVEL_RECOVERY_DELAY: u64 = 5 * TICK_HZ;

/// ARAL 08 #10932..33 leaves both speed controllers intact. #23331
/// drops Item Travel for a tower. In 00 #35922 even a fully blocked
/// hero contact clears it, before the shell and sight declarations.
pub(crate) fn aral_hit(room: &mut Room<'_>, seat: usize, hit: &Contact, out: &mut ImpactSpan<'_>) {
    if room.is_aral_lane()
        && hit.team != room.entities[seat].team
        && matches!(
            hit.source_index_and_kind(room).1,
            Some(Kind::Hero | Kind::Tower)
        )
    {
        room.interrupt_travel(seat, out.tail());
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Travel {
    travel_stacks: [u8; 6],
    travel_ready_at: [u64; 6],
}

impl Travel {
    pub(crate) fn blitz(variant: BlitzVariant) -> Self {
        Self {
            travel_stacks: [u8::from(variant == BlitzVariant::Standard); 6],
            travel_ready_at: [0; 6],
        }
    }

    pub(crate) fn aral() -> Self {
        Self {
            travel_stacks: [TRAVEL_MAX_STACKS; 6],
            travel_ready_at: [0; 6],
        }
    }

    pub(crate) fn stacks(&self, actor: u32) -> u8 {
        actor
            .checked_sub(1)
            .and_then(|seat| self.travel_stacks.get(seat as usize))
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn speed(&self, actor: u32) -> f32 {
        f32::from(self.stacks(actor)) * TRAVEL_STACK_SPEED
    }

    /// Removing Travel Boots clears the current stacks without a combat
    /// lockout. The item can regain a stack on the next travel tick.
    pub(crate) fn take_for_upgrade(&mut self, seat: usize) -> Option<std::num::NonZeroU8> {
        std::num::NonZeroU8::new(std::mem::take(self.travel_stacks.get_mut(seat)?))
    }
}

impl crate::Purchase {
    pub fn removed_travel_speed(&self) -> f32 {
        self.removed_travel_stacks
            .map_or(0., |n| f32::from(n.get()) * TRAVEL_STACK_SPEED)
    }
}

impl Room<'_> {
    fn travel_mut(&mut self) -> Option<&mut Travel> {
        let state = &mut *self.state;
        match &mut state.layout {
            Layout::Aral { stage, .. } => Some(&mut stage.travel),
            Layout::Blitz {
                variant: BlitzVariant::Standard,
                ..
            } => state.blitz.as_mut().map(|b| &mut b.travel),
            _ => None,
        }
    }

    pub(crate) fn interrupt_travel(&mut self, seat: usize, events: &mut Vec<Event>) {
        let tick = self.tick;
        let Some(state) = self.travel_mut() else {
            return;
        };
        let Some(stacks) = state.travel_stacks.get_mut(seat) else {
            return;
        };
        state.travel_ready_at[seat] = tick + TRAVEL_RECOVERY_DELAY;
        if *stacks > 0 {
            let delta = -f32::from(*stacks) * TRAVEL_STACK_SPEED;
            *stacks = 0;
            let actor = self.entities[seat].id;
            events.push(ProgressionEvent::TravelSpeedChanged { id: actor, delta }.into());
            if !self.is_aral_lane() {
                self.emit_sim_buff_removed(actor, SimBuffKind::TravelSpeed, false, events);
            }
        }
    }

    pub(crate) fn advance_travel(&mut self, events: &mut Vec<Event>) {
        let tick = self.tick;
        if tick % TICK_HZ != TICK_HZ / 2 {
            return;
        }
        // 08 #30936..31160. All three steps occur between 0430 and
        // 0432. Standard Blitz retains its living-actor requirement.
        let aral = self.is_aral_lane();
        let eligible: [bool; 6] =
            std::array::from_fn(|i| i < self.entities.len() && (aral || self.entities.hp(i) > 0.));
        let Some(state) = self.travel_mut() else {
            return;
        };
        let mut updates = [0u8; 6];
        for (seat, stacks) in state.travel_stacks.iter_mut().enumerate() {
            if *stacks < TRAVEL_MAX_STACKS && tick >= state.travel_ready_at[seat] && eligible[seat]
            {
                *stacks += 1;
                updates[seat] = *stacks;
            }
        }
        for (seat, stacks) in updates.into_iter().enumerate().filter(|(_, s)| *s > 0) {
            let actor = self.entities[seat].id;
            events.push(
                ProgressionEvent::TravelSpeedChanged {
                    id: actor,
                    delta: TRAVEL_STACK_SPEED,
                }
                .into(),
            );
            // ARAL keeps its original 273 controller. The native 041C[18]
            // messages remove and recover speed without another buff grant.
            if !self.is_aral_lane() {
                self.emit_sim_buff_applied(
                    crate::ActiveSimBuff {
                        instance: crate::ecs::world::sim_buff_instance(
                            actor,
                            SimBuffKind::TravelSpeed,
                        ),
                        target: actor,
                        source: actor,
                        kind: SimBuffKind::TravelSpeed,
                        remaining_seconds: -1.0,
                        stacks: u32::from(stacks),
                    },
                    events,
                );
            }
        }
    }
}
