//! Messages projected at the simulation event that caused them. Prepare
//! once per tick, then walk the same sparse sequence for each team and
//! observer. The plan borrows this tick's events and cannot be replayed
//! against an independently filtered event list.
use super::{
    AbilityWireState, CombatEvent, Event, Message, PendingProjectileFire, PendingProjectilePayload,
    Placement, ProjectileLaunchKind, ProjectileScope, View, World, magnus, point_flights,
    projectile, reveal,
};
use crate::Room;
use crate::abilities::legacy::{ringo, stamina};
use crate::modes::aral::{item_debuffs, stun};
use crate::replication::{Batch, motion};
use halcyon_sim::{
    HeroAbilityEvent as Ability, ImpactEffect, ItemEvent, SimBuffKind, VoxResonanceTrigger,
};

mod access;
mod income;
mod late;
mod order;
mod stop;
#[cfg(test)]
mod tests;
mod travel;
pub(super) use late::{Anchor, Edit};

pub(crate) struct Plan<'a> {
    events: &'a [Event],
    income: income::Schedule,
    travel: Vec<travel::Debit>,
    actions: Vec<Scheduled<'a>>,
    /// Only a tick with a delayed group needs a materialized sequence.
    order: Vec<order::Op>,
    /// Exact indices of impacts that exposed a dying hero before the
    /// end-of-tick visibility pass. Never add the actor to global sight.
    fatal_sight: Vec<Witness>,
    /// A movement still owns its event in the ordinary timeline. Seats
    /// also visit these transitions early, during the movement pass.
    movements: Vec<(usize, motion::Change)>,
    /// Allocate each play's reveal once for both teams and all observers.
    stamina_plays: Vec<(usize, stamina::Play)>,
    /// A respawn suffix is conditional on the view actually publishing
    /// that respawn. A hidden or duplicate event cannot reset a HUD.
    respawns: Vec<(usize, Message)>,
}

/// Suffixes of the previous event precede the next prefix at a shared
/// boundary. Replacing an event is an explicit decision by its owner.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlacementAt {
    Before,
    Replace,
    After,
}

struct Scheduled<'a> {
    boundary: usize,
    placement: PlacementAt,
    action: Action<'a>,
}

use access::{Audience, Leads, OpenContact, Witness};
enum Action<'a> {
    Stun {
        audience: Audience,
        contact: stun::Contact,
    },
    Guard(u8),
    RetireLastRites(halcyon_sim::CaineMarker),
    Heal(Heal),
    Devour {
        target: u32,
        position: halcyon_sim::Position,
    },
    DoubleDown(ringo::Transition),
    Equipment(&'a ItemEvent),
    Flight(PendingProjectileFire),
    Point(point_flights::Dispatch),
    Stop(stop::Stop),
    Show {
        audience: Audience,
        batch: Batch,
    },
    /// A contact status can be delivered with just its declared participants.
    Status {
        audience: Audience,
        batch: Batch,
    },
    /// Seats need sight of the contact. Observers receive the grant
    /// wherever the actor's VisibleTo cleanup will reverse it.
    ActorGrant {
        audience: Audience,
        actor: u32,
        batch: Batch,
    },
}

fn devour_contact(world: &World, buff: &halcyon_sim::ActiveSimBuff) -> bool {
    // On natural expiry the attachment places its victim one last time
    // and clears Eaten in the same tick. Its silence still names the carrier.
    buff.kind == SimBuffKind::GrumpjawEaten
        || (buff.kind == SimBuffKind::Silence
            && world.entities.gameplay_index(buff.source).is_some_and(|i| {
                world.entities[i].type_id == halcyon_data::EntityTemplate::Grumpjaw.as_raw()
            }))
}

// Stuffed moves a stunned hero without a walk order. The victim has
// no path to predict, including on the first step into Grumpjaw's belly.
fn carry_position(view: &View, target: u32, position: halcyon_sim::Position) -> Option<Message> {
    const CARRY_STEP: f32 = 0.5;
    let actor = view.mirror.get(target)?;
    let last = actor.last_known_pos;
    let distance = (last.x - position.x).hypot(last.y - position.y);
    (distance >= CARRY_STEP)
        .then(|| Message::position(super::wire_id(target), position.x, position.y))
}

struct Heal {
    source: u32,
    target: u32,
    amount: f32,
}

impl Heal {
    fn project(&self, view: &View, visible: impl Fn(u32) -> bool) -> Option<Message> {
        // Sigil and Fountain pulses can outlive the caster's visibility.
        if !visible(self.target) || !view.knows(self.target) {
            return None;
        }
        let source = if visible(self.source) && view.knows(self.source) {
            u32::from(super::wire_id(self.source))
        } else {
            u32::MAX
        };
        Some(Message::health_impact(
            u32::from(super::wire_id(self.target)),
            source,
            self.amount,
            crate::replication::impact::STANDARD_PRESENTATION,
            halcyon_protocol::HealthImpactType::Weapon.raw(),
            0,
        ))
    }
}

/// A boundary can have several projections, including both a suffix of
/// the previous contact and a prefix of the next. Only events with their
/// own complete projection replace the normal event handler.
pub(crate) enum Step<'a> {
    Event(usize, &'a Event),
    Project(Projection<'a>),
}

impl<'a> Plan<'a> {
    pub(crate) fn prepare(room: &mut Room, events: &'a [Event]) -> Self {
        let legacy = room.legacy_aral();
        Self::build(
            &room.world,
            &mut room.ability_wire,
            events,
            legacy,
            &room.seats,
            &room.scene_views,
        )
    }

    #[cfg(test)]
    pub(super) fn for_events(
        world: &World,
        state: &mut AbilityWireState,
        events: &'a [Event],
        legacy: bool,
        seats: &[crate::Seat],
    ) -> Self {
        Self::build(world, state, events, legacy, seats, &[])
    }

    fn build(
        world: &World,
        state: &mut AbilityWireState,
        events: &'a [Event],
        legacy: bool,
        seats: &[crate::Seat],
        views: &[View],
    ) -> Self {
        // Some projections allocate live instances before scene sync.
        // A rewind must clear the old identities before either pass.
        state.maybe_reset_for_tick(world.tick);
        let aral = world.is_aral_lane();
        let legacy = aral && legacy;
        let mut plan = Self {
            events,
            income: income::Schedule::default(),
            travel: Vec::new(),
            actions: Vec::new(),
            order: Vec::new(),
            fatal_sight: Vec::new(),
            movements: Vec::new(),
            stamina_plays: Vec::new(),
            respawns: Vec::new(),
        };
        // Caine can still carry the old indicator on the target's first
        // live tick, or longer if Caine is dead. Dropping the view's copy
        // any earlier would reapply 1213 to a full-health target.
        state.fallen_last_rites.retain(|marker| {
            if world.caine_markers(marker.source).contains(marker) {
                return true;
            }
            plan.actions.push(Scheduled {
                boundary: 0,
                placement: PlacementAt::Before,
                action: Action::RetireLastRites(*marker),
            });
            false
        });
        let rise = world.is_5v5_enabled();
        let track_devour = rise || world.uses_standard_blitz_basic_attack_phases();
        let mut opening = None;
        let mut starts = std::collections::HashMap::new();
        let mut sight = reveal::Contacts::default();
        // Synchronous item and kit responses may open their own contact
        // against the exact same victim. Only the innermost scope can close.
        let mut contacts = Vec::<OpenContact>::new();
        let mut leads = Leads::default();
        let mut endings = order::Settlements::default();
        let mut thruster = None;
        let mut release = None;
        let mut credit = None;
        for (index, event) in events.iter().enumerate() {
            state.prepare_idris_lockout(world, event, index);
            // The power grants are synchronous children of the credit.
            // No unrelated event can inherit a previous victim's sight.
            if !matches!(event, Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if matches!(buff.kind, SimBuffKind::AmaelPowerPoseDamage | SimBuffKind::AmaelPowerReady)
                    && credit.is_some_and(|(source, _)| source == buff.source && source == buff.target))
            {
                credit = None;
            }
            if legacy
                && let Some((id, source)) = stop::contact(event)
                && state.launched(id, source)
            {
                starts.entry((id, source)).or_insert(index);
            }
            let mut at = At {
                index,
                plan: &mut plan,
                scope: contacts.last().map(|c| c.audience),
                endings: &mut endings,
            };
            match event {
                Event::Progression(halcyon_sim::ProgressionEvent::SecondaryResource { .. })
                    if legacy =>
                {
                    if let Some(play) = stamina::after_debit(world, state, seats, &events[..=index])
                    {
                        plan.stamina_plays.push((index, play));
                    }
                }
                Event::Lifecycle(halcyon_sim::LifecycleEvent::Move { id, position })
                    if track_devour
                        && world.entities.gameplay_index(*id).is_some_and(|i| {
                            world.entities[i].kind == halcyon_sim::Kind::Hero
                                && world.entities.walked_position(i, world.tick).is_none()
                        })
                        // A long initial swallow already has its own blink.
                        && !matches!(events.get(index + 1),
                            Some(Event::Combat(CombatEvent::ForcedMove {
                                actor, kind: halcyon_sim::ForcedMoveKind::Blink, destination, ..
                            })) if actor == id && destination == position)
                        && world
                            .active_actor_buffs(*id)
                            .iter()
                            .any(|b| devour_contact(world, b)) =>
                {
                    at.schedule(
                        PlacementAt::After,
                        Action::Devour {
                            target: *id,
                            position: *position,
                        },
                    );
                }
                Event::Lifecycle(halcyon_sim::LifecycleEvent::Respawn { id, .. }) if legacy => {
                    if let Some(reset) = super::amael::respawn(state, *id) {
                        plan.respawns.push((index, reset));
                    }
                }
                Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id, .. })
                    if world
                        .entities
                        .gameplay_index(*id)
                        .is_some_and(|i| world.entities[i].kind == halcyon_sim::Kind::Hero) =>
                {
                    if legacy {
                        at.endings.begin(*id, index);
                    }
                    if super::cleared_by_death(super::BuffDefinition::CaineCKillMarkerPfx) {
                        for hero in world
                            .entities
                            .iter()
                            .take_while(|e| e.kind == halcyon_sim::Kind::Hero)
                        {
                            if hero.type_id == halcyon_data::EntityTemplate::Caine.as_raw() {
                                state.fallen_last_rites.extend(
                                    world
                                        .caine_markers(hero.id)
                                        .iter()
                                        .filter(|m| m.target == *id && m.indicator.is_some())
                                        .copied(),
                                );
                            }
                        }
                    }
                }
                Event::Progression(halcyon_sim::ProgressionEvent::HeroDefeatSettled { id })
                    if legacy =>
                {
                    at.endings.complete(*id, index);
                }
                Event::Progression(halcyon_sim::ProgressionEvent::TravelSpeedChanged {
                    id,
                    delta,
                }) if legacy && *delta < 0. => {
                    if let Some(debit) = travel::Debit::at(events, index, *id) {
                        plan.travel.push(debit);
                    }
                }
                Event::Progression(halcyon_sim::ProgressionEvent::AralStructureLost { id })
                    if legacy =>
                {
                    if let Some(slot) = world.aral_structure_slot(*id) {
                        at.schedule(PlacementAt::Replace, Action::Guard(slot));
                    }
                }
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    effect,
                    hp,
                    ..
                }) if legacy
                    || rise
                    || matches!(
                        *effect,
                        ImpactEffect::IdrisChakram
                            | ImpactEffect::IdrisPulse
                            | ImpactEffect::IdrisSweep
                    ) =>
                {
                    if *hp <= 0.
                        && let Some(scope) = contacts.last_mut()
                    {
                        scope.landed(index, *source, *target, *effect);
                    }
                    let cue = sight.damage(world, state, event);
                    at.damage(*source, *target, *effect, cue);
                }
                Event::HeroAbility(Ability::VaryaSpearHit { source, target, .. }) if legacy => {
                    // 966 belongs to the first contact, before any 967s.
                    let flash = super::varya::spear_impact(state, *source, *target, world.tick);
                    leads.primary(&mut at, *source, *target, flash);
                }
                Event::HeroAbility(Ability::VaryaSpearBeam {
                    source,
                    target,
                    previous,
                }) if legacy => {
                    let beam =
                        super::varya::spear_beam(state, *source, *target, *previous, world.tick);
                    leads.beam(&mut at, *source, *target, *previous, beam);
                }
                Event::Combat(CombatEvent::ContactOpened {
                    source,
                    target,
                    effect,
                    revealed_to,
                }) if legacy => {
                    contacts.push(at.open(
                        world,
                        state,
                        &mut leads,
                        [*source, *target],
                        *effect,
                        *revealed_to,
                    ));
                }
                Event::Combat(CombatEvent::ContactClosed {
                    source,
                    target,
                    effect,
                }) if legacy => {
                    if let Some(scoped) =
                        contacts.pop_if(|c| c.matches(*source, *target) && c.effect == *effect)
                    {
                        scoped.finish(&mut at);
                    }
                }
                Event::Combat(CombatEvent::StunMarker { buff }) if legacy => {
                    at.stun(PlacementAt::Replace, stun::Contact::mark(world, *buff));
                }
                Event::Combat(CombatEvent::CastReleased {
                    source,
                    slot,
                    target,
                    ..
                }) if legacy => {
                    release = super::displacement::Release::new(world, *source, *slot, *target);
                }
                Event::Combat(CombatEvent::ForcedMove { .. }) => {
                    if let Some(launch) =
                        super::displacement::launch(world, event, release, thruster.take())
                    {
                        plan.movements.push((index, launch));
                    }
                }
                Event::Combat(CombatEvent::ForcedMoveRedirected { actor, position }) => {
                    let redirect = motion::Change::redirect(world.tick, *actor, *position);
                    plan.movements.push((index, redirect));
                }
                Event::Combat(CombatEvent::ForcedMoveInterrupted {
                    actor,
                    position,
                    reason,
                }) => {
                    // ARAL 00 #6722 and #99804. The interrupting field is
                    // separate from the actor's own half-second marker.
                    use halcyon_sim::ForcedMoveInterruption as Reason;
                    let replaced = match reason {
                        Reason::Unspecified => false,
                        Reason::BrightBulwark => legacy,
                        Reason::Knockback => true,
                    };
                    if replaced {
                        let wire = super::wire_id(*actor);
                        let marker = super::packets::apply_buff(
                            wire.into(),
                            wire.into(),
                            state.alloc_buff(),
                            halcyon_protocol::BuffDefinition::DisplacementInterruption,
                            0.5,
                        )
                        .expect("dash interruption");
                        // ff8a37e1 #9297..9299: 0403, 042E, 043E. A locked
                        // launch has already sent the same origin.
                        let anchored = !matches!(reason, Reason::Knockback)
                            || matches!(
                                index.checked_sub(1).and_then(|before| events.get(before)),
                                Some(Event::Combat(CombatEvent::ForcedMove { lock: Some(_), .. }))
                            );
                        let anchor =
                            (!anchored).then(|| Message::position(wire, position.x, position.y));
                        at.pair(*actor, *actor, anchor.into_iter().chain([marker]).collect());
                    }
                    // The knockback's own 0403 already owns the movement.
                    if *reason != Reason::Knockback {
                        let stop = motion::Change::interrupt(world, *actor, *position, replaced);
                        plan.movements.push((index, stop));
                    }
                }
                Event::Combat(CombatEvent::Heal {
                    source,
                    target,
                    amount,
                    kind: halcyon_sim::HealKind::Item,
                    ..
                }) if rise
                    && source != target
                    && *amount >= crate::replication::messages::MIN_HEAL_IMPACT_AMOUNT =>
                {
                    // A delayed Fountain pulse belongs here even if its
                    // owner died before this tick. Keep small resource-only
                    // heals and self-heals on their usual paths.
                    at.schedule(
                        PlacementAt::Replace,
                        Action::Heal(Heal {
                            source: *source,
                            target: *target,
                            amount: *amount,
                        }),
                    );
                }
                Event::Item(_) if aral => {
                    if let Some(item) = item_debuffs::event(event) {
                        at.schedule(PlacementAt::Replace, Action::Equipment(item));
                    }
                }
                Event::HeroAbility(Ability::ChakramHit { source, target }) => {
                    at.pair(
                        *source,
                        *target,
                        vec![super::chakram::mark(state, *source, *target)],
                    );
                }
                Event::HeroAbility(ability) => match *ability {
                    // ARAL 04. Three strikes including #90488 have no
                    // launch. All 31 report the same kind of recovery.
                    Ability::ArdanStrikeRecovery {
                        source,
                        target,
                        seconds,
                    } => {
                        at.pair(
                            source,
                            target,
                            vec![super::displacement::recovery(source, seconds)],
                        );
                    }
                    Ability::LyraSigilHeal { .. }
                    | Ability::LyraSigilHarm { .. }
                    | Ability::LyraSigilCooldown { .. }
                    | Ability::LyraSigilDrain { .. } => {
                        super::lyra::sigil(world, state, ability, &mut at);
                    }
                    _ if !legacy => {}
                    Ability::AmaelMeter { source, victim } => {
                        let target = victim.unwrap_or(source);
                        credit = Some((source, target));
                        at.status(
                            source,
                            target,
                            vec![super::amael::credit(world, state, source)],
                        );
                    }
                    // 04 #43685..708 interrupts before the opening hit.
                    // A later crossing (#43813..32) damages first. Both
                    // timelines already place this event after the stun.
                    Ability::GauntletContact {
                        source,
                        target,
                        stun,
                        immunity,
                    } => {
                        let batch = super::field::wall_contact(
                            state, world.tick, source, target, stun, immunity,
                        );
                        let audience =
                            Audience::pair(source, target, Audience::target_sight(world, target));
                        at.show(PlacementAt::Before, audience, batch);
                    }
                    // 00 #35208..12 and #65446..49. The flash precedes
                    // Travel and any shroud. Only damage grants 62.
                    Ability::VaryaStrikeHit {
                        source,
                        target,
                        template,
                    } => {
                        if let Some(flash) =
                            super::varya::storm_impact(state, world.tick, source, target, template)
                        {
                            let audience = Audience::marked(
                                source,
                                target,
                                Audience::target_sight(world, target),
                            );
                            at.show(PlacementAt::Before, audience, vec![flash]);
                        }
                    }
                    Ability::MobileBulwarkStart {
                        source,
                        field: Some(id),
                        ..
                    } => {
                        if let Some((teams, batch)) =
                            super::bulwark::form(world, state, views, source, id)
                        {
                            at.show(
                                PlacementAt::Before,
                                Audience::pair(source, source, teams),
                                batch,
                            );
                        }
                    }
                    _ if super::field::planned_bulwark(state, ability) => {
                        if let Some(marker) = super::field::contact(world, state, ability)
                            && let Some(message) = marker.message(world.tick)
                        {
                            let audience =
                                Audience::bulwark(world, state, marker.source, marker.target);
                            at.schedule(
                                PlacementAt::Before,
                                Action::Status {
                                    audience,
                                    batch: vec![message],
                                },
                            );
                            state.field_contacts.push(marker);
                        }
                    }
                    Ability::AlphaThruster { source, seconds } => {
                        let marker = super::alpha::thruster(state, source, seconds);
                        if let Some(Event::Combat(CombatEvent::ForcedMove {
                            actor,
                            kind: halcyon_sim::ForcedMoveKind::Dash,
                            ..
                        })) = events.get(index + 1)
                            && *actor == source
                        {
                            thruster = Some(marker);
                        } else {
                            // ARAL 00: all 18 standing Core Charges retain 693.
                            at.pair(source, source, vec![marker]);
                        }
                    }
                    Ability::AbilityHeal {
                        source,
                        target,
                        amount,
                    } => {
                        at.schedule(
                            PlacementAt::Before,
                            Action::Heal(Heal {
                                source,
                                target,
                                amount,
                            }),
                        );
                    }
                    Ability::IdrisContactLockout { target } => {
                        if let Some(m) = state.idris_contact_lockout(world, target, index) {
                            at.schedule(
                                PlacementAt::Before,
                                Action::Status {
                                    audience: Audience::feedback(at.scope, target),
                                    batch: vec![m],
                                },
                            );
                        }
                    }
                    Ability::LanceWallContact {
                        source,
                        target,
                        push_seconds,
                        wall,
                    } => {
                        at.pair(
                            source,
                            target,
                            super::lance::wall_contact(state, source, target, push_seconds, wall),
                        );
                    }
                    Ability::YlvaPerkDetected {
                        source,
                        target,
                        duration,
                    } => {
                        at.show(
                            PlacementAt::Before,
                            Audience::detection(world, source, target),
                            reveal::detection(world, state, source, target, duration),
                        );
                    }
                    Ability::GwenBuckshotSight {
                        source,
                        target,
                        duration,
                    }
                    | Ability::CelesteJuliasLightSight {
                        source,
                        target,
                        duration,
                    }
                    | Ability::BanishingKickSight {
                        source,
                        target,
                        duration,
                    } => {
                        let indicator = matches!(
                            event,
                            Event::HeroAbility(
                                Ability::GwenBuckshotSight { .. }
                                    | Ability::CelesteJuliasLightSight { .. }
                            )
                        );
                        at.status(
                            source,
                            target,
                            reveal::true_sight(world, state, source, target, duration, indicator),
                        );
                    }
                    Ability::DoubleDown { source, .. } => {
                        at.schedule(
                            PlacementAt::Replace,
                            Action::DoubleDown(ringo::Transition::new(source, event)),
                        );
                    }
                    Ability::VoxResonance {
                        source,
                        target,
                        trigger,
                    } if trigger != VoxResonanceTrigger::Pulse => {
                        at.pair(
                            source,
                            target,
                            super::vox::resonance(state, world.tick, source, target, trigger),
                        );
                    }
                    _ => magnus::contact(world, state, ability, &mut at),
                },
                Event::Combat(
                    combat @ (CombatEvent::BuffApplied { .. } | CombatEvent::BuffUpdated { .. }),
                ) if legacy => {
                    if !super::alpha::overload_contact(world, state, combat, &mut at)
                        && let CombatEvent::BuffApplied { buff, .. } = *combat
                    {
                        // Bloodsong and Fish Food interrupt the entire wave
                        // before any damage. Gwen's 08 #21334..60 interrupts
                        // between damage and the stop. Keep each actual event.
                        if buff.kind == SimBuffKind::Stun
                            && let Some(control) = stun::Contact::new(world, buff)
                        {
                            at.stun(PlacementAt::Before, control);
                        } else if super::buff_clock::GrantAt::aral(buff)
                            == super::buff_clock::GrantAt::Contact
                        {
                            let def = super::sim_buff_to_wire(buff.kind)
                                .expect("contact grant definition");
                            let prefix = super::packets::buff_prefix(
                                u32::from(super::wire_id(buff.target)),
                                u32::from(super::wire_id(buff.source)),
                                buff.instance,
                                def,
                                buff.remaining_seconds,
                            );
                            if let Some(message) = super::packets::compact_grant(prefix) {
                                let target = credit.map_or(buff.target, |(_, target)| target);
                                if buff.kind == SimBuffKind::AmaelPowerPoseDamage {
                                    let audience = Audience::pair(buff.source, target, [true; 2]);
                                    let bonus = super::amael::power_delta(prefix.target, true);
                                    at.schedule(
                                        PlacementAt::Before,
                                        Action::ActorGrant {
                                            audience,
                                            actor: buff.target,
                                            batch: vec![message, bonus],
                                        },
                                    );
                                } else {
                                    at.status(buff.source, target, vec![message]);
                                }
                            }
                        } else if buff.kind == SimBuffKind::GwenBuckshotSlow {
                            super::field::buckshot(state, world.tick, buff, &mut at);
                        } else {
                            state.strike_contact(world, buff, events[..index].last(), &mut at);
                        }
                    }
                }
                Event::Combat(CombatEvent::BuffRemoved {
                    target,
                    instance,
                    timed_out: false,
                }) if legacy => {
                    if let Some(end) = state
                        .take_consumed_override(*target, *instance)
                        .or_else(|| super::alpha::consume_cost(world, state, *target, *instance))
                    {
                        at.status(*target, *target, vec![end]);
                    }
                }
                Event::Combat(CombatEvent::ProjectileSpawned { .. }) => {
                    if let Some(point) =
                        point_flights::Dispatch::prepare(world, state, legacy, event)
                    {
                        at.schedule(PlacementAt::Before, Action::Point(point));
                    } else if legacy && let Some(fire) = continuation(event, state) {
                        at.schedule(PlacementAt::Replace, Action::Flight(fire));
                    }
                }
                Event::Combat(
                    end @ CombatEvent::ProjectileEnded {
                        projectile, source, ..
                    },
                ) => {
                    let start = starts.remove(&(*projectile, *source));
                    let arrived = if start.is_some()
                        && let Some(stop) = stop::take(world, state, seats, end)
                    {
                        at.schedule(PlacementAt::Before, Action::Stop(stop));
                        true
                    } else if let Some(point) =
                        point_flights::Dispatch::prepare(world, state, legacy, event)
                    {
                        let hit = point.arrived();
                        at.schedule(PlacementAt::Before, Action::Point(point));
                        hit
                    } else {
                        false
                    };
                    if arrived && let Some(start) = start {
                        opening = Some(opening.map_or(start, |first: usize| first.min(start)));
                    }
                }
                _ => {}
            }
        }
        if let Some(first) = opening {
            plan.income = income::Schedule::for_contacts(world, events, plan.travel_start(first));
        }
        plan.fatal_sight.retain(|g| endings.confirmed(g, events));
        plan.order = endings.compile(&plan);
        plan
    }

    pub(crate) fn interrupt(&self, event_index: usize) -> Option<&stun::Contact> {
        self.interruptions()
            .find_map(|(index, contact)| (index == event_index).then_some(contact))
    }

    pub(crate) fn interruptions(&self) -> impl Iterator<Item = (usize, &stun::Contact)> {
        self.actions.iter().filter_map(|entry| match &entry.action {
            Action::Stun { contact, .. } if entry.placement == PlacementAt::Before => {
                Some((entry.boundary, contact))
            }
            _ => None,
        })
    }

    pub(crate) fn departure(
        &self,
        actor: u32,
        point: halcyon_sim::Position,
    ) -> Option<halcyon_sim::Position> {
        self.movements
            .iter()
            .find_map(|(_, change)| change.departure(actor, point))
    }

    /// A placement can already have written the final simulated position
    /// when an earlier release is presented. Rewind only later launches
    /// whose endpoint is still owned by that exact forced move.
    pub(crate) fn at_release(
        &self,
        event: usize,
        actor: u32,
        point: halcyon_sim::Position,
    ) -> halcyon_sim::Position {
        self.movements
            .iter()
            .rev()
            .take_while(|(i, _)| *i > event)
            .fold(point, |p, (_, change)| {
                change.departure(actor, p).unwrap_or(p)
            })
    }

    pub(crate) fn movement(&self, event: usize) -> Option<&motion::Change> {
        self.movements
            .binary_search_by_key(&event, |(i, _)| *i)
            .ok()
            .map(|i| &self.movements[i].1)
    }

    pub(crate) fn stamina_play(&self, event: usize) -> Option<&stamina::Play> {
        self.stamina_plays
            .iter()
            .find(|(i, _)| *i == event)
            .map(|(_, play)| play)
    }

    pub(crate) fn events(&self) -> &'a [Event] {
        self.events
    }

    pub(crate) fn after_respawn(&self, event: usize, out: &mut Batch) {
        if let Some((_, reset)) = self.respawns.iter().find(|(i, _)| *i == event) {
            out.push(reset.clone());
        }
    }

    pub(crate) fn saw_fatal_impact(&self, index: usize, team: u8) -> bool {
        self.fatal_sight
            .iter()
            .any(|g| (g.impact, g.team) == (index, team))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Step<'_>> {
        let mut ordinary = self.instructions();
        let mut compiled = self.order.iter().copied();
        std::iter::from_fn(move || {
            let op = if self.order.is_empty() {
                ordinary.next()?
            } else {
                compiled.next()?
            };
            Some(match op {
                order::Op::Event(i) => Step::Event(i, &self.events[i]),
                order::Op::Project(i) => {
                    let entry = &self.actions[i];
                    let index = entry.boundary;
                    let impact = (entry.placement == PlacementAt::Before
                        && matches!(
                            self.events.get(index),
                            Some(Event::Combat(CombatEvent::Damage { .. }))
                        ))
                    .then_some(index);
                    Step::Project(Projection(&entry.action, impact, &self.fatal_sight))
                }
            })
        })
    }

    fn instructions(&self) -> impl Iterator<Item = order::Op> {
        let mut actions = self.actions.iter().enumerate().peekable();
        let mut secondary = self.income.secondary.iter().copied().peekable();
        let mut payments = self.income.payments.iter().copied().peekable();
        let mut early = secondary.clone().chain(payments.clone());
        let mut travel = travel::Order(&self.travel);
        let mut index = 0;
        std::iter::from_fn(move || {
            loop {
                // Preserve the previous contact's suffix before opening the
                // payment group and the next projectile's sight/impact prefix.
                if index == self.income.before
                    && !actions.peek().is_some_and(|(_, a)| {
                        a.boundary == index && a.placement == PlacementAt::After
                    })
                    && let Some(i) = early.next()
                {
                    return Some(order::Op::Event(i));
                }
                if let Some((i, entry)) = actions.next_if(|(_, next)| next.boundary == index) {
                    index += usize::from(entry.placement == PlacementAt::Replace);
                    return Some(order::Op::Project(i));
                }
                let original = travel.original(index);
                self.events.get(original)?;
                index += 1;
                if secondary.next_if_eq(&original).is_none()
                    && payments.next_if_eq(&original).is_none()
                {
                    return Some(order::Op::Event(original));
                }
            }
        })
    }
}

/// The producer can only attach messages to the event being planned.
/// Event indices and the internal action list stay private to the plan.
pub(super) struct At<'p, 'a> {
    endings: &'p mut order::Settlements,
    index: usize,
    plan: &'p mut Plan<'a>,
    scope: Option<Audience>,
}

impl<'a> At<'_, 'a> {
    pub(super) fn sample(&mut self, source: u32, field: u64, target: u32) {
        self.endings.sample(source, field, target, self.index);
    }

    pub(super) fn paid(&mut self, source: u32, field: u64) {
        self.endings
            .paid(source, field, self.index, self.plan.events);
    }

    fn schedule(&mut self, placement: PlacementAt, action: Action<'a>) {
        let boundary = self.index + usize::from(placement == PlacementAt::After);
        debug_assert!(self.plan.actions.last().is_none_or(|last| {
            last.boundary < boundary
                || last.boundary == boundary && last.placement != PlacementAt::Replace
        }));
        self.plan.actions.push(Scheduled {
            boundary,
            placement,
            action,
        });
    }

    pub(super) fn pair(&mut self, source: u32, target: u32, batch: Batch) {
        self.show(
            PlacementAt::Before,
            Audience::pair(source, target, [true; 2]),
            batch,
        );
    }

    pub(super) fn status(&mut self, source: u32, target: u32, batch: Batch) {
        self.schedule(
            PlacementAt::Before,
            Action::Status {
                audience: Audience::pair(source, target, [true; 2]),
                batch,
            },
        );
    }

    /// A field can spend charge after its owner dies. Its resource belongs
    /// to the declared child alone. A pulse shares its own contact's sight.
    pub(super) fn child(
        &mut self,
        world: &World,
        child: &super::ActiveReconnectChild,
        target: Option<u32>,
        batch: Batch,
    ) {
        if let Some(target) = target {
            let audience = self
                .scope
                .filter(|scope| scope.matches_child(child, target))
                .unwrap_or_else(|| Audience::field(world, child, target));
            self.show(PlacementAt::Before, audience, batch);
        } else {
            // The field's charge and recast cleanup follow its declaration even
            // on observers without a native scene.
            self.schedule(
                PlacementAt::Before,
                Action::Status {
                    audience: Audience::resource(child),
                    batch,
                },
            );
        }
    }

    fn stun(&mut self, placement: PlacementAt, contact: stun::Contact) {
        let (source, target) = contact.actors();
        let audience = self
            .scope
            .filter(|scope| scope.matches(source, target))
            .unwrap_or_else(|| Audience::pair(source, target, [true; 2]));
        self.schedule(placement, Action::Stun { audience, contact });
    }
    fn show(&mut self, placement: PlacementAt, audience: Audience, batch: Batch) {
        if !batch.is_empty() {
            self.schedule(placement, Action::Show { audience, batch });
        }
    }

    fn damage(
        &mut self,
        source: u32,
        target: u32,
        effect: ImpactEffect,
        cue: Option<reveal::Envelope>,
    ) {
        let (teams, mut before, after) = match cue {
            Some(cue) => (cue.visible, cue.before, cue.after),
            None => ([true; 2], Vec::new(), None),
        };
        if let ImpactEffect::Magnus {
            cooldowns: Some(delta),
            ..
        } = effect
        {
            before.extend(magnus::reductions(source, delta));
        }
        let audience = Audience::pair(source, target, teams);
        self.show(PlacementAt::Before, audience, before);
        if let Some(message) = after {
            self.show(PlacementAt::After, audience, vec![message]);
        }
    }

    /// A real control interruption can include active-item selectors.
    /// A blocked or unrelated stun must not delay the mark.
    pub(super) fn after_stun(
        &mut self,
        source: u32,
        target: u32,
        instance: Option<u32>,
        mark: Message,
    ) {
        if let Some(instance) = instance
            && let Some(Scheduled {
                boundary,
                placement: PlacementAt::Before,
                action: Action::Stun { contact, .. },
            }) = self.plan.actions.last_mut()
            && *boundary + 1 == self.index
            && contact.matches(source, target, instance)
        {
            contact.follow(mark);
        } else {
            self.pair(source, target, vec![mark]);
        }
    }
}

/// A flight with no independent end packet may start in the middle of
/// the impact stream. Never search for the last matching victim or append
/// to the frame's cleanup tail. The very next event may be unrelated.
fn continuation(event: &Event, state: &mut AbilityWireState) -> Option<PendingProjectileFire> {
    let Event::Combat(CombatEvent::ProjectileSpawned {
        source,
        origin_actor: Some(previous),
        def_override: Some(definition),
        kind: kind @ ProjectileLaunchKind::Tracked { target },
        ..
    }) = *event
    else {
        return None;
    };
    let operand = definition as u16;
    let policy = projectile::Policy::resolve(
        ProjectileScope::Aral,
        Some(definition),
        operand,
        Some(previous),
        kind,
        halcyon_data::fnv1a_32_const("CenterBody"),
        false,
    )?;
    if policy.placement != Placement::AfterContact {
        return None;
    }
    debug_assert!(policy.finish.is_none());
    Some(PendingProjectileFire {
        source,
        proj_id: state.projectile_ids.allocate(),
        profile_word: policy.muzzle,
        baron_tube_instance: None,
        operand,
        payload: PendingProjectilePayload::Tracked {
            origin_actor: Some(previous),
            target_id: Some(target),
            speed: policy.tracked_parameter(),
        },
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Projection<'a>(&'a Action<'a>, Option<usize>, &'a [Witness]);

/// A late viewer can have a live grant issued after the death. Leave it
/// for normal recovery cancellation, along with every unrelated marker.
fn retire_last_rites_indicator(view: &mut View, fallen: &halcyon_sim::CaineMarker) {
    if let Some(indicator) = fallen.indicator
        && let Some(marker) = view.caine_markers.iter_mut().find(|m| *m == fallen)
        && !view.mirror.get(marker.target).is_some_and(|actor| {
            actor
                .active_buffs
                .contains_key(&(u32::from(super::wire_id(0)) + indicator))
        })
    {
        marker.indicator = None;
    }
}

impl Projection<'_> {
    pub(crate) fn impact(self) -> Option<usize> {
        self.1
    }

    pub(crate) fn requires_guard_scene(self) -> bool {
        matches!(self.0, Action::Guard(_))
    }

    pub(crate) fn launches(self) -> bool {
        matches!(self.0, Action::Point(p) if p.launches())
    }

    pub(crate) fn seat(
        self,
        world: &World,
        view: &mut View,
        seat: usize,
        generation: Option<u64>,
        visible: impl Fn(u32) -> bool,
        out: &mut Batch,
    ) {
        let ready = generation.is_some();
        match self.0 {
            Action::RetireLastRites(marker) => retire_last_rites_indicator(view, marker),
            Action::Stun { audience, contact } => {
                if ready && audience.permits(view, Some(world.entities[seat].team), visible, self.2)
                {
                    contact.seat(view, out);
                }
            }
            Action::DoubleDown(transition) => {
                if ready {
                    transition.apply(view, visible, out);
                }
            }
            Action::Heal(heal) => {
                if ready {
                    out.extend(heal.project(view, visible));
                }
            }
            Action::Devour { target, position } => {
                if ready && visible(*target) {
                    out.extend(carry_position(view, *target, *position));
                }
            }
            Action::Guard(slot) => {
                if ready {
                    view.witnessed_guard_death(*slot, out);
                }
            }
            Action::Show { audience, batch }
            | Action::Status { audience, batch }
            | Action::ActorGrant {
                audience, batch, ..
            } => {
                if ready && audience.permits(view, Some(world.entities[seat].team), visible, self.2)
                {
                    out.extend_from_slice(batch);
                }
            }
            Action::Equipment(item) => {
                item_debuffs::append(view, visible, item, out);
            }
            Action::Flight(fire) => {
                if ready && fire.visible_to(world, seat, ProjectileScope::Aral) {
                    out.extend(fire.for_view(view));
                }
            }
            Action::Point(point) => {
                out.extend(point.seat(view, generation, world.entities[seat].team, visible))
            }
            Action::Stop(stop) => stop.seat(seat, ready, out),
        }
    }

    #[cfg(test)]
    pub(crate) fn observer(self, view: &mut View, scene: bool, out: &mut Batch) {
        self.observe(view, scene, &stun::Interruptions::default(), out);
    }

    pub(crate) fn observe(
        self,
        view: &mut View,
        scene: bool,
        interruptions: &stun::Interruptions,
        out: &mut Batch,
    ) {
        match self.0 {
            Action::RetireLastRites(marker) => retire_last_rites_indicator(view, marker),
            Action::Stun { audience, contact } => {
                if scene {
                    contact.observer(
                        view,
                        audience.permits(view, None, |_| true, self.2),
                        interruptions,
                        out,
                    );
                }
            }
            Action::DoubleDown(transition) => {
                if scene {
                    transition.apply(view, |_| true, out);
                }
            }
            Action::Guard(slot) => {
                if scene {
                    view.witnessed_guard_death(*slot, out);
                }
            }
            Action::Heal(heal) => out.extend(heal.project(view, |_| true)),
            Action::Devour { target, position } => {
                out.extend(carry_position(view, *target, *position));
            }
            Action::Show { .. } if !scene => {}
            Action::Show { audience, batch } | Action::Status { audience, batch } => {
                if audience.permits(view, None, |_| true, self.2) {
                    out.extend_from_slice(batch);
                }
            }
            Action::ActorGrant { actor, batch, .. } => {
                if !scene || view.knows(*actor) {
                    out.extend_from_slice(batch);
                }
            }
            Action::Equipment(item) => item_debuffs::append(view, |_| true, item, out),
            Action::Flight(fire) if scene => out.extend(fire.for_view(view)),
            Action::Flight(_) => {}
            Action::Point(point) if scene => out.extend(point.observer(view)),
            Action::Point(_) => {}
            Action::Stop(stop) => stop.observer(view, scene, out),
        }
    }
}

/// Keep shared packets and per-view work in the same causal order even
/// when several actions share a boundary or one is invisible to the viewer.
pub(crate) fn interleave<T>(
    shared: &[Message],
    actions: &[(usize, T)],
    mut project: impl FnMut(&T, &mut Batch),
) -> Batch {
    let mut out = Vec::with_capacity(shared.len() + actions.len());
    let mut start = 0;
    for (offset, action) in actions {
        out.extend_from_slice(&shared[start..*offset]);
        project(action, &mut out);
        start = *offset;
    }
    out.extend_from_slice(&shared[start..]);
    out
}
