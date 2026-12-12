//! ARAL hero interruptions. An activation clears every controller entry,
//! including unlearned abilities and the system and basic-attack selectors.
use crate::replication::{Batch, SeatTickFrame, messages::wire_id, slots::tower_aggro::View};
use crate::{Message, Room};
use halcyon_data::hero_basic_attack_profile_by_raw;
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix, CancelAbilityBody,
};
use halcyon_sim::{
    ActiveSimBuff, AralItem, AralStarter, BasicItem, CombatEvent, Event, SimBuffKind, World,
};

fn observed_active(item: &AralItem) -> bool {
    // Only templates confirmed by an inventory grant and a later stun block.
    item.instance != u32::MAX
        && (item.template == AralStarter::HealingFlask.grant().template
            || item.template == AralStarter::VisionTotem.grant().template
            || matches!(
                BasicItem::from_template(item.template),
                Some(
                    BasicItem::SprintBoots
                        | BasicItem::TravelBoots
                        | BasicItem::HalcyonChargers
                        | BasicItem::CrystalInfusion
                        | BasicItem::Flare
                )
            ))
}

fn opening(world: &World, buff: ActiveSimBuff) -> Option<Batch> {
    let hero = world.entities.iter_views().find(|e| e.id == buff.target)?;
    let profile = hero_basic_attack_profile_by_raw(hero.type_id)?;
    let actor = u32::from(wire_id(buff.target));
    let mut prefix = BuffPrefix {
        target: actor,
        source: u32::from(wire_id(buff.source)),
        duration_bits: 0,
        instance: buff.instance,
        definition: BuffDefinition::Stunned.as_raw(),
    };
    prefix.set_duration(buff.remaining_seconds);
    let pos = hero.position();
    let mut out = vec![
        BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .ok()?,
        Message::position(wire_id(buff.target), pos.x, pos.y),
    ];
    let last = profile
        .crit_selector
        .max(profile.default_selector)
        .max(profile.alt_selector);
    out.extend((0..=last).map(|selector| {
        CancelAbilityBody {
            actor,
            reference: u32::from(selector),
            is_item: 0,
            cancel_shared: 0,
        }
        .encode()
    }));
    if let Some(inventory) = hero.aral_inventory.as_deref() {
        // All 143 observed inventory references in this sequence have
        // trailing bytes 00 01. Preserve both bytes and the full u32 handle.
        out.extend(
            inventory
                .slots()
                .iter()
                .flatten()
                .filter(|item| observed_active(item))
                .map(|item| {
                    CancelAbilityBody {
                        actor,
                        reference: item.instance,
                        is_item: 0,
                        cancel_shared: 1,
                    }
                    .encode()
                }),
        );
    }
    Some(out)
}

pub(crate) fn collect(room: &mut Room, events: &[Event], frames: &mut [SeatTickFrame]) {
    if !room.legacy_aral() {
        return;
    }
    for event in events {
        let (target, instance, change) = match *event {
            Event::Combat(CombatEvent::BuffApplied { buff }) if buff.kind == SimBuffKind::Stun => {
                (buff.target, buff.instance, None)
            }
            Event::Combat(CombatEvent::BuffUpdated {
                target,
                instance,
                remaining_seconds: Some(t),
                ..
            }) => (target, instance, Some(BuffChange::Duration(t))),
            Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out,
            }) => (
                target,
                instance,
                Some(if timed_out {
                    BuffChange::Timeout
                } else {
                    BuffChange::Cancel
                }),
            ),
            _ => continue,
        };
        let Some(index) = target
            .checked_sub(1)
            .map(|n| n as usize)
            .filter(|&n| n < super::SEATS)
        else {
            continue;
        };
        let Some(hero) = room.world.entities.iter_views().find(|e| e.id == target) else {
            continue;
        };
        let (source, batch) = if let Event::Combat(CombatEvent::BuffApplied { buff }) = *event {
            let Some(batch) = opening(&room.world, buff) else {
                continue;
            };
            (Some(buff.source), batch)
        } else {
            (None, Vec::new())
        };
        let tick = room.world.tick;
        let project = |view: &mut View, visible: bool, corrected: bool| {
            let seen = &mut view.aral_stuns[index];
            if let Some(change) = change {
                if *seen != Some(instance) {
                    return None;
                }
                if !matches!(change, BuffChange::Duration(_)) {
                    *seen = None;
                }
                if matches!(change, BuffChange::Timeout) {
                    return None;
                }
                let update = BuffMutation {
                    target: wire_id(target).into(),
                    instance,
                    change,
                    padding: &[],
                }
                .to_message()
                .ok()?;
                return Some(vec![update]);
            }
            if !visible || source.is_some_and(|id| id != target && !view.knows(id)) {
                return None;
            }
            view.aral_stuns[index] = Some(instance);
            // The movement phase owns a correction already emitted on this
            // stream. Repeating it during a displacement would snap the hero.
            if corrected || view.mirror.in_forced_move(target, tick) {
                return Some(
                    batch
                        .iter()
                        .filter(|m| !m.is(crate::Opcode::MoveToCorrection))
                        .cloned()
                        .collect(),
                );
            }
            Some(batch.clone())
        };
        for (i, (viewer, frame)) in room
            .world
            .entities
            .iter()
            .zip(frames.iter_mut())
            .enumerate()
        {
            let seat = &room.seats[i];
            let view = &mut room.scene_views[i];
            if seat.gameplay_peer().is_none()
                || !(seat.peers[1].is_some()
                    || (seat.world_actor_written
                        && seat.preamble.confirmed()
                        && view.knows(target)))
            {
                continue;
            }
            let visible = viewer.id == target
                || (room.visible[usize::from(viewer.team)].contains(&target)
                    && room.world.visible(viewer.team, &hero));
            let corrected = change.is_none()
                && frame.phase2_movement.iter().any(|m| {
                    m.is(crate::Opcode::MoveToCorrection)
                        && halcyon_protocol::PositionBody::read_body(&m.body)
                            .is_ok_and(|p| p.actor == u32::from(wire_id(target)))
                });
            if let Some(messages) = project(view, visible, corrected) {
                frame.phase4_impacts_health.extend(messages);
            }
        }
        room.project_observer_scenes(|view| {
            if view.knows(target) {
                project(view, true, false)
            } else {
                None
            }
        });
    }
}

#[cfg(test)]
#[path = "stun_tests.rs"]
mod tests;
