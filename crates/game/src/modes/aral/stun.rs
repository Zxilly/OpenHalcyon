//! ARAL interruptions. An activation clears every controller entry,
//! including unlearned abilities and the system and basic-attack selectors.
use crate::abilities::hero_wire::contacts;
use crate::replication::{Batch, SeatTickFrame, messages::wire_id, slots::tower_aggro::View};
use crate::{Message, Room};
use halcyon_data::{EntityTemplate, hero_basic_attack_profile_by_raw};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix, CancelAbilityBody,
    ForcedMoveMode, PositionBody,
};
use halcyon_sim::{
    ActiveSimBuff, AralItem, CombatEvent, Event, ForcedMoveKind, Kind, Position, SimBuffKind, World,
};

mod projection;

// The shared cast projection supplies the legacy three-second visual.
// Gift of Fire uses a ranked duration, including after its caster dies.
// Finalize the grants already selected for each witness, preserving their
// instances and visibility. Do not infer new targets from the end-of-tick map.
fn arcane_fire(world: &World, event: &Event) -> Option<(u32, f32)> {
    use halcyon_data::{AbilityParameter, AbilitySlot, GameData};
    let Event::Combat(CombatEvent::Cast {
        source,
        slot: halcyon_sim::AbilitySlot::A,
        ..
    }) = *event
    else {
        return None;
    };
    let index = world.entities.gameplay_index(source)?;
    if world.entities[index].type_id != EntityTemplate::Adagio.as_raw() {
        return None;
    }
    let rank = world.entities.ability_ranks(index)[AbilitySlot::A.ordinal()];
    let durations = GameData::builtin().ability_ranks_for_slot(
        EntityTemplate::Adagio,
        AbilitySlot::A,
        AbilityParameter::ArcaneFireDuration.as_str(),
    )?;
    Some((
        u32::from(wire_id(source)),
        *durations.get(usize::from(rank.checked_sub(1)?))?,
    ))
}

fn time_fire(batch: &mut [Message], (source, seconds): (u32, f32)) {
    for message in batch {
        if message.is(crate::Opcode::ApplyBuffCompact)
            && let Ok(halcyon_protocol::Fields::BuffApplication(mut grant)) = message.fields()
            && grant.prefix.source == source
            && grant.prefix.definition == BuffDefinition::AdagioArcaneFire.as_raw()
        {
            grant.prefix.set_duration(seconds);
            *message = grant.to_message().expect("ranked Arcane Fire");
        }
    }
}

pub(crate) fn time_fire_grants(world: &World, events: &[Event], frames: &mut [SeatTickFrame]) {
    for fire in events.iter().filter_map(|event| arcane_fire(world, event)) {
        for frame in &mut *frames {
            time_fire(&mut frame.phase3_cast_launch, fire);
            time_fire(&mut frame.phase4_impacts_health, fire);
        }
    }
}

fn marker(buff: ActiveSimBuff) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            target: u32::from(wire_id(buff.target)),
            source: u32::from(wire_id(buff.source)),
            // ARAL 04 #22822, #83909 and #97739 truncate 0.6 and 1.2.
            duration_bits: BuffPrefix::truncated_duration_bits(buff.remaining_seconds),
            instance: buff.instance,
            definition: BuffDefinition::Stunned.as_raw(),
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .expect("compact stun")
}

#[derive(Default)]
pub(crate) struct Witnesses(
    std::collections::BTreeMap<(u32, u32), Option<u64>>,
    Vec<(u64, CancelAbilityBody)>,
);

impl Witnesses {
    // The attack reservation can be retired in the next simulation step
    // when the stun arrived after the windup pass. Its selector was already
    // cleared by this viewer's sweep. Never coalesce a later stun group.
    fn sweep(&mut self, tick: u64, packets: &[Message]) {
        self.1.retain(|(when, _)| *when == tick);
        self.1.extend(
            packets
                .iter()
                .filter(|m| m.is(crate::Opcode::CancelAbility))
                .filter_map(|m| CancelAbilityBody::read_exact_or_padded(&m.body).ok())
                .filter(|c| c.is_item == 0)
                .map(|c| (tick, c)),
        );
    }

    fn retire_windups(&self, tick: u64, batch: &mut Batch) {
        if tick > 0 && self.1.first().is_some_and(|(when, _)| *when == tick - 1) {
            batch.retain(|m| {
                !m.is(crate::Opcode::CancelAbility)
                    || !CancelAbilityBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|c| self.1.contains(&(tick - 1, c)))
            });
        }
    }

    fn remember(&mut self, target: u32, instance: u32) {
        self.0.insert((target, instance), None);
    }

    pub(crate) fn contains(&self, target: u32, instance: u32) -> bool {
        self.0.contains_key(&(target, instance))
    }

    pub(crate) fn forget(&mut self, target: u32) {
        self.0.retain(|&(actor, _), _| actor != target);
    }

    fn deadline(&mut self, target: u32, instance: u32, tick: u64, seconds: f32) {
        if let Some(end) = self.0.get_mut(&(target, instance)) {
            let ticks = (seconds * halcyon_sim::TICK_HZ as f32).round() as u64;
            *end = Some(tick + ticks.max(1));
        }
    }

    fn witnessed(&mut self, target: u32, instance: u32, change: BuffChange) -> bool {
        if matches!(change, BuffChange::Duration(_)) {
            self.contains(target, instance)
        } else {
            self.0.remove(&(target, instance)).is_some()
        }
    }
}

fn tracks(world: &World, target: u32) -> bool {
    world
        .entities
        .gameplay_index(target)
        .is_some_and(|i| matches!(world.entities[i].kind, Kind::Hero | Kind::Minion))
}

/// Live grants are recorded by the projection that actually sent them.
/// Only restore a previous grant once the new scene has its final slots.
pub(crate) fn restore(world: &World, view: &mut View, batch: &[Message]) {
    if !world.is_aral_lane() {
        return;
    }
    for message in batch {
        if matches!(
            message.known_opcode(),
            Some(crate::Opcode::ApplyBuffCompact | crate::Opcode::ApplyBuffExtended)
        ) && let Ok(halcyon_protocol::Fields::BuffApplication(application)) = message.fields()
            && application.prefix.definition == BuffDefinition::Stunned.as_raw()
            && let Some(target) = application.prefix.target.checked_sub(wire_id(0).into())
            && let Some(source) = application.prefix.source.checked_sub(wire_id(0).into())
            && view.knows(source)
            && view.knows(target)
            && tracks(world, target)
        {
            view.aral_stuns
                .remember(target, application.prefix.instance);
            view.aral_stuns.deadline(
                target,
                application.prefix.instance,
                world.tick,
                application.prefix.duration(),
            );
        }
    }
}

/// Charge cancellations belong to one effective stun within this frame.
/// A later stun on the same actor cannot borrow the earlier cancellation.
#[derive(Clone, Debug, Default)]
pub(crate) struct Interruptions(Vec<(ActiveSimBuff, Batch)>);

impl Interruptions {
    pub(crate) fn open(&mut self, buff: ActiveSimBuff) {
        self.0.push((buff, Vec::new()));
    }

    pub(crate) fn active(&mut self, target: u32) -> Option<&mut Batch> {
        self.0
            .iter_mut()
            .rev()
            .find(|(buff, _)| buff.target == target)
            .map(|(_, batch)| batch)
    }

    fn for_contact(&self, contact: &Contact) -> &[Message] {
        self.0
            .iter()
            .find(|(buff, _)| contact.matches(buff.source, buff.target, buff.instance))
            .map_or(&[], |(_, batch)| batch.as_slice())
    }
}

/// The opening and charge cleanup are shared. Each connection retains
/// its own declarations, movement witness and control instances.
pub(crate) struct Contact {
    buff: ActiveSimBuff,
    packets: Batch,
    tracked: bool,
}

impl Contact {
    pub(crate) fn mark(world: &World, buff: ActiveSimBuff) -> Self {
        // Tower and crystal flashes have no controller or subsequent
        // mutation. A second lock on a unit owns an independent clock.
        let tracked = tracks(world, buff.target);
        Self {
            buff,
            packets: vec![marker(buff)],
            tracked,
        }
    }

    pub(crate) fn new(world: &World, buff: ActiveSimBuff) -> Option<Self> {
        Some(Self {
            buff,
            packets: opening(world, buff)?,
            tracked: true,
        })
    }

    pub(crate) fn actors(&self) -> (u32, u32) {
        (self.buff.source, self.buff.target)
    }

    pub(crate) fn matches(&self, source: u32, target: u32, instance: u32) -> bool {
        self.actors() == (source, target) && self.buff.instance == instance
    }

    pub(crate) fn follow(&mut self, message: Message) {
        self.packets.push(message);
    }

    pub(crate) fn seat(&self, view: &mut View, out: &mut Batch) {
        if self.tracked {
            view.aral_stuns
                .remember(self.buff.target, self.buff.instance);
        }
        out.push(self.packets[0].clone());
    }

    pub(crate) fn observer(
        &self,
        view: &mut View,
        witnessed: bool,
        interruptions: &Interruptions,
        out: &mut Batch,
    ) {
        if witnessed {
            self.seat(view, out);
        } else if view.knows(self.buff.target) {
            out.extend_from_slice(interruptions.for_contact(self));
        }
    }

    fn with_cleanup(&self, cleanup: &[Message]) -> Batch {
        let mut batch = self.packets.clone();
        if !cleanup.is_empty() {
            let before = batch
                .iter()
                .position(|m| m.is(crate::Opcode::CancelAbility))
                .unwrap_or(batch.len());
            batch.splice(before..before, cleanup.iter().cloned());
        }
        batch
    }
}

fn opening(world: &World, buff: ActiveSimBuff) -> Option<Batch> {
    let victim = world
        .entities
        .view(world.entities.gameplay_index(buff.target)?);
    if victim.kind == Kind::Minion && (victim.hp() <= 0. || buff.source == buff.target) {
        return None;
    }
    controller(
        buff,
        victim.kind,
        victim.type_id,
        victim.position(),
        victim
            .aral_inventory
            .iter()
            .flat_map(|bag| bag.slots())
            .flatten()
            .copied(),
    )
}

/// The controller owns every selector through the last basic swing, then
/// exactly one reference per held active item, independent of slot order.
fn controller(
    buff: ActiveSimBuff,
    kind: Kind,
    template: u16,
    pos: Position,
    items: impl Iterator<Item = AralItem>,
) -> Option<Batch> {
    let last = match kind {
        Kind::Hero => {
            let profile = hero_basic_attack_profile_by_raw(template)?;
            profile
                .crit_selector
                .max(profile.default_selector)
                .max(profile.alt_selector)
        }
        // All 41 lane interruptions include two more slots than the
        // basic swings alone. 8033dd36 #6966 and ff8a37e1 #46633.
        Kind::Minion => match EntityTemplate::from_raw(template)? {
            EntityTemplate::RangedMinion | EntityTemplate::LeadMinion => 3,
            EntityTemplate::TankMinion => 4,
            _ => return None,
        },
        _ => return None,
    };
    let actor = u32::from(wire_id(buff.target));
    let mut out = vec![
        marker(buff),
        Message::position(wire_id(buff.target), pos.x, pos.y),
    ];
    out.extend((0..=last).map(|selector| {
        CancelAbilityBody {
            actor,
            reference: u32::from(selector),
            cancel_shared: 0,
            is_item: 0,
        }
        .encode()
    }));
    if kind == Kind::Hero {
        // All 143 retail ARAL item cancellations carry byte 8 = 0 (`cancel_shared = 0`),
        // byte 9 = 1 (`is_item = 1`), matching `libGameKindred.so` `0xc5a0ac` and `Vainglory.exe` `0x94ce50`.
        let mut handles = items
            .filter(|item| item.has_activation())
            .map(|item| item.instance)
            .collect::<Vec<_>>();
        handles.sort_unstable();
        out.extend(handles.into_iter().map(|reference| {
            CancelAbilityBody {
                actor,
                reference,
                cancel_shared: 0,
                is_item: 1,
            }
            .encode()
        }));
    }
    Some(out)
}

struct Launch {
    movement_index: usize,
    origin: Position,
    destination: Position,
    stun_first: bool,
}

impl Launch {
    fn anchor(&self, target: u32) -> Message {
        Message::position(wire_id(target), self.origin.x, self.origin.y)
    }

    // Visibility can return on the impact tick, after the simulation has
    // already placed the victim at the end of the knockback. The client
    // still has to play the entire trip from the stun's launch point.
    fn align_reveal(&self, target: u32, declarations: &mut [Message]) {
        let actor = u32::from(wire_id(target));
        for message in declarations {
            if message.is(crate::Opcode::MoveToCorrection)
                && let Ok(point) = PositionBody::read_body(&message.body)
                && point.actor == actor
                && [point.x, point.y] == [self.destination.x, self.destination.y]
            {
                *message = self.anchor(target);
            }
        }
    }
}

#[test]
fn knockback_reveal_uses_the_stun_origin_only_for_its_own_landing_point() {
    let flight = Launch {
        movement_index: 0,
        origin: Position { x: 76.6, y: 14.46 },
        destination: Position { x: 86.68, y: 20.98 },
        stun_first: true,
    };
    let landing = Message::position(wire_id(5), 86.68, 20.98);
    let other = Message::position(wire_id(4), 86.68, 20.98);
    let earlier = Message::position(wire_id(5), 74.04, 15.28);
    let mut reveal = [earlier.clone(), other.clone(), landing];
    flight.align_reveal(5, &mut reveal);
    assert_eq!(
        reveal,
        [earlier, other, Message::position(wire_id(5), 76.6, 14.46)]
    );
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
            origin,
            destination,
            stun_first: stun_index < index,
        })
    });
    let first = matching.next()?;
    matching.next().is_none().then_some(first)
}

/// A knockback that replaces an existing slide has its own origin
/// and DisplacementInterruption (ff8a37e1 #9297..9299). Keep that pair
/// with its launch, not on an overlapping Stunned marker, which has no
/// interruption selectors of its own.
fn anchor_interrupted_slide(
    frame: &mut SeatTickFrame,
    events: &[Event],
    index: usize,
    buff: ActiveSimBuff,
) {
    let hits = &mut frame.phase4_impacts_health;
    let Some(at) = hits.iter().position(|m| *m == marker(buff)) else {
        return;
    };
    let Some(interruption) = hits.get(at + 2) else {
        return;
    };
    let actor = u32::from(wire_id(buff.target));
    if !matches!(interruption.fields(), Ok(halcyon_protocol::Fields::BuffApplication(b))
        if b.prefix.target == actor && b.prefix.source == actor
            && b.prefix.definition == BuffDefinition::DisplacementInterruption.as_raw())
    {
        return;
    }
    if let Some(flight) = launch(events, index, buff, &frame.phase2_movement)
        && hits[at + 1] == flight.anchor(buff.target)
    {
        let after = flight.movement_index + 1;
        frame
            .phase2_movement
            .splice(after..after, hits.drain(at + 1..=at + 2));
    }
}

fn covers(group: &[Message], cancel: CancelAbilityBody) -> bool {
    group.iter().any(|m| {
        m.is(crate::Opcode::CancelAbility)
            && CancelAbilityBody::read_exact_or_padded(&m.body).ok() == Some(cancel)
    })
}

/// Windup cancellation is projected with the attack. Cast cancellation
/// follows in the ability pass. Both yield only to a sweep this observer
/// received, including the exact ability or item selector.
pub(crate) fn retain_cancellations(plan: &contacts::Plan<'_>, view: &View, out: &mut Batch) {
    out.retain(|m| {
        if !m.is(crate::Opcode::CancelAbility) {
            return true;
        }
        let Ok(cancel) = CancelAbilityBody::read_exact_or_padded(&m.body) else {
            return true;
        };
        let Some(target) = cancel.actor.checked_sub(wire_id(0).into()) else {
            return false;
        };
        view.knows(target)
            && !plan.interruptions().any(|(_, contact)| {
                contact.buff.target == target
                    && view.aral_stuns.contains(target, contact.buff.instance)
                    && covers(&contact.packets, cancel)
            })
    });
}

fn interrupt(
    frame: &mut SeatTickFrame,
    mut messages: Batch,
    flight: Option<Launch>,
    target: u32,
    view: &View,
    tick: u64,
    marker: usize,
) {
    // A stun interrupts the current windup and cast in the same simulation
    // step. Their individual cancellations can already be queued. The stun
    // group owns the matching selectors, but only on peers that see it.
    let redundant = |message: &Message| {
        message.is(crate::Opcode::CancelAbility)
            && CancelAbilityBody::read_exact_or_padded(&message.body)
                .is_ok_and(|cancel| covers(&messages, cancel))
    };
    frame.phase3_cast_launch.retain(|m| !redundant(m));
    frame.phase5_cleanup_clock.retain(|m| !redundant(m));
    let movement = &mut frame.phase2_movement;
    let correction = |m: &Message| {
        m.is(crate::Opcode::MoveToCorrection)
            && PositionBody::read_body(&m.body).is_ok_and(|p| p.actor == u32::from(wire_id(target)))
    };
    let prior = movement.iter().position(correction);
    let anchor = messages
        .iter_mut()
        .find(|m| correction(m))
        .expect("stun opening correction");
    if let Some(flight) = flight {
        // In ff8a37e1 at 46617/75887 Lance's 0403 and Stunned each
        // have a 042E at the same origin. In b98d3255 at 15369/28023
        // Glaive's full stun group precedes the 0403 + origin instead.
        *anchor = flight.anchor(target);
        flight.align_reveal(target, &mut frame.phase1_declare_aoi);
        let movement_index = flight.movement_index;
        if prior.is_none() {
            movement.insert(movement_index + 1, anchor.clone());
        }
        if flight.stun_first {
            frame.phase4_impacts_health.remove(marker);
            movement.splice(movement_index..movement_index, messages);
            return;
        }
    } else if let Some(index) = prior {
        // Ordinary movement already selected an authoritative point. Move
        // that exact record into the stun group instead of repeating it.
        *anchor = movement.remove(index);
    } else {
        anchor_slide(view, tick, target, &mut messages);
    }
    // A minion can begin a swing in the same step that interrupts it.
    // Keep its play and the full stun opening, sharing the latter's fix.
    if view.mirror.get(target).is_some_and(|actor| !actor.is_hero)
        && let Some(i) = frame.phase3_cast_launch.windows(2).position(|pair| {
            pair[0].is(crate::Opcode::PlayTargetAbility)
                && halcyon_protocol::PlayTargetAbilityBody::read_exact_or_padded(&pair[0].body)
                    .is_ok_and(|play| play.actor == u32::from(wire_id(target)))
                && messages.iter().find(|m| correction(m)) == Some(&pair[1])
        })
    {
        frame.phase3_cast_launch.remove(i + 1);
    }
    // The plan reserved this exact instance in event order. The other
    // contacts, including those with the same source, stay in place.
    frame
        .phase4_impacts_health
        .splice(marker..=marker, messages);
}

// b98d3255 #27716..27784 and ff8a37e1 #57777..57825: a new
// stun during an earlier dash anchors between 0403's launch and goal.
// Every initial retail stun still carries its 042E anchor even when the
// forced-move window has no active horizontal slide (e.g. blink/portal/walk).
fn anchor_slide(view: &View, tick: u64, target: u32, messages: &mut Batch) {
    if !view.mirror.in_forced_move(target, tick) {
        return;
    }
    if let Some(pos) = view.mirror.get(target).and_then(|a| a.slide_position(tick))
        && let Some(anchor) = messages
            .iter_mut()
            .find(|m| m.is(crate::Opcode::MoveToCorrection))
    {
        *anchor = Message::position(wire_id(target), pos.x, pos.y);
    }
}

/// The observer's one event stream already contains movement in simulation
/// order. Resolve only grants actually seen by this connection, after all
/// its movement has been selected, including a knockback after the stun.
pub(crate) fn finish_observer(
    world: &World,
    plan: &contacts::Plan<'_>,
    view: &mut View,
    interruptions: &Interruptions,
    out: &mut Batch,
) {
    retain_cancellations(plan, view, out);
    view.aral_stuns.retire_windups(world.tick, out);
    for fire in plan
        .events()
        .iter()
        .filter_map(|event| arcane_fire(world, event))
    {
        time_fire(out, fire);
    }
    for (index, contact) in plan.interruptions() {
        let Some(marker) = out.iter().position(|m| m == &contact.packets[0]) else {
            continue;
        };
        let mut group = contact.with_cleanup(interruptions.for_contact(contact));
        view.aral_stuns.sweep(world.tick, &contact.packets);
        if let Some(flight) = launch(plan.events(), index, contact.buff, out) {
            let origin = flight.anchor(contact.buff.target);
            group[1] = origin.clone();
            // Insert the later edit first to keep both original offsets.
            if flight.movement_index < marker {
                out.splice(marker..=marker, group);
                out.insert(flight.movement_index + 1, origin);
            } else {
                out.insert(flight.movement_index + 1, origin);
                out.splice(marker..=marker, group);
            }
        } else {
            anchor_slide(view, world.tick, contact.buff.target, &mut group);
            out.splice(marker..=marker, group);
        }
    }
}

fn collect_change(
    room: &mut Room,
    frames: &mut [SeatTickFrame],
    target: u32,
    instance: u32,
    change: BuffChange,
) {
    // A lane actor may have despawned. Retire its witnesses regardless
    // of the slot table. Only living heroes carry explicit updates: the
    // client clears a stun by itself on death.
    let alive_hero = room.world.entities.gameplay_index(target).is_some_and(|i| {
        room.world.entities[i].kind == Kind::Hero
            && room.world.entities.lifecycle(i).alive
            && room.world.entities.hp(i) > 0.
    });
    let tick = room.world.tick;
    let update = |view: &mut View| {
        if !view.aral_stuns.witnessed(target, instance, change)
            || matches!(change, BuffChange::Timeout)
            || !alive_hero
            || !view.knows(target)
        {
            return None;
        }
        if let BuffChange::Duration(seconds) = change {
            view.aral_stuns.deadline(target, instance, tick, seconds);
        }
        BuffMutation {
            target: wire_id(target).into(),
            instance,
            change,
            padding: &[],
        }
        .to_message()
        .ok()
    };
    for ((view, frame), seat) in room.scene_views.iter_mut().zip(frames).zip(&room.seats) {
        if let Some(message) = update(view)
            && seat.gameplay_peer().is_some()
            && seat.scene_events_ready()
        {
            frame.phase4_impacts_health.push(message);
        }
    }
    room.project_observer_scenes(|view| update(view).map(|message| vec![message]));
}

fn collect_opening(
    room: &mut Room,
    frames: &mut [SeatTickFrame],
    events: &[Event],
    index: usize,
    contact: &Contact,
    cleanup: &[Message],
) {
    let buff = contact.buff;
    let target = buff.target;
    let tick = room.world.tick;
    for (i, (frame, view)) in frames.iter_mut().zip(&mut room.scene_views).enumerate() {
        let seat = &room.seats[i];
        if seat.gameplay_peer().is_none() || !seat.scene_events_ready() || !view.knows(target) {
            continue;
        }
        let marker = frame
            .phase4_impacts_health
            .iter()
            .position(|m| *m == contact.packets[0]);
        let Some(marker) = marker else {
            // The stance belongs to the victim. Even a viewer that did
            // not see the attacker must be able to leave a visible stance.
            let viewer = &room.world.entities[i];
            if !cleanup.is_empty()
                && (viewer.id == target
                    || room.visible[usize::from(viewer.team)].contains(&target)
                        && room
                            .world
                            .entities
                            .gameplay_index(target)
                            .is_some_and(|t| room.world.visible_index(viewer.team, t)))
            {
                frame.phase4_impacts_health.extend_from_slice(cleanup);
            }
            continue;
        };
        let flight = launch(events, index, buff, &frame.phase2_movement);
        view.aral_stuns.sweep(tick, &contact.packets);
        interrupt(
            frame,
            contact.with_cleanup(cleanup),
            flight,
            target,
            view,
            tick,
            marker,
        );
    }
}

pub(crate) fn collect_plan(
    room: &mut Room,
    plan: &contacts::Plan<'_>,
    frames: &mut [SeatTickFrame],
    interruptions: &Interruptions,
) {
    if !room.legacy_aral() {
        return;
    }
    for (view, frame) in room.scene_views.iter().zip(&mut *frames) {
        view.aral_stuns
            .retire_windups(room.world.tick, &mut frame.phase3_cast_launch);
        view.aral_stuns
            .retire_windups(room.world.tick, &mut frame.phase5_cleanup_clock);
    }
    time_fire_grants(&room.world, plan.events(), frames);
    for (index, event) in plan.events().iter().enumerate() {
        match *event {
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == SimBuffKind::Stun =>
            {
                if let Some(contact) = plan.interrupt(index) {
                    collect_opening(
                        room,
                        frames,
                        plan.events(),
                        index,
                        contact,
                        interruptions.for_contact(contact),
                    );
                }
                for view in &mut room.scene_views {
                    view.aral_stuns.deadline(
                        buff.target,
                        buff.instance,
                        room.world.tick,
                        buff.remaining_seconds,
                    );
                }
            }
            Event::Combat(CombatEvent::StunMarker { buff }) => {
                // Consult the preceding grants before processing later cancellations
                // on the same tick (including Alpha entering reboot).
                for (frame, view) in frames.iter_mut().zip(&mut room.scene_views) {
                    anchor_interrupted_slide(frame, plan.events(), index, buff);
                    projection::resume_lock(&room.world, view, frame, buff);
                    view.aral_stuns.deadline(
                        buff.target,
                        buff.instance,
                        room.world.tick,
                        buff.remaining_seconds,
                    );
                }
            }
            Event::Combat(CombatEvent::BuffUpdated {
                target,
                instance,
                remaining_seconds: Some(t),
                ..
            }) => collect_change(room, frames, target, instance, BuffChange::Duration(t)),
            Event::Combat(CombatEvent::BuffRemoved {
                target,
                instance,
                timed_out,
            }) => collect_change(
                room,
                frames,
                target,
                instance,
                if timed_out {
                    BuffChange::Timeout
                } else {
                    BuffChange::Cancel
                },
            ),
            _ => {}
        }
    }
    projection::finish(room, plan.events(), frames);
}

#[cfg(test)]
#[path = "stun_tests.rs"]
mod tests;
