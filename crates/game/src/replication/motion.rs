//! A displacement, redirect or interruption has one encoding per event.
//! Each native connection applies that transition to its own route.
use super::{
    Batch,
    messages::wire_id,
    mirror,
    slots::{point_move, tower_aggro::View},
};
use crate::Message;
use halcyon_protocol::{ActorBounceBody, BuffDefinition, Fields, Opcode};
use halcyon_sim::{CombatEvent, Event, ForcedMoveKind as Kind, Position, World};

pub(crate) struct Change {
    actor: u32,
    tick: u64,
    transition: Transition,
    packets: Batch,
    placement: Placement,
}

/// Walk suppression always begins in the movement pass, even when the
/// launch follows the hit that produced it. Only the source-dependent
/// suffix requires both actors to be known and visible.
enum Placement {
    Movement,
    AtEvent { source: u32, effects: Batch },
}

enum Transition {
    Launch(Launch),
    Redirect,
    Interrupt(Position),
}

struct Launch {
    kind: Kind,
    origin: Position,
    destination: Position,
    speed: f32,
    seconds: f32,
}

/// ARAL 02 #27464..70. An origin belongs to each successive launch,
/// bounce and delayed control. An unrelated correction still coalesces.
pub(super) fn requires_anchor(message: &Message, actor: u32) -> bool {
    match message.known_opcode() {
        Some(Opcode::AutoActorBounce) => ActorBounceBody::read_exact_or_padded(&message.body)
            .is_ok_and(|bounce| bounce.actor == actor),
        Some(Opcode::ApplyBuffExtended) => matches!(message.fields(),
            Ok(Fields::BuffApplication(b)) if b.prefix.target == actor
                && b.prefix.definition == BuffDefinition::DelayedStun.as_raw()),
        _ => message
            .forced_move()
            .is_some_and(|movement| movement.actor == actor),
    }
}

impl Change {
    pub(crate) fn launch(world: &World, event: &Event) -> Option<Self> {
        let Event::Combat(CombatEvent::ForcedMove {
            actor,
            kind,
            origin,
            destination,
            speed,
            height,
            duration_seconds,
            ..
        }) = *event
        else {
            return None;
        };
        let mut packets = Vec::new();
        mirror::encode_forced_move(
            world,
            actor,
            kind,
            origin,
            destination,
            speed,
            height,
            duration_seconds,
            &mut packets,
        );
        if packets.is_empty() {
            return None;
        }
        let (speed, seconds) = if matches!(kind, Kind::Blink | Kind::Portal) {
            (0., 0.)
        } else {
            (speed, duration_seconds)
        };
        Some(Self {
            actor,
            tick: world.tick,
            transition: Transition::Launch(Launch {
                kind,
                origin,
                destination,
                speed,
                seconds,
            }),
            packets,
            placement: Placement::Movement,
        })
    }

    pub(crate) fn anchor(&mut self, before: Option<Message>) {
        let Transition::Launch(m) = &self.transition else {
            return;
        };
        if let Some(marker) = before {
            self.packets.insert(0, marker);
        }
        self.packets.push(Message::position(
            wire_id(self.actor),
            m.origin.x,
            m.origin.y,
        ));
    }

    pub(crate) fn at_event(&mut self, source: u32, effects: Batch) {
        self.placement = Placement::AtEvent { source, effects };
    }

    /// place_spell_actor publishes the simulated destination immediately
    /// before the launch. Sending that as a correction would skip the trip.
    pub(crate) fn departure(&self, actor: u32, point: Position) -> Option<Position> {
        let Transition::Launch(m) = &self.transition else {
            return None;
        };
        (self.actor == actor
            && m.destination == point
            && matches!(self.placement, Placement::AtEvent { .. }))
        .then_some(m.origin)
    }

    pub(crate) fn redirect(tick: u64, actor: u32, point: Position) -> Self {
        Self {
            actor,
            tick,
            transition: Transition::Redirect,
            packets: vec![Message::position(wire_id(actor), point.x, point.y)],
            placement: Placement::Movement,
        }
    }

    /// A replacement effect is projected separately at contact. Both
    /// presentations still retire the same movement on its recipients.
    pub(crate) fn interrupt(world: &World, actor: u32, point: Position, replaced: bool) -> Self {
        let packets = if replaced {
            Vec::new()
        } else {
            vec![point_move::stop(world, actor, point)]
        };
        Self {
            actor,
            tick: world.tick,
            transition: Transition::Interrupt(point),
            packets,
            placement: Placement::Movement,
        }
    }

    fn admit(&self, view: &mut View) -> bool {
        let (actor, tick) = (self.actor, self.tick);
        if !view.knows(actor) {
            return false;
        }
        match &self.transition {
            Transition::Launch(m) => {
                if matches!(m.kind, Kind::Dash | Kind::Knockback | Kind::Pull)
                    && view
                        .mirror
                        .is_duplicate_forced_move(actor, m.kind, m.destination, tick)
                {
                    return false;
                }
                view.mirror.mark_forced_move(
                    actor,
                    m.kind,
                    m.origin,
                    m.destination,
                    m.speed,
                    m.seconds,
                    tick,
                );
                view.movement.remove(actor);
            }
            Transition::Redirect => {
                // A new walk may already own the movement controller.
                if !view.mirror.release_slide(actor, tick) {
                    return false;
                }
            }
            Transition::Interrupt(point) => {
                if !view.mirror.interrupt_slide(actor, *point, tick) {
                    return false;
                }
                view.movement.remove(actor);
            }
        }
        true
    }

    fn emit(&self, visible: impl Fn(u32) -> bool, out: &mut Batch) {
        out.extend_from_slice(&self.packets);
        if let Placement::AtEvent { source, effects } = &self.placement
            && visible(*source)
            && visible(self.actor)
        {
            out.extend_from_slice(effects);
        }
    }

    pub(crate) fn deliver_observer(&self, view: &mut View, native_scene: bool, out: &mut Batch) {
        // Bare Rise observers track fixed hero slots, but still receive
        // unslotted actors' movement directly.
        if !native_scene && !view.knows(self.actor) {
            self.emit(|_| true, out);
        } else if self.admit(view) {
            self.emit(|actor| view.knows(actor), out);
        }
    }
}

/// Only seats which admitted the exact launch can replay its group in
/// the impact pass. Event identity survives two moves of the same actor.
#[derive(Default)]
pub(super) struct Pending<'a>(Vec<(usize, usize, &'a Change)>);

impl<'a> Pending<'a> {
    pub(super) fn route(
        &mut self,
        index: usize,
        seat: usize,
        change: &'a Change,
        view: &mut View,
        movement: &mut Batch,
    ) {
        if !change.admit(view) {
            return;
        }
        match change.placement {
            Placement::Movement => movement.extend_from_slice(&change.packets),
            Placement::AtEvent { .. } => self.0.push((index, seat, change)),
        }
    }

    /// The earlier movement pass has already updated the mirror, but a
    /// launch attached to a hit is delivered only at its event boundary.
    pub(super) fn precedes(&self, index: usize, seat: usize, actor: u32) -> bool {
        self.0
            .iter()
            .take_while(|(i, ..)| *i < index)
            .any(|(_, viewer, change)| *viewer == seat && change.actor == actor)
    }

    pub(super) fn project(
        &self,
        index: usize,
        views: &[View],
        visible: impl Fn(u32) -> bool,
        frames: &mut [super::SeatTickFrame],
        shared: &mut Batch,
        seats: &[usize],
    ) {
        let start = self.0.partition_point(|&(event, ..)| event < index);
        let rows = &self.0[start..];
        if rows.first().is_none_or(|&(event, ..)| event != index) {
            return;
        }
        super::SeatTickFrame::flush_impacts(shared, seats, frames);
        for &(_, seat, change) in rows.iter().take_while(|&&(event, ..)| event == index) {
            change.emit(
                |actor| views[seat].knows(actor) && visible(actor),
                &mut frames[seat].phase4_impacts_health,
            );
        }
    }
}
