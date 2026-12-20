//! Ability writes at a specific point in combat order. Seats and observers
//! receive the same batch, but each advances its own shield mirror.
use super::{AbilityWireState, Event, Message, World, alpha, red_mist};
use halcyon_sim::ActorShieldState;

pub(super) enum Balance {
    Barrier(f32),
    Fortified(f32),
}

pub(crate) struct Update {
    pub(crate) source: u32,
    pub(super) batch: Vec<Message>,
    pub(super) after: Option<Balance>,
}

impl Update {
    pub(crate) fn append(&self, shields: &mut ActorShieldState, out: &mut Vec<Message>) {
        match self.after {
            Some(Balance::Barrier(value)) => shields.barrier = value,
            Some(Balance::Fortified(value)) => shields.fortified_health = value,
            None => {}
        }
        out.extend_from_slice(&self.batch);
    }
}

pub(crate) fn update(world: &World, state: &AbilityWireState, event: &Event) -> Option<Update> {
    red_mist::update(world, state, event).or_else(|| alpha::update(world, state, event))
}
