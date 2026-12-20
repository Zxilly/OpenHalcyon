//! Preserve the simulation's synchronous decisions and original positions.
//! A visual group may have to finish before a recipient's life closes.
//! Only defer a complete, labelled death and payout. Never infer the end
//! of a payout from packet types or from another hero's award.
use super::{Event, PlacementAt, Plan, Witness};
use halcyon_sim::LifecycleEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Event(usize),
    Project(usize),
}

impl Op {
    /// Prefixes and suffixes move with their own event, even if another
    /// event has projections at the same boundary.
    fn owner(self, plan: &Plan<'_>) -> usize {
        match self {
            Self::Event(i) => i,
            Self::Project(i) => {
                let entry = &plan.actions[i];
                entry.boundary - usize::from(entry.placement == PlacementAt::After)
            }
        }
    }
}

fn same_life(events: &[Event], actor: u32) -> bool {
    !events.iter().any(|event| {
        matches!(event,
        Event::Lifecycle(LifecycleEvent::Spawn { id } | LifecycleEvent::Respawn { id, .. })
            if *id == actor)
    })
}

struct Settlement {
    actor: u32,
    start: usize,
    end: Option<usize>,
    after: Option<usize>,
}

struct Sample {
    field: (u32, u64),
    target: u32,
    index: usize,
}

#[derive(Default)]
pub(super) struct Settlements {
    defeats: Vec<Settlement>,
    pending: Vec<Sample>,
}

impl Settlements {
    pub(super) fn confirmed(&self, witness: &Witness, events: &[Event]) -> bool {
        self.defeats
            .iter()
            .find(|d| d.actor == witness.target && d.start > witness.opening)
            .is_some_and(|d| {
                d.start > witness.closed && same_life(&events[witness.opening..d.start], d.actor)
            })
    }

    pub(super) fn begin(&mut self, actor: u32, start: usize) {
        self.defeats.push(Settlement {
            actor,
            start,
            end: None,
            after: None,
        });
    }

    pub(super) fn complete(&mut self, actor: u32, index: usize) {
        if let Some(d) = self
            .defeats
            .iter_mut()
            .rev()
            .find(|d| d.actor == actor)
            .filter(|d| d.end.is_none())
        {
            d.end = Some(index);
        }
    }

    // ARAL 00 #55171..85 and #55254..72. The terminal marker may
    // follow another ability's lethal hit or belong to the lethal pulse.
    pub(super) fn sample(&mut self, source: u32, field: u64, target: u32, index: usize) {
        self.pending.push(Sample {
            field: (source, field),
            target,
            index,
        });
    }

    pub(super) fn paid(&mut self, source: u32, field: u64, index: usize, events: &[Event]) {
        self.pending.retain(|sample| {
            if sample.field != (source, field) {
                return true;
            }
            if let Some(d) = self
                .defeats
                .iter_mut()
                .rev()
                .find(|d| d.actor == sample.target)
                && d.end.is_some()
                && same_life(&events[d.start.min(sample.index)..index], d.actor)
            {
                d.after = Some(index);
            }
            false
        });
    }

    pub(super) fn compile(self, plan: &Plan<'_>) -> Vec<Op> {
        let mut order = Vec::new();
        // Later groups move first. With a shared deadline, the earlier
        // defeat must still be the first one presented.
        for d in self.defeats.iter().rev() {
            let (Some(end), Some(after)) = (d.end, d.after) else {
                continue;
            };
            // Never extract part of another payout or splice into it.
            // An unclosed payout covers the rest of this tick.
            if self.defeats.iter().any(|other| {
                let last = other.end.unwrap_or(usize::MAX);
                other.start != d.start
                    && ((other.start <= end && last >= d.start)
                        || (other.start <= after && last >= after))
            }) {
                continue;
            }
            if order.is_empty() {
                order.extend(plan.instructions());
            }
            let first = order.iter().position(|op| op.owner(plan) == d.start);
            let last = |index| order.iter().rposition(|op| op.owner(plan) == index);
            if let (Some(a), Some(b), Some(c)) = (first, last(end), last(after))
                && a < b
                && b < c
            {
                order[a..=c].rotate_left(b + 1 - a);
            }
        }
        order
    }
}
