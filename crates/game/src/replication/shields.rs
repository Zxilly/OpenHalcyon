//! Track live hero shields against each seat’s own declaration and grants.
//! A Reflex grant can already have reached only some of the declared seats.
use super::{Batch, SeatTickFrame, messages::ShieldWrite, slots::tower_aggro::View};
use halcyon_sim::{ActorShieldState, DamagePresentation, Kind, World};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) struct HeroShields {
    target: u32,
}

impl HeroShields {
    pub(super) fn for_actor(world: &World, target: u32) -> Option<Self> {
        let index = world.entities.gameplay_index(target)?;
        // c65272bb turrets and VainNodes use the same signed 0x041D additions.
        let shielded = match world.entities[index].kind {
            Kind::Hero => true,
            Kind::Tower | Kind::Armory => world.is_solo_rise(),
            _ => false,
        };
        shielded.then_some(Self { target })
    }

    /// Both Barrier and Fortified Health reconcile through the ordinary signed
    /// delta path in phase 4 (before any visible impact or in the sight-entry
    /// pass), because the native client never runs local fortified decay.
    pub(super) fn reveal(self, _out: &mut Batch, _view: &mut View, _current: ActorShieldState) {}

    pub(super) fn change(self, before: ActorShieldState, after: ActorShieldState) -> Change {
        Change {
            hero: self,
            before,
            after,
        }
    }

    pub(super) fn impact(self, amount: f32, damage: DamagePresentation) -> Change {
        let before = damage.shield_before;
        // c65272bb Tony 1517: +90, two 9.6 impacts, a 70.8 checkpoint,
        // another 9.6 impact, then -61.2. The recipient spends the 041E
        // operand against its old barrier even if the same hit grants a new
        // one. Project that gain separately from the resulting balance.
        let after = ActorShieldState {
            barrier: (before.barrier - (amount + damage.absorbed)).max(0.),
            fortified_health: before
                .fortified_health
                .min(damage.shield_after.fortified_health),
        };
        self.change(before, after)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Change {
    hero: HeroShields,
    before: ActorShieldState,
    after: ActorShieldState,
}

impl Change {
    // Private impacts go straight into the seat buffer. Flush earlier shared
    // damage first so each shield grant or expiry stays on its side of 041E.
    pub(super) fn order_after_shared(
        self,
        shared: &mut Batch,
        seats: &[usize],
        views: &[View],
        frames: &mut [SeatTickFrame],
    ) {
        if shared.is_empty()
            || (self.before == ActorShieldState::default()
                && !seats.iter().any(|&seat| {
                    views[seat]
                        .mirror
                        .get(self.hero.target)
                        .is_some_and(|a| a.shields != self.before)
                }))
        {
            return;
        }
        SeatTickFrame::flush_impacts(shared, seats, frames);
    }

    pub(super) fn append(self, out: &mut Batch, view: &mut View) {
        let Some(actor) = view.mirror.get_mut(self.hero.target) else {
            return;
        };
        // All 966 recorded barrier rows are signed, including the ones that
        // follow a hero back into sight. Only snapshots set a balance.
        ShieldWrite::Delta.append(out, self.hero.target, actor.shields, self.before);
        actor.shields = self.after;
    }

    pub(super) fn append_missed_impact(self, _out: &mut Batch, _view: &mut View) {
        // Both Barrier and Fortified Health emit signed reductions in the next
        // visible impact or final pass, even without a 0x041E.
    }
}
