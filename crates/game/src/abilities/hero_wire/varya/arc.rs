//! #27022..27046 in ARAL 00. A dash refunds each contact independently.
use super::{AbilityWireState, Effect, Event, HeroAbilityEvent, Message, Pulse, wire_id};
use halcyon_protocol::{ActorResource, ResourceChange};

#[derive(Clone, Copy, Debug)]
pub(in crate::abilities::hero_wire) struct Reward {
    source: u32,
    energy: f32,
    barrier: f32,
    charges: u8,
}

impl Reward {
    pub(super) fn for_contact(event: &Event) -> Option<Self> {
        match *event {
            Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                source,
                energy,
                barrier,
                charges,
                ..
            }) => Some(Self {
                source,
                energy,
                barrier,
                charges,
            }),
            _ => None,
        }
    }

    pub(in crate::abilities::hero_wire) fn apply(
        self,
        state: &mut AbilityWireState,
        tick: u64,
    ) -> Vec<Message> {
        let Self {
            source,
            energy,
            barrier,
            charges,
        } = self;
        let change = |resource: ActorResource, value| {
            ResourceChange {
                actor: wire_id(source).into(),
                value,
                index: resource.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let mut out = Vec::new();
        if energy > 0. {
            out.push(change(ActorResource::Energy, energy));
        }
        let mut opening = true;
        for pulse in &mut state.varya_pulses {
            if pulse.source == source
                && pulse.expires > tick
                && matches!(pulse.effect, Effect::Barrier { .. })
            {
                pulse.expires = tick + 2 * halcyon_sim::TICK_HZ;
                opening = false;
            }
        }
        for layer in 0..charges {
            out.push(
                Pulse::start(
                    state,
                    tick,
                    source,
                    source,
                    Effect::Barrier { amount: barrier },
                )
                .live(),
            );
            out.push(change(ActorResource::Barrier, barrier));
            if opening && layer == 0 {
                out.push(change(ActorResource::Barrier, barrier));
            }
        }
        out
    }
}

// ARAL 00 #36820..36821 and 07 #7468..7469. The final update applies
// one more share before withdrawing it together with the unspent balance.
pub(in crate::abilities::hero_wire) fn settle(
    state: &AbilityWireState,
    tick: u64,
    seats: &mut [crate::replication::SeatTickFrame],
) {
    let mut closed = std::collections::BTreeSet::new();
    for pulse in &state.varya_pulses {
        let Effect::Barrier { amount } = pulse.effect else {
            continue;
        };
        if pulse.expires != tick || !closed.insert(pulse.source) {
            continue;
        }
        let actor = u32::from(wire_id(pulse.source));
        for seat in &mut *seats {
            let out = &mut seat.phase4_impacts_health;
            let Some((i, change)) = out.iter().enumerate().find_map(|(i, m)| {
                ResourceChange::read(m)
                    .filter(|c| {
                        c.actor == actor
                            && c.resource() == ActorResource::Barrier
                            && c.set_mode == 0
                            && c.value < 0.
                    })
                    .map(|c| (i, c))
            }) else {
                continue;
            };
            out[i] = ResourceChange {
                value: change.value - amount,
                ..change
            }
            .message();
            out.insert(
                i,
                ResourceChange {
                    value: amount,
                    ..change
                }
                .message(),
            );
        }
    }
}

// HeroShields has already advanced the connection's mirror. Split the
// corresponding positive delta among the 975s without changing the total.
// A newly visible actor instead has an absolute shield snapshot.
pub(in crate::abilities::hero_wire) fn split_shield(
    out: &mut Vec<Message>,
    rewards: &[Message],
    actor: u32,
    after: usize,
) -> Vec<Message> {
    let barrier = |m: &Message| {
        ResourceChange::read(m)
            .filter(|c| c.actor == actor && c.resource() == ActorResource::Barrier && c.value > 0.)
    };
    let amount: f32 = rewards.iter().filter_map(barrier).map(|r| r.value).sum();
    let split = if let Some((offset, mut change)) = out[after..]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, m)| barrier(m).map(|c| (i, c)))
    {
        let split = change.set_mode == 0 && change.value + 0.001 >= amount;
        if split {
            change.value -= amount;
            if change.value.abs() < 0.001 {
                out.remove(after + offset);
            } else {
                out[after + offset] = change.message();
            }
        }
        split
    } else {
        true
    };
    rewards
        .iter()
        .filter(|m| split || barrier(m).is_none())
        .cloned()
        .collect()
}
