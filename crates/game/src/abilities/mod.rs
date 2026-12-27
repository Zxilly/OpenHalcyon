use halcyon_data::EntityTemplate;
use halcyon_sim::{
    AbilitySlot, CastTarget, Command, Event, Kind, Position, native_learn_operand,
    native_learn_request,
};
use halcyon_sim::{CombatEvent, HeroAbilityEvent, LifecycleEvent, ProgressionEvent};

use crate::replication::{
    Batch,
    messages::{surface_point, wire_id},
};
use crate::transport::{Delivery, TeamBatch};
use crate::{Message, Room};

pub(crate) mod catalog;
pub(crate) mod cooldowns;
pub(crate) mod hero_wire;
pub(crate) mod legacy;

#[allow(unused_imports)]
pub(crate) use hero_wire::{
    AbilityTickFrames, AbilityWireState, TargetedDelivery, collect_tick_frames, sim_buff_to_wire,
};

pub(crate) use legacy::amael::recordable as recordable_amael;
pub(crate) use legacy::chakram_motion::recordable_stop;
pub(crate) use legacy::learned::{passive_delta, range_snapshot, recharge_sync};
pub(crate) use legacy::projectile::recordable as recordable_spell_projectile;
pub(crate) use legacy::reboot::recordable as recordable_reboot;
pub(crate) fn recordable_skedaddle(m: &Message) -> bool {
    legacy::skedaddle::recordable(m)
}
pub(crate) fn recordable_chill_winds(m: &Message) -> bool {
    legacy::chill_winds::recordable_pfx(m)
}
use legacy::{amael, chakram_motion, chill_winds, energy, projectile, reboot, skedaddle};

const AMAEL: u16 = EntityTemplate::Amael.as_raw();
const IDRIS: u16 = EntityTemplate::Idris.as_raw();
const LORELAI: u16 = EntityTemplate::Lorelai.as_raw();

#[derive(Default)]
pub(crate) struct NativeAbilities {
    pub(crate) learned_at: Option<u64>,
    reboot_at_death: std::collections::BTreeMap<u32, legacy::learned::RebootGrant>,
    pending_spear: Option<halcyon_protocol::PlayPointAbilityBody>,
    chakram_height: f32,
    walked_at: Option<u64>,
    release_stop: Option<AbilitySlot>,
    cast: Option<PendingCast>,
    pub(crate) catalog_cast: Option<catalog::PendingCatalogCast>,
    pub(crate) tripwires: catalog::TripwireWireTracker,
}

struct PendingCast {
    slot: AbilitySlot,
    target: CastTarget,
    reply: Message,
    generation: u64,
    interrupted_walk: Option<Position>,
}

// The bespoke routes also deliver movement interruptions and launch
// confirmations to the issuing control connection. All other requests
// use the same selector and target validation as Fold and Rise.
fn uses_aral_handler(hero: u16, state: &NativeAbilities, m: &Message) -> bool {
    use crate::Opcode;
    match m.known_opcode() {
        Some(Opcode::RequestCancelAbility) => state.cast.is_some(),
        Some(Opcode::RequestUpgradeAbility) => true,
        Some(Opcode::RequestPointAbility) => {
            halcyon_protocol::RequestPointAbilityBody::read_padded_zero(&m.body)
                .is_ok_and(|req| NativeCast::point_input(hero, req.selector).is_some())
        }
        Some(Opcode::RequestTargetAbility) => {
            matches!(hero, LORELAI | AMAEL)
                && halcyon_protocol::RequestTargetAbilityBody::read_padded_zero(&m.body)
                    .is_ok_and(|req| req.selector == NativeCast::LorelaiC.selector())
        }
        _ => false,
    }
}

pub(crate) fn receive(room: &mut Room, seat: usize, channel: usize, m: Message) -> Batch {
    let actor = room.world.entities.view(seat);
    let connection = &room.seats[seat];
    let Some(peer) = connection.peers[channel].as_ref() else {
        return Vec::new();
    };
    if actor.kind != Kind::Hero {
        return Vec::new();
    }
    if !room.legacy_aral() {
        let shared_control =
            room.shared_scene() && connection.control_world && connection.preamble.confirmed();
        let valid_channel = channel == 1
            || (channel == 0
                && connection.world_actor_written
                && (room.solo_scene() || shared_control));
        if !valid_channel {
            return Vec::new();
        }
        let _ = peer;
        return catalog::receive(room, seat, m);
    }
    if channel != 0 || !connection.world_actor_written || !room.scene_views[seat].knows(actor.id) {
        return Vec::new();
    }
    if !uses_aral_handler(actor.type_id, &connection.native_abilities, &m) {
        return catalog::receive(room, seat, m);
    }
    let generation = peer.generation;
    let id = actor.id;
    let hero = actor.type_id;
    let position = actor.position();
    let aral = room.legacy_aral();
    let state = &mut room.seats[seat].native_abilities;
    match m.known_opcode() {
        Some(crate::Opcode::RequestCancelAbility)
            if aral
                && matches!(
                    halcyon_protocol::RequestCancelAbilityBody::read_padded_zero(&m.body),
                    Ok(req) if req.cancel_flag == 0
                ) =>
        {
            let req = halcyon_protocol::RequestCancelAbilityBody::read_padded_zero(&m.body)
                .expect("validated cancel ability request");
            let Some(pending) = &state.cast else {
                return Vec::new();
            };
            let selector = req.ability_slot;
            if pending.generation != generation
                || NativeCast::for_slot(hero, pending.slot).is_none_or(|c| c.selector() != selector)
                || !room.world.cancel_cast(id, pending.slot, pending.target)
            {
                return Vec::new();
            }
            state.cast = None;
            vec![
                m,
                halcyon_protocol::CancelAbilityBody {
                    actor: u32::from(wire_id(id)),
                    reference: u32::from(selector),
                    is_item: 0,
                    cancel_shared: 0,
                }
                .encode(),
            ]
        }
        Some(crate::Opcode::RequestUpgradeAbility)
            if halcyon_protocol::RequestUpgradeAbilityBody::read_padded_zero(&m.body).is_ok() =>
        {
            let req = halcyon_protocol::RequestUpgradeAbilityBody::read_padded_zero(&m.body)
                .expect("validated upgrade ability request");
            let Some((slot, operand)) = native_learn_request(hero, req.ability_slot)
                .or_else(|| catalog::learn_request(hero, req.ability_slot))
            else {
                return Vec::new();
            };
            if state.learned_at == Some(room.world.tick)
                || room.world.command(id, Command::Learn(slot)).is_err()
            {
                return Vec::new();
            }
            state.learned_at = Some(room.world.tick);
            let grant = Message::ability_learned(u32::from(wire_id(id)), u32::from(operand));
            let mut batch = vec![m, grant];
            legacy::learned::append_effects(room, seat, slot, &mut batch);
            legacy::learned::publish_grant(room, id, slot, Some(seat), &mut batch);
            batch
        }
        Some(crate::Opcode::RequestPointAbility)
            if halcyon_protocol::RequestPointAbilityBody::read_padded_zero(&m.body).is_ok() =>
        {
            let req = halcyon_protocol::RequestPointAbilityBody::read_padded_zero(&m.body)
                .expect("validated point ability request");
            let selector = req.selector;
            let Some(cast) = NativeCast::point_input(hero, selector) else {
                return Vec::new();
            };
            let slot = cast.slot();
            let elevation = crate::replication::messages::movement_point(&room.world, position)[1];
            let Some(coordinates) =
                room.world
                    .project_cast_point(id, slot, Some(elevation), req.coordinates)
            else {
                return Vec::new();
            };
            let [x, height, y] = coordinates;
            let target = CastTarget::Point(Position { x, y });
            if room
                .world
                .command(id, Command::Cast { slot, target })
                .is_ok()
            {
                if hero == IDRIS && slot == AbilitySlot::B {
                    state.chakram_height = height;
                }
                state.cast = Some(PendingCast {
                    generation,
                    slot,
                    target,
                    interrupted_walk: (aral
                        && hero == IDRIS
                        && state.walked_at == Some(room.world.tick))
                    .then_some(position),
                    reply: Message::ability_point_used(
                        u32::from(wire_id(id)),
                        coordinates,
                        selector,
                    ),
                });
                return accept_aral_point(room, id, m);
            }
            Vec::new()
        }
        Some(crate::Opcode::RequestTargetAbility)
            if (hero == LORELAI || (aral && hero == AMAEL))
                && matches!(
                    halcyon_protocol::RequestTargetAbilityBody::read_padded_zero(&m.body),
                    Ok(req) if req.selector == NativeCast::LorelaiC.selector()
                ) =>
        {
            let wire_target = halcyon_protocol::RequestTargetAbilityBody::read_padded_zero(&m.body)
                .expect("validated target ability request")
                .target;
            let Some(target_id) = wire_target.checked_sub(1499) else {
                return Vec::new();
            };
            if hero == AMAEL
                && !(room.scene_views[seat].knows(id)
                    && room.scene_views[seat].knows(target_id)
                    && room.visible[actor.team as usize].contains(&target_id))
            {
                return Vec::new();
            }
            if !room.world.entities.iter_views().any(|e| {
                e.id == target_id
                    && e.id != id
                    && (e.team == actor.team) == (hero == LORELAI)
                    && e.kind == Kind::Hero
                    && e.hp() > 0.0
            }) {
                return Vec::new();
            }
            let slot = AbilitySlot::C;
            let target = CastTarget::Entity(target_id);
            if room
                .world
                .command(id, Command::Cast { slot, target })
                .is_ok()
            {
                state.cast = Some(PendingCast {
                    generation,
                    slot,
                    target,
                    reply: Message::ability_target_used(
                        u32::from(wire_id(id)),
                        wire_target,
                        if hero == AMAEL {
                            NativeCast::AmaelC.selector()
                        } else {
                            NativeCast::LorelaiC.selector()
                        },
                    ),
                    interrupted_walk: (aral
                        && hero == AMAEL
                        && state.walked_at == Some(room.world.tick))
                    .then_some(position),
                });
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Selectors are local to an actor template. The action shape distinguishes
/// a ground point from an allied-actor target.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeCast {
    LorelaiA,
    LorelaiB,
    LorelaiC,
    IdrisB,
    AmaelC,
}
impl NativeCast {
    const fn selector(self) -> u8 {
        match self {
            Self::LorelaiA => 0,
            Self::LorelaiB => 1,
            Self::LorelaiC | Self::AmaelC => 2,
            Self::IdrisB => 3,
        }
    }
    const fn slot(self) -> AbilitySlot {
        match self {
            Self::LorelaiA => AbilitySlot::A,
            Self::LorelaiB | Self::IdrisB => AbilitySlot::B,
            Self::LorelaiC | Self::AmaelC => AbilitySlot::C,
        }
    }
    fn for_slot(hero: u16, slot: AbilitySlot) -> Option<Self> {
        match (hero, slot) {
            (AMAEL, AbilitySlot::C) => Some(Self::AmaelC),
            (IDRIS, AbilitySlot::B) => Some(Self::IdrisB),
            (LORELAI, AbilitySlot::A) => Some(Self::LorelaiA),
            (LORELAI, AbilitySlot::B) => Some(Self::LorelaiB),
            (LORELAI, AbilitySlot::C) => Some(Self::LorelaiC),
            _ => None,
        }
    }
    fn point_input(hero: u16, selector: u8) -> Option<Self> {
        [AbilitySlot::A, AbilitySlot::B]
            .into_iter()
            .filter_map(|slot| Self::for_slot(hero, slot))
            .find(|cast| cast.selector() == selector)
    }
}

// 0412 acknowledges the accepted aim before release. In the complete
// ARAL streams the same viewer sees matching 0412 -> 0416 from other
// heroes too. 0411 entity targets have no such acknowledgement.
fn accept_aral_point(room: &mut Room, source: u32, request: Message) -> Batch {
    witness(room, source, None, &request, None);
    vec![request]
}

// The origin has a generation-bound confirmation on its issuing control socket.
// Every other seat receives one release on its current world stream.
pub(crate) fn witness(
    room: &mut Room,
    source: u32,
    target: Option<u32>,
    message: &Message,
    ally_release: Option<(u8, std::sync::Arc<TeamBatch>)>,
) {
    witness_batch(
        room,
        source,
        target,
        std::slice::from_ref(message),
        ally_release,
    );
}

fn witness_batch(
    room: &mut Room,
    source: u32,
    target: Option<u32>,
    messages: &[Message],
    ally_release: Option<(u8, std::sync::Arc<TeamBatch>)>,
) {
    let needs_spire_registration = source
        .checked_sub(1)
        .and_then(|seat| room.world.entities.get_view(seat as usize))
        .is_some_and(|e| e.id == source && e.type_id == EntityTemplate::Reim.as_raw());
    let mut shared = None;
    let tick = room.world.tick;
    let rank = messages
        .first()
        .is_some_and(|m| m.is(crate::Opcode::GrantAbility));
    for (index, (seat, actor)) in room.seats.iter().zip(&room.world.entities).enumerate() {
        let visible = &room.visible[actor.team as usize];
        if actor.id != source
            && seat.scene_events_ready()
            && visible.contains(&source)
            && (!needs_spire_registration || room.scene_views[index].knows(source))
            && target.is_none_or(|id| visible.contains(&id))
            && let Some(peer) = seat.gameplay_peer()
        {
            if rank {
                let rows = legacy::learned::witnessed_rank(
                    &room.scene_views[index],
                    Some(seat),
                    tick,
                    source,
                    messages,
                );
                if rows.len() != messages.len() {
                    peer.send(Delivery::Team(TeamBatch::new(rows.to_vec())));
                    continue;
                }
            }
            let batch = if let Some((team, release)) = &ally_release
                && *team == actor.team
                && room.scene_views[index].knows(source)
            {
                release
            } else {
                shared.get_or_insert_with(|| TeamBatch::new(messages.to_vec()))
            };
            peer.send(Delivery::Team(batch.clone()));
        }
    }
    if rank && messages.last().and_then(Message::buff_mutation).is_some() {
        room.project_observer_views(|view, _| {
            view.knows(source).then(|| {
                legacy::learned::witnessed_rank(view, None, tick, source, messages).to_vec()
            })
        });
        return;
    }
    room.publish_observers(messages);
}

pub(crate) fn deliver_registered(
    room: &mut Room,
    source: u32,
    team: u8,
    target: Option<u32>,
    out: &[Message],
) {
    let mut shared = None;
    for (index, seat) in room.seats.iter().enumerate() {
        let viewer = room.world.entities.view(index);
        let visible = &room.visible[usize::from(team)];
        if viewer.id != source
            && viewer.team == team
            && visible.contains(&source)
            && room.scene_views[index].knows(source)
            && target.is_none_or(|id| visible.contains(&id) && room.scene_views[index].knows(id))
            && seat.scene_events_ready()
            && let Some(peer) = seat.gameplay_peer()
        {
            // Direct deliveries bypass the frame flush. A later sight entry
            // must know which grants this seat already received, and any
            // delivered 0x0403/0x03FB supersedes the actor's active walk path.
            room.scene_views[index]
                .mirror
                .observe_batch(out, room.world.tick);
            for message in out {
                if let Some(motion) = message.forced_move()
                    && let Some(actor) = motion.actor.checked_sub(u32::from(wire_id(0)))
                {
                    room.scene_views[index].movement.remove(actor);
                } else if message.is(crate::Opcode::StopActor)
                    && let Ok((body, _)) =
                        halcyon_protocol::StopActorBody::read_with_padding(&message.body)
                    && let Some(actor) = body.actor.checked_sub(u32::from(wire_id(0)))
                {
                    room.scene_views[index].movement.remove(actor);
                }
            }
            peer.send(Delivery::Team(
                shared
                    .get_or_insert_with(|| TeamBatch::new(out.to_vec()))
                    .clone(),
            ));
        }
    }
}

fn aral_dash_message(source: u32, goal: Position, speed: f32) -> Message {
    halcyon_protocol::ForcedMove {
        actor: u32::from(wire_id(source)),
        speed,
        destination: [goal.x, f32::from_bits(0x3d192e1f), goal.y],
        mode: halcyon_protocol::ForcedMoveMode::Dash,
    }
    .message()
}

pub(crate) fn recordable_dash(m: &Message) -> bool {
    m.is(crate::Opcode::AutoMoveTo)
        && halcyon_protocol::ForcedMove::read_with_padding(&m.body).is_ok_and(|(motion, tail)| {
            (1500..=1509).contains(&motion.actor)
                && motion.mode == halcyon_protocol::ForcedMoveMode::Dash
                && motion.speed.is_finite()
                && motion.speed > 0.
                && motion.destination.iter().all(|v| v.is_finite())
                && motion.destination[1].to_bits() == 0x3d192e1f
                && tail.iter().all(|&b| b == 0)
        })
}

#[cfg(test)]
pub(crate) fn publish_before_impacts(room: &mut Room, events: &[Event]) {
    publish_before_impacts_inner(room, events, false);
}

pub(crate) fn publish_before_impacts_for_tick(room: &mut Room, events: &[Event]) {
    publish_before_impacts_inner(room, events, true);
}

fn legacy_event_actor(event: &Event) -> Option<u32> {
    match *event {
        Event::Combat(
            CombatEvent::CastStarted { source, .. }
            | CombatEvent::CastReleased { source, .. }
            | CombatEvent::Cast { source, .. },
        ) => Some(source),
        Event::HeroAbility(
            HeroAbilityEvent::HellfireStarted { source, .. }
            | HeroAbilityEvent::VaryaSpearStarted { source, .. }
            | HeroAbilityEvent::VaryaStormStarted { source, .. }
            | HeroAbilityEvent::VaryaDash { source, .. }
            | HeroAbilityEvent::AmaelKick { source, .. }
            | HeroAbilityEvent::ChillWinds { source, .. }
            | HeroAbilityEvent::Skedaddle { source, .. },
        ) => Some(source),
        _ => None,
    }
}

fn publish_before_impacts_inner(room: &mut Room, events: &[Event], defer_after_level: bool) {
    if !room.legacy_aral() {
        return;
    }
    room.ability_wire.deferred_legacy_casts.clear();
    room.ability_wire.defer_legacy_event = None;
    let mut pre_cast_energy_actors = std::collections::HashSet::new();
    hero_wire::varya::expire(&mut room.ability_wire, room.world.tick);
    legacy::learned::publish(room, events);
    for (index, event) in events.iter().enumerate() {
        if defer_after_level {
            match *event {
                Event::Progression(halcyon_sim::ProgressionEvent::Level { id, .. }) => {
                    pre_cast_energy_actors.insert(id);
                }
                Event::Item(halcyon_sim::ItemEvent::FlaskPulse { actor, energy, .. })
                    if energy > 0.0 =>
                {
                    pre_cast_energy_actors.insert(actor);
                }
                _ => {}
            }
        }
        let defer = defer_after_level
            && !pre_cast_energy_actors.is_empty()
            && legacy_event_actor(event)
                .is_some_and(|actor| pre_cast_energy_actors.contains(&actor));
        room.ability_wire.defer_legacy_event = defer.then_some(index);
        if !legacy::recasts::publish(room, &events[index..]) {
            energy::publish(room, event);
        }
        legacy::followups::publish(room, event, index);
        hero_wire::red_mist::open(room, event);
        legacy::lorelai::publish(room, event, events);
        match *event {
            Event::Combat(CombatEvent::CastReleased { source, slot, .. }) => {
                if let Some(i) = room.world.entities.gameplay_index(source)
                    && let Some(seat) = room.seats.get_mut(i)
                {
                    seat.native_abilities.release_stop.take_if(|s| *s == slot);
                }
            }
            Event::Combat(CombatEvent::CastCancelled { source, slot }) => {
                if let Some(i) = room.world.entities.gameplay_index(source)
                    && let Some(seat) = room.seats.get_mut(i)
                {
                    seat.native_abilities
                        .catalog_cast
                        .take_if(|p| p.slot == slot);
                    if seat
                        .native_abilities
                        .release_stop
                        .take_if(|s| *s == slot)
                        .is_some()
                    {
                        let mut batch = vec![];
                        hero_wire::field::stop_walk(room, i, &mut batch);
                        publish_visible(room, &[source], &batch);
                    }
                }
            }
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                if let Some(seat) = room
                    .world
                    .entities
                    .gameplay_index(id)
                    .and_then(|i| room.seats.get_mut(i))
                {
                    seat.native_abilities.release_stop = None;
                    seat.native_abilities.catalog_cast = None;
                }
            }
            _ => {}
        }
        if let Event::HeroAbility(HeroAbilityEvent::AmaelKick {
            source,
            target,
            instance,
            kind,
        }) = *event
        {
            // Ordinary Super Kick is projected with its 041E so the
            // bounce and the two 62s precede damage on each connection.
            if kind == halcyon_sim::KickKind::ElbowDrop {
                amael::publish(room, source, target, instance, kind, events);
            }
        }
        if let Event::HeroAbility(HeroAbilityEvent::ChakramLaunch {
            source,
            id,
            origin,
            aim,
        }) = *event
        {
            let projectile = room.ability_wire.projectile_ids.allocate();
            let height = room
                .seats
                .get(source.saturating_sub(1) as usize)
                .map_or(0., |seat| seat.native_abilities.chakram_height);
            projectile::chakram(
                room,
                source,
                projectile::Chakram::Launch {
                    id,
                    projectile,
                    origin,
                    aim,
                    height,
                },
            );
        }
        if let Event::Combat(CombatEvent::Cast {
            source,
            slot: AbilitySlot::B,
            ..
        }) = *event
            && let Some(index) = source.checked_sub(1)
            && let Some(caster) = room.world.entities.get_view(index as usize)
            && caster.id == source
            && caster.type_id == EntityTemplate::Lyra.as_raw()
        {
            let mut batch: Batch = energy::before_play(events, source, AbilitySlot::B)
                .into_iter()
                .collect();
            let selector = catalog::primary_selector(caster.type_id, AbilitySlot::B)
                .expect("Bright Bulwark selector");
            batch.push(Message::ability_target_used(
                u32::from(wire_id(source)),
                u32::MAX,
                selector,
            ));
            hero_wire::field::reveal_cast(
                source,
                caster.position(),
                &mut room.ability_wire,
                &mut batch,
            );
            publish_visible(room, &[source], &batch);
        }
        if let Event::HeroAbility(HeroAbilityEvent::ChillWinds {
            source,
            position,
            heading,
        }) = *event
        {
            chill_winds::publish(room, source, position, heading, events);
        }
        skedaddle::publish(room, event, events);
        room.ability_wire.defer_legacy_event = None;
    }
    legacy::followups::tick(room);
}

/// All actors must be declared in the recipient's view and visible to legacy ARAL seats.
pub(crate) fn publish_visible(room: &mut Room, actors: &[u32], frames: &[Message]) {
    publish_projected(room, actors, frames, |_| None);
}

fn is_paid_energy_cast(frames: &[Message]) -> bool {
    frames.iter().any(|m| {
        halcyon_protocol::ResourceChange::read(m).is_some_and(|r| {
            r.resource() == halcyon_protocol::ActorResource::Energy
                && r.set_mode == 0
                && r.value < 0.0
        })
    })
}

/// An enemy in sight range can witness the release that reveals a walker
/// even when the previous visibility snapshot hid the caster (8033dd36
/// #5038..42). Only the release is public. Keep unrelated grants and stat
/// deltas hidden, and send only payment and play beyond sight range.
fn fog_energy_cast_messages(room: &Room, team: u8, frames: &[Message]) -> Batch {
    use halcyon_protocol::{BuffDefinition, Fields, Opcode, PositionBody};
    let self_grant = |message: &Message, actor: u32, definition: BuffDefinition| {
        message.is(Opcode::ApplyBuffCompact)
            && matches!(message.fields(), Ok(Fields::BuffApplication(buff))
                if buff.prefix.definition == definition.as_raw()
                    && buff.prefix.source == actor && buff.prefix.target == actor)
    };
    if let Some((prefix @ [cost, stop, play, anchor, reveal], rest)) = frames.split_first_chunk()
        && let Some(payment) = halcyon_protocol::ResourceChange::read(cost)
        && stop.is(Opcode::StopActor)
        && play.is(Opcode::PlayPointAbility)
        && anchor.is(Opcode::MoveToCorrection)
        && self_grant(reveal, payment.actor, BuffDefinition::Revealed)
        && let Ok(pos) = PositionBody::read_body(&anchor.body)
        && pos.actor == payment.actor
        && room
            .world
            .any_ally_within_sight(team, Position { x: pos.x, y: pos.y })
    {
        // 2becf48d #7907..7915. The default spear has a second play
        // at the same aim and origin, with its own reveal and stun watch.
        let mut release = prefix.to_vec();
        if let Some(tail @ [child, correction, sight, watch]) = rest.first_chunk()
            && correction == anchor
            && child.is(Opcode::PlayPointAbility)
            && self_grant(sight, pos.actor, BuffDefinition::Revealed)
            && self_grant(watch, pos.actor, BuffDefinition::VaryaSpearWatchForStun)
            && let Ok(primary) = halcyon_protocol::PlayPointAbilityBody::read_body(&play.body)
            && let Ok(second) = halcyon_protocol::PlayPointAbilityBody::read_body(&child.body)
            && primary.actor == pos.actor
            && second.actor == pos.actor
            && primary.coordinates == second.coordinates
        {
            release.extend_from_slice(tail);
        }
        return release;
    }
    frames
        .iter()
        .filter(|m| {
            m.is(crate::Opcode::PlayTargetAbility)
                || m.is(crate::Opcode::PlayPointAbility)
                || halcyon_protocol::ResourceChange::read(m).is_some_and(|r| {
                    r.resource() == halcyon_protocol::ActorResource::Energy
                        && r.set_mode == 0
                        && r.value < 0.0
                })
        })
        .cloned()
        .collect()
}

/// Allocate effects once. Only diverging scene histories need a private batch.
fn publish_projected(
    room: &mut Room,
    actors: &[u32],
    frames: &[Message],
    project: impl Fn(&crate::replication::slots::tower_aggro::View) -> Option<Batch>,
) {
    if let Some(event_index) = room.ability_wire.defer_legacy_event {
        let legacy = room.legacy_aral();
        // Retail ARAL captures (ff8a37e1 #5282/#13736, 8033dd36 #3487, b98d3255 #17376)
        // stream paid mana casts (0x041D energy debit + 0x0415/0x0416 play) through fog
        // on already-declared actors so enemy energy bars remain authoritative.
        let fog_paid = legacy && is_paid_energy_cast(frames);
        let mut seat_batches = Vec::new();
        for (i, seat) in room.seats.iter().enumerate() {
            let team = usize::from(room.world.entities[i].team);
            let all_known = actors.iter().all(|id| room.scene_views[i].knows(*id));
            let all_visible = actors.iter().all(|id| room.visible[team].contains(id));
            if seat.scene_events_ready()
                && all_known
                && (!legacy || all_visible || fog_paid)
                && seat.gameplay_peer().is_some()
            {
                let records = if legacy && !all_visible {
                    fog_energy_cast_messages(room, team as u8, frames)
                } else {
                    project(&room.scene_views[i]).unwrap_or_else(|| frames.to_vec())
                };
                if !records.is_empty() {
                    seat_batches.push((i, records));
                }
            }
        }
        let observer_batches = room.collect_observer_projections(|view| {
            actors
                .iter()
                .all(|&id| view.knows(id))
                .then(|| project(view).unwrap_or_else(|| frames.to_vec()))
        });
        if !seat_batches.is_empty() || !observer_batches.is_empty() {
            room.ability_wire
                .deferred_legacy_casts
                .push(hero_wire::DeferredLegacyCast {
                    event_index,
                    seat_batches,
                    observer_batches,
                });
        }
        return;
    }
    publish_projected_to_seats(room, actors, frames, &project);
    room.project_observer_views(|view, _| {
        actors
            .iter()
            .all(|&id| view.knows(id))
            .then(|| project(view).unwrap_or_else(|| frames.to_vec()))
    });
}

fn publish_projected_to_seats(
    room: &mut Room,
    actors: &[u32],
    frames: &[Message],
    project: impl Fn(&crate::replication::slots::tower_aggro::View) -> Option<Batch>,
) {
    let legacy = room.legacy_aral();
    let fog_paid = legacy && is_paid_energy_cast(frames);
    let mut shared = None;
    for (i, seat) in room.seats.iter().enumerate() {
        let team = usize::from(room.world.entities[i].team);
        let all_known = actors.iter().all(|id| room.scene_views[i].knows(*id));
        let all_visible = actors.iter().all(|id| room.visible[team].contains(id));
        if seat.scene_events_ready()
            && all_known
            && (!legacy || all_visible || fog_paid)
            && let Some(peer) = seat.gameplay_peer()
        {
            let records = if legacy && !all_visible {
                let fog_msgs = fog_energy_cast_messages(room, team as u8, frames);
                if fog_msgs.is_empty() {
                    continue;
                }
                TeamBatch::new(fog_msgs)
            } else {
                project(&room.scene_views[i]).map_or_else(
                    || {
                        shared
                            .get_or_insert_with(|| TeamBatch::new(frames.to_vec()))
                            .clone()
                    },
                    TeamBatch::new,
                )
            };
            // The projected batch bypasses the normal seat frame flush.
            room.scene_views[i]
                .mirror
                .observe_batch(records.messages(), room.world.tick);
            peer.send(Delivery::Team(records));
        }
    }
}

/// Encodes an `0x0425 ModifyBasicAttackTarget` frame, using `u32::MAX` to clear the lock.
pub(crate) fn modify_basic_attack_target_message(target: Option<u32>) -> Message {
    halcyon_protocol::ModifyBasicAttackTargetBody {
        target: target.map(|actor| u32::from(wire_id(actor))),
    }
    .encode()
}

pub(crate) fn publish(room: &mut Room, events: &[Event]) {
    let aral = room.legacy_aral();
    if !aral {
        catalog::tick_tripwires(room);
    }
    for (event_index, event) in events.iter().enumerate() {
        if !aral
            && matches!(
                event,
                Event::HeroAbility(HeroAbilityEvent::Skedaddle { .. })
            )
        {
            skedaddle::publish(room, event, &[]);
            continue;
        }
        if let Event::HeroAbility(HeroAbilityEvent::RebootRecovered {
            actor,
            instance,
            cooldown_seconds,
            hp,
        }) = *event
        {
            reboot::publish(room, actor, instance, cooldown_seconds, hp);
            continue;
        }
        if let Event::HeroAbility(HeroAbilityEvent::RebootStarted {
            actor, instance, ..
        }) = *event
        {
            reboot::start(room, actor, instance);
            continue;
        }
        if let Event::Combat(CombatEvent::BasicTargetChanged { actor, target }) = *event {
            if let Some(i) = actor.checked_sub(1).map(|n| n as usize)
                && let Some(seat) = room.seats.get(i)
                && (seat.peers[1].is_some()
                    || ((aral || room.solo_scene() || (room.shared_scene() && seat.control_world))
                        && seat.control_events_ready()
                        && target.is_none_or(|id| room.scene_views[i].knows(id))))
                && room.world.entities.attack_target(i) == target
                && target.is_none_or(|id| {
                    room.visible[usize::from(room.world.entities[i].team)].contains(&id)
                })
                && let Some(peer) = seat.gameplay_peer()
            {
                peer.send(Delivery::Private(vec![modify_basic_attack_target_message(
                    target,
                )]));
            }
            continue;
        }
        if aral
            && let Event::HeroAbility(HeroAbilityEvent::ChakramCatch {
                source,
                id,
                position,
            }) = *event
        {
            projectile::chakram(room, source, projectile::Chakram::Catch { id, position });
            continue;
        }
        if aral
            && let Event::HeroAbility(HeroAbilityEvent::WinterSpireProjectile {
                source, point, ..
            }) = *event
        {
            projectile::spire(room, source, point);
            continue;
        }
        if aral
            && let Event::Lifecycle(LifecycleEvent::Move { id, .. }) = *event
            && let Some(index) = id.checked_sub(1).map(|v| v as usize)
            && let Some(seat) = room.seats.get_mut(index)
            && matches!(room.world.entities[index].type_id, IDRIS | AMAEL)
        {
            seat.native_abilities.walked_at = Some(room.world.tick);
        }
        if !aral
            && let Event::Combat(CombatEvent::CastReleased { source, slot, .. }) = *event
            && events.iter().any(|other| {
                matches!(
                    *other,
                    Event::Combat(CombatEvent::Cast {
                        source: cast_src,
                        slot: cast_slot,
                        ..
                    }) if cast_src == source && cast_slot == slot
                )
            })
        {
            continue;
        }
        if !aral
            && matches!(
                *event,
                Event::Combat(
                    CombatEvent::CastStarted { .. }
                        | CombatEvent::CastReleased { .. }
                        | CombatEvent::CastCancelled { .. }
                        | CombatEvent::WindupRemoved { .. }
                        | CombatEvent::ProjectileSpawned { .. }
                        | CombatEvent::ProjectileEnded { .. }
                        | CombatEvent::BuffApplied { .. }
                        | CombatEvent::BuffUpdated { .. }
                        | CombatEvent::BuffRemoved { .. }
                ) | Event::Lifecycle(
                    LifecycleEvent::Move { .. }
                        | LifecycleEvent::Death { .. }
                        | LifecycleEvent::Respawn { .. }
                )
            )
        {
            hero_wire::on_combat_event(room, event);
            continue;
        }
        let (source, slot) = match *event {
            Event::Combat(CombatEvent::Cast { source, slot, .. }) => (source, slot),
            Event::Progression(ProgressionEvent::Learned { source, slot }) if !aral => {
                (source, slot)
            }
            _ => continue,
        };
        if !aral
            && room
                .world
                .entities
                .iter()
                .position(|e| e.id == source)
                .and_then(|idx| room.seats.get(idx))
                .is_none_or(|seat| seat.native_abilities.cast.is_none())
        {
            catalog::publish_event(room, event);
            continue;
        }
        let Some(index) = source.checked_sub(1).map(|v| v as usize) else {
            continue;
        };
        let Some(actor) = room
            .world
            .entities
            .get_view(index)
            .filter(|e| e.id == source && e.kind == Kind::Hero)
        else {
            continue;
        };
        let hero = actor.type_id;
        let actor_wire = u32::from(wire_id(source));
        if aral && legacy::stamina::plays_after_debit(hero, slot) {
            // Both team streams and observers have now consumed the same
            // pending aim. Hidden releases must not survive to the next cast.
            if let Some(seat) = room.seats.get_mut(index) {
                seat.native_abilities
                    .catalog_cast
                    .take_if(|p| (p.source, p.slot) == (source, slot));
            }
            continue;
        }
        if aral && hero == EntityTemplate::Rona.as_raw() && slot == AbilitySlot::C {
            continue;
        }
        if aral && hero == EntityTemplate::Reim.as_raw() && slot == AbilitySlot::A {
            if events.iter().any(|e|matches!(e,Event::Combat(CombatEvent::CastReleased{source:s,slot:AbilitySlot::A,..}) if *s==source)){
                continue; // The charge, play and reveal were sent before impacts.
            }
            let Event::Combat(CombatEvent::Cast {
                target: CastTarget::Point(p),
                ..
            }) = *event
            else {
                continue;
            };
            let msg = Message::ability_point_used(actor_wire, surface_point(&room.world, p), 0);
            witness(room, source, None, &msg, None);
            continue;
        }
        let Event::Combat(CombatEvent::Cast { target, .. }) = *event else {
            if let Some(operand) = native_learn_operand(hero, slot) {
                witness(
                    room,
                    source,
                    None,
                    &Message::ability_learned(actor_wire, operand.into()),
                    None,
                );
            }
            continue;
        };
        let Some(cast) = NativeCast::for_slot(hero, slot) else {
            continue;
        };
        let (mut message, target_id) = match (cast, target) {
            (NativeCast::IdrisB, CastTarget::Point(p)) => (
                Message::ability_point_used(
                    actor_wire,
                    surface_point(&room.world, p),
                    cast.selector(),
                ),
                None,
            ),
            (NativeCast::AmaelC, CastTarget::Entity(id)) => (
                Message::ability_target_used(actor_wire, u32::from(wire_id(id)), cast.selector()),
                Some(id),
            ),
            _ => continue,
        };
        let mut chakram_stamina = None;
        let chakram = if aral
            && hero == IDRIS
            && slot == AbilitySlot::B
            && let Some(Event::HeroAbility(HeroAbilityEvent::ChakramApplied { source: caster, id })) =
                events.get(event_index + 1)
            && *caster == source
            && let Some(first) = id.checked_add(1499)
            && let Some(second) = first.checked_add(1)
        {
            chakram_stamina = Some(second);
            let [first, second] = [(61, first), (820, second)].map(|(definition, instance)| {
                halcyon_protocol::BuffApplication {
                    prefix: halcyon_protocol::BuffPrefix {
                        target: actor_wire,
                        source: actor_wire,
                        duration_bits: 0x4066,
                        instance,
                        definition,
                    },
                    extras: None,
                    suffix: &[0; 6],
                }
                .to_message()
                .expect("fixed Chakram effect pair")
            });
            Some([
                Message::position(wire_id(source), actor.position().x, actor.position().y),
                first,
                second,
            ])
        } else {
            None
        };
        let lunge = match events.get(event_index + 1) {
            Some(Event::HeroAbility(HeroAbilityEvent::AmaelLunge {
                source: caster,
                kind,
                target: victim,
                goal,
                speed,
            })) if aral
                && cast == NativeCast::AmaelC
                && *caster == source
                && Some(*victim) == target_id =>
            {
                let movement = aral_dash_message(source, *goal, *speed);
                if *kind == halcyon_sim::KickKind::SuperKick {
                    hero_wire::amael::lunge(
                        &mut room.ability_wire,
                        source,
                        actor.position(),
                        movement,
                    )
                } else {
                    // Super Kick already reveals at its launch position.
                    // Elbow Drop has no position cue of its own.
                    let mut batch = Vec::with_capacity(2);
                    if hero_wire::cast_start_reveals(EntityTemplate::Amael, &message) {
                        hero_wire::field::reveal(source, &mut room.ability_wire, &mut batch);
                    }
                    batch.push(movement);
                    batch
                }
            }
            _ => Vec::new(),
        };
        let team = actor.team;
        let position = actor.position();
        if let Some(instance) = chakram_stamina.filter(|_| actor.hp() > 0.) {
            room.ability_wire.chakram_stamina.insert(
                source,
                hero_wire::chakram::ChakramStamina {
                    instance,
                    until: room.world.tick
                        + hero_wire::seconds_to_ticks(hero_wire::chakram::STAMINA_PAUSE_SECONDS),
                    team,
                },
            );
        }
        let charge = if aral {
            energy::before_play(events, source, slot)
        } else {
            room.ability_wire.take_payment(source, slot)
        };
        let mut stop = None;
        let mut kick_stop = None;
        let mut issuer_notified = false;
        if let Some(seat) = room.seats.get_mut(index)
            && let Some(pending) = seat.native_abilities.cast.take()
            && pending.slot == slot
            && pending.target == target
            && seat.world_actor_written
            && let Some(peer) = seat.peers[0]
                .as_ref()
                .filter(|p| p.generation == pending.generation)
        {
            if chakram.is_some() && pending.interrupted_walk == Some(position) {
                stop = chakram_motion::stop(actor_wire, position);
            }
            if cast == NativeCast::AmaelC && pending.interrupted_walk == Some(position) {
                kick_stop = Some(crate::replication::slots::point_move::stop(
                    &room.world,
                    source,
                    position,
                ));
            }
            message = pending.reply;
            let mut batch: Batch = charge
                .iter()
                .chain(kick_stop.iter())
                .cloned()
                .chain([message.clone()])
                .collect();
            batch.extend(chakram.iter().flatten().cloned());
            batch.extend(lunge.iter().cloned());
            if let Some(view) = room.scene_views.get_mut(index) {
                view.mirror.observe_batch(&batch, room.world.tick);
                if kick_stop.is_some() || stop.is_some() || !lunge.is_empty() {
                    view.movement.remove(source);
                }
            }
            peer.send(Delivery::Private(batch));
            issuer_notified = true;
        }
        let ally_release = chakram.map(|tail| {
            // Teammates see the debit before the stop (CE ARAL).
            let mut out: Batch = charge.iter().cloned().chain(stop).collect();
            out.push(message.clone());
            out.extend(tail);
            (team, TeamBatch::new(out))
        });
        // A cast without a pending client request still grants both effects.
        if !issuer_notified
            && let Some((_, release)) = &ally_release
            && let Some(seat) = room.seats.get(index)
            && seat.scene_events_ready()
            && room
                .scene_views
                .get(index)
                .is_some_and(|view| view.knows(source))
            && let Some(peer) = seat.gameplay_peer()
        {
            peer.send(Delivery::Team(release.clone()));
        }
        if cast == NativeCast::AmaelC
            && let Some(victim) = target_id
        {
            let release: Batch = charge
                .into_iter()
                .chain(kick_stop)
                .chain([message])
                .chain(lunge)
                .collect();
            deliver_registered(room, source, team, Some(victim), &release);
            deliver_registered(room, source, 1 - team, Some(victim), &release);
            room.publish_observer_actors(&[source, victim], &release);
        } else if let Some(charge) = charge {
            witness_batch(room, source, target_id, &[charge, message], ally_release);
        } else {
            witness(room, source, target_id, &message, ally_release);
        }
    }
    if !aral {
        hero_wire::end_of_tick(room);
    }
}

#[cfg(test)]
pub(crate) mod aral_input_tests;
#[cfg(test)]
mod tests;
