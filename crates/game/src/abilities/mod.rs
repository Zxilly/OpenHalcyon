use halcyon_data::EntityTemplate;
use halcyon_sim::{
    AbilitySlot, CastTarget, Command, Event, Kind, Position, native_learn_operand,
    native_learn_request,
};
use halcyon_sim::{CombatEvent, HeroAbilityEvent, LifecycleEvent, ProgressionEvent};

use crate::replication::{Batch, messages::wire_id};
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
pub(crate) use legacy::projectile::recordable as recordable_spell_projectile;
pub(crate) use legacy::reboot::recordable as recordable_reboot;
pub(crate) fn recordable_skedaddle(m: &Message) -> bool {
    legacy::skedaddle::recordable(m)
}
pub(crate) fn recordable_chill_winds(m: &Message) -> bool {
    legacy::chill_winds::recordable_pfx(m)
}
use legacy::{
    amael, chakram_motion, chill_winds, energy, mobile_bulwark, projectile, reboot, skedaddle,
};

const AMAEL: u16 = EntityTemplate::Amael.as_raw();
const IDRIS: u16 = EntityTemplate::Idris.as_raw();
const LORELAI: u16 = EntityTemplate::Lorelai.as_raw();

#[derive(Default)]
pub(crate) struct NativeAbilities {
    pub(crate) learned_at: Option<u64>,
    pending_spear: Option<halcyon_protocol::PlayPointAbilityBody>,
    walked_at: Option<u64>,
    cast: Option<PendingCast>,
    pub(crate) catalog_cast: Option<catalog::PendingCatalogCast>,
    pub(crate) tripwires: catalog::TripwireWireTracker,
}

impl NativeAbilities {
    pub(crate) fn take_legacy_cast_slot(&mut self) -> Option<AbilitySlot> {
        self.cast.take().map(|pending| pending.slot)
    }
}

struct PendingCast {
    slot: AbilitySlot,
    target: CastTarget,
    reply: Message,
    generation: u64,
    interrupted_walk: Option<Position>,
}

fn is_aral_red_mist_request(hero: u16, message: &Message) -> bool {
    if hero != EntityTemplate::Rona.as_raw() {
        return false;
    }
    match message.known_opcode() {
        Some(crate::Opcode::RequestUpgradeAbility) => {
            halcyon_protocol::RequestUpgradeAbilityBody::read_padded_zero(&message.body)
                .ok()
                .and_then(|request| catalog::learn_request(hero, request.ability_slot))
                .is_some_and(|(slot, _)| slot == AbilitySlot::C)
        }
        Some(crate::Opcode::RequestTargetAbility) => {
            halcyon_protocol::RequestTargetAbilityBody::read_padded_zero(&message.body)
                .ok()
                .and_then(|request| catalog::selector_spec(hero, request.selector))
                .is_some_and(|spec| spec.role.slot() == AbilitySlot::C)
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
        let blitz_control = room.blitz_pure_control_scene()
            && connection.control_world
            && connection.preamble.confirmed();
        let valid_channel = channel == 1
            || (channel == 0
                && connection.world_actor_written
                && (room.solo_scene() || blitz_control));
        if !valid_channel {
            return Vec::new();
        }
        let _ = peer;
        return catalog::receive(room, seat, m);
    }
    if channel != 0 || !connection.world_actor_written {
        return Vec::new();
    }
    if is_aral_red_mist_request(actor.type_id, &m) {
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
            if hero == AMAEL && (!aral || !room.scene_views[seat].knows(id)) {
                return Vec::new();
            }
            let Some((slot, operand)) = native_learn_request(hero, req.ability_slot) else {
                return Vec::new();
            };
            if state.learned_at == Some(room.world.tick)
                || room.world.command(id, Command::Learn(slot)).is_err()
            {
                return Vec::new();
            }
            state.learned_at = Some(room.world.tick);
            let grant = Message::ability_learned(u32::from(wire_id(id)), u32::from(operand));
            witness(room, id, None, &grant, None);
            vec![m, grant]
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
            let coordinates = req.coordinates;
            let [x, height, y] = coordinates;
            if height != 0.0 || !x.is_finite() || !y.is_finite() {
                return Vec::new();
            }
            let target = CastTarget::Point(Position { x, y });
            if room
                .world
                .command(id, Command::Cast { slot, target })
                .is_ok()
            {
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
                return vec![m];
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
                        NativeCast::LorelaiC.selector(),
                    ),
                    interrupted_walk: None,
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
    for (index, (seat, actor)) in room.seats.iter().zip(&room.world.entities).enumerate() {
        let visible = &room.visible[actor.team as usize];
        if actor.id != source
            && (seat.world_actor_written || seat.peers[1].is_some())
            && visible.contains(&source)
            && (!needs_spire_registration || room.scene_views[index].knows(source))
            && target.is_none_or(|id| visible.contains(&id))
            && let Some(peer) = seat.gameplay_peer()
        {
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
            && (seat.world_actor_written || seat.peers[1].is_some())
            && let Some(peer) = seat.gameplay_peer()
        {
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

pub(crate) fn publish_before_impacts(room: &mut Room, events: &[Event]) {
    if !room.legacy_aral() {
        return;
    }
    hero_wire::varya::expire(&mut room.ability_wire, room.world.tick);
    legacy::stamina::publish(room, events);
    for (index, event) in events.iter().enumerate() {
        legacy::recasts::publish(room, &events[index..]);
        energy::publish(room, event);
        legacy::followups::publish(room, event);
        if matches!(
            event,
            Event::HeroAbility(HeroAbilityEvent::MobileBulwarkStart { .. })
                | Event::HeroAbility(HeroAbilityEvent::MobileBulwarkEnd { .. })
        ) {
            mobile_bulwark::publish(room, event);
        }
        if let Event::HeroAbility(HeroAbilityEvent::AmaelKick {
            source,
            target,
            instance,
            kind,
        }) = *event
        {
            amael::publish(room, source, target, instance, kind, events);
        }
        if let Event::HeroAbility(HeroAbilityEvent::TwisterDash {
            source,
            goal,
            speed,
        }) = *event
            && let Some(i) = source.checked_sub(1)
            && let Some(actor) = room.world.entities.get_view(i as usize)
            && actor.id == source
            && actor.type_id == EntityTemplate::Karas.as_raw()
        {
            let message = aral_dash_message(source, goal, speed);
            let team = 1 - actor.team;
            deliver_registered(room, source, team, None, std::slice::from_ref(&message));
            room.publish_observer_actors(&[source], std::slice::from_ref(&message));
        }
        if let Event::HeroAbility(HeroAbilityEvent::ChakramLaunch {
            source,
            id,
            origin,
            aim,
        }) = *event
        {
            projectile::chakram(
                room,
                source,
                projectile::Chakram::Launch { id, origin, aim },
            );
        }
        if let Event::Combat(CombatEvent::Cast {
            source,
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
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
            batch.push(Message::ability_target_used(
                u32::from(wire_id(source)),
                u32::MAX,
                2,
            ));
            let enemy_team = 1 - caster.team;
            deliver_registered(room, source, enemy_team, None, &batch);
            room.publish_observer_actor(source, &batch);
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
    }
    legacy::followups::tick(room);
}

/// All actor references must belong to the recipient's registered scene (and visible in legacy ARAL).
pub(crate) fn publish_visible(room: &mut Room, actors: &[u32], frames: &[Message]) {
    let legacy = room.legacy_aral();
    let mut shared = None;
    for (i, seat) in room.seats.iter().enumerate() {
        let team = usize::from(room.world.entities[i].team);
        if (seat.world_actor_written || seat.peers[1].is_some())
            && actors.iter().all(|id| {
                room.scene_views[i].knows(*id) && (!legacy || room.visible[team].contains(id))
            })
            && let Some(peer) = seat.gameplay_peer()
        {
            peer.send(Delivery::Team(
                shared
                    .get_or_insert_with(|| TeamBatch::new(frames.to_vec()))
                    .clone(),
            ));
        }
    }
    room.publish_observer_actors(actors, frames);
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
                    || ((aral
                        || room.solo_scene()
                        || (room.blitz_pure_control_scene() && seat.control_world))
                        && seat.world_actor_written
                        && seat.preamble.confirmed()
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
            && let Event::HeroAbility(HeroAbilityEvent::WinterSpireProjectile { source, id, point }) =
                *event
        {
            projectile::spire(room, source, id, point);
            continue;
        }
        if aral
            && let Event::Lifecycle(LifecycleEvent::Move { id, .. }) = *event
            && let Some(index) = id.checked_sub(1).map(|v| v as usize)
            && let Some(seat) = room.seats.get_mut(index)
            && room.world.entities[index].type_id == IDRIS
        {
            seat.native_abilities.walked_at = Some(room.world.tick);
        }
        if let Event::HeroAbility(HeroAbilityEvent::ChillWindsRoot {
            source,
            target,
            instance,
        }) = *event
        {
            chill_winds::root(room, source, target, instance);
            continue;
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
            Event::Combat(CombatEvent::Cast { source, slot, .. })
            | Event::Progression(ProgressionEvent::Learned { source, slot }) => (source, slot),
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
        if aral && hero == EntityTemplate::Rona.as_raw() && slot == AbilitySlot::C {
            if matches!(event, Event::Combat(CombatEvent::Cast { .. })) {
                catalog::publish_event(room, event);
            }
            continue;
        }
        // Reim is evidenced only on another ARAL seat. There is no verified originating input.
        if aral
            && hero == EntityTemplate::Reim.as_raw()
            && slot == AbilitySlot::B
            && matches!(event, Event::Progression(ProgressionEvent::Learned { .. }))
        {
            witness(
                room,
                source,
                None,
                &Message::ability_learned(actor_wire, 1),
                None,
            );
            continue;
        }
        if aral && hero == EntityTemplate::Reim.as_raw() && slot == AbilitySlot::A {
            let msg = match *event {
                Event::Progression(ProgressionEvent::Learned { .. }) => {
                    Message::ability_learned(actor_wire, 0)
                }
                Event::Combat(CombatEvent::Cast {
                    target: CastTarget::Point(p),
                    ..
                }) => Message::ability_point_used(actor_wire, [p.x, 0., p.y], 0),
                _ => continue,
            };
            if matches!(event, Event::Combat(CombatEvent::Cast { .. }))
                && let Some(charge) = energy::before_play(events, source, slot)
            {
                witness_batch(room, source, None, &[charge, msg], None);
            } else {
                witness(room, source, None, &msg, None);
            }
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
            (
                NativeCast::IdrisB | NativeCast::LorelaiA | NativeCast::LorelaiB,
                CastTarget::Point(p),
            ) => (
                Message::ability_point_used(actor_wire, [p.x, 0., p.y], cast.selector()),
                None,
            ),
            (NativeCast::LorelaiC | NativeCast::AmaelC, CastTarget::Entity(id)) => (
                Message::ability_target_used(actor_wire, u32::from(wire_id(id)), cast.selector()),
                Some(id),
            ),
            _ => continue,
        };
        let chakram = if aral
            && hero == IDRIS
            && slot == AbilitySlot::B
            && let Some(Event::HeroAbility(HeroAbilityEvent::ChakramApplied { source: caster, id })) =
                events.get(event_index + 1)
            && *caster == source
            && let Some(first) = id.checked_add(1499)
            && let Some(second) = first.checked_add(1)
        {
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
                target: victim,
                goal,
                speed,
            })) if aral
                && cast == NativeCast::AmaelC
                && *caster == source
                && Some(*victim) == target_id =>
            {
                Some(aral_dash_message(source, *goal, *speed))
            }
            _ => None,
        };
        let team = actor.team;
        let position = actor.position();
        let charge = aral
            .then(|| energy::before_play(events, source, slot))
            .flatten();
        let mut stop = None;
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
            message = pending.reply;
            let mut batch: Batch = charge.iter().cloned().chain([message.clone()]).collect();
            if aral
                && hero == LORELAI
                && slot == AbilitySlot::C
                && let Some(target) = target_id
                && let Some(instance) = events.iter().find_map(|event| match *event {
                    Event::HeroAbility(HeroAbilityEvent::WaterwallApplied {
                        source: caster,
                        target: ally,
                        id,
                    }) if caster == source && ally == target => id.checked_add(1499),
                    _ => None,
                })
            {
                let apply = halcyon_protocol::BuffApplication {
                    prefix: halcyon_protocol::BuffPrefix {
                        target: u32::from(wire_id(target)),
                        source: actor_wire,
                        duration_bits: 0x4400,
                        instance,
                        definition: 954,
                    },
                    extras: None,
                    suffix: &[0; 6],
                };
                batch.push(apply.to_message().expect("fixed Waterwall format"));
            }
            batch.extend(lunge.iter().cloned());
            batch.extend(chakram.iter().flatten().cloned());
            peer.send(Delivery::Private(batch));
        }
        let ally_release = chakram.map(|tail| {
            let mut out = Vec::with_capacity(if stop.is_some() { 5 } else { 4 });
            if let Some(stop) = stop {
                out.push(stop);
            }
            out.push(message.clone());
            out.extend(tail);
            (team, TeamBatch::new(out))
        });
        if cast == NativeCast::AmaelC
            && let Some(victim) = target_id
        {
            let release: Batch = charge.into_iter().chain([message]).chain(lunge).collect();
            deliver_registered(room, source, 1 - team, Some(victim), &release);
            room.publish_observer_actors(&[source, victim], &release);
        } else if let Some(charge) = charge {
            witness_batch(room, source, target_id, &[charge, message], ally_release);
        } else {
            witness(room, source, target_id, &message, ally_release);
        }
    }
    if aral {
        hero_wire::publish_rona_whirlwinds(room);
    } else {
        hero_wire::end_of_tick(room);
    }
}

#[cfg(test)]
mod tests;
