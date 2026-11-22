use super::{packets, wire_id};
use crate::Room;
use crate::transport::Delivery;
use halcyon_protocol::{BuffChange, BuffDefinition, BuffMutation, Message};
use halcyon_sim::{
    ActiveStealth, ActorReplicatedStats, Kind, NativeItemStat, StealthKind, TICK_HZ,
};
use std::collections::BTreeMap;

pub(super) struct WireStealth {
    active: ActiveStealth,
    instance: u32,
    speed_amp: f32,
    recipients: BTreeMap<usize, u64>,
}

impl WireStealth {
    fn begin(&self, actor: u32, tick: u64, batch: &mut Vec<Message>) {
        let target = u32::from(wire_id(actor));
        let source = u32::from(wire_id(self.active.source.actor));
        let definition = match self.active.source.kind {
            StealthKind::TakaSmokeBomb => BuffDefinition::TakaSmokeBombInvisibility,
            StealthKind::KestrelCamouflage => BuffDefinition::KestrelStealth,
            StealthKind::FlickerBrush => BuffDefinition::FlickerBrushStealth,
            StealthKind::FlickerUltimate => BuffDefinition::FlickerCStealth,
        };
        let seconds = (self.active.until - tick) as f32 / TICK_HZ as f32;
        batch.extend(packets::apply_buff(
            target,
            source,
            self.instance,
            definition,
            seconds,
        ));
        if self.speed_amp != 0.0 {
            batch.push(packets::attribute_delta(
                target,
                source,
                NativeItemStat::MoveSpeedAmplifier,
                self.speed_amp,
            ));
        }
    }

    fn end(&self, actor: u32, tick: u64, batch: &mut Vec<Message>) {
        let target = u32::from(wire_id(actor));
        batch.extend(packets::end_buff(
            target,
            self.instance,
            tick >= self.active.until,
        ));
        if self.speed_amp != 0.0 {
            batch.push(packets::attribute_delta(
                target,
                target,
                NativeItemStat::MoveSpeedAmplifier,
                -self.speed_amp,
            ));
        }
    }
}

pub(super) fn sync(room: &mut Room) {
    let tick = room.world.tick;
    let mut updates = Vec::new();
    let generations: Vec<_> = room
        .seats
        .iter()
        .map(|seat| seat.gameplay_peer().map(|peer| peer.generation))
        .collect();
    for (idx, actor) in room.world.entities.iter_views().enumerate() {
        if actor.kind != Kind::Hero {
            continue;
        }
        let active = room.world.active_stealth(idx);
        if active.is_none()
            && !room.seats[0]
                .native_abilities
                .kit_wire
                .stealth_buffs
                .contains_key(&actor.id)
        {
            continue;
        }
        let mut recipients = BTreeMap::new();
        for (seat_idx, (seat, viewer)) in room.seats.iter().zip(&room.world.entities).enumerate() {
            if let Some(peer) = seat.gameplay_peer()
                && (seat.world_actor_written || seat.peers[1].is_some())
                && (viewer.id == actor.id
                    || room.visible[usize::from(viewer.team)].contains(&actor.id)
                        && (viewer.team == actor.team
                            || room.world.visible_index(viewer.team, idx)))
            {
                recipients.insert(seat_idx, peer.generation);
            }
        }
        let base_speed = room
            .world
            .entities
            .component::<ActorReplicatedStats>(idx)
            .map_or(0.0, |stats| stats.move_speed);
        updates.push((actor.id, active, base_speed, recipients));
    }

    let mut per_seat = vec![Vec::new(); room.seats.len()];
    let mut observer_updates = Vec::new();
    let tracker = &mut room.seats[0].native_abilities.kit_wire;
    for (actor, active, base_speed, recipients) in updates {
        let mut observer = Vec::new();
        let previous = tracker.stealth_buffs.remove(&actor);
        let mut existing = None;
        if let Some(mut previous) = previous {
            if let Some(next) = active.filter(|state| state.source == previous.active.source)
                && tick < previous.active.until
            {
                if next.until > previous.active.until && previous.active.until - tick <= TICK_HZ / 2
                {
                    let refreshed = BuffMutation {
                        target: u32::from(wire_id(actor)),
                        instance: previous.instance,
                        change: BuffChange::Duration((next.until - tick) as f32 / TICK_HZ as f32),
                        padding: &[],
                    }
                    .to_message()
                    .expect("fixed stealth duration packet");
                    for (&seat, &generation) in &previous.recipients {
                        if generations.get(seat).copied().flatten() == Some(generation) {
                            per_seat[seat].push(refreshed.clone());
                        }
                    }
                    observer.push(refreshed);
                    previous.active.until = next.until;
                }
                existing = Some(previous);
            } else {
                for (&seat, &generation) in &previous.recipients {
                    if generations.get(seat).copied().flatten() == Some(generation) {
                        previous.end(actor, tick, &mut per_seat[seat]);
                    }
                }
                previous.end(actor, tick, &mut observer);
            }
        }
        if let Some(active) = active {
            let mut current = existing.unwrap_or_else(|| {
                let next = WireStealth {
                    active,
                    instance: tracker.alloc_buff(),
                    speed_amp: if base_speed > 0.0 {
                        active.speed_bonus / base_speed
                    } else {
                        0.0
                    },
                    recipients: BTreeMap::new(),
                };
                next.begin(actor, tick, &mut observer);
                next
            });
            for (seat, generation) in recipients {
                if current.recipients.insert(seat, generation) != Some(generation) {
                    current.begin(actor, tick, &mut per_seat[seat]);
                }
            }
            tracker.stealth_buffs.insert(actor, current);
        }
        if !observer.is_empty() {
            observer_updates.push((actor, observer));
        }
    }

    for (seat, batch) in room.seats.iter().zip(per_seat) {
        if !batch.is_empty()
            && let Some(peer) = seat.gameplay_peer()
        {
            peer.send(Delivery::Private(batch));
        }
    }
    for (actor, batch) in observer_updates {
        room.publish_observer_actor(actor, &batch);
    }
}
