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
        // Rise: a projectile can hit Varya between arc damage and the
        // barrier grant. Keep the original delta after that impact so
        // the new barrier cannot retroactively absorb it.
        let split = change.set_mode == 0
            && change.value + 0.001 >= amount
            && !super::super::dash_projectile::crosses_shield_dependency(
                &out[after..after + offset],
                actor,
                ActorResource::Barrier,
            );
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

#[cfg(test)]
mod tests {
    use super::super::super::{AbilityTickFrames, BuffDefinition, TargetedDelivery, reveal};
    use super::*;

    #[test]
    fn arc_reward_does_not_shield_an_intervening_hit() {
        let actor = 1508;
        let grant = ResourceChange {
            actor,
            value: 93.12,
            index: ActorResource::Barrier.raw(),
            set_mode: 0,
            flags: [1, 0],
        };
        let hit = Message::health_impact(actor, 1503, -475.4, 10, 1, 0);
        let energy = ResourceChange {
            index: ActorResource::Energy.raw(),
            value: 125.,
            ..grant
        }
        .message();
        let mut out = vec![hit.clone(), grant.message()];
        let rewards = split_shield(&mut out, &[energy.clone(), grant.message()], actor, 0);
        assert_eq!(rewards, [energy]);
        assert_eq!(out, [hit, grant.message()]);
    }

    /// Offline `easy` Rise: one dash refunded four contacts, three of which had
    /// already died. Seats and observers both need the energy of every contact.
    #[test]
    fn rise_refund_reaches_seats_and_observers_without_a_witnessed_contact() {
        let mut world = halcyon_sim::World::new(7, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let (source, target) = (world.entities[0].id, world.entities[5].id);
        let energy = 87.5;
        let contact = Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
            source,
            target,
            energy,
            barrier: 0.,
            charges: 0,
        });
        let message = ResourceChange {
            actor: wire_id(target).into(),
            value: 0.,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let mut frames = AbilityTickFrames::default();
        frames.pending_beams.push(reveal::Pending {
            source,
            target,
            marker: BuffDefinition::VaryaBDamageBeam,
            message,
            trailing: None,
            reward: Reward::for_contact(&contact),
            seats: vec![0],
        });

        reveal::collect(
            &world,
            &mut AbilityWireState::default(),
            &[],
            &[],
            &mut frames,
        );

        let refunded = |wanted: fn(&TargetedDelivery) -> bool| -> Vec<ResourceChange> {
            frames
                .impact_and_cleanup
                .iter()
                .filter(|(delivery, _)| wanted(delivery))
                .flat_map(|(_, batch)| batch.iter().filter_map(ResourceChange::read))
                .collect()
        };
        for refund in [
            refunded(|d| matches!(d, TargetedDelivery::PrivateSeat(0))),
            refunded(|d| matches!(d, TargetedDelivery::Observers { target: None, .. })),
        ] {
            assert_eq!(refund.len(), 1);
            assert_eq!(refund[0].actor, u32::from(wire_id(source)));
            assert_eq!(refund[0].resource(), ActorResource::Energy);
            assert_eq!(refund[0].value, energy);
        }
    }
}
