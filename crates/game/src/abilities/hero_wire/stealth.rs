use super::{AbilityTickFrames, AbilityWireState, TargetedDelivery, packets, wire_id};
use crate::Seat;
use halcyon_protocol::{BuffChange, BuffDefinition, BuffMutation, Message};
use halcyon_sim::{ActiveStealth, Kind, StealthKind, TICK_HZ, World};
use std::collections::BTreeMap;

/// Breaking stealth can reveal the actor to a seat that never saw the
/// application. Check the actual seat projection, including a grant sent
/// earlier in this tick, before addressing the simulation's stealth slot.
pub(super) fn retain_witnessed_cancels(
    view: &super::View,
    tick: u64,
    frame: &mut crate::replication::SeatTickFrame,
) {
    use halcyon_protocol::{Fields, Opcode};
    use halcyon_sim::{SimBuffKind, sim_buff_instance};

    frame.phase5_cleanup_clock.retain(|message| {
        if !message.is(Opcode::CancelBuff) {
            return true;
        }
        let Some(cancel) = message.buff_mutation() else {
            return true;
        };
        let Some(id) = cancel.target.checked_sub(wire_id(0).into()) else {
            return true;
        };
        if cancel.instance != sim_buff_instance(id, SimBuffKind::Stealth) {
            return true;
        }
        view.mirror
            .get(id)
            .and_then(|actor| actor.active_buffs.get(&cancel.instance))
            .is_some_and(|&until| until > tick)
            || frame
                .phase1_declare_aoi
                .iter()
                .chain(&frame.phase3_cast_launch)
                .chain(&frame.phase4_impacts_health)
                .any(|m| {
                    matches!(m.fields(), Ok(Fields::BuffApplication(app))
                    if app.prefix.target == cancel.target && app.prefix.instance == cancel.instance)
                })
    });
}

pub(super) struct WireStealth {
    active: ActiveStealth,
    instance: u32,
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
        let seconds = (self.active.until.saturating_sub(tick)) as f32 / TICK_HZ as f32;
        batch.extend(packets::apply_buff(
            target,
            source,
            self.instance,
            definition,
            seconds,
        ));
    }

    fn end(&self, actor: u32, tick: u64, batch: &mut Vec<Message>) {
        let target = u32::from(wire_id(actor));
        batch.extend(packets::end_buff(
            target,
            self.instance,
            tick >= self.active.until,
        ));
    }
}

/// Pure tick collector for legacy stealth states not already tracked via authoritative
/// `CombatEvent::BuffApplied` in `state.sim_buffs`.
///
/// Does not emit `0x041C(attr=18)` because Track 2 `ClientActorMirror` synchronizes move speed
/// authoritatively from `World::actor_move_speed_snapshot()`.
pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    frames: &mut AbilityTickFrames,
) {
    let tick = world.tick;
    let generations: Vec<_> = seats
        .iter()
        .map(|seat| seat.gameplay_peer().map(|peer| peer.generation))
        .collect();
    let mut updates = Vec::new();
    for (idx, actor) in world.entities.iter_views().enumerate() {
        if actor.kind != Kind::Hero {
            continue;
        }
        // Skip actors whose stealth is already replicated via authoritative `SimBuffKind`.
        if state.has_authoritative_stealth(actor.id) {
            state.stealth_buffs.remove(&actor.id);
            continue;
        }
        let active = world.active_stealth(idx);
        if active.is_none() && !state.stealth_buffs.contains_key(&actor.id) {
            continue;
        }
        let mut recipients = BTreeMap::new();
        for (seat_idx, (seat, viewer)) in seats.iter().zip(&world.entities).enumerate() {
            if let Some(peer) = seat.gameplay_peer()
                && seat.scene_events_ready()
                && (viewer.id == actor.id
                    || viewer.team == actor.team
                    || world.visible_index(viewer.team, idx))
            {
                recipients.insert(seat_idx, peer.generation);
            }
        }
        updates.push((actor.id, active, recipients));
    }

    let mut per_seat = vec![Vec::new(); seats.len()];
    let mut observer_updates = Vec::new();
    for (actor, active, recipients) in updates {
        let mut observer = Vec::new();
        let previous = state.stealth_buffs.remove(&actor);
        let mut existing = None;
        if let Some(mut previous) = previous {
            if let Some(next) = active.filter(|s| s.source == previous.active.source)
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
                    instance: state.alloc_buff(),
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
            state.stealth_buffs.insert(actor, current);
        }
        if !observer.is_empty() {
            observer_updates.push((actor, observer));
        }
    }

    for (seat_idx, batch) in per_seat.into_iter().enumerate() {
        if !batch.is_empty() {
            frames
                .impact_and_cleanup
                .push((TargetedDelivery::PrivateSeat(seat_idx), batch));
        }
    }
    for (actor, batch) in observer_updates {
        frames.impact_and_cleanup.push((
            TargetedDelivery::Observers {
                source: actor,
                target: None,
            },
            batch,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::{SeatTickFrame, slots::tower_aggro::View};
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::HeroSpawnBody;
    use halcyon_sim::{SimBuffKind, sim_buff_instance};

    #[test]
    fn stealth_break_requires_an_unexpired_declaration_for_this_seat() {
        let actor = u32::from(wire_id(1));
        let instance = sim_buff_instance(1, SimBuffKind::Stealth);
        let spawn =
            HeroSpawnBody::new(EntityTemplate::Grumpjaw.as_raw().into(), 0, actor, 1, 16).encode();
        let grant = packets::apply_buff(
            actor,
            wire_id(3).into(),
            instance,
            BuffDefinition::FlickerCStealth,
            1.,
        )
        .unwrap();
        let cancel = packets::end_buff(actor, instance, false).unwrap();
        let other = packets::end_buff(actor, instance + 1, false).unwrap();
        let mut view = View::default();
        view.declarations_at(&[spawn], 0);
        let cleanup = |view: &View, tick, earlier| {
            let mut frame = SeatTickFrame::default();
            if earlier {
                frame.phase3_cast_launch.push(grant.clone());
            }
            frame
                .phase5_cleanup_clock
                .extend([cancel.clone(), other.clone()]);
            retain_witnessed_cancels(view, tick, &mut frame);
            frame.phase5_cleanup_clock
        };
        assert_eq!(cleanup(&view, 1, false), std::slice::from_ref(&other));
        assert_eq!(cleanup(&view, 1, true), [cancel.clone(), other.clone()]);
        view.mirror.observe_sent(&grant, 1);
        assert_eq!(
            cleanup(&view, TICK_HZ, false),
            [cancel.clone(), other.clone()]
        );
        assert_eq!(
            cleanup(&view, TICK_HZ + 1, false),
            std::slice::from_ref(&other)
        );
    }
}
