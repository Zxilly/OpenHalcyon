//! Some abilities publish sight or caster gains before calling damage.
//! Item Travel reacts to that contact before either message. Rotate only
//! the immediately adjacent prefix of the same hit, leaving Varya's
//! leading flash and beam in place (#35921..24 and #100659..62).
use super::{Ability, CombatEvent, Event};

#[cfg(test)]
mod tests;

pub(super) struct Debit {
    event: usize,
    before: usize,
}

/// Every view walks the same disjoint ranges. Preserve each event's
/// original index for the projection, visibility and payment passes.
pub(super) struct Order<'a>(pub(super) &'a [Debit]);

impl super::Plan<'_> {
    /// A natural payment advanced to a projectile's impact must also
    /// precede any speed loss attached to the same contact.
    pub(super) fn travel_start(&self, impact: usize) -> usize {
        let Event::Combat(CombatEvent::Damage { target, .. }) = self.events[impact] else {
            return impact;
        };
        let mut first = impact;
        if first > 0 && interruption_for(&self.events[first - 1], target) {
            first -= 1;
        }
        while first > 0 && debit_for(&self.events[first - 1], target) {
            first -= 1;
        }
        if first != impact
            && let Some(debit) = self.travel.iter().find(|d| d.event == first)
        {
            return debit.before;
        }
        first
    }

    /// ARAL 07 #9805..07, #15738..40 and #52819..23. A late beam
    /// surrounds the exact debit(s) of its own impact. Never claim a
    /// recovery, an intervening event or a different victim's impact.
    pub(crate) fn travel_impact(&self, index: usize) -> Option<usize> {
        use halcyon_sim::ProgressionEvent::TravelSpeedChanged;
        let Event::Progression(TravelSpeedChanged { id, delta }) = self.events[index] else {
            return None;
        };
        if delta >= 0. {
            return None;
        }
        // Item Travel and Skedaddle can both be lost on the same hit.
        let next = after_debits(self.events, index + 1, id);
        matches!(self.events.get(next),
            Some(Event::Combat(CombatEvent::Damage { target, .. })) if *target == id
        )
        .then_some(next)
    }
}

fn interruption_for(event: &Event, target: u32) -> bool {
    matches!(event,Event::Progression(halcyon_sim::ProgressionEvent::AralRespawnSpeedInterrupted {
        id,before_impact:true
    }) if *id == target)
}

/// 07 #23931..35. A 253 interruption belongs to this contact only
/// when the simulation explicitly paired it with the following damage.
fn after_debits(events: &[Event], mut next: usize, target: u32) -> usize {
    while events
        .get(next)
        .is_some_and(|event| debit_for(event, target))
    {
        next += 1;
    }
    next + usize::from(
        events
            .get(next)
            .is_some_and(|event| interruption_for(event, target)),
    )
}

fn debit_for(event: &Event, target: u32) -> bool {
    matches!(event, Event::Progression(halcyon_sim::ProgressionEvent::TravelSpeedChanged { id, delta })
        if *id == target && *delta < 0.)
}

impl Order<'_> {
    pub(super) fn original(&mut self, index: usize) -> usize {
        let Some((debit, rest)) = self.0.split_first() else {
            return index;
        };
        if index < debit.before {
            return index;
        }
        if index == debit.before {
            return debit.event;
        }
        debug_assert!(index <= debit.event);
        if index == debit.event {
            self.0 = rest;
        }
        index - 1
    }
}

impl Debit {
    pub(super) fn at(events: &[Event], event: usize, id: u32) -> Option<Self> {
        use Event::HeroAbility as Hero;
        let count = match &events[..event] {
            // ARAL 01 #3586..90 and #33523..27. Reim earns 041D/5,
            // then both 62 declarations precede the damage.
            [
                ..,
                Hero(Ability::ReimFortified { source, .. }),
                Hero(Ability::ReimSpellSight {
                    source: owner,
                    target,
                    ..
                }),
            ] if *target == id && source == owner => 2,
            // A melee hit grants only fortified health.
            [.., Hero(Ability::ReimFortified { source, .. })]
                if matches!(events.get(after_debits(events,event+1,id)),
                    Some(Event::Combat(CombatEvent::Damage { source: owner, target, .. }))
                    if *target == id && source == owner) =>
            {
                1
            }
            // ARAL 04 #38445..48. The second flight can contact an
            // opponent who still has travel even if the first lost it.
            [
                ..,
                Hero(
                    Ability::HellfireSight { target, .. }
                    | Ability::BaptisteOrdained { target, .. },
                ),
            ] if *target == id => 1,
            _ => return None,
        };
        Some(Self {
            event,
            before: event - count,
        })
    }
}
