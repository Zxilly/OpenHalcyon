//! Resolve contacts shared by the visibility and combat passes after the
//! interruption groups have been placed on each individual connection.
use super::*;
use crate::Opcode;
use halcyon_protocol::{ActorResource, Fields, ResourceChange, VisibilityBody};
use halcyon_sim::LifecycleEvent;

fn grant(message: &Message) -> Option<BuffPrefix> {
    if message.is(Opcode::ApplyBuffCompact)
        && let Ok(Fields::BuffApplication(app)) = message.fields()
    {
        return Some(app.prefix);
    }
    None
}

fn anchor(message: &Message) -> Option<PositionBody> {
    message
        .is(Opcode::MoveToCorrection)
        .then(|| PositionBody::read_body(&message.body).ok())?
}

fn refresh_sight(frame: &mut SeatTickFrame, world: &World, view: &View, team: u8) {
    // A reveal can restore the previous slow/silence just before
    // this tick's contact reapplies it. Only the live contact owns the grant.
    frame.phase1_declare_aoi.retain(|message| {
        let Some(old) = grant(message) else {
            return true;
        };
        !frame
            .phase4_impacts_health
            .iter()
            .chain(&frame.phase3_cast_launch)
            .chain(&frame.phase5_cleanup_clock)
            .filter_map(grant)
            .any(|new| {
                old.target == new.target
                    && old.source == new.source
                    && old.instance == new.instance
                    && old.definition == new.definition
                    && old.duration() > 0.
                    && old.duration() < new.duration()
            })
    });
    for fix in frame.phase1_declare_aoi.iter().filter_map(anchor) {
        let Some(id) = fix.actor.checked_sub(wire_id(0).into()) else {
            continue;
        };
        let Some(index) = world.entities.gameplay_index(id) else {
            continue;
        };
        let hero = world.entities.view(index);
        if hero.kind != Kind::Hero
            || hero.team == team
            || hero.hp() <= 0.
            || !world.visible_index(team, index)
            || !view.knows(id)
            || !frame.phase1_declare_aoi.iter().any(|message| {
                message.is(Opcode::ModifyVisibility)
                    && VisibilityBody::read_body(&message.body).is_ok_and(|row| {
                        row.actor == fix.actor
                            && row.index == team + 1
                            && VisibilityBody::is_visible_with_masks(row.state, row.masks)
                    })
            })
        {
            continue;
        }
        // A hidden heal need not have a public impact. Restore the balance
        // after this tick's deltas, as for a masked rejoin.
        if !frame
            .phase5_cleanup_clock
            .iter()
            .filter_map(ResourceChange::read)
            .any(|r| r.actor == fix.actor && r.resource() == ActorResource::Hp && r.set_mode == 1)
        {
            frame.phase5_cleanup_clock.push(
                ResourceChange {
                    actor: fix.actor,
                    value: hero.hp(),
                    index: ActorResource::Hp.raw(),
                    set_mode: 1,
                    flags: [1, 0],
                }
                .message(),
            );
        }
    }
}

fn carry(world: &World, view: &View, frame: &mut SeatTickFrame, target: u32, pos: Position) {
    let Some(actor) = view.mirror.get(target) else {
        return;
    };
    let last = actor.last_known_pos;
    if !actor.visible || (last.x - pos.x).hypot(last.y - pos.y) < 0.5 {
        return;
    }
    let wire = wire_id(target);
    let hit = &frame.phase4_impacts_health;
    // The first lock has its own anchor. Subsequent carried steps have
    // no walking path, including the final step as Eaten expires.
    if !hit
        .iter()
        .filter_map(anchor)
        .any(|p| p.actor == u32::from(wire))
        && world.active_actor_buffs(target).iter().any(|b| {
            b.kind == SimBuffKind::GrumpjawEaten
                || (b.kind == SimBuffKind::Silence
                    && world.entities.gameplay_index(b.source).is_some_and(|i| {
                        world.entities[i].type_id == EntityTemplate::Grumpjaw.as_raw()
                    }))
        })
    {
        // Keep the carried step ahead of any overlapping stun marker.
        frame
            .phase2_movement
            .push(Message::position(wire, pos.x, pos.y));
    }
}

pub(super) fn resume_lock(
    world: &World,
    view: &View,
    frame: &mut SeatTickFrame,
    buff: ActiveSimBuff,
) {
    // Repeated stuns normally send only a marker. During lost sight the
    // previous lock on this connection may already have expired.
    let target = buff.target;
    if !world
        .entities
        .gameplay_index(target)
        .is_some_and(|i| world.entities[i].kind == Kind::Hero)
        || view.aral_stuns.0.iter().any(|(&(id, key), &end)| {
            id == target && key != buff.instance && end.is_some_and(|t| t > world.tick)
        })
    {
        return;
    }
    let hit = &mut frame.phase4_impacts_health;
    let needle = marker(buff);
    if let Some(i) = hit.iter().position(|m| *m == needle)
        && !hit[..i].iter().filter_map(grant).any(|g| {
            g.target == u32::from(wire_id(target))
                && g.definition == BuffDefinition::Stunned.as_raw()
        })
        && let Some(group) = opening(world, buff)
    {
        interrupt(frame, group, None, target, view, world.tick, i);
    }
}

fn terrain(world: &World, batch: &mut Batch) {
    for m in batch {
        if let Some(mut travel) = m.forced_move()
            && travel.mode == ForcedMoveMode::Knockback
            && travel.destination[1] == 0.
            && let Some(height) = world.dash_height(Position {
                x: travel.destination[0],
                y: travel.destination[2],
            })
        {
            travel.destination[1] = height;
            *m = travel.encode_padded();
        }
    }
}

pub(super) fn finish(room: &Room, events: &[Event], frames: &mut [SeatTickFrame]) {
    let world = &room.world;
    for (seat, (frame, view)) in frames.iter_mut().zip(&room.scene_views).enumerate() {
        if !frame.phase1_declare_aoi.is_empty() {
            refresh_sight(frame, world, view, world.entities[seat].team);
        }
        for batch in [
            &mut frame.phase2_movement,
            &mut frame.phase3_cast_launch,
            &mut frame.phase4_impacts_health,
        ] {
            terrain(world, batch);
        }
        for event in events {
            match *event {
                Event::Lifecycle(LifecycleEvent::Move { id, position })
                    if world.entities.gameplay_index(id).is_some_and(|i| {
                        world.entities[i].kind == Kind::Hero
                            && world.entities.walked_position(i, world.tick).is_none()
                    }) =>
                {
                    carry(world, view, frame, id, position);
                }
                _ => {}
            }
        }
    }
}
