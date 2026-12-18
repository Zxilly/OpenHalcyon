//! ARAL interruptions. An activation clears every controller entry,
//! including unlearned abilities and the system and basic-attack selectors.
use crate::replication::{Batch, SeatTickFrame, messages::wire_id, slots::tower_aggro::View};
use crate::{Message, Room};
use halcyon_data::{EntityTemplate, hero_basic_attack_profile_by_raw};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix, CancelAbilityBody,
    ForcedMoveMode, PositionBody,
};
use halcyon_sim::{
    ActiveSimBuff, AralItem, AralStarter, BasicItem, CombatEvent, Event, ForcedMoveKind, Kind,
    SimBuffKind, World,
};

fn cancellable_item(item: &AralItem) -> bool {
    // The three previews cover both starters, Sprint/Travel boots,
    // Chargers, Crystal Infusion and Flare. Apply the same rule to other
    // confirmed activations of these AI builds, even while on cooldown.
    item.instance != u32::MAX
        && (item.template == AralStarter::HealingFlask.grant().template
            || item.template == AralStarter::VisionTotem.grant().template
            || matches!(
                BasicItem::from_template(item.template),
                Some(
                    BasicItem::SprintBoots
                        | BasicItem::TravelBoots
                        | BasicItem::JourneyBoots
                        | BasicItem::HalcyonChargers
                        | BasicItem::WarTreads
                        | BasicItem::FountainOfRenewal
                        | BasicItem::ReflexBlock
                        | BasicItem::Crucible
                        | BasicItem::WeaponInfusion
                        | BasicItem::CrystalInfusion
                        | BasicItem::Flare
                )
            ))
}

fn opening(world: &World, buff: ActiveSimBuff) -> Option<Batch> {
    let victim = world
        .entities
        .view(world.entities.gameplay_index(buff.target)?);
    let last = match victim.kind {
        Kind::Hero => {
            let profile = hero_basic_attack_profile_by_raw(victim.type_id)?;
            profile
                .crit_selector
                .max(profile.default_selector)
                .max(profile.alt_selector)
        }
        // All 30 lane interruptions include two more slots than the
        // basic swings alone. 8033dd36 #6966 and ff8a37e1 #46633.
        Kind::Minion if victim.hp() > 0. && buff.source != buff.target => {
            match EntityTemplate::from_raw(victim.type_id)? {
                EntityTemplate::RangedMinion | EntityTemplate::LeadMinion => 3,
                EntityTemplate::TankMinion => 4,
                _ => return None,
            }
        }
        _ => return None,
    };
    let actor = u32::from(wire_id(buff.target));
    let prefix = BuffPrefix {
        target: actor,
        source: u32::from(wire_id(buff.source)),
        // ARAL 04 #22822, #83909 and #97739 truncate 0.6 and 1.2.
        duration_bits: BuffPrefix::truncated_duration_bits(buff.remaining_seconds),
        instance: buff.instance,
        definition: BuffDefinition::Stunned.as_raw(),
    };
    let pos = victim.position();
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
    out.extend((0..=last).map(|selector| {
        CancelAbilityBody {
            actor,
            reference: u32::from(selector),
            is_item: 0,
            cancel_shared: 0,
        }
        .encode()
    }));
    if victim.kind == Kind::Hero
        && let Some(inventory) = victim.aral_inventory.as_deref()
    {
        // All 143 observed references have trailing bytes 00 01 and
        // increasing instance IDs, independent of the displayed shop slots.
        let mut handles = inventory
            .slots()
            .iter()
            .flatten()
            .filter(|item| cancellable_item(item))
            .map(|item| item.instance)
            .collect::<Vec<_>>();
        handles.sort_unstable();
        out.extend(handles.into_iter().map(|reference| {
            CancelAbilityBody {
                actor,
                reference,
                is_item: 0,
                cancel_shared: 1,
            }
            .encode()
        }));
    }
    Some(out)
}

struct Launch {
    movement_index: usize,
    origin: Message,
    stun_first: bool,
}

/// Match a single knockback from this stun source to the actual 0403 on
/// this connection. A previous flight, a dash or a filtered move has no
/// reliable launch position here.
fn launch(
    events: &[Event],
    stun_index: usize,
    buff: ActiveSimBuff,
    movement: &[Message],
) -> Option<Launch> {
    let mut matching = events.iter().enumerate().filter_map(|(index, event)| {
        let Event::Combat(CombatEvent::ForcedMove {
            actor,
            source,
            kind: ForcedMoveKind::Knockback,
            origin,
            destination,
            ..
        }) = *event
        else {
            return None;
        };
        if actor != buff.target || source != buff.source {
            return None;
        }
        let wire = wire_id(actor);
        let slot = movement.iter().position(|m| {
            m.forced_move().is_some_and(|travel| {
                travel.actor == u32::from(wire)
                    && travel.mode == ForcedMoveMode::Knockback
                    && [travel.destination[0], travel.destination[2]]
                        == [destination.x, destination.y]
            })
        })?;
        Some(Launch {
            movement_index: slot,
            origin: Message::position(wire, origin.x, origin.y),
            stun_first: stun_index < index,
        })
    });
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

fn interrupt(
    frame: &mut SeatTickFrame,
    mut messages: Batch,
    events: &[Event],
    stun_index: usize,
    buff: ActiveSimBuff,
    view: &View,
    world: &World,
) {
    let tick = world.tick;
    // A stun interrupts the current windup and cast in the same simulation
    // step. Their individual cancellations can already be queued. The stun
    // group owns the matching selectors, but only on peers that see it.
    let redundant = |message: &Message| {
        message.is(crate::Opcode::CancelAbility)
            && CancelAbilityBody::read_exact_or_padded(&message.body).is_ok_and(|cancel| {
                messages.iter().any(|m| {
                    m.is(crate::Opcode::CancelAbility)
                        && CancelAbilityBody::read_exact_or_padded(&m.body).ok() == Some(cancel)
                })
            })
    };
    frame.phase3_cast_launch.retain(|m| !redundant(m));
    frame.phase5_cleanup_clock.retain(|m| !redundant(m));
    let movement = &mut frame.phase2_movement;
    let correction = |m: &Message| {
        m.is(crate::Opcode::MoveToCorrection)
            && PositionBody::read_body(&m.body)
                .is_ok_and(|p| p.actor == u32::from(wire_id(buff.target)))
    };
    let prior = movement.iter().position(correction);
    let anchor = messages
        .iter_mut()
        .find(|m| correction(m))
        .expect("stun opening correction");
    if let Some(Launch {
        movement_index,
        origin,
        stun_first,
    }) = launch(events, stun_index, buff, movement)
    {
        // In ff8a37e1 at 46617/75887 Lance's 0403 and Stunned each
        // have a 042E at the same origin. In b98d3255 at 15369/28023
        // Glaive's full stun group precedes the 0403 + origin instead.
        *anchor = origin.clone();
        if prior.is_none() {
            movement.insert(movement_index + 1, origin);
        }
        if stun_first {
            movement.splice(movement_index..movement_index, messages);
            return;
        }
    } else if let Some(index) = prior {
        // Ordinary movement already selected an authoritative point. Move
        // that exact record into the stun group instead of repeating it.
        *anchor = movement.remove(index);
    } else {
        anchor_slide(view, tick, buff.target, &mut messages);
    }
    // ARAL 02 #14597..14651. Stunning Bloodsong cancels every
    // affected actor before the first victim takes damage.
    let impacts = &mut frame.phase4_impacts_health;
    let glaive = world
        .entities
        .gameplay_index(buff.source)
        .is_some_and(|idx| world.entities[idx].type_id == EntityTemplate::Glaive.as_raw());
    let bloodsong = |event: &Event| {
        matches!(event, Event::Combat(CombatEvent::CastReleased {
            source,slot:halcyon_sim::AbilitySlot::C,..
        }) if *source==buff.source)
    };
    if glaive && events.iter().any(bloodsong) {
        let source = u32::from(wire_id(buff.source));
        if let Some(index) = impacts.iter().position(|m| {
            m.is(crate::Opcode::HealthImpact)
                && halcyon_protocol::ImpactBody::read_body(&m.body)
                    .is_ok_and(|h| h.source == source && h.operand < 0.)
        }) {
            // Include the two directed reveals when the first hit is on a hero.
            let first = impacts[..index]
                .iter()
                .rev()
                .take(2)
                .take_while(|m| {
                    matches!(m.fields(),Ok(halcyon_protocol::Fields::BuffApplication(b))
                    if b.prefix.definition==BuffDefinition::RevealToBestowersTeam.as_raw()
                    && (b.prefix.target==source || b.prefix.source==source))
                })
                .count();
            let start = index - first;
            impacts.splice(start..start, messages);
            return;
        }
    }
    impacts.extend(messages);
}

// b98d3255 #27716..27784 and ff8a37e1 #57777..57825: a new
// stun during an earlier dash anchors between 0403's launch and goal.
fn anchor_slide(view: &View, tick: u64, target: u32, messages: &mut Batch) {
    if !view.mirror.in_forced_move(target, tick) {
        return;
    }
    if let Some(pos) = view.mirror.get(target).and_then(|a| a.slide_position(tick)) {
        if let Some(anchor) = messages
            .iter_mut()
            .find(|m| m.is(crate::Opcode::MoveToCorrection))
        {
            *anchor = Message::position(wire_id(target), pos.x, pos.y);
        }
    } else {
        // No witnessed launch point: do not snap to the simulated goal.
        messages.retain(|m| !m.is(crate::Opcode::MoveToCorrection));
    }
}

pub(crate) struct Landing {
    target: u32,
    source: u32,
    instance: u32,
    tick: u64,
}

// An Inara wall impact is visible at the landing point in b98d3255
// #27464..27521. Only complete the witnessed knockback, and use the
// remaining simulation time so delaying the presentation adds no stun.
fn landings(room: &mut Room, frames: &mut [SeatTickFrame]) {
    let world = &room.world;
    for (seat, frame) in frames.iter_mut().enumerate() {
        let view = &mut room.scene_views[seat];
        if view.landing_stuns.is_empty() {
            continue;
        }
        let team = world.entities[seat].team;
        let mut pending = std::mem::take(&mut view.landing_stuns);
        pending.retain(|hit| {
            if room.seats[seat].gameplay_peer().is_none()
                || !view.knows(hit.target)
                || !view.knows(hit.source)
                || !room.visible[usize::from(team)].contains(&hit.target)
                || view
                    .mirror
                    .get(hit.target)
                    .and_then(|a| a.forced_move_until_tick)
                    != Some(hit.tick)
            {
                return false;
            }
            if world.tick < hit.tick {
                return true;
            }
            if let Some(index) = world.entities.gameplay_index(hit.target)
                && world.visible_index(team, index)
                && let Some(buff) = world.active_actor_buffs(hit.target).into_iter().find(|b| {
                    b.kind == SimBuffKind::Stun
                        && b.instance == hit.instance
                        && b.source == hit.source
                })
                && let Some(group) = opening(world, buff)
            {
                frame.phase4_impacts_health.extend(group);
            }
            false
        });
        view.landing_stuns = pending;
    }
}

pub(crate) fn collect(room: &mut Room, events: &[Event], frames: &mut [SeatTickFrame]) {
    if !room.legacy_aral() {
        return;
    }
    landings(room, frames);
    for (event_index, event) in events.iter().enumerate() {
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
        let index = target
            .checked_sub(1)
            .map(|n| n as usize)
            .filter(|&n| n < super::SEATS);
        // No lane minion in the references mutates its stun instance.
        if index.is_none() && change.is_some() {
            continue;
        }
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
        let wait_for_wall = hero.kind == Kind::Minion
            && source
                .and_then(|s| room.world.entities.gameplay_index(s))
                .is_some_and(|s| room.world.entities[s].type_id == EntityTemplate::Inara.as_raw());
        let project = |view: &mut View, visible: bool| {
            if let Some(change) = change {
                let seen = &mut view.aral_stuns[index?];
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
            if !visible
                || !view.knows(target)
                || source.is_some_and(|id| id != target && !view.knows(id))
            {
                return None;
            }
            if let Some(i) = index {
                view.aral_stuns[i] = Some(instance);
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
                || !(seat.peers[1].is_some() || (seat.control_events_ready() && view.knows(target)))
            {
                continue;
            }
            let visible = viewer.id == target
                || (room.visible[usize::from(viewer.team)].contains(&target)
                    && room.world.visible(viewer.team, &hero));
            if let Some(messages) = project(view, visible) {
                if let Event::Combat(CombatEvent::BuffApplied { buff }) = *event {
                    if wait_for_wall
                        && let Some(until) = view
                            .mirror
                            .get(target)
                            .and_then(|a| a.forced_move_until_tick)
                        && until > tick
                        && let Some(launch) =
                            launch(events, event_index, buff, &frame.phase2_movement)
                        && !launch.stun_first
                    {
                        frame
                            .phase2_movement
                            .insert(launch.movement_index + 1, launch.origin);
                        view.landing_stuns.push(Landing {
                            target,
                            source: buff.source,
                            instance,
                            tick: until,
                        });
                        continue;
                    }
                    interrupt(
                        frame,
                        messages,
                        events,
                        event_index,
                        buff,
                        view,
                        &room.world,
                    );
                } else {
                    frame.phase4_impacts_health.extend(messages);
                }
            }
        }
        room.project_observer_scenes(|view| {
            if !view.knows(target) {
                return None;
            }
            let mut messages = project(view, true)?;
            anchor_slide(view, tick, target, &mut messages);
            Some(messages)
        });
    }
}

#[cfg(test)]
#[path = "stun_tests.rs"]
mod tests;
