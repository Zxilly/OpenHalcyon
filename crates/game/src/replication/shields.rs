//! Hero shield changes in c65272bb and the three casual ARAL streams.
//! A Reflex grant can already have reached only some of the declared seats.
use super::{
    Batch, SeatTickFrame,
    messages::{self, ShieldWrite},
    slots::tower_aggro::View,
};
use halcyon_protocol::ce::KnownQueue;
use halcyon_sim::{ActorShieldState, DamagePresentation, Kind, World};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) struct HeroShields {
    target: u32,
}

impl HeroShields {
    pub(super) fn for_actor(world: &World, queue: Option<KnownQueue>, target: u32) -> Option<Self> {
        if !(queue == Some(KnownQueue::CasualAral)
            || queue == Some(KnownQueue::SoloBots) && world.is_5v5_enabled())
        {
            return None;
        }
        let index = world.entities.gameplay_index(target)?;
        // c65272bb turrets and VainNodes use the same signed 0x041D additions.
        let shielded = match world.entities[index].kind {
            Kind::Hero => true,
            Kind::Tower | Kind::Armory => world.is_solo_rise(),
            _ => false,
        };
        shielded.then_some(Self { target })
    }

    /// A hidden hit never reached this viewer. Set the remaining fortified
    /// balance on return so local decay is not subtracted a second time.
    /// Barrier changes still go through the ordinary signed delta path.
    pub(super) fn reveal(self, out: &mut Batch, view: &mut View, current: ActorShieldState) {
        let Some(actor) = view.mirror.get_mut(self.target) else {
            return;
        };
        if current.fortified_health < actor.shields.fortified_health {
            let before = actor.shields;
            actor.shields.fortified_health = current.fortified_health;
            ShieldWrite::Set.append(out, self.target, before, actor.shields);
        }
    }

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

    pub(super) fn append_missed_impact(self, out: &mut Batch, view: &mut View) {
        // Barriers already have signed reductions in the final pass, even
        // without a 041E.
        let Some(actor) = view.mirror.get_mut(self.hero.target) else {
            return;
        };
        // Exclude decay before the hit and never debit an unsent gain.
        let before = self
            .before
            .fortified_health
            .min(actor.shields.fortified_health);
        let after = self.after.fortified_health;
        if after < before {
            messages::append_fortified_delta(
                out,
                &mut actor.shields,
                self.hero.target,
                after - before,
                after,
            );
        }
    }
}
