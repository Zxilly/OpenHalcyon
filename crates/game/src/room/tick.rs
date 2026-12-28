use super::actions::surrender;
use super::state::Room;
use crate::abilities;
use crate::host::admin_views::{RoomEndReason, RoomPhase};
use crate::modes::{aral, fold_blitz, fun_modes, scene};
use crate::replication::npc_attack;
use crate::transport;
use halcyon_protocol::ce::{KnownQueue, NativeMode};
use halcyon_sim::{BotDiagnostics, Event};
use halcyon_sim::{CombatEvent, LifecycleEvent};
use std::time::{Duration, Instant};

fn fold_soul_meter(id: u32) -> crate::Message {
    use halcyon_protocol::{BuffApplication, BuffDefinition, BuffExtras, BuffPrefix};
    let definition = BuffDefinition::BaptistePerkSoulStacks;
    let actor = u32::from(crate::replication::messages::wire_id(id));
    BuffApplication {
        prefix: BuffPrefix {
            target: actor,
            source: actor,
            instance: scene::spawn_stage::periodic_instance(definition, id),
            definition: definition.as_raw(),
            duration_bits: BuffApplication::INFINITE_DURATION_BITS,
        },
        extras: Some(BuffExtras {
            stacks: 0,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("permanent Reap controller")
}

/// Sight reconciliation can copy the remaining timer of a field pulse
/// that the ability projector is about to deliver in full to this seat.
/// Keep the authoritative application, including its original duration.
fn coalesce_field_reveal(frame: &mut crate::replication::SeatTickFrame) {
    use halcyon_protocol::{BuffDefinition, Fields, Opcode};
    let pulse = |message: &crate::Message| {
        if !message.is(Opcode::ApplyBuffCompact) {
            return None;
        }
        let Fields::BuffApplication(grant) = message.fields().ok()? else {
            return None;
        };
        let prefix = grant.prefix;
        match BuffDefinition::from_raw(prefix.definition)? {
            BuffDefinition::FlickerBSlow | BuffDefinition::Slow => Some(prefix),
            // Lorelai's pool refreshes both self effects on the same step.
            BuffDefinition::LorelaiWaterSourceEmpowered
            | BuffDefinition::TalentBonusDamageAttackSpeed
                if prefix.target == prefix.source =>
            {
                Some(prefix)
            }
            _ => None,
        }
    };
    frame.phase1_declare_aoi.retain(|message| {
        let Some(reveal) = pulse(message) else {
            return true;
        };
        for later in frame
            .phase2_movement
            .iter()
            .chain(&frame.phase3_cast_launch)
            .chain(&frame.phase4_impacts_health)
            .chain(&frame.phase5_cleanup_clock)
        {
            if let Some(change) = later.buff_mutation()
                && (change.target, change.instance) == (reveal.target, reveal.instance)
            {
                break;
            }
            if let Some(full) = pulse(later)
                && full.definition == reveal.definition
                && (full.target, full.source, full.instance)
                    == (reveal.target, reveal.source, reveal.instance)
            {
                return reveal.duration() > full.duration();
            }
        }
        true
    });
}

/// The legacy cast visual covers only the inner radius of Gift of Fire.
/// Project newly applied native burns through the ordinary witness filters
/// without changing the combat event stream or the simulation replay digest.
fn aral_fire_contacts<'a>(
    world: &halcyon_sim::World,
    before: Option<Vec<(u32, u32)>>,
    events: &'a [Event],
) -> std::borrow::Cow<'a, [Event]> {
    use halcyon_data::{AbilityParameter, AbilitySlot, EntityTemplate, GameData};
    use halcyon_sim::{ActiveSimBuff, SimBuffKind};
    let mut projected = std::borrow::Cow::Borrowed(events);
    let Some(before) = before else {
        return projected;
    };
    for event in events {
        let Event::Combat(CombatEvent::Cast {
            source,
            slot: halcyon_sim::AbilitySlot::A,
            ..
        }) = *event
        else {
            continue;
        };
        let Some(index) = world.entities.gameplay_index(source) else {
            continue;
        };
        if world.entities[index].type_id != EntityTemplate::Adagio.as_raw() {
            continue;
        }
        let rank = world.entities.ability_ranks(index)[AbilitySlot::A.ordinal()];
        let Some(&seconds) = GameData::builtin()
            .ability_ranks_for_slot(
                EntityTemplate::Adagio,
                AbilitySlot::A,
                AbilityParameter::ArcaneFireDuration.as_str(),
            )
            .and_then(|ranks| ranks.get(usize::from(rank.checked_sub(1)?)))
        else {
            continue;
        };
        for (caster, target) in world.arcane_fire_contacts() {
            if caster == source && !before.contains(&(source, target)) {
                projected
                    .to_mut()
                    .push(Event::Combat(CombatEvent::BuffApplied {
                        projectile: None,
                        buff: ActiveSimBuff {
                            source,
                            target,
                            kind: SimBuffKind::AdagioArcaneFire,
                            // The projection allocates a fresh wire instance.
                            instance: 0,
                            remaining_seconds: seconds,
                            stacks: 1,
                        },
                    }));
            }
        }
    }
    projected
}

/// The cast visual can include a hero who also received the ranked burn.
/// Keep the later simulation grant and its handle, once per caster and target.
fn coalesce_arcane_fire<'a>(batches: impl IntoIterator<Item = &'a mut Vec<crate::Message>>) {
    use halcyon_protocol::{BuffDefinition, Fields, Opcode};
    let mut seen = Vec::new();
    for batch in batches {
        for i in (0..batch.len()).rev() {
            if batch[i].is(Opcode::ApplyBuffCompact)
                && let Ok(Fields::BuffApplication(grant)) = batch[i].fields()
                && grant.prefix.definition == BuffDefinition::AdagioArcaneFire.as_raw()
            {
                let key = (grant.prefix.source, grant.prefix.target);
                if seen.contains(&key) {
                    batch.remove(i);
                } else {
                    seen.push(key);
                }
            }
        }
    }
}

/// An existing oil pool becomes a damage source on ignition. Publish its
/// marker and destruction clock together before resolving that tick's hits.
fn ignites_pool(actor: u32, batch: &[crate::Message]) -> bool {
    use halcyon_protocol::{BuffDefinition, Fields};
    let [marker, timer, ..] = batch else {
        return false;
    };
    matches!((marker.fields(), timer.fields()),
        (Ok(Fields::BuffApplication(flame)), Ok(Fields::BuffApplication(clock)))
        if flame.prefix.target == actor && clock.prefix.target == actor
            && flame.prefix.source == clock.prefix.source
            && flame.prefix.definition == BuffDefinition::SkaarfGoopPoolOnFire.as_raw()
            && clock.prefix.definition == BuffDefinition::DelayedDestroy.as_raw())
}

/// ActorUndead starts Alpha at the capacity already published to the viewer.
/// Termination Protocol can earn a level with its own explosion. In that case
/// publish the new pool before switching bodies, still between the lethal hit
/// and the first hit on the rebooting body.
fn order_reboot_capacity(impacts: &mut [crate::Message], actor: u32, start_len: usize) {
    use crate::Opcode;
    use halcyon_protocol::{ActorResource, ActorUndeadBody, ImpactBody, ResourceChange};

    let Some(start) = impacts.iter().position(|m| {
        m.is(Opcode::ActorUndead)
            && ActorUndeadBody::read_exact_or_padded(&m.body).is_ok_and(|b| b.actor == actor)
    }) else {
        return;
    };
    let mut end = start + start_len;
    for (index, message) in impacts.iter().enumerate().skip(end) {
        if message.is(Opcode::HealthImpact)
            && ImpactBody::read_body(&message.body).is_ok_and(|hit| hit.target == actor)
        {
            break;
        }
        if ResourceChange::read(message).is_some_and(|change| {
            change.actor == actor
                && change.resource() == ActorResource::AlternateHp
                && change.set_mode != 0
                && change.value > 0.
        }) {
            end = index + 1;
        }
    }
    impacts[start..end].rotate_left(start_len);
}

// ARAL 04 #3357..3358, #6466..6467, #9240..9241. Fortification
// follows the landing hits and immediately precedes the resource delta.
fn place_fortification(impacts: &mut Vec<crate::Message>, message: &crate::Message) -> bool {
    use halcyon_protocol::{ActorResource, BuffDefinition, Fields, ResourceChange};
    if !matches!(
        message.known_opcode(),
        Some(crate::Opcode::ApplyBuffCompact | crate::Opcode::ApplyBuffExtended)
    ) {
        return false;
    }
    let Ok(Fields::BuffApplication(buff)) = message.fields() else {
        return false;
    };
    if buff.prefix.definition != BuffDefinition::RonaRupturedGroundFortifiedHealth.as_raw() {
        return false;
    }
    let Some(index) = impacts.iter().position(|m| {
        ResourceChange::read(m).is_some_and(|delta| {
            delta.actor == buff.prefix.target
                && delta.index == ActorResource::FortifiedHealth.raw()
                && delta.value > 0.
        })
    }) else {
        return false;
    };
    impacts.insert(index, message.clone());
    true
}

/// Hit-time applications are delivered in phase 5. Keep a same-batch update
/// behind its application, without delaying updates to already active buffs.
fn follows_buff_application(previous: &[crate::Message], update: &crate::Message) -> bool {
    if previous.is_empty() {
        return false;
    }
    let key = update
        .buff_mutation()
        .map(|b| (b.target, b.instance))
        .or_else(|| update.buff_stack().map(|b| (b.target, b.instance)));
    key.is_some_and(|key| {
        previous.iter().any(|m| {
            matches!(
                m.known_opcode(),
                Some(crate::Opcode::ApplyBuffCompact | crate::Opcode::ApplyBuffExtended)
            ) && matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(b))
                if (b.prefix.target, b.prefix.instance) == key)
        })
    })
}

/// A lethal contact can still increment or refresh an existing mark. Combat
/// has already queued the death by the time the ability projection arrives.
/// The client retires the mark at ActorDeath, so insert its final changes
/// in delivery order immediately before that victim dies.
fn place_buff_update(impacts: &mut Vec<crate::Message>, update: &crate::Message) {
    use halcyon_protocol::{DeathBody, Opcode};

    let target = update
        .buff_stack()
        .map(|b| b.target)
        .or_else(|| update.buff_mutation().map(|b| b.target));
    if let Some(target) = target
        && let Some(at) = impacts.iter().rposition(|m| {
            m.is(Opcode::ActorDeath)
                && DeathBody::read_body(&m.body).is_ok_and(|d| d.victim == target)
        })
        && !follows_buff_application(&impacts[at + 1..], update)
    {
        impacts.insert(at, update.clone());
    } else {
        impacts.push(update.clone());
    }
}

#[derive(Clone, serde::Serialize)]
pub struct ProjectileFrame {
    pub tick: u64,
    pub events: Vec<halcyon_sim::CombatEvent>,
}

impl ProjectileFrame {
    fn capture(tick: u64, events: &[Event]) -> Option<Self> {
        let events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Combat(
                    event @ (CombatEvent::Attack {
                        projectile: Some(_),
                        ..
                    }
                    | CombatEvent::NpcProjectile { .. }
                    | CombatEvent::BasicProjectile { .. }
                    | CombatEvent::GwenProjectile { .. }
                    | CombatEvent::LyraProjectile { .. }
                    | CombatEvent::BaronProjectile { .. }
                    | CombatEvent::KestrelProjectile { .. }
                    | CombatEvent::RingoProjectile { .. }
                    | CombatEvent::AbilityProjectile { .. }
                    | CombatEvent::ProjectileEnded { .. }
                    | CombatEvent::Damage {
                        projectile: Some(_),
                        ..
                    }),
                ) => Some(event.clone()),
                _ => None,
            })
            .collect();
        (!events.is_empty()).then_some(Self { tick, events })
    }
}

const CRYSTAL_SETTLEMENT_DELAY: Duration = Duration::from_secs(6);
const SURRENDER_SETTLEMENT_DELAY: Duration = Duration::from_secs(15);

impl Room {
    pub(crate) fn accepts_gameplay_input(&self) -> bool {
        if *self.stop.borrow() || self.world.winner.is_some() {
            return false;
        }
        self.phase == RoomPhase::Running
            || (self.phase == RoomPhase::Ending
                && self.known_queue == Some(KnownQueue::BlitzPvpPure)
                && self.reason == Some(RoomEndReason::Completed)
                && self.world.pending_blitz_surrender().is_some()
                && self.phase_start.elapsed() < SURRENDER_SETTLEMENT_DELAY)
    }

    pub(crate) fn trace_projectiles(&self, events: &[Event]) {
        if let Some(trace) = &self.projectile_trace
            && trace.receiver_count() != 0
            && let Some(frame) = ProjectileFrame::capture(self.world.tick, events)
        {
            let _ = trace.send(frame);
        }
    }

    pub(crate) fn tick(&mut self) {
        let _ = self.tick_inner(None, Vec::new());
    }

    /// Include successful direct commands alongside the virtual players' orders.
    #[cfg(test)]
    pub(crate) fn tick_with_command_events(&mut self, events: Vec<Event>) {
        let _ = self.tick_inner(None, events);
    }

    #[cfg(test)]
    pub(crate) fn tick_capturing_events(&mut self) -> Vec<Event> {
        self.tick_inner(None, Vec::new())
    }

    #[cfg(test)]
    pub(crate) fn tick_with_bot_diagnostics(
        &mut self,
        diagnostics: &mut BotDiagnostics,
    ) -> Vec<Event> {
        self.tick_inner(Some(diagnostics), Vec::new())
    }

    fn tick_inner(
        &mut self,
        mut diagnostics: Option<&mut BotDiagnostics>,
        mut virtual_events: Vec<Event>,
    ) -> Vec<Event> {
        if !self.admitted || *self.stop.borrow() {
            return Vec::new();
        }
        let settling = self.phase == RoomPhase::Ending
            && (self.world.pending_blitz_surrender().is_some()
                || self.world.pending_aral_winner().is_some());
        if self.phase == RoomPhase::Ending && self.reason == Some(RoomEndReason::Completed) {
            self.advance_ending();
            if !settling || *self.stop.borrow() {
                return Vec::new();
            }
        }
        if self.phase == RoomPhase::Ended || (self.phase == RoomPhase::Ending && !settling) {
            return Vec::new();
        }
        if self.last_active.elapsed().as_secs() > 300
            && self
                .seats
                .iter()
                .all(|s| s.peers.iter().all(Option::is_none))
        {
            self.reason = Some(RoomEndReason::Error);
            self.phase(RoomPhase::Ending);
            self.stop.send_replace(true);
            return Vec::new();
        }
        let legacy = self.legacy_aral();
        let shared_loading = self.shared_countdown() && self.phase == RoomPhase::Loading;
        let roster_interval = if legacy || shared_loading {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        };
        if self.solo_scene() || shared_loading {
            self.advance_control_loading();
        }
        let loading_roster = !legacy
            && self.phase == RoomPhase::Loading
            && self.seats.iter().any(|s| s.waiting_for_control_loading());
        if (self.phase == RoomPhase::HeroSelect || loading_roster)
            && self.last_roster.elapsed() >= roster_interval
        {
            // Anchor the countdown to lock-in, so jitter around a 50ms
            // simulation tick does not add another tick to each update.
            if shared_loading && self.last_roster.elapsed() < roster_interval * 2 {
                self.last_roster += roster_interval;
            } else {
                self.last_roster = Instant::now();
            }
            self.roster_update(None);
        }

        if legacy && matches!(self.phase, RoomPhase::HeroSelect | RoomPhase::Loading) {
            self.aral_progress();
            return Vec::new();
        }
        if !legacy && self.phase == RoomPhase::HeroSelect {
            self.advance_draft_5v5_timeout();
        }
        if matches!(self.phase, RoomPhase::Loading | RoomPhase::Running) && self.world.tick == 0 {
            let _ = fun_modes::prepare_world(self);
        }

        // The world advances once the selected transport has confirmed admission.
        if !(self.phase == RoomPhase::Running || settling) || self.tutorial_paused {
            return Vec::new();
        }
        if self.world.tick == 0 {
            if self.solo_scene() && self.seats[0].control_world {
                self.solo_structure_snapshot.start();
                scene::initial_structures(self);
            } else if self.shared_rise_scene() && self.world.is_5v5_enabled() {
                self.solo_structure_snapshot.start();
            }
        }
        let next_tick = self.world.tick + 1;
        self.wire_buff_instances.advance(
            next_tick,
            self.scene_views
                .iter()
                .flat_map(|view| view.bonesaw.anchors())
                .chain(
                    self.observers
                        .values()
                        .flat_map(|observer| observer.buff_anchors()),
                ),
        );
        if next_tick.is_multiple_of(transport::recording::CHUNK_TICKS)
            && self.replay_bytes.load(std::sync::atomic::Ordering::Relaxed) != 0
        {
            self.replay_keyframe = Some(transport::recording::keyframe::Snapshot::capture(
                self, 0, next_tick,
            ));
        }
        let previous_fires = legacy.then(|| self.world.arcane_fire_contacts());
        self.world.set_external_bot_driver(true);
        self.drive_virtual_bot_players(diagnostics.as_deref_mut(), &mut virtual_events);
        let mut events = match diagnostics {
            Some(diagnostics) => self.world.step_diagnosed(diagnostics),
            None => self.world.step(),
        };
        if !virtual_events.is_empty() {
            virtual_events.append(&mut events);
            events = virtual_events;
        }
        self.trace_projectiles(&events);
        let actor_deltas = self.world.take_actor_deltas();
        self.practice.observe_tick(&mut self.world, &events);
        fun_modes::on_tick(self, &events);
        fold_blitz::publish_tick(self, &events);
        let (observer_camps, team_camps) = self.collect_camp_messages();
        self.solo_structure_snapshot.observe(&events);
        let outcome_decided =
            self.world.winner.is_some() || self.world.pending_aral_winner().is_some();
        if !settling && self.tracks_absences() && !outcome_decided {
            self.advance_absences();
        }
        aral::death::schedule(self, &events);
        if legacy {
            self.retain_summon_cleanup(&events);
        }
        aral::death::publish_approaches(self, &events);
        let after_purchases = self.publish_aral_items(&events);
        self.record_combat_metrics(&events);
        discard_defeated_charge_indicators(&mut events);
        let mut published_purchases = Vec::new();
        if legacy {
            published_purchases = self.publish_pre_cast_purchases(&mut events);
            self.publish_pre_release_flask_energy(&mut events);
            // Cast plays can be sent immediately or deferred. In both
            // cases the client has yet to receive this tick's pushes.
            for event in &events {
                if let Event::Combat(CombatEvent::ForcedMove {
                    actor,
                    origin,
                    destination,
                    kind: halcyon_sim::ForcedMoveKind::Knockback,
                    ..
                }) = *event
                {
                    for view in &mut self.scene_views {
                        if let Some(sent) = view.mirror.get_mut(actor) {
                            sent.stage_cast_origin(self.world.tick, origin, destination);
                        }
                    }
                }
            }
            abilities::publish_before_impacts_for_tick(self, &events);
            abilities::hero_wire::lorelai::prepare_snaps(
                &self.world,
                &mut self.ability_wire,
                &events,
            );
        }
        let attack_parities = self.next_attack_parities(&events);
        let attack_reveals = self.next_attack_reveals(&events);
        let announcements = self.aral_announcements.prepare(&self.world, &events);
        let projected = aral_fire_contacts(&self.world, previous_fires, &events);
        let contacts = abilities::hero_wire::contacts::Plan::prepare(self, &projected);
        let releases =
            npc_attack::Releases::prepare(self, &contacts, &attack_parities, &attack_reveals);
        let observers = self.prepare_observers(&contacts, &releases, &announcements);
        // Single-tick causally ordered FrameFlush across all 5 phases:
        // 1. Declarations & Enter-AoI -> 2. Movement & ForcedMove -> 3. Cast Start & Launch ->
        // 4. Impacts, Health & Deaths -> 5. Cleanup & Clock.
        self.advance_unadvertised_homeguard();
        // Timer top-ups are coalesced while in sight. A seat going into
        // fog will miss the scheduled flush, so settle its known timers
        // before the visibility change.
        let closing_timers = legacy.then(|| self.aral_departing_timers());
        // Projection observes reveal grants immediately. Save the deadlines
        // first, while they still describe what each receiver saw in fog.
        let mut expiring = Vec::new();
        if legacy
            && self
                .world
                .entities
                .iter()
                .take(aral::SEATS)
                .any(|hero| hero.type_id == halcyon_data::EntityTemplate::Fortress.as_raw())
        {
            for (seat, view) in self.scene_views.iter().enumerate() {
                for hero in self.world.entities.iter().take(aral::SEATS) {
                    if let Some(sent) = view.mirror.get(hero.id) {
                        for (&instance, &end) in &sent.active_buffs {
                            if end == self.world.tick {
                                expiring.push((seat, hero.id, instance));
                            }
                        }
                    }
                }
            }
        }
        let mut seat_frames =
            self.project_replication_frames(&contacts, &actor_deltas, &team_camps, &releases);
        if legacy {
            aral::finish_structure_shots(self, &events, &mut seat_frames);
        }
        for (seat, id, instance) in expiring {
            close_revealed_bleed(&mut seat_frames[seat].phase1_declare_aoi, id, instance);
        }
        if let Some(timers) = closing_timers {
            for (seat, update) in timers {
                seat_frames[seat].phase1_declare_aoi.insert(0, update);
            }
        }
        if self.is_standard_blitz() {
            for frame in &mut seat_frames {
                stop_merciless_pursuit_on_arrival(&self.world, frame);
            }
        } else if self.world.is_5v5_enabled() {
            for (view, frame) in self.scene_views.iter().zip(&mut seat_frames) {
                publish_lingering_heals(&self.world, &events, |id| view.knows(id), frame);
                route_fractional_self_heals(frame);
                face_idle_bot_on_arrival(&self.world, frame);
            }
        } else if self.world.halcyon_fold_state().is_some() {
            for (view, frame) in self.scene_views.iter().zip(&mut seat_frames) {
                view.mirror
                    .anchor_fold_departures(&self.world, &mut frame.phase2_movement);
                face_attack_on_arrival(&self.world, &view.mirror, frame);
            }
        }
        self.ability_wire.deferred_legacy_casts.clear();
        let reactions =
            legacy.then(|| abilities::hero_wire::prepare_aral(self, &contacts, &seat_frames));
        if let Some(frame) = observers {
            self.publish_observer_frame(frame, reactions.as_ref());
        }
        if !observer_camps.is_empty() {
            self.publish_observers(&observer_camps);
        }
        let interruptions = reactions
            .map(|frame| abilities::hero_wire::route_aral(self, frame, &mut seat_frames))
            .unwrap_or_default();
        after_purchases.append(self, &mut seat_frames);
        aral::death::collect_flush_into_frames(self, self.world.tick, &mut seat_frames);
        aral::stun::collect_plan(self, &contacts, &mut seat_frames, &interruptions);
        if legacy {
            aral::spin_up::collect(self, &events, &mut seat_frames);
        }
        releases.collect_projectiles(self, &events, &attack_parities, &mut seat_frames);
        scene::spawn_stage::collect_into_frames(self, &mut seat_frames);
        scene::collect_shops_into_frames(self, &mut seat_frames);
        self.collect_scene_views_into_frames(legacy || self.solo_scene(), &mut seat_frames);
        let blitz = self.is_standard_blitz();
        if legacy || blitz {
            let tick = self.world.tick;
            for (index, hero) in self
                .world
                .entities
                .iter()
                .enumerate()
                .take_while(|(_, hero)| hero.kind == halcyon_sim::Kind::Hero)
                .filter(|(_, hero)| {
                    hero.type_id == halcyon_data::EntityTemplate::Catherine.as_raw()
                        || (blitz
                            && hero.type_id == halcyon_data::EntityTemplate::Grumpjaw.as_raw())
                })
            {
                let step = self
                    .world
                    .entities
                    .walked_position(index, tick)
                    .and_then(|point| {
                        let speed = self.world.actor_move_speed_snapshot(index);
                        let ordinary = (speed.base + speed.flat_bonus) * (1. + speed.pct_amp);
                        let delta = speed.effective - ordinary;
                        if blitz && hero.type_id == halcyon_data::EntityTemplate::Grumpjaw.as_raw()
                        {
                            if !self
                                .world
                                .active_actor_buffs(hero.id)
                                .iter()
                                .any(|b| b.kind == halcyon_sim::SimBuffKind::GrumpjawEating)
                            {
                                return None;
                            }
                            // Both a slowed carrier and a boosted pursuer can
                            // move at a different rate from their public stats.
                            return (delta.abs() > f32::EPSILON).then_some((point, delta.abs()));
                        }
                        Some((point, delta.clamp(0., self.world.pursuit_speed(hero.id)?)))
                    });
                for (view, frame) in self.scene_views.iter_mut().zip(&mut seat_frames) {
                    view.mirror.anchor_pursuit_walk(
                        hero.id,
                        step,
                        tick,
                        blitz,
                        &mut frame.phase2_movement,
                    );
                }
            }
        }
        if blitz {
            for (view, frame) in self.scene_views.iter_mut().zip(&mut seat_frames) {
                view.mirror
                    .anchor_blitz_settling_steps(&self.world, &mut frame.phase2_movement);
            }
        }
        if !legacy {
            self.collect_modern_abilities_into_frames(&events, &mut seat_frames);
        }
        crate::replication::caine::collect_markers(self, &mut seat_frames);
        aral::announcements::collect_into_frames(self, &announcements, &mut seat_frames);
        stage_pre_cast_flask_energy(&events, &mut seat_frames);
        if legacy {
            stage_growth_before_cast_impacts(&events, &mut seat_frames);
        }
        if self.world.is_5v5_enabled() {
            stage_hits_before_cast_barriers(&events, &mut seat_frames);
            stage_pre_cast_flask_barrier(&events, &mut seat_frames);
            stage_pre_level_cast_costs(&events, &mut seat_frames);
            stage_pre_level_damage(&events, &mut seat_frames);
        }
        defer_post_level_energy_sets(&self.world, &mut seat_frames);
        aral::retire_boomstick_timer(self, &mut seat_frames);
        if legacy {
            aral::resume_visible_dashes(self, &mut seat_frames);
            anchor_suri_strike(&events, &mut seat_frames);
            for (seat, (view, frame)) in self.scene_views.iter().zip(&mut seat_frames).enumerate() {
                self.resume_recast_grants(seat, frame);
                view.mirror.resume_lane_sprints(
                    &self.world,
                    &self.ability_wire,
                    self.world.entities[seat].team,
                    frame,
                );
                keep_dash_on_launch(&events, frame);
                publish_small_heals(
                    &events,
                    |id| view.mirror.get(id).is_some_and(|a| a.visible),
                    frame,
                );
                face_attack_on_arrival(&self.world, &view.mirror, frame);
                order_reveal_teleports(frame);
                share_root_anchor(&self.world, frame);
                order_bulwark_contact(&mut frame.phase4_impacts_health);
            }
        }
        // Fold's opening does not include the permanent Reap meter. Declare
        // it before the first fragment or reset can name its periodic slot.
        if self.world.tick == 1 && self.world.halcyon_fold_state().is_some() {
            for hero in self.world.entities.iter().take(aral::SEATS) {
                if hero.type_id != halcyon_data::EntityTemplate::Baptiste.as_raw() {
                    continue;
                }
                let meter = fold_soul_meter(hero.id);
                for (view, frame) in self.scene_views.iter().zip(&mut seat_frames) {
                    if view.knows(hero.id) {
                        frame.phase1_declare_aoi.push(meter.clone());
                    }
                }
            }
        }
        self.close_replaced_grants(legacy, &mut seat_frames);
        self.flush_seat_frames(seat_frames);
        if legacy {
            let legacy_events: Vec<Event> = events
                .iter()
                .filter(|ev| {
                    !matches!(
                        ev,
                        Event::HeroAbility(
                            halcyon_sim::HeroAbilityEvent::RebootStarted { .. }
                                | halcyon_sim::HeroAbilityEvent::RebootRecovered { .. }
                        )
                    )
                })
                .cloned()
                .collect();
            abilities::publish(self, &legacy_events);
        } else {
            self.publish_legacy_hero_ability_fallbacks(&events);
        }
        self.wire_buff_instances.despawn(
            actor_deltas
                .removed
                .iter()
                .map(|&id| u32::from(crate::replication::messages::wire_id(id)))
                .chain(self.ability_wire.retired_children.drain(..)),
        );
        if !settling && !outcome_decided {
            self.advance_ballots();
        }
        if outcome_decided {
            self.reason = Some(RoomEndReason::Completed);
            self.phase(RoomPhase::Ending);
            if self.known_queue.map(KnownQueue::mode) != Some(NativeMode::Aral)
                || self.world.aral_settlement_ticks().is_some_and(|ticks| {
                    ticks >= self.settlement_delay().as_secs() * halcyon_sim::TICK_HZ
                })
            {
                self.finish_world();
            }
        }
        // Diagnostics still consume the complete simulation event sequence.
        for (index, purchase) in published_purchases {
            events.insert(index, purchase);
        }
        events
    }

    /// Virtual players buy before casting. ARAL can send the cast immediately,
    /// ahead of phase one's inventory updates. A component removal clamps the
    /// current pool and an upgrade scales it, so neither commutes with a debit.
    /// Use the same per-viewer transaction as a direct shop request and keep
    /// that receipt out of the later seat and observer projections.
    fn publish_pre_cast_purchases(&mut self, events: &mut Vec<Event>) -> Vec<(usize, Event)> {
        use crate::replication::messages;
        use halcyon_sim::{ItemEvent, NativeItemStat};

        let mut published = Vec::new();
        for index in 0..events.len() {
            let at = index - published.len();
            let Event::Item(ItemEvent::Purchase(receipt)) = &events[at] else {
                continue;
            };
            if !events[at + 1..]
                .iter()
                .any(|event| cast_payment(event) == Some((receipt.actor, true)))
                || !std::iter::once(&receipt.granted)
                    .chain(&receipt.consumed)
                    .any(|item| {
                        self.world
                            .item_modifiers(item.kind)
                            .any(|(stat, value)| stat == NativeItemStat::Energy && value != 0.)
                    })
            {
                continue;
            }
            let Some(seat) = self.world.entities.gameplay_index(receipt.actor) else {
                continue;
            };
            let owner = self.broadcast_shop_transaction(seat, |world, mirror| {
                let mut batch = Vec::new();
                messages::append_purchase_for(&mut batch, world, receipt, true, Some(mirror));
                batch
            });
            if let Some(peer) = self.seats[seat].gameplay_peer() {
                peer.send(transport::Delivery::Private(owner));
            }
            published.push((index, events.remove(at)));
        }
        published
    }

    // Lorelai and Gwen's Skedaddle deliver payment directly, outside
    // deferred_legacy_casts. A nominal flask pulse at the cap must reach them
    // before that debit. Leave healing and shield changes in their impact slot.
    fn publish_pre_release_flask_energy(&mut self, events: &mut [Event]) {
        use halcyon_data::EntityTemplate;
        use halcyon_protocol::{ActorResource, ResourceChange};
        for i in 0..events.len() {
            let (head, tail) = events.split_at_mut(i + 1);
            let Event::Item(halcyon_sim::ItemEvent::FlaskPulse { actor, energy, .. }) =
                &mut head[i]
            else {
                continue;
            };
            let id = *actor;
            let Some(seat) = self.world.entities.gameplay_index(id) else {
                continue;
            };
            let hero = EntityTemplate::from_raw(self.world.entities[seat].type_id);
            if *energy <= 0.
                || !tail.iter().any(|event| matches!(event,
                    Event::Combat(CombatEvent::CastReleased { source, slot, energy_spent: Some(cost), .. })
                        if *source == id && *cost > 0. &&
                            matches!((hero, *slot),
                                (Some(EntityTemplate::Lorelai), _)
                                | (Some(EntityTemplate::Gwen), halcyon_sim::AbilitySlot::B))))
            {
                continue;
            }
            let pulse = ResourceChange {
                actor: u32::from(crate::replication::messages::wire_id(id)),
                value: std::mem::take(energy),
                index: ActorResource::Energy.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message();
            for (seat, view) in self.seats.iter().zip(&self.scene_views) {
                if seat.scene_events_ready()
                    && view.knows(id)
                    && let Some(peer) = seat.gameplay_peer()
                {
                    peer.send(transport::Delivery::Private(vec![pulse.clone()]));
                }
            }
            self.project_observer_views(|view, _| view.knows(id).then(|| vec![pulse.clone()]));
        }
    }

    fn close_replaced_grants(
        &self,
        legacy: bool,
        frames: &mut [crate::replication::SeatTickFrame],
    ) {
        use halcyon_protocol::BuffDefinition::{
            BlackfeatherUltBonusDefense, BlockDebuffs, Cleanse, FlickerBSlow, GraceAGuardOmni,
            ItemTravel, ItemWarTreadsSpeed, KarasWindBlur, SamuelBStandingInDarkField, Slow,
        };
        let replacements: &[_] = if legacy {
            &[
                ItemTravel,
                Slow,
                Cleanse,
                SamuelBStandingInDarkField,
                FlickerBSlow,
                BlockDebuffs,
            ]
        } else if self.world.is_5v5_enabled() {
            &[Slow, BlockDebuffs, BlackfeatherUltBonusDefense]
        } else if self.is_standard_blitz() {
            // A second wearer replaces the target's sprint slot. On a lethal
            // tick death clears that slot only after the new grant is sent.
            &[
                Slow,
                FlickerBSlow,
                KarasWindBlur,
                ItemWarTreadsSpeed,
                BlockDebuffs,
            ]
        } else if self.world.halcyon_fold_state().is_some() {
            &[BlackfeatherUltBonusDefense, BlockDebuffs, GraceAGuardOmni]
        } else {
            return;
        };
        for (view, frame) in self.scene_views.iter().zip(frames) {
            if self.is_standard_blitz() {
                coalesce_field_reveal(frame);
            }
            view.mirror
                .close_replaced_grants(self.world.tick, frame, replacements);
        }
    }

    // A summoned unit can leave sight before it expires. Keep its delayed
    // corpse cleanup on connections which declared it, without disclosing
    // the hidden killing blow. ARAL only recycles a slot after both teams
    // which saw the unit have received the destroy.
    fn retain_summon_cleanup(&mut self, events: &[Event]) {
        for event in events {
            let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *event else {
                continue;
            };
            for team in 0..2 {
                let mut viewers = self
                    .seats
                    .iter()
                    .enumerate()
                    .filter(|(i, seat)| {
                        seat.gameplay_peer().is_some() && self.world.entities[*i].team == team
                    })
                    .peekable();
                if viewers.peek().is_some()
                    && viewers.all(|(i, _)| {
                        let view = &self.scene_views[i];
                        view.knows(id) && view.mirror.get(id).is_some_and(|actor| actor.is_summon)
                    })
                {
                    aral::death::witness(&mut self.dead_actors, id, team, &self.seats, &self.world);
                }
            }
        }
    }

    // The paid cast crosses fog, but the charge and button grants do not.
    // If sight returns mid-charge, the dash and expiry will still reference
    // their original handles. Restore just the missing part of that window.
    fn resume_recast_grants(&self, seat: usize, frame: &mut crate::replication::SeatTickFrame) {
        use halcyon_data::EntityTemplate;
        let view = &self.scene_views[seat];
        let mut snapshot = None;
        for &index in &frame.aral_returns {
            let hero = &self.world.entities[index];
            if !matches!(
                EntityTemplate::from_raw(hero.type_id),
                Some(EntityTemplate::Varya | EntityTemplate::Inara)
            ) {
                continue;
            }
            let Some(sent) = view.mirror.get(hero.id) else {
                continue;
            };
            let actor = u32::from(crate::replication::messages::wire_id(hero.id));
            let team = self.world.entities[seat].team;
            let grants = snapshot
                .get_or_insert_with(|| self.ability_wire.reconnect_frames(&self.world, view, team));
            frame.phase1_declare_aoi.extend(
                grants
                    .iter()
                    .filter(|message| sent.missing_recast_grant(actor, message))
                    .cloned(),
            );
        }
    }

    fn aral_departing_timers(&self) -> Vec<(usize, crate::Message)> {
        use halcyon_protocol::Opcode;
        let mut updates = Vec::new();
        let mut snapshot = Vec::new();
        for (seat, view) in self.scene_views.iter().enumerate() {
            let team = self.world.entities[seat].team;
            for (idx, hero) in self.world.entities.iter().take(aral::SEATS).enumerate() {
                let Some(sent) = view.mirror.get(hero.id) else {
                    continue;
                };
                if !sent.visible
                    || sent.dead
                    || hero.team == team
                    || self.world.visible_index(team, idx)
                {
                    continue;
                }
                self.ability_wire.reconcile_revealed_buffs(
                    &self.world,
                    view,
                    team,
                    hero.id,
                    sent,
                    &mut snapshot,
                );
                updates.extend(
                    snapshot
                        .drain(..)
                        .filter(|m| {
                            m.is(Opcode::ModifyBuffDuration)
                                && m.buff_mutation().is_some_and(|update| {
                                    wire_to_sim_id(update.target) == Some(hero.id)
                                })
                        })
                        .map(|m| (seat, m)),
                );
            }
        }
        updates
    }

    /// Drives all AI hero seats (and any opted-in `qa-ai-owner` seat) as internal virtual
    /// players by submitting their planned `Command`s through the exact same `Room` command
    /// pipeline used by human TCP sessions before advancing the authoritative simulation step.
    fn drive_virtual_bot_players(
        &mut self,
        mut diagnostics: Option<&mut BotDiagnostics>,
        virtual_events: &mut Vec<Event>,
    ) {
        use halcyon_sim::{Command, ItemEvent, Kind, ProgressionEvent};

        #[cfg(feature = "qa-ai-owner")]
        let automate_owner = crate::room::qa_ai_owner::activate(self);
        #[cfg(not(feature = "qa-ai-owner"))]
        let automate_owner = false;

        let virtual_seats: Vec<(usize, u32)> = self
            .world
            .entities
            .iter()
            .enumerate()
            .filter(|&(seat, e)| e.kind == Kind::Hero && (e.bot || (automate_owner && seat == 0)))
            .map(|(seat, e)| (seat, e.id))
            .collect();

        for (seat, actor_id) in virtual_seats {
            let (purchase, learn) = self.world.virtual_player_progression(actor_id);
            if let Some(item) = purchase
                && fun_modes::allows_shop_purchase(self, seat, item.template())
                && let Ok(Some(receipt)) = self.world.try_purchase(actor_id, item)
            {
                virtual_events.push(Event::Item(ItemEvent::Purchase(receipt)));
            }
            if let Some(slot) = learn
                && self.submit_hero_command(seat, Command::Learn(slot)).is_ok()
            {
                virtual_events.push(Event::Progression(ProgressionEvent::Learned {
                    source: actor_id,
                    slot,
                }));
            }
            let started = diagnostics.as_ref().map(|_| Instant::now());
            let planned = self.world.plan_virtual_player_actions(actor_id);
            let elapsed = started.map(|start| start.elapsed());
            for cmd in planned {
                let result = self.submit_hero_command(seat, cmd);
                // The fixed tick skips externally driven heroes. Count only
                // the main order, excluding concurrent item use.
                if let (Some(diag), Some(elapsed)) = (diagnostics.as_deref_mut(), elapsed)
                    && matches!(
                        cmd,
                        Command::Attack(_)
                            | Command::MoveTo(_)
                            | Command::Stop
                            | Command::Recall
                            | Command::Cast { .. }
                    )
                {
                    diag.decision(&self.world.entities[seat], elapsed, cmd, result);
                }
            }
        }
    }

    // Solo broadcasts bot routes even when the pad and its speed pulses
    // are hidden. Integrate the previous leg before point_move samples the
    // new authoritative speed, so its normal correction can bound the drift.
    fn advance_unadvertised_homeguard(&mut self) {
        let tick = self.world.tick;
        if self.known_queue != Some(KnownQueue::SoloBots)
            || !self.world.is_5v5_enabled()
            || tick
                < halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS
                    + halcyon_sim::map_5v5::HOMEGUARD_MATCH_START_TICKS
        {
            return;
        }
        for hero in self
            .world
            .entities
            .iter()
            .take_while(|hero| hero.kind == halcyon_sim::Kind::Hero)
        {
            if !hero.bot || self.world.homeguard_remaining_ticks_5v5(hero.id) == 0 {
                continue;
            }
            // The movement component takes the maximum action boost.
            // Timed boot sprints are separately advertised and outrun
            // Homeguard, so keep the route sample while one is active.
            if self
                .world
                .active_actor_buffs(hero.id)
                .iter()
                .any(|buff| overrides_homeguard(buff.kind))
            {
                continue;
            }
            for (seat, view) in self.scene_views.iter_mut().enumerate() {
                if self.world.entities[seat].team != hero.team
                    && let Some(actor) = view.mirror.get_mut(hero.id)
                {
                    advance_hidden_departure(actor, tick);
                }
            }
        }
    }

    fn settlement_delay(&self) -> Duration {
        if self.surrender.iter().any(surrender::Ballot::passed) {
            SURRENDER_SETTLEMENT_DELAY
        } else {
            CRYSTAL_SETTLEMENT_DELAY
        }
    }

    fn advance_ending(&mut self) {
        if self.world.pending_blitz_surrender().is_none()
            && self.world.pending_aral_winner().is_none()
            && !self.dead_actors.is_empty()
        {
            let elapsed =
                self.phase_start.elapsed().as_millis() * u128::from(halcyon_sim::TICK_HZ) / 1000;
            aral::death::flush(self, self.world.tick.saturating_add(elapsed as u64));
        }
        if self.phase_start.elapsed() >= self.settlement_delay() {
            self.finish_world();
        }
    }

    fn record_combat_metrics(&mut self, events: &[Event]) {
        for event in events {
            match *event {
                Event::Lifecycle(LifecycleEvent::Death { id, killer })
                    if (1..=10).contains(&id) =>
                {
                    if self
                        .world
                        .player_score(id)
                        .is_some_and(|score| score.death_after_crystal)
                    {
                        continue;
                    }
                    self.combat[(id - 1) as usize].deaths += 1;
                    let killer = self
                        .world
                        .player_score(id)
                        .and_then(|score| score.defeat)
                        .map_or(killer, |credit| credit.killer);
                    if id != killer && self.world.player_score(killer).is_some() {
                        self.combat[(killer - 1) as usize].kills += 1;
                    }
                }
                Event::Combat(CombatEvent::Damage { source, amount, .. })
                    if (1..=10).contains(&source) =>
                {
                    self.combat[(source - 1) as usize].damage += f64::from(amount);
                }
                Event::Combat(CombatEvent::Heal { source, amount, .. })
                    if (1..=10).contains(&source) =>
                {
                    self.combat[(source - 1) as usize].healing += f64::from(amount);
                }
                _ => {}
            }
        }
    }

    /// Collects modern ability frames (`collect_tick_frames`), fog-penetrating `0x043A`
    /// ability learns, and `0x0425` basic target updates directly into per-seat causal phases.
    pub(crate) fn collect_modern_abilities_into_frames(
        &mut self,
        events: &[Event],
        seat_frames: &mut [crate::replication::SeatTickFrame],
    ) {
        use crate::replication::messages::wire_id;
        use halcyon_sim::ProgressionEvent;

        let ability_frames = abilities::hero_wire::collect_tick_frames_for_seats(
            &self.world,
            &mut self.ability_wire,
            &self.seats,
            &self.scene_views,
            events,
            seat_frames,
        );
        // A play can precede release by many ticks. Keep the request's
        // selector and exact target for a possible single-windup cancel.
        for event in events {
            let (source, slot, target) = match *event {
                Event::Combat(
                    CombatEvent::CastCancelled { source, slot }
                    | CombatEvent::WindupRemoved { source, slot },
                ) => (source, slot, None),
                Event::Combat(
                    CombatEvent::CastReleased {
                        source,
                        slot,
                        target,
                        ..
                    }
                    | CombatEvent::Cast {
                        source,
                        slot,
                        target,
                        ..
                    },
                ) => (source, slot, Some(target)),
                _ => continue,
            };
            if let Some(idx) = self.world.entities.gameplay_index(source)
                && let Some(seat) = self.seats.get_mut(idx)
            {
                seat.native_abilities.catalog_cast.take_if(|pending| {
                    (pending.source, pending.slot) == (source, slot)
                        && target.is_none_or(|aim| pending.target == aim)
                });
            }
        }
        let mut learned_grants = Vec::new();
        // Fog-penetrating `ProgressionEvent::Learned` (`0x043A`) for all declared heroes
        // and `CombatEvent::BasicTargetChanged` (`0x0425`) into the same single-tick flush.
        for event in events {
            match *event {
                Event::Progression(ProgressionEvent::Learned { source, slot }) => {
                    let Some(hero) = self
                        .world
                        .entities
                        .iter_views()
                        .find(|e| e.id == source)
                        .map(|e| e.type_id)
                    else {
                        continue;
                    };
                    let Some(operand) = abilities::catalog::learn_operand(hero, slot) else {
                        continue;
                    };
                    let grant = crate::Message::ability_learned(
                        u32::from(wire_id(source)),
                        u32::from(operand),
                    );
                    let passive = abilities::passive_delta(&self.world, source, slot);
                    let sync = abilities::recharge_sync(&self.world, source, slot);
                    for (idx, (seat, actor)) in
                        self.seats.iter().zip(&self.world.entities).enumerate()
                    {
                        if actor.id == source
                            && seat.native_abilities.learned_at == Some(self.world.tick)
                        {
                            continue;
                        }
                        let ready = seat.scene_events_ready();
                        if ready
                            && seat.gameplay_peer().is_some()
                            && self.scene_views[idx].knows(source)
                            && let Some(frame) = seat_frames.get_mut(idx)
                        {
                            // A declaration built earlier in this frame already
                            // includes the post-learn crit or cumulative range.
                            let rows = &mut frame.phase1_declare_aoi;
                            let fresh = passive.is_some()
                                && rows.iter().any(|row| {
                                    row.is(crate::Opcode::HeroSpawn)
                                        && halcyon_protocol::HeroSpawnBody::read_summary_prefix(
                                            &row.body,
                                        )
                                        .is_ok_and(|hero| hero.actor == u32::from(wire_id(source)))
                                });
                            rows.push(grant.clone());
                            if !fresh {
                                rows.extend(passive.iter().cloned());
                            }
                            rows.extend_from_slice(&sync);
                        }
                    }
                    learned_grants.push(grant);
                    learned_grants.extend(passive);
                    learned_grants.extend(sync);
                }
                Event::Combat(CombatEvent::BasicTargetChanged { actor, target }) => {
                    if let Some(i) = actor.checked_sub(1).map(|n| n as usize)
                        && let Some(seat) = self.seats.get(i)
                        && (seat.peers[1].is_some()
                            || ((self.solo_scene() || (self.shared_scene() && seat.control_world))
                                && seat.control_events_ready()
                                && target.is_none_or(|id| self.scene_views[i].knows(id))))
                        && self.world.entities.attack_target(i) == target
                        && target.is_none_or(|id| {
                            self.visible[usize::from(self.world.entities[i].team)].contains(&id)
                        })
                        && seat.gameplay_peer().is_some()
                        && let Some(frame) = seat_frames.get_mut(i)
                    {
                        frame
                            .phase2_movement
                            .push(abilities::modify_basic_attack_target_message(target));
                    }
                }
                _ => {}
            }
        }
        // Rise projects signed shield changes before attaching Arc Recursion
        // rewards to their beams. When another shield expires on this step
        // the net debit already includes the new shares. There is no positive
        // balance for the contact projector to split in that case.
        let mut net_debits = Vec::new();
        if self.world.is_5v5_enabled() {
            for event in events {
                if let Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaArcHit {
                    source,
                    ..
                }) = *event
                {
                    let actor = u32::from(wire_id(source));
                    for (seat, frame) in seat_frames.iter().enumerate() {
                        if arc_net_debit(&frame.phase4_impacts_health, actor) {
                            net_debits.push((seat, actor));
                        }
                    }
                }
            }
        }
        self.route_ability_projections(ability_frames, &learned_grants, None, seat_frames);
        for (seat, actor) in net_debits {
            keep_net_arc_debit(&mut seat_frames[seat].phase4_impacts_health, actor);
        }
        aral::stun::time_fire_grants(&self.world, events, seat_frames);
    }

    /// Routes [`abilities::AbilityTickFrames`] into causal phases (`phase3_cast_launch`,
    /// `phase4_impacts_health`, `phase5_cleanup_clock`) and observer streams (coalesced
    /// into one observer send per tick).
    pub(crate) fn route_ability_tick_frames(
        &mut self,
        ability_frames: abilities::AbilityTickFrames,
        seat_frames: &mut [crate::replication::SeatTickFrame],
    ) {
        self.route_ability_projections(ability_frames, &[], None, seat_frames);
    }

    pub(crate) fn route_ability_projections(
        &mut self,
        ability_frames: abilities::AbilityTickFrames,
        extra_observer: &[crate::Message],
        plan: Option<&abilities::hero_wire::contacts::Plan<'_>>,
        seat_frames: &mut [crate::replication::SeatTickFrame],
    ) {
        use crate::Opcode;
        use abilities::TargetedDelivery;

        for (delivery, batch) in &ability_frames.cast_and_launch {
            self.route_ability_delivery_to_seats(
                *delivery,
                batch,
                true,
                &ability_frames.reboot_start_prior_hits,
                &ability_frames.reboot_recovery_prior_impacts,
                seat_frames,
            );
        }
        ability_frames.place_contacts(self.world.is_aral_lane(), seat_frames);
        for (delivery, batch) in &ability_frames.impact_and_cleanup {
            self.route_ability_delivery_to_seats(
                *delivery,
                batch,
                false,
                &ability_frames.reboot_start_prior_hits,
                &ability_frames.reboot_recovery_prior_impacts,
                seat_frames,
            );
        }
        ability_frames.place_solar_stops(seat_frames);
        ability_frames.place_dash_projectiles(seat_frames);
        ability_frames.place_alpha_charge_dashes(&self.world, seat_frames);
        let fire = plan.is_some_and(|plan| {
            plan.events().iter().any(|event| {
                matches!(event, Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == halcyon_sim::SimBuffKind::AdagioArcaneFire)
            })
        });
        if fire {
            for seat in &mut *seat_frames {
                coalesce_arcane_fire([
                    &mut seat.phase5_cleanup_clock,
                    &mut seat.phase4_impacts_health,
                    &mut seat.phase3_cast_launch,
                ]);
            }
        }

        // Coalesce all observer frames for this tick into one batch per observer.
        let has_observer_work = ability_frames.has_view_dependent_launches()
            || !extra_observer.is_empty()
            || !ability_frames.cast_and_launch.is_empty()
            || !ability_frames.impact_and_cleanup.is_empty();
        if !has_observer_work {
            return;
        }
        let aral = self.legacy_aral();
        self.project_observer_views(|view, live| {
            let mut batch = Vec::new();
            batch.extend(extra_observer.iter().cloned());
            if live {
                batch.extend(ability_frames.project_observer_launches(view));
            }
            let view_opt = live.then_some(&*view);
            for (delivery, msgs) in ability_frames
                .cast_and_launch
                .iter()
                .chain(&ability_frames.impact_and_cleanup)
            {
                if msgs.is_empty() {
                    continue;
                }
                match *delivery {
                    TargetedDelivery::PrivateSeat(_) | TargetedDelivery::PrivateImpact(_) => {}
                    TargetedDelivery::DeclaredChild { slot, actor } => {
                        if view_opt.is_none_or(|v| v.mirror.child_declared(slot, actor, &batch)) {
                            batch.extend_from_slice(msgs);
                        }
                    }
                    TargetedDelivery::AllDeclared { actor }
                    | TargetedDelivery::AfterBasicHit { actor, .. } => {
                        if !aral || view_opt.is_none_or(|view| view.knows(actor)) {
                            batch.extend(msgs.iter().cloned());
                        }
                    }
                    TargetedDelivery::DeclaredObservers { source, target } => {
                        if view.knows(source) && view.knows(target) {
                            batch.extend_from_slice(msgs);
                        }
                    }
                    TargetedDelivery::Observers { source, target }
                    | TargetedDelivery::ProjectileEnd { source, target, .. } => {
                        if live && view.knows(source) && target.is_none_or(|t| view.knows(t)) {
                            batch.extend(msgs.iter().cloned());
                        }
                    }
                    TargetedDelivery::VisibleTo { source, target } => {
                        if aral
                            && !view_opt.is_none_or(|view| {
                                view.knows(source) && target.is_none_or(|id| view.knows(id))
                            })
                        {
                            continue;
                        }
                        let needs_zone_gate = msgs.iter().any(|m| {
                            matches!(
                                m.known_opcode(),
                                Some(Opcode::CreateZoneOfControl | Opcode::CreateRectZoneOfControl)
                            )
                        });
                        if !needs_zone_gate {
                            batch.extend(msgs.iter().cloned());
                        } else {
                            let knows_source = view.knows(source);
                            batch.extend(
                                msgs.iter()
                                    .filter(|m| {
                                        knows_source
                                            || !matches!(
                                                m.known_opcode(),
                                                Some(
                                                    Opcode::CreateZoneOfControl
                                                        | Opcode::CreateRectZoneOfControl
                                                )
                                            )
                                    })
                                    .cloned(),
                            );
                        }
                    }
                }
            }
            if live && let Some(plan) = plan {
                aral::stun::retain_cancellations(plan, view, &mut batch);
            }
            if fire {
                coalesce_arcane_fire([&mut batch]);
            }
            // Bare observers also need the exact child slot for later field updates.
            view.mirror.observe_child_lifecycle(&batch);
            (!batch.is_empty()).then_some(batch)
        });
    }

    fn route_ability_delivery_to_seats(
        &mut self,
        delivery: abilities::TargetedDelivery,
        batch: &[crate::Message],
        is_cast_or_launch: bool,
        reboot_start_prior_hits: &std::collections::BTreeMap<u32, usize>,
        reboot_recovery_prior_impacts: &std::collections::BTreeMap<u32, usize>,
        seat_frames: &mut [crate::replication::SeatTickFrame],
    ) {
        use crate::Opcode;
        use abilities::TargetedDelivery;

        if batch.is_empty() {
            return;
        }
        let push_to_frame = |frame: &mut crate::replication::SeatTickFrame,
                             msgs: &[crate::Message]| {
            if !is_cast_or_launch {
                if abilities::hero_wire::bloodsong::place(
                    &self.world,
                    &mut frame.phase4_impacts_health,
                    delivery,
                    msgs,
                ) {
                    return;
                }
                if let Some(first) = msgs
                    .first()
                    .and_then(halcyon_protocol::ResourceChange::read)
                    && let Some(&prior_impacts) = reboot_recovery_prior_impacts.get(&first.actor)
                    && abilities::legacy::reboot::place_recovery(
                        &mut frame.phase4_impacts_health,
                        msgs,
                        prior_impacts,
                    )
                {
                    return;
                }
                if let Some(first) = msgs.first().filter(|m| m.is(Opcode::ActorUndead))
                    && let Ok(undead) =
                        halcyon_protocol::ActorUndeadBody::read_exact_or_padded(&first.body)
                    && let Some(&prior_hits) = reboot_start_prior_hits.get(&undead.actor)
                    && abilities::legacy::reboot::place_start(
                        &mut frame.phase4_impacts_health,
                        msgs,
                        prior_hits,
                    )
                {
                    if self.world.blitz_state().is_some()
                        || self.world.halcyon_fold_state().is_some()
                    {
                        order_reboot_capacity(
                            &mut frame.phase4_impacts_health,
                            undead.actor,
                            msgs.len(),
                        );
                    }
                    return;
                }
            }
            if is_cast_or_launch {
                if abilities::hero_wire::ring::formation(msgs) {
                    frame.phase4_impacts_health.extend(msgs.iter().cloned());
                } else if !abilities::hero_wire::skaarf::place_pool(
                    &self.world,
                    &mut frame.phase4_impacts_health,
                    msgs,
                ) {
                    frame.phase3_cast_launch.extend(msgs.iter().cloned());
                }
            } else if let TargetedDelivery::DeclaredChild { actor, .. } = delivery
                && self.is_standard_blitz()
                && ignites_pool(actor, msgs)
            {
                frame.phase3_cast_launch.extend(msgs.iter().cloned());
            } else if matches!(delivery, TargetedDelivery::DeclaredChild { .. })
                && msgs.iter().any(|m| m.is(Opcode::ActorDeath))
            {
                // ARAL 01 #5928, #5957, #5960..5961. Keep the death
                // between the two HP writes and before the final reveal.
                frame.phase4_impacts_health.extend(msgs.iter().cloned());
            } else {
                for (i, m) in msgs.iter().enumerate() {
                    if abilities::hero_wire::skaarf::place_burn(&mut frame.phase4_impacts_health, m)
                        || abilities::hero_wire::bulwark::place_contact(
                            &mut frame.phase4_impacts_health,
                            m,
                        )
                        || place_fortification(&mut frame.phase4_impacts_health, m)
                        || abilities::hero_wire::alpha::place_overload(
                            &self.ability_wire,
                            &mut frame.phase4_impacts_health,
                            m,
                        )
                    {
                        continue;
                    }
                    match m.known_opcode() {
                        Some(Opcode::ModifyBuffDuration | Opcode::ModifyBuffStack)
                            if follows_buff_application(&msgs[..i], m)
                                || follows_buff_application(&frame.phase5_cleanup_clock, m) =>
                        {
                            frame.phase5_cleanup_clock.push(m.clone());
                        }
                        Some(Opcode::ModifyBuffDuration | Opcode::ModifyBuffStack) => {
                            place_buff_update(&mut frame.phase4_impacts_health, m);
                        }
                        Some(
                            Opcode::DetonateProjectile
                            | Opcode::HealthImpact
                            | Opcode::ModifyActorResource,
                        ) => frame.phase4_impacts_health.push(m.clone()),
                        _ => frame.phase5_cleanup_clock.push(m.clone()),
                    }
                }
            }
        };

        match delivery {
            TargetedDelivery::PrivateSeat(seat_idx) | TargetedDelivery::PrivateImpact(seat_idx) => {
                if let Some(seat) = self.seats.get(seat_idx)
                    && seat.scene_events_ready()
                    && seat.gameplay_peer().is_some()
                    && let Some(frame) = seat_frames.get_mut(seat_idx)
                {
                    if matches!(delivery, TargetedDelivery::PrivateImpact(_)) {
                        frame.phase4_impacts_health.extend(batch.iter().cloned());
                        return;
                    }
                    if is_cast_or_launch
                        && let [message] = batch
                        && let Some(view) = self.scene_views.get(seat_idx)
                        && abilities::hero_wire::baptiste::place_fragment(
                            view,
                            &mut frame.phase4_impacts_health,
                            message,
                        )
                    {
                        return;
                    }
                    push_to_frame(frame, batch);
                }
            }
            TargetedDelivery::AllDeclared { actor }
            | TargetedDelivery::AfterBasicHit { actor, .. } => {
                for (seat_idx, seat) in self.seats.iter().enumerate() {
                    if seat.scene_events_ready()
                        && seat.gameplay_peer().is_some()
                        && self.scene_views[seat_idx].knows(actor)
                        && let Some(frame) = seat_frames.get_mut(seat_idx)
                    {
                        push_to_frame(frame, batch);
                    }
                }
            }
            TargetedDelivery::DeclaredChild { slot, actor } => {
                for (index, frame) in seat_frames.iter_mut().enumerate() {
                    if self.seats[index].scene_events_ready()
                        && self.seats[index].gameplay_peer().is_some()
                        && self.scene_views[index].mirror.child_declared(
                            slot,
                            actor,
                            &frame.phase3_cast_launch,
                        )
                    {
                        push_to_frame(frame, batch);
                    }
                }
            }
            TargetedDelivery::Observers { .. } | TargetedDelivery::DeclaredObservers { .. } => {}
            TargetedDelivery::ProjectileEnd { recipients, .. } => {
                for (index, frame) in seat_frames.iter_mut().enumerate() {
                    if recipients & (1u16 << index) != 0 && self.seats[index].scene_events_ready() {
                        push_to_frame(frame, batch);
                    }
                }
            }
            TargetedDelivery::VisibleTo { source, target } => {
                let needs_zone_gate = batch.iter().any(|m| {
                    matches!(
                        m.known_opcode(),
                        Some(Opcode::CreateZoneOfControl | Opcode::CreateRectZoneOfControl)
                    )
                });
                let filter_for_view = |view: Option<
                    &crate::replication::slots::tower_aggro::View,
                >|
                 -> Vec<crate::Message> {
                    if !needs_zone_gate {
                        return batch.to_vec();
                    }
                    let knows_source = view.is_some_and(|v| v.knows(source));
                    batch
                        .iter()
                        .filter(|m| {
                            knows_source
                                || !matches!(
                                    m.known_opcode(),
                                    Some(
                                        Opcode::CreateZoneOfControl
                                            | Opcode::CreateRectZoneOfControl
                                    )
                                )
                        })
                        .cloned()
                        .collect()
                };
                let teardowns: Vec<crate::Message> = batch
                    .iter()
                    .filter(|m| m.is(Opcode::DestroyZoneOfControl))
                    .cloned()
                    .collect();

                let full_broadcast = !self.legacy_aral();
                let wall_target = (!full_broadcast
                    && abilities::hero_wire::ring::wall_marker(batch))
                .then(|| target.and_then(|id| self.world.entities.gameplay_index(id)))
                .flatten();
                for (seat_idx, (seat, actor)) in
                    self.seats.iter().zip(&self.world.entities).enumerate()
                {
                    if !seat.scene_events_ready() || seat.gameplay_peer().is_none() {
                        continue;
                    }
                    let Some(frame) = seat_frames.get_mut(seat_idx) else {
                        continue;
                    };
                    if !full_broadcast {
                        let view = &self.scene_views[seat_idx];
                        if !view.knows(source)
                            || target.is_some_and(|id| !view.knows(id))
                            || wall_target.is_some_and(|i| !self.world.visible_index(actor.team, i))
                        {
                            frame.phase5_cleanup_clock.extend(teardowns.iter().cloned());
                            continue;
                        }
                    }
                    if actor.id == source || full_broadcast {
                        let view = self.scene_views.get(seat_idx);
                        if actor.id != source && !view.is_some_and(|v| v.knows(source)) {
                            if !teardowns.is_empty() {
                                frame.phase5_cleanup_clock.extend(teardowns.iter().cloned());
                            }
                            continue;
                        }
                        let msgs = filter_for_view(view);
                        if !msgs.is_empty() {
                            push_to_frame(frame, &msgs);
                        }
                        continue;
                    }
                    let visible = &self.visible[usize::from(actor.team)];
                    let source_visible = visible.contains(&source);
                    let view = self.scene_views.get(seat_idx);
                    let intersects_vision = !source_visible
                        && view.is_some_and(|v| v.knows(source))
                        && batch_intersects_team_vision(
                            &self.world,
                            actor.team,
                            visible,
                            view,
                            batch,
                        );
                    if !source_visible && !intersects_vision {
                        if target.is_none() {
                            place_departing_sprint(
                                source,
                                actor.team,
                                batch,
                                &mut frame.phase1_declare_aoi,
                            );
                        }
                        // Only close handles the seat already owns. Never
                        // forward the hidden release, aim or new grants.
                        if let Some(view) = view {
                            frame.phase3_cast_launch.extend(
                                batch
                                    .iter()
                                    .filter(|m| view.mirror.witnessed_charge_end(source, m))
                                    .cloned(),
                            );
                        }
                        if !teardowns.is_empty() {
                            frame.phase5_cleanup_clock.extend(teardowns.iter().cloned());
                        }
                        continue;
                    }
                    let msgs = filter_for_view(self.scene_views.get(seat_idx));
                    if !msgs.is_empty() {
                        push_to_frame(frame, &msgs);
                    }
                }
            }
        }
    }

    /// Publishes only the legacy hero-ability events not yet subsumed by `collect_tick_frames`
    /// (`Skedaddle`, Silvernail tripwires).
    fn publish_legacy_hero_ability_fallbacks(&mut self, events: &[Event]) {
        use halcyon_sim::HeroAbilityEvent;
        let legacy_subset: Vec<Event> = events
            .iter()
            .filter(|ev| matches!(ev, Event::HeroAbility(HeroAbilityEvent::Skedaddle { .. })))
            .cloned()
            .collect();
        abilities::publish(self, &legacy_subset);
    }

    fn collect_scene_views_into_frames(
        &mut self,
        include_lane_paths: bool,
        seat_frames: &mut [crate::replication::SeatTickFrame],
    ) {
        let full_broadcast = !self.legacy_aral();
        for (i, (seat, actor)) in self.seats.iter().zip(&self.world.entities).enumerate() {
            let Some(frame) = seat_frames.get_mut(i) else {
                continue;
            };
            let visible = &self.visible[usize::from(actor.team)];
            if include_lane_paths
                && seat.control_events_ready()
                && seat.peers[1].is_none()
                && seat.peers[0].is_some()
            {
                self.scene_views[i].append(
                    &self.world,
                    |id| full_broadcast || visible.contains(&id),
                    &mut frame.phase2_movement,
                );
            } else if seat.scene_events_ready() && seat.gameplay_peer().is_some() {
                self.scene_views[i].append_tower_aggro(
                    &self.world,
                    |id| full_broadcast || visible.contains(&id),
                    &mut frame.phase3_cast_launch,
                );
            }
        }
    }
}

/// A windup can finish on the very tick a lethal hit interrupts it. Death
/// clears charge effects on the client before the impact batch publishes
/// grants. A new indefinite indicator there would survive into the next life.
/// Keep removals so an already witnessed windup still gets its normal end.
fn discard_defeated_charge_indicators(events: &mut Vec<Event>) {
    use halcyon_sim::SimBuffKind;
    let mut defeated = Vec::new();
    for event in events.iter() {
        if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
            && matches!(
                buff.kind,
                SimBuffKind::YlvaCharged | SimBuffKind::AmaelCharged
            )
            && buff.source == buff.target
            && events.iter().any(|e| {
                matches!(e,
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == buff.target)
            })
        {
            defeated.push((buff.target, buff.instance));
        }
    }
    if !defeated.is_empty() {
        events.retain(|e| {
            !matches!(e, Event::Combat(CombatEvent::BuffApplied { buff, .. })
            if defeated.contains(&(buff.target, buff.instance)))
        });
    }
}

/// A clipped self-heal (e.g. Churnwalker's tether at full health) or an
/// Ace pulse has no later tick to repay the fraction. Dropping it can make
/// the client reach zero on a nonlethal hit and reject subsequent healing.
/// Continuous regen and lifesteal have their own replication rules.
fn publish_small_heals(
    events: &[Event],
    known: impl Fn(u32) -> bool,
    frame: &mut crate::replication::SeatTickFrame,
) {
    use crate::replication::messages::{MIN_HP_RESOURCE_DELTA, wire_id};
    use halcyon_protocol::{ActorResource, ResourceChange};
    for event in events {
        if let Event::Combat(CombatEvent::Heal {
            target,
            amount,
            source,
            kind,
            ..
        }) = *event
            && (kind == halcyon_sim::HealKind::Ace
                || (kind == halcyon_sim::HealKind::Ability && source == target))
            && amount > 0.
            && amount < MIN_HP_RESOURCE_DELTA
            && known(target)
        {
            frame.phase4_impacts_health.push(
                ResourceChange {
                    actor: wire_id(target).into(),
                    value: amount,
                    index: ActorResource::Hp.raw(),
                    set_mode: 0,
                    flags: [1, 0],
                }
                .message(),
            );
        }
    }
}

/// A queued walk stop at the launch point must not interrupt an
/// already delivered dash (Glaive's Afterburn in b98d3255).
fn keep_dash_on_launch(events: &[Event], frame: &mut crate::replication::SeatTickFrame) {
    use halcyon_protocol::{Opcode, StopActorBody};
    for event in events {
        let Event::Combat(CombatEvent::ForcedMove {
            actor,
            origin,
            destination,
            kind: halcyon_sim::ForcedMoveKind::Dash,
            ..
        }) = event
        else {
            continue;
        };
        let launch = |message: &crate::Message| {
            message.forced_move().is_some_and(|slide| {
                wire_to_sim_id(slide.actor) == Some(*actor)
                    && (slide.destination[0], slide.destination[2])
                        == (destination.x, destination.y)
            })
        };
        let stop = |message: &crate::Message| {
            message.is(Opcode::StopActor)
                && StopActorBody::read_exact_or_padded(&message.body).is_ok_and(|stop| {
                    stop.flag == 0
                        && wire_to_sim_id(stop.actor) == Some(*actor)
                        && (stop.values[0], stop.values[2]) == (origin.x, origin.y)
                })
        };
        let Some(at) = frame.phase2_movement.iter().position(launch) else {
            continue;
        };
        // An instant dash can itself reveal its caster. The sight snapshot
        // samples the world after the move, but the following slide still
        // needs its launch point (X-Retsu into vision).
        for anchor in &mut frame.phase1_declare_aoi {
            if anchor.is(Opcode::MoveToCorrection)
                && let Ok(point) = halcyon_protocol::PositionBody::read_body(&anchor.body)
                && wire_to_sim_id(point.actor) == Some(*actor)
                && (point.x, point.y) == (destination.x, destination.y)
            {
                *anchor = crate::Message::position(
                    crate::replication::messages::wire_id(*actor),
                    origin.x,
                    origin.y,
                );
            }
        }
        if let Some(late) = frame.phase4_impacts_health.iter().position(stop) {
            let halt = frame.phase4_impacts_health.remove(late);
            frame.phase2_movement.insert(at, halt);
        }
    }
}

/// Suri Strike advances the world to the destination immediately. Supply
/// the actual launch point to the contact projector even from rest, where
/// there is no previous walking step to anchor the slide.
fn anchor_suri_strike(events: &[Event], frames: &mut [crate::replication::SeatTickFrame]) {
    use halcyon_protocol::{Opcode, PositionBody};
    for event in events {
        let Event::HeroAbility(halcyon_sim::HeroAbilityEvent::SkyeStrikeStarted {
            source,
            destination,
            ..
        }) = event
        else {
            continue;
        };
        let Some(origin) = events.iter().find_map(|event| match event {
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                origin,
                destination: end,
                kind: halcyon_sim::ForcedMoveKind::Dash,
                ..
            }) if actor == source && end == destination => Some(*origin),
            _ => None,
        }) else {
            continue;
        };
        let wire = crate::replication::messages::wire_id(*source);
        for frame in &mut *frames {
            let movement = &mut frame.phase2_movement;
            if let Some(start) = movement.iter().position(|m| {
                m.forced_move().is_some_and(|motion| {
                    motion.actor == u32::from(wire)
                        && (motion.destination[0], motion.destination[2])
                            == (destination.x, destination.y)
                })
            }) && !frame
                .phase1_declare_aoi
                .iter()
                .chain(&movement[..start])
                .any(|m| {
                    m.is(Opcode::MoveToCorrection)
                        && PositionBody::read_body(&m.body)
                            .is_ok_and(|p| p.actor == u32::from(wire))
                })
            {
                movement.insert(start, crate::Message::position(wire, origin.x, origin.y));
            }
        }
    }
}

/// Rise keeps small Core Overload impacts visible (c65272bb #10516,
/// #11334). A top-off clipped below one HP still needs its exact delta
/// at the original point in the damage sequence.
fn route_fractional_self_heals(frame: &mut crate::replication::SeatTickFrame) {
    use crate::replication::messages::MIN_HEAL_IMPACT_AMOUNT;
    use halcyon_protocol::{ActorResource, ImpactBody, Opcode, ResourceChange};

    for message in &mut frame.phase4_impacts_health {
        if message.is(Opcode::HealthImpact)
            && let Ok(impact) = ImpactBody::read_body(&message.body)
            && impact.target == impact.source
            && impact.operand > 0.
            && impact.operand < MIN_HEAL_IMPACT_AMOUNT
        {
            *message = ResourceChange {
                actor: impact.target,
                value: impact.operand,
                index: ActorResource::Hp.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message();
        }
    }
}

/// Rise broadcasts living actors and actors killed this tick. A field such
/// as Imperial Sigil can still heal after its caster leaves both sets.
fn publish_lingering_heals(
    world: &halcyon_sim::World,
    events: &[Event],
    known: impl Fn(u32) -> bool,
    frame: &mut crate::replication::SeatTickFrame,
) {
    use crate::replication::messages::{MIN_HEAL_IMPACT_AMOUNT, append_combat};
    for event in events {
        if let Event::Combat(CombatEvent::Heal {
            source, target, amount, kind: halcyon_sim::HealKind::Ability, ..
        }) = *event
            // Smaller pulses already travel as recipient-only HP deltas.
            && amount >= MIN_HEAL_IMPACT_AMOUNT
            && source != target
            && let Some(i) = world.entities.gameplay_index(source)
            && world.entities[i].kind == halcyon_sim::Kind::Hero
            && world.entities.hp(i) <= 0.
            && world.entities.gameplay_index(target).is_some_and(|j| world.entities.hp(j) > 0.)
            && !events.iter().any(|e| matches!(e,
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == source))
        {
            append_combat(&mut frame.phase4_impacts_health, world, event, &known);
        }
    }
}

/// A blink or forced landing through fog can cause its own reveal. Deliver the relocation
/// before the sight fix so the client never slides to the exit first.
fn order_reveal_teleports(frame: &mut crate::replication::SeatTickFrame) {
    use halcyon_protocol::{Opcode, PositionBody, TeleportToBody};
    let opening = &mut frame.phase1_declare_aoi;
    let movement = &mut frame.phase2_movement;
    for i in (0..movement.len()).rev() {
        if movement[i].is(Opcode::TeleportTo)
            && let Ok((tp, _)) = TeleportToBody::read_with_padding(&movement[i].body)
            && matches!(tp.flag, 0 | 1)
            && let Some(at) = opening.iter().position(|m| {
                m.is(Opcode::MoveToCorrection)
                    && PositionBody::read_body(&m.body).is_ok_and(|p| {
                        p.actor == tp.actor && (p.x, p.y) == (tp.position[0], tp.position[2])
                    })
            })
        {
            opening.insert(at, movement.remove(i));
        }
    }
}

// ff8a37e1 #6539..6544. Keep the short immunity immediately before
// its damage, even when the contact also changes the victim's movement.
fn order_bulwark_contact(batch: &mut [crate::Message]) {
    use halcyon_protocol::{AttributeChange, BuffDefinition, Fields, ImpactBody, Opcode};
    for i in 2..batch.len() {
        if batch[i].is(Opcode::HealthImpact)
            && batch[i - 2].is(Opcode::ApplyBuffCompact)
            && let Some(delta) = AttributeChange::read(&batch[i - 1])
            && delta.index == AttributeChange::MOVE_SPEED_INDEX
            && let Ok(Fields::BuffApplication(app)) = batch[i - 2].fields()
            && app.prefix.definition == BuffDefinition::LyraBulwarkImmunity.as_raw()
            && app.prefix.target == delta.actor
            && let Ok(hit) = ImpactBody::read_body(&batch[i].body)
            && (hit.source, hit.target) == (app.prefix.source, app.prefix.target)
            && hit.operand < 0.
        {
            batch.swap(i - 2, i - 1);
        }
    }
}

/// A root and a lane swing can pin the victim to the same point.
/// Share the correction only when both anchors match exactly.
fn share_root_anchor(world: &halcyon_sim::World, frame: &mut crate::replication::SeatTickFrame) {
    use halcyon_protocol::{BuffDefinition, Fields, Opcode, PlayTargetAbilityBody, PositionBody};
    for pair in frame
        .phase4_impacts_health
        .windows(2)
        .chain(frame.phase5_cleanup_clock.windows(2))
    {
        if pair[0].is(Opcode::ApplyBuffCompact)
            && let Ok(Fields::BuffApplication(grant)) = pair[0].fields()
            && matches!(
                BuffDefinition::from_raw(grant.prefix.definition),
                Some(BuffDefinition::ReimImmobilize | BuffDefinition::YlvaMineRoot)
            )
            && pair[1].is(Opcode::MoveToCorrection)
            && let Ok(point) = PositionBody::read_body(&pair[1].body)
            && point.actor == grant.prefix.target
            && let Some(id) = wire_to_sim_id(point.actor)
            && let Some(index) = world.entities.gameplay_index(id)
            && world.entities[index].kind == halcyon_sim::Kind::Minion
            && world.entities[index].owner.is_none()
            && let Some(play) = frame.phase3_cast_launch.windows(2).position(|swing| {
                swing[1] == pair[1]
                    && swing[0].is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_exact_or_padded(&swing[0].body)
                        .is_ok_and(|b| b.actor == point.actor)
            })
        {
            frame.phase3_cast_launch.remove(play + 1);
        }
    }
}

/// A refresh in fog can leave a short tail when the original five
/// seconds expire. End the old bleed before restoring its stack count.
fn close_revealed_bleed(batch: &mut Vec<crate::Message>, id: u32, instance: u32) {
    use halcyon_protocol::{BuffChange, BuffDefinition, BuffMutation, Fields, Opcode};
    for (i, message) in batch.iter().enumerate() {
        if message
            .buff_mutation()
            .is_some_and(|m| m.instance == instance && wire_to_sim_id(m.target) == Some(id))
        {
            return;
        }
        if message.is(Opcode::ApplyBuffCompact)
            && let Ok(Fields::BuffApplication(app)) = message.fields()
            && app.prefix.definition == BuffDefinition::FortressBleeding.as_raw()
            && app.prefix.instance == instance
            && wire_to_sim_id(app.prefix.target) == Some(id)
        {
            let cancel = BuffMutation {
                target: app.prefix.target,
                instance,
                change: BuffChange::Cancel,
                padding: &[0; 6],
            }
            .to_message()
            .expect("fixed bleed cancellation");
            batch.insert(i, cancel);
            return;
        }
    }
}

fn arrival_face(
    stop: &crate::Message,
    face: &crate::Message,
) -> Option<halcyon_protocol::MoveAndFaceBody> {
    use halcyon_protocol::{MoveAndFaceBody, Opcode, StopActorBody};
    if !stop.is(Opcode::StopActor) || !face.is(Opcode::MoveAndFace) {
        return None;
    }
    let stop = StopActorBody::read_exact_or_padded(&stop.body).ok()?;
    let face = MoveAndFaceBody::read_exact_or_padded(&face.body).ok()?;
    (stop.flag == 0 && stop.actor == face.actor && stop.values == face.values).then_some(face)
}

/// A Rise bot can brake and face its opponent while waiting for a
/// cooldown. MoveAndFace already supplies the exact end of that walk.
fn face_idle_bot_on_arrival(
    world: &halcyon_sim::World,
    frame: &mut crate::replication::SeatTickFrame,
) {
    use halcyon_protocol::{Opcode, PlayTargetAbilityBody};
    let movement = &mut frame.phase2_movement;
    for i in (1..movement.len()).rev() {
        if let Some(face) = arrival_face(&movement[i - 1], &movement[i])
            && let Some(id) = wire_to_sim_id(face.actor)
            && let Some(index) = world.entities.gameplay_index(id)
            && world.entities[index].kind == halcyon_sim::Kind::Hero
            && world.entities[index].bot
            && let Some(target) = wire_to_sim_id(face.reference)
            && let Some(victim) = world.entities.gameplay_index(target)
            && world.entities[victim].kind == halcyon_sim::Kind::Hero
            && !frame.phase3_cast_launch.iter().any(|msg| {
                msg.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_exact_or_padded(&msg.body)
                        .is_ok_and(|play| play.actor == face.actor)
            })
        {
            movement.remove(i - 1);
        }
    }
}

/// A bot only a step away from its target can finish a pursuit
/// with MoveAndFace. Once the origin has been delivered, a second stop
/// at the same coordinates resets the animation just before the swing.
fn face_attack_on_arrival(
    world: &halcyon_sim::World,
    mirror: &crate::replication::mirror::ClientActorMirror,
    frame: &mut crate::replication::SeatTickFrame,
) {
    use halcyon_protocol::{Opcode, PlayTargetAbilityBody};

    let movement = &mut frame.phase2_movement;
    for i in (1..movement.len()).rev() {
        if let Some(face) = arrival_face(&movement[i - 1], &movement[i])
            && let Some(id) = wire_to_sim_id(face.actor)
            && let Some(index) = world.entities.gameplay_index(id)
            && world.entities[index].bot
            && mirror.recent_hero_corr(id, world.tick)
            && !mirror.in_forced_move(id, world.tick)
            && let Some(target) = wire_to_sim_id(face.reference)
            && let Some(victim) = world.entities.gameplay_index(target)
            && (world.entities[victim].kind == halcyon_sim::Kind::Minion
                || (world.entities[victim].kind == halcyon_sim::Kind::Hero
                    && world.uses_ranged_basic(index)))
            && frame.phase3_cast_launch.iter().any(|msg| {
                msg.is(Opcode::PlayTargetAbility)
                    && PlayTargetAbilityBody::read_exact_or_padded(&msg.body)
                        .is_ok_and(|play| play.actor == face.actor && play.target == face.reference)
            })
        {
            movement.remove(i - 1);
        }
    }
}

/// Blitz ends Catherine's chase with Stop, Face, then the attack. The basic
/// release path handles her ordinary swings. Merciless Pursuit replaces the
/// selector and can leave just Face and a large correction after the sprint.
/// Only complete an arrival already witnessed on this connection.
fn stop_merciless_pursuit_on_arrival(
    world: &halcyon_sim::World,
    frame: &mut crate::replication::SeatTickFrame,
) {
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::{MoveAndFaceBody, Opcode, PlayTargetAbilityBody, StopActorBody};

    let movement = &mut frame.phase2_movement;
    if movement.is_empty() {
        return;
    }
    for message in &frame.phase3_cast_launch {
        if !message.is(Opcode::PlayTargetAbility) {
            continue;
        }
        let Ok(play) = PlayTargetAbilityBody::read_exact_or_padded(&message.body) else {
            continue;
        };
        let Some(id) = wire_to_sim_id(play.actor) else {
            continue;
        };
        let Some(index) = world.entities.gameplay_index(id) else {
            continue;
        };
        let hero = &world.entities[index];
        if hero.type_id != EntityTemplate::Catherine.as_raw()
            || !abilities::hero_wire::is_empowered_aa_override_selector(hero.type_id, play.selector)
            || world.entities.movement_step(index, world.tick).is_some()
            || movement.iter().any(|m| {
                m.is(Opcode::StopActor)
                    && StopActorBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|stop| stop.actor == play.actor)
            })
        {
            continue;
        }
        if let Some(at) = movement.iter().position(|m| {
            m.is(Opcode::MoveAndFace)
                && MoveAndFaceBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|face| face.actor == play.actor && face.reference == play.target)
        }) {
            movement.insert(
                at,
                crate::replication::slots::point_move::stop(
                    world,
                    id,
                    world.entities.position(index),
                ),
            );
        }
    }
}

/// Pulling a hit into its cast can also pull a new barrier ahead of the
/// damage that triggered it. Keep that earlier hit and its shield expiry
/// together, using only receipts delivered to this seat.
fn stage_hits_before_cast_barriers(
    events: &[Event],
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use crate::replication::messages::wire_id;
    use halcyon_protocol::{ActorResource, ImpactBody, Opcode, ResourceChange};

    for frame in frames {
        for pair in frame.phase3_cast_launch.windows(2) {
            if !pair[1].is(Opcode::HealthImpact) {
                continue;
            }
            let Some(grant) = ResourceChange::read(&pair[0]) else {
                continue;
            };
            let Ok(hit) = ImpactBody::read_body(&pair[1].body) else {
                continue;
            };
            if grant.resource() != ActorResource::Barrier
                || grant.set_mode != 0
                || grant.value <= 0.
                || grant.actor != hit.target
                || hit.operand >= 0.
            {
                continue;
            }
            let Some(index) = events.iter().position(|e| {
                matches!(*e, Event::Combat(CombatEvent::Damage {
                    source, target, presentation: Some(p), ..
                }) if u32::from(wire_id(target)) == hit.target && u32::from(wire_id(source)) == hit.source
                    && p.absorbed > 0. && p.shield_before.barrier >= grant.value
                    && p.unclamped_hp_damage + p.absorbed == -hit.operand)
            }) else { continue };
            let impacts = &mut frame.phase4_impacts_health;
            for event in &events[..index] {
                let Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    presentation: Some(p),
                    ..
                }) = *event
                else {
                    continue;
                };
                if u32::from(wire_id(target)) != hit.target || p.unclamped_hp_damage <= 0. {
                    continue;
                }
                let Some(at) = impacts.iter().position(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body).is_ok_and(|b| {
                            b.target == hit.target
                                && b.source == u32::from(wire_id(source))
                                && b.operand == -(p.unclamped_hp_damage + p.absorbed)
                        })
                }) else {
                    continue;
                };
                let expiry = impacts[..at]
                    .last()
                    .and_then(ResourceChange::read)
                    .is_some_and(|c| {
                        c.resource() == ActorResource::Barrier
                            && c.actor == hit.target
                            && c.set_mode == 0
                            && c.value < 0.
                    });
                frame
                    .phase2b_pre_cast_progress
                    .extend(impacts.drain(at - usize::from(expiry)..=at));
            }
        }
    }
}

/// A cast can pull an impact out of phase four (e.g. Shimmer Strike's
/// last pulse). Keep a preceding Flask grant ahead of that impact on
/// seats that received both. The activation pulse records the balance,
/// while the seat receives just the signed change.
fn stage_pre_cast_flask_barrier(
    events: &[Event],
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use crate::replication::messages::wire_id;
    use halcyon_protocol::{ActorResource, ImpactBody, Opcode, ResourceChange};
    use halcyon_sim::ItemEvent;

    for (index, event) in events.iter().enumerate() {
        let Event::Item(ItemEvent::FlaskPulse {
            actor,
            shields: Some(balance),
            ..
        }) = *event
        else {
            continue;
        };
        if balance.barrier <= 0. || !events[..index].iter().any(|e| {
            matches!(e, Event::Item(ItemEvent::FlaskActivated { actor: id, .. }) if *id == actor)
        }) {
            continue;
        }
        let target = u32::from(wire_id(actor));
        for frame in &mut *frames {
            let Some(hit) = frame
                .phase3_cast_launch
                .iter()
                .filter(|m| m.is(Opcode::HealthImpact))
                .filter_map(|m| ImpactBody::read_body(&m.body).ok())
                .find(|b| b.target == target && b.operand < 0.)
            else {
                continue;
            };
            if !events[index + 1..].iter().any(|e| {
                matches!(e, Event::Combat(CombatEvent::Damage {
                    source, target: victim, presentation: Some(p), ..
                }) if *victim == actor && u32::from(wire_id(*source)) == hit.source
                    && p.shield_before == balance && p.absorbed > 0.
                    && p.unclamped_hp_damage + p.absorbed == -hit.operand)
            }) {
                continue;
            }
            let impacts = &mut frame.phase4_impacts_health;
            if let Some(at) = impacts.iter().position(|m| {
                ResourceChange::read(m).is_some_and(|c| {
                    c.actor == target
                        && c.resource() == ActorResource::Barrier
                        && c.set_mode == 0
                        && c.value > 0.
                        && c.value <= balance.barrier
                })
            }) {
                frame.phase2b_pre_cast_progress.push(impacts.remove(at));
            }
        }
    }
}

/// A cast can carry its own damage in phase three (Shimmer Strike's final
/// pulse). When the victim leveled first, scale the old HP before subtracting
/// that damage. Keep the cast group intact and use only this seat's receipts.
fn stage_growth_before_cast_impacts(
    events: &[Event],
    frames: &mut [crate::replication::SeatTickFrame],
) {
    use crate::replication::messages::wire_id;
    use halcyon_protocol::{
        ActorResource, AttributeChange, ImpactBody, LevelUpBody, Opcode, ResourceChange,
    };
    use halcyon_sim::ProgressionEvent;

    const ATTRIBUTE_XP_REQUIRED: u8 = 39;
    for (index, event) in events.iter().enumerate() {
        let Event::Progression(ProgressionEvent::Level { id, .. }) = *event else {
            continue;
        };
        let actor = u32::from(wire_id(id));
        for frame in &mut *frames {
            let Some(hit) = frame
                .phase3_cast_launch
                .iter()
                .filter(|m| m.is(Opcode::HealthImpact))
                .filter_map(|m| ImpactBody::read_body(&m.body).ok())
                .find(|hit| hit.target == actor && hit.operand < 0.)
            else {
                continue;
            };
            let matching_hit = |event: &Event| {
                matches!(*event, Event::Combat(CombatEvent::Damage {
                    source, target, amount, presentation, ..
                }) if target == id && u32::from(wire_id(source)) == hit.source
                    && presentation.map_or(amount, |p| p.unclamped_hp_damage + p.absorbed) == -hit.operand)
            };
            if events[..index].iter().any(matching_hit)
                || !events[index + 1..].iter().any(matching_hit)
            {
                continue;
            }
            let impacts = &mut frame.phase4_impacts_health;
            let Some(level) = impacts.iter().position(|m| {
                m.is(Opcode::LevelUp)
                    && LevelUpBody::read_exact_or_padded(&m.body).is_ok_and(|b| b.actor == actor)
            }) else {
                continue;
            };
            let income = impacts[..level]
                .iter()
                .rev()
                .take_while(|m| {
                    ResourceChange::read(m).is_some_and(|c| {
                        c.actor == actor
                            && c.set_mode == 0
                            && c.value > 0.
                            && matches!(
                                c.resource(),
                                ActorResource::Hp
                                    | ActorResource::Energy
                                    | ActorResource::SpendableGold
                                    | ActorResource::Experience
                            )
                    })
                })
                .count();
            let threshold = impacts
                .get(level + 1)
                .and_then(AttributeChange::read)
                .is_some_and(|c| c.actor == actor && c.index == ATTRIBUTE_XP_REQUIRED);
            frame
                .phase2b_pre_cast_progress
                .extend(impacts.drain(level - income..=level + usize::from(threshold)));
        }
    }
}

/// Moving progress ahead of a cast also moves the client's proportional
/// health growth. Keep damage already taken on the old maximum ahead of
/// that growth. Match only impacts this seat actually received.
fn stage_pre_level_damage(events: &[Event], frames: &mut [crate::replication::SeatTickFrame]) {
    use crate::replication::messages::wire_id;
    use halcyon_protocol::{ActorResource, ImpactBody, LevelUpBody, Opcode, ResourceChange};
    use halcyon_sim::ProgressionEvent;

    for frame in frames {
        let progress = &mut frame.phase2b_pre_cast_progress;
        if progress.is_empty() {
            continue;
        }
        for (index, event) in events.iter().enumerate() {
            let Event::Combat(CombatEvent::Damage {
                source,
                target,
                amount,
                presentation,
                ..
            }) = *event
            else {
                continue;
            };
            let actor = u32::from(wire_id(target));
            let Some(level) = progress.iter().position(|m| {
                m.is(Opcode::LevelUp)
                    && LevelUpBody::read_exact_or_padded(&m.body).is_ok_and(|b| b.actor == actor)
            }) else {
                continue;
            };
            if !events[index + 1..].iter().any(|e| {
                matches!(e,
                Event::Progression(ProgressionEvent::Level { id, .. }) if *id == target)
            }) {
                continue;
            }
            let damage = presentation.map_or(amount, |p| p.unclamped_hp_damage + p.absorbed);
            let impacts = &mut frame.phase4_impacts_health;
            if let Some(hit) = impacts.iter().position(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body).is_ok_and(|b| {
                        b.target == actor
                            && b.source == u32::from(wire_id(source))
                            && b.operand == -damage
                    })
            }) {
                // Keep pre-level combat hits ahead of this actor's staged passive
                // income and regen so `gold -> xp -> energy -> LevelUp` stays contiguous.
                let income = progress[..level]
                    .iter()
                    .rev()
                    .take_while(|m| {
                        ResourceChange::read(m).is_some_and(|c| {
                            c.actor == actor
                                && c.set_mode == 0
                                && c.value > 0.
                                && matches!(
                                    c.resource(),
                                    ActorResource::Hp
                                        | ActorResource::Energy
                                        | ActorResource::SpendableGold
                                        | ActorResource::Experience
                                )
                        })
                    })
                    .count();
                progress.insert(level - income, impacts.remove(hit));
            }
        }
    }
}

// Item use precedes the walk that takes the wearer out of sight. The
// native client adds a sprint outside StatBlock[18]. Deliver only the
// self controller before this team's sight loss, never a hidden order.
fn place_departing_sprint(
    source: u32,
    team: u8,
    batch: &[crate::Message],
    rows: &mut Vec<crate::Message>,
) {
    use halcyon_protocol::{BuffDefinition, Fields, Opcode, VisibilityBody};
    let [grant] = batch else { return };
    let Ok(Fields::BuffApplication(app)) = grant.fields() else {
        return;
    };
    let p = app.prefix;
    if p.source != p.target
        || wire_to_sim_id(p.target) != Some(source)
        || !matches!(
            BuffDefinition::from_raw(p.definition),
            Some(
                BuffDefinition::ItemSprintBootsSprint
                    | BuffDefinition::ItemTravelBootsSprint
                    | BuffDefinition::ItemJourneyBootsSprint
                    | BuffDefinition::ItemHalcyonChargersSprint
                    | BuffDefinition::ItemWarTreadsSpeed
            )
        )
    {
        return;
    }
    if let Some(at) = rows.iter().position(|row| {
        row.is(Opcode::ModifyVisibility)
            && VisibilityBody::read_body(&row.body).is_ok_and(|v| {
                v.actor == p.target
                    && v.index == team + 1
                    && v.state != 0
                    && (v.masks[0] | v.masks[1]) & v.state == 0
            })
    }) {
        rows.insert(at, grant.clone());
    }
}

fn overrides_homeguard(kind: halcyon_sim::SimBuffKind) -> bool {
    use halcyon_sim::SimBuffKind;
    matches!(
        kind,
        SimBuffKind::SprintBootsSprint
            | SimBuffKind::BootsSprint
            | SimBuffKind::JourneyBootsSprint
            | SimBuffKind::HalcyonChargersSprint
            | SimBuffKind::WarTreadsSpeed
    )
}

fn advance_hidden_departure(actor: &mut crate::replication::mirror::MirroredActor, tick: u64) {
    // Sight of an enemy on the pad does not imply receipt of Homeguard.
    // Continue predicting at the advertised speed until the grant arrives.
    if actor.dead
        || actor
            .rise_homeguard
            .is_some_and(|id| actor.active_buffs.get(&id).is_some_and(|end| *end > tick))
    {
        return;
    }
    let speed = actor.effective_speed();
    if let Some(route) = &mut actor.active_move
        && speed > 0.
        && route.speed > speed
    {
        route.speed = speed;
        actor.advance_prediction(tick);
    }
}

fn wire_to_sim_id(wire: u32) -> Option<u32> {
    (1500..u32::from(u16::MAX))
        .contains(&wire)
        .then(|| wire - 1499)
}

fn arc_net_debit(batch: &[crate::Message], actor: u32) -> bool {
    use halcyon_protocol::{ActorResource, ResourceChange};
    let mut debit = false;
    for change in batch.iter().filter_map(ResourceChange::read) {
        if change.actor == actor && change.resource() == ActorResource::Barrier {
            if change.set_mode != 0 || change.value > 0. {
                return false;
            }
            debit |= change.value < 0.;
        }
    }
    debit
}

fn keep_net_arc_debit(batch: &mut Vec<crate::Message>, actor: u32) {
    use halcyon_protocol::{ActorResource, BuffDefinition, Fields, ResourceChange};
    let mut reward = false;
    batch.retain(|m| {
        if reward
            && ResourceChange::read(m).is_some_and(|change| {
                change.actor == actor
                    && change.resource() == ActorResource::Barrier
                    && change.set_mode == 0
                    && change.value > 0.
            })
        {
            return false;
        }
        reward = m.is(crate::Opcode::ApplyBuffCompact)
            && matches!(m.fields(), Ok(Fields::BuffApplication(grant))
                if grant.prefix.target == actor && grant.prefix.source == actor
                    && grant.prefix.definition == BuffDefinition::VaryaBBarrier.as_raw());
        true
    });
}

/// The actor and whether this particular cast stage spends energy.
fn cast_payment(event: &Event) -> Option<(u32, bool)> {
    use halcyon_sim::{CombatEvent, HeroAbilityEvent};

    Some(match *event {
        Event::Combat(
            CombatEvent::CastStarted {
                source,
                energy_spent,
                ..
            }
            | CombatEvent::CastReleased {
                source,
                energy_spent,
                ..
            },
        ) => (source, energy_spent.is_some_and(|spent| spent > 0.0)),
        // Principle Arcanum pays at heavy missile launch. A later flask
        // pulse can refill that space even if the previous pool was full.
        Event::Combat(CombatEvent::LyraProjectile {
            source,
            heavy: Some(release),
            ..
        }) => (source, release.energy_spent > 0.),
        Event::HeroAbility(
            HeroAbilityEvent::HellfireStarted { source, .. }
            | HeroAbilityEvent::VaryaSpearStarted { source, .. }
            | HeroAbilityEvent::VaryaStormStarted { source, .. },
        ) => (source, true),
        _ => return None,
    })
}

/// Whether `actor` had yet to pay for this tick's cast when the flask pulse at
/// `pulse` landed. A tick whose cast events all follow an earlier payment (start
/// debits, or a release settling a cost held since its windup) reports `false`.
fn flask_pulse_precedes_payment(events: &[Event], pulse: usize, actor: u32) -> bool {
    let mut casts = false;
    for (index, event) in events.iter().enumerate() {
        let Some((source, pays)) = cast_payment(event) else {
            continue;
        };
        if source != actor {
            continue;
        }
        if pays && index > pulse {
            return true;
        }
        casts = true;
    }
    !casts
}

/// Move pre-cast `ItemEvent::FlaskPulse` energy deltas (`0x041D`, `set_mode == 0`)
/// ahead of same-tick Phase 3 relative ability energy spends (`set_mode == 0`,
/// `value < 0`).
///
/// `World::step` runs `advance_flask` before actor turns/casts, so a flask energy
/// pulse on a full or near-full energy pool clamps at `max_energy` before the cast
/// cost is debited. Delivering the Phase 3 debit before the Phase 4 flask delta
/// otherwise lets the client add the full flask pulse after the debit and drift
/// above authoritative energy.
///
/// A cast accepted between steps is paid before `advance_flask` runs, so its
/// debit already precedes the pulse. Staging that pulse first would clamp it at
/// the client's still-full pool and leave the client below authoritative energy.
fn stage_pre_cast_flask_energy(
    events: &[Event],
    seat_frames: &mut [crate::replication::SeatTickFrame],
) {
    use halcyon_protocol::{ActorResource, ResourceChange};

    let mut flask_energy_by_actor: std::collections::BTreeMap<u32, Vec<f32>> =
        std::collections::BTreeMap::new();
    for (index, event) in events.iter().enumerate() {
        if let Event::Item(halcyon_sim::ItemEvent::FlaskPulse { actor, energy, .. }) = *event
            && energy > 0.0
            && flask_pulse_precedes_payment(events, index, actor)
        {
            let wire_actor = u32::from(crate::replication::messages::wire_id(actor));
            flask_energy_by_actor
                .entry(wire_actor)
                .or_default()
                .push(energy);
        }
    }
    if flask_energy_by_actor.is_empty() {
        return;
    }

    for frame in seat_frames {
        let mut remaining_by_actor: std::collections::BTreeMap<u32, Vec<f32>> =
            std::collections::BTreeMap::new();
        for msg in &frame.phase3_cast_launch {
            if let Some(change) = ResourceChange::read(msg)
                && change.resource() == ActorResource::Energy
                && change.set_mode == 0
                && change.value < 0.0
                && let Some(pulses) = flask_energy_by_actor.get(&change.actor)
            {
                remaining_by_actor
                    .entry(change.actor)
                    .or_insert_with(|| pulses.clone());
            }
        }
        if remaining_by_actor.is_empty() {
            continue;
        }
        let mut staged = Vec::new();
        frame.phase4_impacts_health.retain(|msg| {
            if let Some(change) = ResourceChange::read(msg)
                && change.resource() == ActorResource::Energy
                && change.set_mode == 0
                && change.flags == [1, 0]
                && change.value > 0.0
                && let Some(expected) = remaining_by_actor.get_mut(&change.actor)
                && let Some(pos) = expected
                    .iter()
                    .position(|&val| (val - change.value).abs() < 1e-3)
            {
                expected.remove(pos);
                staged.push(msg.clone());
                return false;
            }
            true
        });
        frame.phase2b_pre_cast_progress.extend(staged);
    }
}

/// A virtual player can pay on admission before the economy step, then
/// release after a level-up. In that case both regen and the proportional
/// level gain must see the already debited pool.
fn stage_pre_level_cast_costs(events: &[Event], frames: &mut [crate::replication::SeatTickFrame]) {
    use halcyon_protocol::{ActorResource, LevelUpBody, ResourceChange};
    use halcyon_sim::{CombatEvent, HeroAbilityEvent, ProgressionEvent};

    for (index, event) in events.iter().enumerate() {
        let Event::Progression(ProgressionEvent::Level { id, .. }) = *event else {
            continue;
        };
        let Some(resource) = events[..index].iter().find_map(|event| match *event {
            Event::Combat(CombatEvent::CastStarted {
                source,
                energy_spent: Some(cost),
                ..
            }) if source == id && cost > 0. => Some(ActorResource::Energy),
            Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
                source,
                health_cost,
            }) if source == id && health_cost > 0. => Some(ActorResource::Hp),
            _ => None,
        }) else {
            continue;
        };
        let actor = u32::from(crate::replication::messages::wire_id(id));
        for frame in &mut *frames {
            let progress = &mut frame.phase2b_pre_cast_progress;
            if progress.iter().any(|m| {
                m.is(crate::Opcode::LevelUp)
                    && LevelUpBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|level| level.actor == actor)
            }) && let Some(at) = frame.phase3_cast_launch.iter().position(|m| {
                ResourceChange::read(m).is_some_and(|c| {
                    c.actor == actor && c.resource() == resource && c.set_mode == 0 && c.value < 0.
                })
            }) {
                progress.insert(0, frame.phase3_cast_launch.remove(at));
            }
        }
    }
}

/// Move Phase 3 absolute Energy sets (`0x041D`, `set_mode != 0`) after any same-tick
/// Phase 4 `0x0434 LevelUp` for the same actor.
///
/// Blitz ability cast handlers compute `0x041D` Energy sets from end-of-tick
/// `world.entities.energy()` (which already includes any Phase 4 kill-XP level-up
/// scaling). Delivering that post-level value in Phase 3 before `0x0434 LevelUp`
/// causes the client to scale the already-scaled energy up a second time.
fn defer_post_level_energy_sets(
    world: &halcyon_sim::World,
    seat_frames: &mut [crate::replication::SeatTickFrame],
) {
    use halcyon_protocol::{ActorResource, LevelUpBody, ResourceChange};

    for frame in seat_frames {
        let mut last_level_by_actor = std::collections::BTreeMap::new();
        for (idx, msg) in frame.phase4_impacts_health.iter().enumerate() {
            if msg.is(crate::Opcode::LevelUp)
                && let Ok(body) = LevelUpBody::read_exact_or_padded(&msg.body)
                && body.operand > 0
            {
                last_level_by_actor.insert(body.actor, idx);
            }
        }
        if last_level_by_actor.is_empty() {
            continue;
        }
        let mut moved = std::collections::BTreeMap::new();
        frame.phase3_cast_launch.retain(|msg| {
            if let Some(change) = ResourceChange::read(msg)
                && change.resource() == ActorResource::Energy
                && change.set_mode != 0
                && last_level_by_actor.contains_key(&change.actor)
            {
                moved.insert(change.actor, (change.flags, msg.clone()));
                return false;
            }
            true
        });
        if moved.is_empty() {
            continue;
        }
        let mut insertions: Vec<(usize, crate::Message)> = moved
            .into_iter()
            .filter_map(|(actor, (flags, mut msg))| {
                let level_idx = *last_level_by_actor.get(&actor)?;
                if let Some(sim_id) = wire_to_sim_id(actor)
                    && let Some(entity_idx) = world.entities.gameplay_index(sim_id)
                {
                    let post_level_deltas: f32 = frame.phase4_impacts_health[level_idx + 1..]
                        .iter()
                        .filter_map(ResourceChange::read)
                        .filter(|c| {
                            c.actor == actor
                                && c.resource() == ActorResource::Energy
                                && c.set_mode == 0
                        })
                        .map(|c| c.value)
                        .sum();
                    let target_energy =
                        (world.entities.energy(entity_idx) - post_level_deltas).max(0.0);
                    msg = ResourceChange {
                        actor,
                        value: target_energy,
                        index: ActorResource::Energy.raw(),
                        set_mode: 1,
                        flags,
                    }
                    .message();
                }
                Some((level_idx + 1, msg))
            })
            .collect();
        insertions.sort_by_key(|entry| std::cmp::Reverse(entry.0));
        for (insert_at, msg) in insertions {
            frame.phase4_impacts_health.insert(insert_at, msg);
        }
    }
}

fn point_visible_to_team(world: &halcyon_sim::World, team: u8, pos: halcyon_sim::Position) -> bool {
    const TEAM_VISION_RADIUS: f32 = 12.0;
    if !pos.x.is_finite() || !pos.y.is_finite() {
        return false;
    }
    world.entities.iter_views().any(|e| {
        e.team == team
            && e.hp() > 0.0
            && (e.position().x - pos.x).hypot(e.position().y - pos.y) <= TEAM_VISION_RADIUS
    })
}

/// Returns `true` when an ability batch cast from brush/fog targets a visible actor or
/// launches a projectile, warning entity, VFX, or zone intersecting `team`'s vision.
fn batch_intersects_team_vision(
    world: &halcyon_sim::World,
    team: u8,
    visible: &std::collections::HashSet<u32>,
    view: Option<&crate::replication::slots::tower_aggro::View>,
    batch: &[crate::Message],
) -> bool {
    use crate::Opcode;
    use halcyon_protocol::{
        EntitySpawnBody, Fields, PlayPointAbilityBody, PlayTargetAbilityBody, ProjectileAction,
        TeleportToBody, ZoneAction,
    };
    use halcyon_sim::Position;

    let point_seen = |x: f32, z: f32| point_visible_to_team(world, team, Position { x, y: z });

    for msg in batch {
        match msg.known_opcode() {
            Some(Opcode::FireProjectile) => {
                if let Ok(Fields::Projectile(ProjectileAction::FireTracked(fire))) = msg.fields()
                    && let Some(view) = view
                    && visible
                        .iter()
                        .any(|&id| view.slot(id) == Some(fire.slots[2]))
                {
                    return true;
                }
            }
            Some(Opcode::FirePointProjectile) => {
                if let Ok(Fields::Projectile(ProjectileAction::FirePoint(fire))) = msg.fields()
                    && point_seen(fire.values[0], fire.values[2])
                {
                    return true;
                }
            }
            Some(Opcode::FireDirectedProjectile) => {
                if let Ok(Fields::Projectile(ProjectileAction::FireDirected(fire))) = msg.fields() {
                    let (ox, oz, dx, dz) = (
                        fire.values[0],
                        fire.values[2],
                        fire.values[3],
                        fire.values[4],
                    );
                    if [0.0_f32, 4.0, 8.0, 12.0]
                        .into_iter()
                        .any(|step| point_seen(ox + dx * step, oz + dz * step))
                    {
                        return true;
                    }
                }
            }
            Some(Opcode::DetonateProjectile) => {
                if let Ok(Fields::Projectile(ProjectileAction::Detonate { position, .. })) =
                    msg.fields()
                    && point_seen(position[0], position[2])
                {
                    return true;
                }
            }
            Some(Opcode::EntitySpawn) => {
                if let Ok(body) = EntitySpawnBody::read_body(&msg.body)
                    && point_seen(body.position[0], body.position[2])
                {
                    return true;
                }
            }
            Some(Opcode::PlayPfxAtLocation) => {
                if let Some(pfx) = msg.play_pfx_at_location()
                    && point_seen(pfx.position[0], pfx.position[2])
                {
                    return true;
                }
            }
            Some(Opcode::CreateZoneOfControl | Opcode::CreateRectZoneOfControl) => {
                if let Some(zone) = msg.zone_action() {
                    match zone {
                        ZoneAction::Create { anchor, .. } => {
                            if wire_to_sim_id(anchor).is_some_and(|id| visible.contains(&id)) {
                                return true;
                            }
                        }
                        ZoneAction::Rectangle {
                            p0_xz_bits,
                            p1_xz_bits,
                            ..
                        } => {
                            let (x0, z0) =
                                (f32::from_bits(p0_xz_bits[0]), f32::from_bits(p0_xz_bits[1]));
                            let (x1, z1) =
                                (f32::from_bits(p1_xz_bits[0]), f32::from_bits(p1_xz_bits[1]));
                            if point_seen(x0, z0)
                                || point_seen(x1, z1)
                                || point_seen((x0 + x1) * 0.5, (z0 + z1) * 0.5)
                            {
                                return true;
                            }
                        }
                        ZoneAction::Destroy { .. } => {}
                    }
                }
            }
            Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                if let Ok(Fields::BuffApplication(buff)) = msg.fields()
                    && wire_to_sim_id(buff.prefix.target).is_some_and(|id| visible.contains(&id))
                {
                    return true;
                }
            }
            Some(Opcode::PlayTargetAbility) => {
                if let Ok(body) = PlayTargetAbilityBody::read_exact_or_padded(&msg.body)
                    && wire_to_sim_id(body.target).is_some_and(|id| visible.contains(&id))
                {
                    return true;
                }
            }
            Some(Opcode::PlayPointAbility) => {
                if let Ok(body) = PlayPointAbilityBody::read_exact_or_padded(&msg.body)
                    && point_seen(body.coordinates[0], body.coordinates[2])
                {
                    return true;
                }
            }
            Some(Opcode::AutoMoveTo) => {
                if let Some(dash) = msg.forced_move()
                    && point_seen(dash.destination[0], dash.destination[2])
                {
                    return true;
                }
            }
            Some(Opcode::TeleportTo) => {
                if let Ok((tp, _)) = TeleportToBody::read_with_padding(&msg.body)
                    && point_seen(tp.position[0], tp.position[2])
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod surrender_tail_tests {
    use super::*;
    use crate::{Message, Opcode, Rooms};
    use halcyon_protocol::{EndMatchBody, EndMatchReason, RequestModifyBasicAttackTargetBody};
    use halcyon_sim::{Command, Position, TICK_HZ};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    fn aral_energy_room() -> std::sync::Arc<std::sync::Mutex<Room>> {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![0, 0, 0, 1, 1, 1],
                mode: KnownQueue::CasualAral.as_str().into(),
                difficulty: None,
                talent_levels: vec![],
            })
            .unwrap();
        rooms.room(id).unwrap()
    }

    fn aral_energy_clients(room: &mut Room) -> Vec<mpsc::Receiver<transport::Delivery>> {
        let mut clients = Vec::new();
        for seat in [0, 1] {
            let (tx, rx) = mpsc::channel(64);
            room.seats[seat].peers[1] = Some(crate::Peer {
                wire_buffs: room.wire_buff_instances.clone(),
                generation: seat as u64 + 1,
                tx,
                stalled: watch::channel(false).0,
            });
            room.seats[seat].world_actor_written = true;
            let opening = aral::opening(room, seat, Some(0));
            room.scene_views[seat].declarations(&opening);
            clients.push(rx);
        }
        room.visible[0].insert(1);
        clients
    }

    #[tokio::test]
    async fn skedaddle_debits_after_the_capped_flask_pulse_on_both_allied_seats() {
        use crate::protocol_invariants_tests::drain;
        use halcyon_protocol::{ActorResource, ResourceChange};
        use halcyon_sim::{AbilitySlot, CastTarget, HeroAbilityEvent, ItemEvent};

        // ARAL 1104a104 +1303 at 193.10 s. The full pool discarded
        // the 5.31 pulse before the 65 energy payment.
        let shared = aral_energy_room();
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        room.world
            .select_hero(0, "Gwen", halcyon_data::GameData::builtin())
            .unwrap();
        let mut clients = aral_energy_clients(&mut room);
        let pulse = |energy| {
            Event::Item(ItemEvent::FlaskPulse {
                actor: 1,
                energy,
                heal: 21.,
                shields: None,
            })
        };
        let release = |slot| {
            Event::Combat(CombatEvent::CastReleased {
                source: 1,
                slot,
                target: CastTarget::SelfCast,
                energy_spent: Some(65.),
            })
        };
        let mut other = [pulse(5.31), release(AbilitySlot::A)];
        room.publish_pre_release_flask_energy(&mut other);
        assert_eq!(other[0], pulse(5.31));
        let mut events = [
            pulse(5.31),
            release(AbilitySlot::B),
            Event::HeroAbility(HeroAbilityEvent::Skedaddle {
                source: 1,
                immunity_instance: 700,
                speed_instance: 701,
                immunity_seconds: 0.5,
                speed_seconds: 2.2,
                talent_reset: false,
            }),
        ];
        room.publish_pre_release_flask_energy(&mut events);
        assert_eq!(events[0], pulse(0.));
        abilities::publish_before_impacts_for_tick(&mut room, &events);
        for client in &mut clients {
            let deltas = drain(client)
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.actor == 1500 && c.resource() == ActorResource::Energy)
                .map(|c| c.value)
                .collect::<Vec<_>>();
            assert_eq!(deltas, [5.31, -65.]);
        }
    }

    #[tokio::test]
    async fn lorelai_flask_precedes_only_a_later_paid_release() {
        use crate::protocol_invariants_tests::drain;
        use halcyon_protocol::{ActorResource, ResourceChange};
        use halcyon_sim::{AbilitySlot, CastTarget, ItemEvent};

        // ff8a37e1 +1261 at 317.35 s. The 10.8 energy clamps before
        // the 100 energy payment, even on a witness's stream.
        let shared = aral_energy_room();
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        room.world
            .select_hero(0, "Lorelai", halcyon_data::GameData::builtin())
            .unwrap();
        let mut clients = aral_energy_clients(&mut room);
        let pulse = |energy| {
            Event::Item(ItemEvent::FlaskPulse {
                actor: 1,
                energy,
                heal: 25.5,
                shields: None,
            })
        };
        let slot = AbilitySlot::A;
        let target = CastTarget::Point(Position::default());
        let release = |source, energy_spent| {
            Event::Combat(CombatEvent::CastReleased {
                source,
                slot,
                target,
                energy_spent,
            })
        };
        let mut earlier = [
            release(1, Some(100.)),
            pulse(10.8),
            release(2, Some(50.)),
            release(1, None),
        ];
        room.publish_pre_release_flask_energy(&mut earlier);
        assert_eq!(earlier[1], pulse(10.8));
        let mut events = [
            pulse(10.8),
            release(1, Some(100.)),
            Event::Combat(CombatEvent::Cast {
                source: 1,
                slot,
                target,
                projectiles: Vec::new(),
            }),
        ];
        room.publish_pre_release_flask_energy(&mut events);
        assert_eq!(events[0], pulse(0.));
        abilities::publish_before_impacts_for_tick(&mut room, &events);
        let energy = |client: &mut mpsc::Receiver<transport::Delivery>| {
            drain(client)
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|c| c.actor == 1500 && c.resource() == ActorResource::Energy)
                .map(|c| c.value)
                .collect::<Vec<_>>()
        };
        assert_eq!(energy(&mut clients[0]), [10.8]);
        assert_eq!(energy(&mut clients[1]), [10.8, -100.]);
    }

    #[tokio::test]
    async fn aral_energy_upgrade_precedes_the_paid_cast_for_owner_and_witness() {
        use crate::protocol_invariants_tests::drain;
        use halcyon_protocol::{ActorResource, AttributeChange, ResourceChange};
        use halcyon_sim::{AbilitySlot, BasicItem, CastTarget, ItemEvent, NativeItemStat};

        // 8033dd36 +829, 379.75 s. Spending before the component swap
        // scales the debit with the new pool instead of subtracting 125.
        let shared = aral_energy_room();
        let mut room = shared.lock().unwrap();
        room.phase(RoomPhase::Running);
        room.world
            .select_hero(0, "Reim", halcyon_data::GameData::builtin())
            .unwrap();
        room.world.entities.set_gold(0, 50_000);
        room.world.purchase(1, BasicItem::EnergyBattery).unwrap();
        room.world.purchase(1, BasicItem::CrystalBit).unwrap();
        let clients = aral_energy_clients(&mut room);
        let upgrade = Event::Item(ItemEvent::Purchase(
            room.world.purchase(1, BasicItem::EveOfHarvest).unwrap(),
        ));
        let cast = |source, energy_spent| {
            Event::Combat(CombatEvent::CastStarted {
                source,
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position::default()),
                windup_ticks: 0,
                energy_spent,
                selector_override: None,
                aim_height: None,
            })
        };
        let paid = cast(1, Some(125.));
        let mut unrelated = vec![
            paid.clone(),
            upgrade.clone(),
            cast(1, None),
            cast(2, Some(45.)),
        ];
        assert!(room.publish_pre_cast_purchases(&mut unrelated).is_empty());
        let mut events = vec![upgrade.clone(), paid.clone()];
        assert_eq!(room.publish_pre_cast_purchases(&mut events), [(0, upgrade)]);
        assert_eq!(events, [paid]);
        abilities::publish_before_impacts_for_tick(&mut room, &events);
        for mut client in clients {
            let messages = drain(&mut client);
            let changes: Vec<_> = messages
                .iter()
                .filter_map(|m| {
                    if let Some(c) = AttributeChange::read(m)
                        && c.index == NativeItemStat::Energy.wire_index()
                    {
                        return Some(c.value);
                    }
                    ResourceChange::read(m)
                        .filter(|c| c.resource() == ActorResource::Energy)
                        .map(|c| c.value)
                })
                .collect();
            assert_eq!(changes, [-100., 300., -125.]);
            assert_eq!(
                messages.iter().filter(|m| m.is(Opcode::ItemGrant)).count(),
                1
            );
        }
    }

    #[test]
    fn lethal_charge_tick_does_not_award_an_indefinite_indicator_after_death() {
        use halcyon_sim::{ActiveSimBuff, SimBuffKind};
        let grant = |actor, kind, instance| {
            Event::Combat(CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    source: actor,
                    target: actor,
                    kind,
                    instance,
                    remaining_seconds: 4.8,
                    stacks: 1,
                },
            })
        };
        for kind in [SimBuffKind::YlvaCharged, SimBuffKind::AmaelCharged] {
            let mut events = vec![
                grant(3, kind, 7620),
                grant(4, kind, 7620),
                grant(3, SimBuffKind::Barrier, 7621),
                Event::Combat(CombatEvent::BuffRemoved {
                    target: 3,
                    instance: 7620,
                    timed_out: false,
                }),
                Event::Lifecycle(LifecycleEvent::Death { id: 3, killer: 6 }),
            ];
            let expected = events[1..].to_vec();
            discard_defeated_charge_indicators(&mut events);
            assert_eq!(events, expected);
        }
    }

    #[test]
    fn rise_fractional_top_off_preserves_amount_and_impact_order() {
        use crate::replication::messages::STANDARD_PRESENTATION;
        use halcyon_protocol::{ActorResource, HealthImpactType, ResourceChange};
        let hit = |source, amount| {
            crate::Message::health_impact(
                1503,
                source,
                amount,
                STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            )
        };
        let mut frame = crate::replication::SeatTickFrame::default();
        let amount = 0.396_484_38;
        frame.phase4_impacts_health.extend([
            hit(1503, -0.5),
            hit(1503, amount),
            hit(1503, 1.),
            hit(1502, amount),
        ]);
        route_fractional_self_heals(&mut frame);
        let rows = &frame.phase4_impacts_health;
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], hit(1503, -0.5));
        let delta = ResourceChange::read(&rows[1]).unwrap();
        assert_eq!(delta.resource(), ActorResource::Hp);
        assert_eq!((delta.actor, delta.value), (1503, amount));
        assert_eq!((delta.set_mode, delta.flags), (0, [1, 0]));
        assert_eq!(rows[2], hit(1503, 1.));
        assert_eq!(rows[3], hit(1502, amount));
    }

    #[test]
    fn aral_keeps_fractional_self_heals_and_ace_only_for_visible_recipients() {
        use halcyon_protocol::{ActorResource, ResourceChange};
        use halcyon_sim::HealKind;
        let heal = |target, kind, amount| {
            Event::Combat(CombatEvent::Heal {
                source: target,
                target,
                amount,
                kind,
                hp: 100.,
            })
        };
        let events = [
            heal(1, HealKind::Ace, 0.3425293),
            heal(1, HealKind::Ace, 0.5),
            heal(2, HealKind::Ace, 0.25),
            heal(1, HealKind::PassiveRegen, 0.25),
            heal(1, HealKind::Ability, 0.4501953),
            heal(2, HealKind::Ability, 0.25),
            heal(1, HealKind::Ability, 0.5),
            heal(1, HealKind::Lifesteal, 0.25),
        ];
        let mut frame = crate::replication::SeatTickFrame::default();
        publish_small_heals(&events, |id| id == 1, &mut frame);
        assert_eq!(frame.phase4_impacts_health.len(), 2);
        let capped = ResourceChange::read(&frame.phase4_impacts_health[1]).unwrap();
        assert_eq!(
            (
                capped.actor,
                capped.resource(),
                capped.set_mode,
                capped.value
            ),
            (1500, ActorResource::Hp, 0, 0.4501953)
        );
        let change = ResourceChange::read(&frame.phase4_impacts_health[0]).unwrap();
        assert_eq!(
            (
                change.actor,
                change.resource(),
                change.set_mode,
                change.value
            ),
            (1500, ActorResource::Hp, 0, 0.3425293)
        );
    }

    #[test]
    fn deferred_cast_stops_the_previous_walk_before_the_dash() {
        use halcyon_protocol::{ForcedMove, ForcedMoveMode, StopActorBody};
        let origin = Position {
            x: 43.645023,
            y: 2.8850513,
        };
        let destination = Position {
            x: 51.427105,
            y: 1.0305438,
        };
        let events = [Event::Combat(CombatEvent::ForcedMove {
            actor: 5,
            source: 5,
            origin,
            destination,
            speed: 30.,
            height: 0.,
            duration_seconds: 8. / 30.,
            kind: halcyon_sim::ForcedMoveKind::Dash,
            lock: None,
        })];
        let dash = ForcedMove {
            actor: 1504,
            speed: 30.,
            destination: [destination.x, 0., destination.y],
            mode: ForcedMoveMode::Dash,
        }
        .encode_padded();
        let stop = |actor| {
            StopActorBody {
                actor,
                values: [origin.x, 0., origin.y],
                flag: 0,
            }
            .encode_padded()
        };
        let mut frame = crate::replication::SeatTickFrame {
            phase1_declare_aoi: vec![
                Message::position(1504, destination.x, destination.y),
                Message::position(1503, destination.x, destination.y),
            ],
            phase2_movement: vec![dash.clone()],
            phase4_impacts_health: vec![stop(1503), stop(1504)],
            ..Default::default()
        };
        keep_dash_on_launch(&events, &mut frame);
        keep_dash_on_launch(&events, &mut frame);
        assert_eq!(frame.phase2_movement, [stop(1504), dash]);
        assert_eq!(frame.phase4_impacts_health, [stop(1503)]);
        assert_eq!(
            frame.phase1_declare_aoi,
            [
                Message::position(1504, origin.x, origin.y),
                Message::position(1503, destination.x, destination.y),
            ]
        );
    }

    #[tokio::test]
    async fn fog_settles_only_the_already_advertised_timer_before_expiry() {
        use halcyon_protocol::BuffChange;
        use halcyon_sim::{ActiveSimBuff, SimBuffKind};
        let roster = ["Gwen", "Ringo", "Kestrel", "Catherine", "Ardan", "Lyra"];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "battle_royale_bots_solo",
                Some(&roster),
                None,
                Some(7),
            );
        let mut room = shared.lock().unwrap();
        room.scene_views[0].declarations(&opening);
        // Use the legacy ARAL visibility and timer publisher with this seat.
        room.known_queue = Some(KnownQueue::CasualAral);
        room.world.tick = 30 * TICK_HZ;
        let team = room.world.entities[0].team;
        let enemy = (1..aral::SEATS)
            .find(|&idx| room.world.entities[idx].team != team)
            .unwrap();
        let id = room.world.entities[enemy].id;
        let pad = room.world.aral_hero_pad(id).unwrap();
        room.world
            .entities
            .set_position(0, Position { x: 0., y: 4. });
        room.world
            .entities
            .set_position(enemy, Position { x: 3., y: 4. });
        room.visible[usize::from(team)].insert(id);
        let instance = 4311;
        room.replicate(&[CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                source: id,
                target: id,
                kind: SimBuffKind::Root,
                instance,
                remaining_seconds: 6.,
                stacks: 1,
            },
        }
        .into()]);
        room.world.tick += 50;
        room.replicate(&[CombatEvent::BuffUpdated {
            target: id,
            instance,
            remaining_seconds: Some(6.),
            stacks: None,
        }
        .into()]);
        assert!(room.aral_departing_timers().is_empty());
        let sent = room.scene_views[0].mirror.get(id).unwrap();
        assert!(sent.visible);
        assert_eq!(
            sent.active_buffs.get(&instance),
            Some(&(room.world.tick + 70))
        );
        room.world.entities.set_position(enemy, pad);
        assert!(!room.world.visible_index(team, enemy));
        let updates = room.aral_departing_timers();
        assert!(updates.iter().any(|(seat, m)| {
            *seat == 0
                && m.buff_mutation()
                    .is_some_and(|b| b.instance == instance && b.change == BuffChange::Duration(6.))
        }));
        room.scene_views[0]
            .mirror
            .get_mut(id)
            .unwrap()
            .active_buffs
            .remove(&instance);
        assert!(
            !room
                .aral_departing_timers()
                .iter()
                .any(|(seat, _)| *seat == 0)
        );
    }

    #[test]
    fn aral_suri_strike_from_rest_only_anchors_a_delivered_dash() {
        use halcyon_protocol::{ForcedMove, ForcedMoveMode};
        use halcyon_sim::{ForcedMoveKind, HeroAbilityEvent};
        let origin = Position { x: -14., y: 1. };
        let destination = Position { x: -7., y: 0. };
        let events = [
            Event::Combat(CombatEvent::ForcedMove {
                actor: 2,
                source: 2,
                kind: ForcedMoveKind::Dash,
                origin,
                destination,
                speed: 18.,
                height: 0.,
                duration_seconds: 0.4,
                lock: None,
            }),
            Event::HeroAbility(HeroAbilityEvent::SkyeStrikeStarted {
                source: 2,
                target: 5,
                target_position: destination,
                destination,
                travel_seconds: 0.4,
                lock_ticks: 60,
                from_rest: true,
            }),
        ];
        let dash = ForcedMove {
            actor: 1501,
            speed: 18.,
            destination: [-7., 0., 0.],
            mode: ForcedMoveMode::Dash,
        }
        .encode_padded();
        let mut frames = vec![crate::replication::SeatTickFrame::default(); 2];
        frames[0].phase2_movement.push(dash.clone());
        anchor_suri_strike(&events, &mut frames);
        anchor_suri_strike(&events, &mut frames);
        assert_eq!(
            frames[0].phase2_movement,
            [Message::position(1501, -14., 1.), dash]
        );
        assert!(frames[1].phase2_movement.is_empty());
    }

    #[test]
    fn blitz_reveal_keeps_only_the_full_same_frame_field_pulse() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition::{FlickerBSlow, Slow};
        for definition in [FlickerBSlow, Slow] {
            let pulse = |actor, source, id, duration| {
                apply_buff(actor, source, id, definition, duration).unwrap()
            };
            let mut frame = crate::replication::SeatTickFrame::default();
            let mut expected = Vec::new();
            for (actor, id) in [(1500, 9577), (1502, 9578), (2346, 9579), (2348, 9580)] {
                frame.phase1_declare_aoi.push(pulse(actor, 1503, id, 0.1));
                expected.push(pulse(actor, 1503, id, 0.15));
            }
            let other = [
                pulse(1501, 1503, 9577, 0.1),
                pulse(1500, 1505, 9577, 0.1),
                pulse(1500, 1503, 9581, 0.1),
            ];
            frame.phase1_declare_aoi.extend(other.clone());
            frame.phase5_cleanup_clock = expected.clone();
            coalesce_field_reveal(&mut frame);
            assert_eq!(frame.phase1_declare_aoi, other);
            assert_eq!(frame.phase5_cleanup_clock, expected);
        }
    }

    #[test]
    fn arcane_fire_keeps_ranked_contacts_and_independent_sources() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition::AdagioArcaneFire;
        let burn =
            |source, target, id| apply_buff(target, source, id, AdagioArcaneFire, 7.).unwrap();
        let mut casts = vec![burn(1501, 1503, 10), burn(1502, 1503, 11)];
        let mut impacts = vec![burn(1501, 1503, 12), burn(1501, 1504, 13)];
        coalesce_arcane_fire([&mut impacts, &mut casts]);
        assert_eq!(casts, [burn(1502, 1503, 11)]);
        assert_eq!(impacts, [burn(1501, 1503, 12), burn(1501, 1504, 13)]);
    }

    #[test]
    fn blitz_lorelai_reveal_keeps_the_full_pool_pair_and_unrelated_grants() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition::{
            LorelaiWaterSourceEmpowered, TalentBonusDamageAttackSpeed,
        };
        let mut frame = crate::replication::SeatTickFrame::default();
        let grant = |source, id, def, seconds| apply_buff(1505, source, id, def, seconds).unwrap();
        let other = grant(1504, 11375, TalentBonusDamageAttackSpeed, 0.1);
        frame.phase1_declare_aoi = vec![
            grant(1505, 11373, TalentBonusDamageAttackSpeed, 0.1),
            grant(1505, 11374, LorelaiWaterSourceEmpowered, 0.1),
            other.clone(),
        ];
        let full = vec![
            grant(1505, 11374, LorelaiWaterSourceEmpowered, 0.15),
            grant(1505, 11373, TalentBonusDamageAttackSpeed, 0.15),
            grant(1504, 11375, TalentBonusDamageAttackSpeed, 0.15),
        ];
        frame.phase4_impacts_health = full.clone();
        coalesce_field_reveal(&mut frame);
        assert_eq!(frame.phase1_declare_aoi, [other]);
        assert_eq!(frame.phase4_impacts_health, full);
    }

    #[tokio::test]
    async fn blitz_rose_offensive_replaces_immunity_before_the_first_dash_expires() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::{BuffChange, BuffDefinition::BlockDebuffs};
        let roster = ["Reim", "Ishtar", "Blackfeather", "Vox", "Koshka", "Warhawk"];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "blitz_bots_solo",
                Some(&roster),
                None,
                Some(20261435),
            );
        let mut room = shared.lock().unwrap();
        room.scene_views[0].declarations(&opening);
        let grant = |duration| apply_buff(1502, 1502, 18330, BlockDebuffs, duration).unwrap();
        room.scene_views[0].mirror.observe_sent(&grant(0.35), 3068);
        for (tick, count) in [(3074, 2), (3075, 1)] {
            room.world.tick = tick;
            let mut frame = crate::replication::SeatTickFrame::default();
            frame.phase4_impacts_health.push(grant(0.25));
            room.close_replaced_grants(false, std::slice::from_mut(&mut frame));
            assert_eq!(frame.phase4_impacts_health.len(), count);
            if count == 2 {
                let end = frame.phase4_impacts_health[0].buff_mutation().unwrap();
                assert_eq!(
                    (end.target, end.instance, end.change),
                    (1502, 18330, BuffChange::Cancel)
                );
            }
        }
    }

    #[tokio::test]
    async fn aral_block_debuffs_replacement_respects_the_extended_deadline() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::{BuffChange, BuffDefinition::BlockDebuffs, BuffMutation};
        let roster = [
            "Blackfeather",
            "Malene",
            "Flicker",
            "Gwen",
            "Grumpjaw",
            "Tony",
        ];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "battle_royale_bots_solo",
                Some(&roster),
                None,
                Some(569),
            );
        let mut room = shared.lock().unwrap();
        room.scene_views[0].declarations(&opening);
        let grant = |duration| apply_buff(1500, 1500, 18330, BlockDebuffs, duration).unwrap();
        let mirror = &mut room.scene_views[0].mirror;
        mirror.observe_sent(&grant(0.9), 6835);
        mirror.observe_sent(
            &BuffMutation {
                target: 1500,
                instance: 18330,
                change: BuffChange::Duration(0.7),
                padding: &[],
            }
            .to_message()
            .unwrap(),
            6852,
        );
        for (tick, count) in [(6864, 2), (6866, 1)] {
            room.world.tick = tick;
            let mut frame = crate::replication::SeatTickFrame::default();
            frame.phase5_cleanup_clock.push(grant(0.15));
            for _ in 0..2 {
                room.close_replaced_grants(true, std::slice::from_mut(&mut frame));
            }
            assert_eq!(frame.phase5_cleanup_clock.len(), count);
            assert_eq!(frame.phase5_cleanup_clock.last(), Some(&grant(0.15)));
            if count == 2 {
                let end = frame.phase5_cleanup_clock[0].buff_mutation().unwrap();
                assert_eq!(
                    (end.target, end.instance, end.change),
                    (1500, 18330, BuffChange::Cancel)
                );
            }
        }
    }

    #[tokio::test]
    async fn blitz_ignition_precedes_same_tick_death_only_for_the_declared_pool() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition::{DelayedDestroy, SkaarfGoopPoolOnFire};
        let roster = ["Sanfeng", "Lyra", "Ishtar", "Hero010", "Sayoc", "Catherine"];
        let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "blitz_bots_solo",
            Some(&roster),
            None,
            Some(20261332),
        );
        let mut room = shared.lock().unwrap();
        let actor = 40039;
        let slot = 199;
        let marker = apply_buff(actor, 1503, 13539, SkaarfGoopPoolOnFire, -1.).unwrap();
        let timer = apply_buff(actor, 1503, 13540, DelayedDestroy, 5.).unwrap();
        let batch = [marker, timer];
        assert!(!ignites_pool(actor + 1, &batch));
        assert!(!ignites_pool(actor, &batch[..1]));
        let mut frames = vec![crate::replication::SeatTickFrame::default(); room.seats.len()];
        let spawn = halcyon_protocol::EntitySpawnBody::new(
            u32::from(halcyon_data::CombatChildTemplate::SkaarfGoop.as_raw()),
            1,
            actor,
            slot,
            1,
        );
        frames[0].phase3_cast_launch.push(spawn.encode());
        frames[0]
            .phase4_impacts_health
            .push(Message::actor_death(1503, 1504));
        room.route_ability_delivery_to_seats(
            abilities::TargetedDelivery::DeclaredChild { slot, actor },
            &batch,
            false,
            &Default::default(),
            &Default::default(),
            &mut frames,
        );
        assert_eq!(&frames[0].phase3_cast_launch[1..], &batch);
        assert!(frames[0].phase5_cleanup_clock.is_empty());
        frames[0].phase3_cast_launch.clear();
        room.route_ability_delivery_to_seats(
            abilities::TargetedDelivery::DeclaredChild { slot, actor },
            &batch,
            false,
            &Default::default(),
            &Default::default(),
            &mut frames,
        );
        assert!(frames[0].phase3_cast_launch.is_empty());
    }

    #[tokio::test]
    async fn blitz_war_treads_handoff_retires_the_first_wearers_grant_before_death() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition::ItemWarTreadsSpeed;
        use halcyon_sim::SimBuffKind;

        let roster = ["Malene", "Sanfeng", "Reza", "SAW", "Varya", "Adagio"];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "blitz_bots_solo",
                Some(&roster),
                None,
                Some(20261399),
            );
        let mut room = shared.lock().unwrap();
        room.scene_views[0].declarations(&opening);
        let instance = halcyon_sim::sim_buff_instance(4, SimBuffKind::WarTreadsSpeed);
        let grant = |source| apply_buff(1503, source, instance, ItemWarTreadsSpeed, 3.).unwrap();
        let mut frame = crate::replication::SeatTickFrame::default();
        frame.phase3_cast_launch.push(grant(1501));
        room.world.tick = 4229;
        room.close_replaced_grants(false, std::slice::from_mut(&mut frame));
        assert_eq!(frame.phase3_cast_launch, [grant(1501)]);
        room.scene_views[0].mirror.observe_sent(&grant(1505), 4225);
        for _ in 0..2 {
            room.close_replaced_grants(false, std::slice::from_mut(&mut frame));
        }
        let [end, next] = frame.phase3_cast_launch.as_slice() else {
            panic!("expected one retirement before the second sprint")
        };
        assert!(end.is(Opcode::CancelBuff));
        let cancel = end.buff_mutation().unwrap();
        assert_eq!((cancel.target, cancel.instance), (1503, instance));
        assert_eq!(next, &grant(1501));
    }

    #[tokio::test]
    async fn blitz_and_fold_replace_only_witnessed_live_hero_grants() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition::{
            BlackfeatherUltBonusDefense, BlockDebuffs, GraceAGuardOmni, KarasWindBlur,
        };
        for (mode, hero, def, instance, duration, elapsed, next_duration) in [
            (
                "blitz_bots_solo",
                "Karas",
                KarasWindBlur,
                8977,
                0.15,
                4,
                0.15,
            ),
            (
                "standard_bots_solo",
                "Blackfeather",
                BlackfeatherUltBonusDefense,
                28855,
                0.4,
                6,
                0.9,
            ),
            (
                // Fold 7b7b7ff6 at 400.85 s. The second Rose Offensive
                // replaces immunity as well as the adjacent defense slot.
                "standard_bots_solo",
                "Blackfeather",
                BlockDebuffs,
                13588,
                0.65,
                12,
                0.9,
            ),
            (
                "standard_bots_solo",
                "Grace",
                GraceAGuardOmni,
                24321,
                3.,
                55,
                1.8,
            ),
        ] {
            let roster = [hero, "Flicker", "Hero016", "Ylva", "Baptiste", "Yates"];
            let (_rooms, _, shared, _rx, opening) =
                crate::protocol_invariants_tests::confirm_solo_roster(
                    mode,
                    Some(&roster),
                    None,
                    Some(701),
                );
            let mut room = shared.lock().unwrap();
            room.scene_views[0].declarations(&opening);
            let grant = |seconds| apply_buff(1500, 1500, instance, def, seconds).unwrap();
            let mut frame = crate::replication::SeatTickFrame::default();
            frame.phase4_impacts_health.push(grant(next_duration));
            room.world.tick = 100 + elapsed;
            room.close_replaced_grants(false, std::slice::from_mut(&mut frame));
            assert_eq!(frame.phase4_impacts_health.len(), 1);
            let mirror = &mut room.scene_views[0].mirror;
            mirror.observe_sent(&grant(duration), 100);
            if def == KarasWindBlur {
                // The 0.150024 s field pulse is still active when the
                // caster reappears three ticks after the first application.
                assert_eq!(mirror.get(1).unwrap().active_buffs[&instance], 104);
            }
            for _ in 0..2 {
                room.close_replaced_grants(false, std::slice::from_mut(&mut frame));
            }
            let [cancel, replacement] = frame.phase4_impacts_health.as_slice() else {
                panic!("expected one retirement for {def:?}")
            };
            assert!(cancel.is(Opcode::CancelBuff));
            assert_eq!(cancel.buff_mutation().unwrap().instance, instance);
            assert_eq!(replacement, &grant(next_duration));
        }
    }

    #[tokio::test]
    async fn blitz_flicker_pulse_closes_the_extended_slow_before_reusing_its_handle() {
        use halcyon_protocol::{BuffChange, BuffDefinition, BuffMutation};
        let roster = ["Viola", "Flicker", "Hero016", "Ylva", "Baptiste", "Yates"];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "blitz_bots_solo",
                Some(&roster),
                None,
                Some(20261317),
            );
        let mut room = shared.lock().unwrap();
        room.scene_views[0].declarations(&opening);
        let pulse = crate::abilities::hero_wire::packets::apply_buff(
            1504,
            1501,
            7417,
            BuffDefinition::FlickerBSlow,
            0.15,
        )
        .unwrap();
        let extension = BuffMutation {
            target: 1504,
            instance: 7417,
            change: BuffChange::Duration(0.1),
            padding: &[],
        }
        .to_message()
        .unwrap();
        let mirror = &mut room.scene_views[0].mirror;
        mirror.observe_sent(&pulse, 641);
        mirror.observe_sent(&extension, 644);
        let mut frame = crate::replication::SeatTickFrame::default();
        frame.phase4_impacts_health.push(pulse.clone());
        room.world.tick = 645;
        for _ in 0..2 {
            room.close_replaced_grants(false, std::slice::from_mut(&mut frame));
        }
        let [cancel, next] = frame.phase4_impacts_health.as_slice() else {
            panic!("one cancellation before the new pulse")
        };
        assert!(cancel.is(Opcode::CancelBuff));
        let end = cancel.buff_mutation().unwrap();
        assert_eq!((end.target, end.instance), (1504, 7417));
        assert_eq!(next, &pulse);
    }

    #[tokio::test]
    async fn blitz_muzzle_retires_the_witnessed_periodic_timer_before_rebinding() {
        use halcyon_protocol::BuffDefinition;
        let roster = ["Gwen", "Vox", "Kensei", "Hero016", "Yates", "Tony"];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "blitz_bots_solo",
                Some(&roster),
                None,
                Some(20261244),
            );
        let mut room = shared.lock().unwrap();
        room.scene_views[0].declarations(&opening);
        let def = BuffDefinition::GwenPerkTimer;
        let timer = scene::spawn_stage::periodic_instance(def, 1);
        let sent = room.scene_views[0].mirror.get_mut(1).unwrap();
        sent.visible = false;
        sent.active_buffs.insert(timer, 21);
        let mut frames = vec![crate::replication::SeatTickFrame::default()];
        let muzzle =
            crate::abilities::hero_wire::packets::apply_buff(1500, 1500, 9191, def, 1.025).unwrap();
        frames[0].phase3_cast_launch.push(muzzle);
        aral::retire_boomstick_timer(&mut room, &mut frames);
        aral::retire_boomstick_timer(&mut room, &mut frames);
        let [cancel] = frames[0].phase1_declare_aoi.as_slice() else {
            panic!("one retirement before the launch")
        };
        assert!(cancel.is(Opcode::CancelBuff));
        assert_eq!(cancel.buff_mutation().unwrap().instance, timer);
        assert!(
            !room.scene_views[0]
                .mirror
                .get(1)
                .unwrap()
                .active_buffs
                .contains_key(&timer)
        );
    }

    #[tokio::test]
    async fn aral_boomstick_ready_only_closes_the_witnessed_timer_once() {
        use halcyon_protocol::BuffDefinition;
        let roster = ["Gwen", "Ringo", "Kestrel", "Catherine", "Ardan", "Lyra"];
        let (_rooms, _, shared, _rx, opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "battle_royale_bots_solo",
                Some(&roster),
                None,
                Some(7),
            );
        let mut room = shared.lock().unwrap();
        let id = room.world.entities[0].id;
        let timer = scene::spawn_stage::periodic_instance(BuffDefinition::GwenPerkTimer, id);
        assert!(room.world.gwen_boomstick_ready(id));
        room.scene_views[0].declarations(&opening);
        let actor = room.scene_views[0].mirror.get_mut(id).unwrap();
        actor.visible = true;
        actor.active_buffs.insert(timer, 8);
        let mut frames = vec![crate::replication::SeatTickFrame::default(); 2];
        aral::retire_boomstick_timer(&mut room, &mut frames);
        aral::retire_boomstick_timer(&mut room, &mut frames);
        assert!(frames[1].phase1_declare_aoi.is_empty());
        let [cancel] = frames[0].phase1_declare_aoi.as_slice() else {
            panic!("one retirement")
        };
        assert!(cancel.is(Opcode::CancelBuff));
        assert_eq!(cancel.buff_mutation().unwrap().instance, timer);
    }

    #[test]
    fn fold_reboot_keeps_the_death_and_level_award_before_the_new_health_pool() {
        use halcyon_protocol::{ActorResource, ActorUndeadBody, LevelUpBody, ResourceChange};
        // Fold R8, 842.20 s. The explosion kills Anka and raises the
        // alternate pool by 181.818 HP before Alpha enters reboot.
        let actor = 1505;
        let lethal = Message::health_impact(actor, 1504, -622.356, 10, 1, 0);
        let start = ActorUndeadBody { actor }.encode();
        use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix};
        let marker = BuffApplication {
            prefix: BuffPrefix::timed_self(actor, 4823, BuffDefinition::Rebooting, 3.5),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let explosion = Message::health_impact(1502, actor, -425.159, 10, 1, 0);
        let level = LevelUpBody { actor, operand: 1 }.encode_padded();
        let pool = ResourceChange {
            actor,
            value: 2236.3635,
            index: ActorResource::AlternateHp.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message();
        let mut rows = [
            lethal.clone(),
            start.clone(),
            marker.clone(),
            explosion.clone(),
            level.clone(),
            pool.clone(),
        ];
        order_reboot_capacity(&mut rows, actor, 2);
        assert_eq!(rows, [lethal, explosion, level, pool, start, marker]);
    }

    #[test]
    fn reboot_uses_the_level_earned_by_the_explosion_before_taking_damage() {
        use halcyon_protocol::{ActorResource, ActorUndeadBody, LevelUpBody, ResourceChange};
        let actor = 1503;
        let hit = Message::health_impact(actor, 1500, -487., 5, 0, 0);
        let start = ActorUndeadBody { actor }.encode();
        let explosion = Message::health_impact(1502, actor, -602., 5, 0, 0);
        let level = LevelUpBody { actor, operand: 1 }.encode_padded();
        let pool = ResourceChange {
            actor,
            value: 2600.,
            index: ActorResource::AlternateHp.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message();
        let later_hit = Message::health_impact(actor, 1504, -305., 5, 0, 0);
        let mut frame = vec![
            hit.clone(),
            start.clone(),
            explosion.clone(),
            level.clone(),
            pool.clone(),
            later_hit.clone(),
        ];
        order_reboot_capacity(&mut frame, actor, 1);
        assert_eq!(frame, [hit, explosion, level, pool, start, later_hit]);
        let before = frame.clone();
        order_reboot_capacity(&mut frame, actor, 1);
        assert_eq!(frame, before);
    }

    #[tokio::test]
    async fn pure_blitz_surrender_keeps_running_combat_then_writes_one_locked_result() {
        let rooms = Rooms::new(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".into(),
            1,
            Some(std::sync::Arc::clone(halcyon_data::GameData::builtin())),
        );
        let id = Uuid::from_u128(21);
        let players: Vec<_> = (0..6).map(|_| Uuid::new_v4()).collect();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: players.clone(),
                teams: vec![0, 1, 0, 1, 0, 1],
                mode: "blitz_pvp_pure".into(),
                talent_levels: Vec::new(),
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        let mut controls = Vec::new();
        let mut clients = Vec::new();
        for (seat, &player) in players.iter().enumerate() {
            let (tx, rx) = mpsc::channel(64);
            assert_eq!(
                room.attach(player, tx, watch::channel(false).0).unwrap().1,
                0
            );
            controls.push(rx);
            room.receive(seat, 0, Message::known(Opcode::DraftLockHero, []))
                .unwrap();
        }
        for &player in &players {
            let (tx, rx) = mpsc::channel(512);
            assert_eq!(
                room.attach(player, tx, watch::channel(false).0).unwrap().1,
                1
            );
            clients.push(rx);
        }
        room.world.tick = 180 * TICK_HZ;
        room.world
            .entities
            .set_position(0, Position { x: -1., y: 0. });
        room.world
            .entities
            .set_position(1, Position { x: 0., y: 0. });
        room.world.entities.set_hp(0, 1.);
        room.replicate(&[]);
        assert!(room.accepts_gameplay_input());
        room.world.command(2, Command::Attack(1)).unwrap();
        for seat in [1, 3, 5] {
            room.receive(seat, 1, Message::aral_surrender_request())
                .unwrap();
        }
        assert_eq!(room.phase, RoomPhase::Ending);
        assert_eq!(room.world.pending_blitz_surrender(), Some(0));
        assert!(room.accepts_gameplay_input());
        let attack = |target| {
            RequestModifyBasicAttackTargetBody {
                target: u32::from(crate::replication::messages::wire_id(target)),
                flag: 0,
            }
            .encode()
        };
        room.receive(0, 1, attack(2)).unwrap();
        assert_eq!(room.world.entities.attack_target(0), Some(2));
        let vote_tick = room.world.tick;
        let tail: Vec<_> = (0..20).flat_map(|_| room.tick_capturing_events()).collect();
        assert!(room.world.tick > vote_tick);
        assert!(tail.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Attack {
                source: 2,
                target: 1,
                ..
            })
        )));
        assert!(tail.iter().any(|event| matches!(
            event,
            Event::Lifecycle(LifecycleEvent::Death { id: 1, killer: 2 })
        )));
        assert!(
            tail.iter()
                .all(|event| !matches!(event, Event::Lifecycle(LifecycleEvent::End { .. })))
        );
        assert_eq!(room.world.blitz_state().unwrap().team_points, [0, 1]);
        assert!(!*room.stop.borrow());
        assert_eq!(room.world.winner, None);

        room.phase_start = Instant::now() - SURRENDER_SETTLEMENT_DELAY;
        assert!(!room.accepts_gameplay_input());
        let target = room.world.entities.attack_target(1);
        assert!(room.receive(1, 1, attack(3)).unwrap().is_empty());
        assert_eq!(room.world.entities.attack_target(1), target);
        room.tick();
        assert_eq!(room.world.winner, Some(0));
        assert!(*room.stop.borrow());
        let finish_tick = room.world.tick;
        assert!(room.receive(1, 1, attack(3)).unwrap().is_empty());
        assert_eq!(room.world.entities.attack_target(1), target);
        room.tick();
        assert_eq!(room.world.tick, finish_tick);
        for rx in &mut clients {
            let received: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(transport::Delivery::into_records)
                .collect();
            let stats = received
                .iter()
                .position(|m| m.is(Opcode::PostMatchStats))
                .unwrap();
            let end = received
                .iter()
                .position(|m| m.is(Opcode::EndMatch))
                .unwrap();
            assert!(stats < end);
            assert_eq!(
                received.iter().filter(|m| m.is(Opcode::EndMatch)).count(),
                1
            );
            let terminal = EndMatchBody::read_exact_or_padded(&received[end].body).unwrap();
            assert_eq!(
                (terminal.team_word, terminal.reason),
                (1, EndMatchReason::Surrender)
            );
        }
    }

    #[tokio::test]
    async fn virtual_bot_seats_drive_through_unified_room_command_pipeline() {
        let (_rooms, _id, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_room(
            "blitz_bots_solo",
            Some(["Ringo", "Gwen", "Koshka", "Reza", "Hero016", "Kestrel"]),
            Some(halcyon_types::BotDifficulty::Medium),
        );
        let mut room = shared.lock().unwrap();
        assert!(room.world.entities[1].bot);
        // Bot seat accepts direct unified `submit_hero_command` identically to a human seat.
        let bot_start = room.world.entities.position(1);
        let bot_dest = halcyon_sim::Position {
            x: bot_start.x - 4.0,
            y: bot_start.y,
        };
        assert!(
            room.submit_hero_command(1, halcyon_sim::Command::MoveTo(bot_dest))
                .is_ok()
                || room.world.blitz_prep_active(),
            "bot hero seat must be accepted by unified Room::submit_hero_command"
        );
        // Stepping the room enables external bot driving and emits Purchase/Learned events
        // through the unified virtual-player pipeline.
        let mut saw_bot_purchase = false;
        let mut saw_bot_learn = false;
        let mut saw_bot_move = false;
        let bot_id = room.world.entities[1].id;
        let mut diagnostics = halcyon_sim::BotDiagnostics::new(&room.world);
        for _ in 0..(20 * halcyon_sim::TICK_HZ) {
            let events = room.tick_with_bot_diagnostics(&mut diagnostics);
            assert!(
                room.world.external_bot_driver(),
                "Room ticks must run with external_bot_driver enabled"
            );
            for ev in &events {
                match ev {
                    Event::Item(halcyon_sim::ItemEvent::Purchase(r)) if r.actor == bot_id => {
                        saw_bot_purchase = true;
                    }
                    Event::Progression(halcyon_sim::ProgressionEvent::Learned {
                        source, ..
                    }) if *source == bot_id => {
                        saw_bot_learn = true;
                    }
                    Event::Lifecycle(LifecycleEvent::Move { id, .. }) if *id == bot_id => {
                        saw_bot_move = true;
                    }
                    _ => {}
                }
            }
            if saw_bot_purchase && saw_bot_learn && saw_bot_move {
                break;
            }
        }
        assert!(
            saw_bot_purchase,
            "virtual bot must purchase via unified Room pipeline"
        );
        assert!(
            saw_bot_learn,
            "virtual bot must learn abilities via unified Room pipeline"
        );
        assert!(
            saw_bot_move,
            "virtual bot must move via unified Room pipeline"
        );
        assert!(diagnostics.heroes()[&bot_id].decisions > 0);
    }

    #[test]
    fn aral_reveal_closes_only_the_expiring_bleed_once() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition;
        let grant = apply_buff(1504, 1505, 18971, BuffDefinition::FortressBleeding, 0.5).unwrap();
        let mut batch = vec![grant.clone()];
        close_revealed_bleed(&mut batch, 5, 18972);
        close_revealed_bleed(&mut batch, 4, 18971);
        assert_eq!(batch, std::slice::from_ref(&grant));
        for _ in 0..2 {
            close_revealed_bleed(&mut batch, 5, 18971);
        }
        assert_eq!(batch.len(), 2);
        assert!(batch[0].is(crate::Opcode::CancelBuff));
        assert_eq!(batch[0].buff_mutation().unwrap().instance, 18971);
        assert_eq!(batch[1], grant);
    }

    #[test]
    fn aral_lane_arrival_keeps_the_face_and_only_folds_a_redundant_stop() {
        use halcyon_protocol::{HeroSpawnBody, MoveAndFaceBody};
        let mut world = halcyon_sim::World::new(3, 6);
        world.entities[0].bot = true;
        world.entities[1].kind = halcyon_sim::Kind::Minion;
        world.tick = 11;
        let mut mirror = crate::replication::mirror::ClientActorMirror::default();
        let mut spawn = HeroSpawnBody::new(243, 0, 1500, 1, 16);
        spawn.hp = 500.;
        mirror.observe_declaration(&spawn.encode(), 0, true);
        let pos = Position { x: 1., y: 4. };
        let face = MoveAndFaceBody {
            actor: 1500,
            reference: 1501,
            values: crate::replication::messages::movement_point(&world, pos),
        }
        .encode_padded();
        let stop = crate::replication::slots::point_move::stop(&world, 1, pos);
        let mut frame = crate::replication::SeatTickFrame {
            phase2_movement: vec![stop.clone(), face.clone()],
            phase3_cast_launch: vec![Message::ability_target_used(1500, 1501, 0)],
            ..Default::default()
        };
        face_attack_on_arrival(&world, &mirror, &mut frame);
        assert_eq!(frame.phase2_movement, [stop.clone(), face.clone()]);
        mirror.observe_sent(&Message::position(1500, pos.x, pos.y), 10);
        frame.phase3_cast_launch = vec![Message::ability_target_used(1500, 1502, 0)];
        face_attack_on_arrival(&world, &mirror, &mut frame);
        assert_eq!(frame.phase2_movement, [stop.clone(), face.clone()]);
        frame.phase3_cast_launch = vec![Message::ability_target_used(1500, 1501, 0)];
        face_attack_on_arrival(&world, &mirror, &mut frame);
        assert_eq!(frame.phase2_movement, std::slice::from_ref(&face));

        world.entities[1].kind = halcyon_sim::Kind::Hero;
        frame.phase2_movement = vec![stop.clone(), face.clone()];
        let data = halcyon_data::GameData::builtin();
        world.tick = 0;
        world.select_hero(0, "Catherine", data).unwrap();
        world.tick = 11;
        face_idle_bot_on_arrival(&world, &mut frame);
        assert_eq!(frame.phase2_movement, [stop.clone(), face.clone()]);
        let attacks = std::mem::take(&mut frame.phase3_cast_launch);
        face_idle_bot_on_arrival(&world, &mut frame);
        assert_eq!(frame.phase2_movement, std::slice::from_ref(&face));
        frame.phase2_movement = vec![stop.clone(), face.clone()];
        frame.phase3_cast_launch = attacks;
        face_attack_on_arrival(&world, &mirror, &mut frame);
        assert_eq!(frame.phase2_movement, [stop, face.clone()]);
        world.tick = 0;
        world.select_hero(0, "Celeste", data).unwrap();
        world.tick = 11;
        face_attack_on_arrival(&world, &mirror, &mut frame);
        assert_eq!(frame.phase2_movement, [face]);
    }

    #[test]
    fn rise_publishes_only_heals_missing_after_the_caster_death_tick() {
        let mut world = halcyon_sim::World::new(3, 6);
        let pulse = |amount| {
            Event::Combat(CombatEvent::Heal {
                source: 1,
                target: 2,
                amount,
                hp: 200.,
                kind: halcyon_sim::HealKind::Ability,
            })
        };
        let death = Event::Lifecycle(LifecycleEvent::Death { id: 1, killer: 3 });
        let mut frame = crate::replication::SeatTickFrame::default();
        publish_lingering_heals(&world, &[pulse(39.)], |_| true, &mut frame);
        world.entities.set_hp(0, 0.);
        publish_lingering_heals(&world, &[death, pulse(39.)], |_| true, &mut frame);
        publish_lingering_heals(&world, &[pulse(39.)], |id| id == 2, &mut frame);
        publish_lingering_heals(&world, &[pulse(0.5)], |_| true, &mut frame);
        assert!(frame.phase4_impacts_health.is_empty());
        publish_lingering_heals(&world, &[pulse(39.), pulse(11.)], |_| true, &mut frame);
        assert_eq!(frame.phase4_impacts_health.len(), 2);
        assert!(
            frame
                .phase4_impacts_health
                .iter()
                .all(|m| m.is(Opcode::HealthImpact))
        );
    }

    #[test]
    fn aral_only_moves_the_matching_blink_ahead_of_the_reveal() {
        let blink = |actor| {
            halcyon_protocol::TeleportToBody {
                actor,
                position: [1., 0., 2.],
                flag: 0,
            }
            .encode_padded()
        };
        let fix = Message::position(1501, 1., 2.);
        let mut frame = crate::replication::SeatTickFrame {
            phase1_declare_aoi: vec![Message::position(1500, 1., 3.), fix.clone()],
            phase2_movement: vec![blink(1500), blink(1501), blink(1502)],
            ..Default::default()
        };
        order_reveal_teleports(&mut frame);
        assert_eq!(frame.phase1_declare_aoi[1..], [blink(1501), fix]);
        assert_eq!(frame.phase2_movement, [blink(1500), blink(1502)]);
        let landing = halcyon_protocol::TeleportToBody {
            actor: 1501,
            position: [1., 0., 2.],
            flag: 1,
        }
        .encode_padded();
        frame.phase1_declare_aoi = vec![
            Message::position(1501, 1., 3.),
            Message::position(1501, 1., 2.),
        ];
        frame.phase2_movement = vec![landing.clone()];
        order_reveal_teleports(&mut frame);
        assert_eq!(
            frame.phase1_declare_aoi,
            [
                Message::position(1501, 1., 3.),
                landing,
                Message::position(1501, 1., 2.)
            ]
        );
        assert!(frame.phase2_movement.is_empty());
    }

    #[test]
    fn bulwark_keeps_the_immunity_and_its_own_impact_together() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::{AttributeChange, BuffDefinition};
        let grant = apply_buff(1501, 1502, 1234, BuffDefinition::LyraBulwarkImmunity, 2.5).unwrap();
        let speed = AttributeChange::flat_move_speed(1501, -1. / 6.).message();
        for source in [1502, 1503] {
            let hit = Message::health_impact(1501, source, -177., 10, 1, 0);
            let mut batch = [grant.clone(), speed.clone(), hit.clone()];
            order_bulwark_contact(&mut batch);
            assert_eq!(batch[usize::from(source == 1502)], grant);
            assert_eq!(batch[2], hit);
        }
    }

    #[test]
    fn fold_meter_owns_reap_reset_and_split_stack_batches_follow_the_grant() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::{BuffDefinition, BuffStack, Fields};
        let meter = fold_soul_meter(3);
        let Ok(Fields::BuffApplication(app)) = meter.fields() else {
            panic!("missing Reap controller")
        };
        assert_eq!(app.extras.unwrap().stacks, 0);
        let reset =
            scene::hero_passives::controller_stack(3, BuffDefinition::BaptistePerkSoulStacks, 0);
        assert!(follows_buff_application(&[meter], &reset));
        let update = BuffStack {
            target: 1505,
            instance: 20003,
            count: 2,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        for target in [1504, 1505] {
            let grant =
                apply_buff(target, 1504, 20003, BuffDefinition::FortressBleeding, 5.).unwrap();
            assert_eq!(follows_buff_application(&[grant], &update), target == 1505);
        }
    }

    #[test]
    fn crucible_immunity_is_not_a_replacement_of_its_own_projection() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::{
            BuffDefinition::{BlockDebuffs, ItemReflexBlock},
            HeroSpawnBody,
        };
        let mut mirror = crate::replication::mirror::ClientActorMirror::default();
        mirror.observe_declaration(&HeroSpawnBody::new(242, 0, 1500, 4, 16).encode(), 0, true);
        let immunity = apply_buff(1500, 1503, 3868, BlockDebuffs, 1.5).unwrap();
        mirror.observe_sent(&immunity, 7482);
        for id in [3867, 3866] {
            let barrier = apply_buff(1500, 1503, id, ItemReflexBlock, 1.5).unwrap();
            let mut frame = crate::replication::SeatTickFrame {
                phase1_declare_aoi: vec![barrier, immunity.clone()],
                ..Default::default()
            };
            mirror.close_replaced_grants(7482, &mut frame, &[BlockDebuffs]);
            assert_eq!(
                frame.phase1_declare_aoi.len(),
                if id == 3867 { 2 } else { 3 }
            );
        }
    }

    #[test]
    fn aral_root_and_lane_swing_share_only_an_identical_anchor() {
        for definition in [
            halcyon_protocol::BuffDefinition::ReimImmobilize,
            halcyon_protocol::BuffDefinition::YlvaMineRoot,
        ] {
            let mut world = halcyon_sim::World::new(3, 6);
            world.entities[1].kind = halcyon_sim::Kind::Minion;
            let swing = Message::ability_target_used(1501, 1500, 0);
            let fix = Message::position(1501, 1., 2.);
            let grant =
                crate::abilities::hero_wire::packets::apply_buff(1501, 1500, 1234, definition, 1.)
                    .unwrap();
            let mut frame = crate::replication::SeatTickFrame {
                phase3_cast_launch: vec![swing.clone(), fix.clone()],
                phase5_cleanup_clock: vec![grant.clone(), Message::position(1501, 1., 3.)],
                ..Default::default()
            };
            share_root_anchor(&world, &mut frame);
            assert_eq!(frame.phase3_cast_launch, [swing.clone(), fix.clone()]);
            frame.phase5_cleanup_clock[1] = fix.clone();
            share_root_anchor(&world, &mut frame);
            assert_eq!(frame.phase3_cast_launch, [swing]);
            assert_eq!(frame.phase5_cleanup_clock, [grant, fix]);
        }
    }

    #[test]
    fn blitz_merciless_pursuit_stops_once_before_facing_the_attacked_target() {
        use halcyon_protocol::{MoveAndFaceBody, PlayTargetAbilityBody};

        // 7dfe6ffe, 63.40 s. The empowered attack replaces selectors 9..11.
        let mut world = halcyon_sim::World::new(3, 6);
        world.entities[1].type_id = halcyon_data::EntityTemplate::Catherine.as_raw();
        let position = halcyon_sim::Position {
            x: -18.285,
            y: 4.447,
        };
        world.entities.set_position(1, position);
        let face = MoveAndFaceBody {
            actor: 1501,
            reference: 1502,
            values: crate::replication::messages::movement_point(&world, position),
        }
        .encode_padded();
        let correction = Message::position(1501, position.x, position.y);
        let attack = PlayTargetAbilityBody {
            actor: 1501,
            target: 1502,
            selector: 0,
        };
        let mut frame = crate::replication::SeatTickFrame {
            phase2_movement: vec![face.clone(), correction.clone()],
            ..Default::default()
        };
        for play in [
            PlayTargetAbilityBody {
                target: 1504,
                ..attack
            },
            PlayTargetAbilityBody {
                selector: 9,
                ..attack
            },
        ] {
            frame.phase3_cast_launch = vec![play.encode()];
            stop_merciless_pursuit_on_arrival(&world, &mut frame);
            assert_eq!(frame.phase2_movement, [face.clone(), correction.clone()]);
        }
        frame.phase3_cast_launch = vec![attack.encode()];
        stop_merciless_pursuit_on_arrival(&world, &mut frame);
        stop_merciless_pursuit_on_arrival(&world, &mut frame);
        assert_eq!(
            frame.phase2_movement,
            [
                crate::replication::slots::point_move::stop(&world, world.entities[1].id, position),
                face,
                correction,
            ]
        );
        assert_eq!(frame.phase3_cast_launch, [attack.encode()]);
    }

    #[test]
    fn phase3_energy_set_is_deferred_after_same_tick_phase4_level_up() {
        use halcyon_protocol::{ActorResource, LevelUpBody, ResourceChange};

        let mut world = halcyon_sim::World::new(3, 1);
        let hero_wire = u32::from(crate::replication::messages::wire_id(1));
        world.entities.set_max_energy(0, 395.0);
        world.entities.set_energy(0, 245.63);

        let energy_set = ResourceChange {
            actor: hero_wire,
            value: 235.63,
            index: ActorResource::Energy.raw(),
            set_mode: 1,
            flags: [1, 0],
        }
        .message();
        let level_up = LevelUpBody {
            actor: hero_wire,
            operand: 1,
        }
        .encode_padded();
        let post_level_regen = ResourceChange {
            actor: hero_wire,
            value: 10.0,
            index: ActorResource::Energy.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();

        let mut frames = vec![crate::replication::SeatTickFrame {
            phase3_cast_launch: vec![energy_set],
            phase4_impacts_health: vec![level_up, post_level_regen],
            ..Default::default()
        }];

        defer_post_level_energy_sets(&world, &mut frames);
        assert!(frames[0].phase3_cast_launch.is_empty());
        assert_eq!(frames[0].phase4_impacts_health.len(), 3);
        assert!(frames[0].phase4_impacts_health[0].is(Opcode::LevelUp));
        let deferred = ResourceChange::read(&frames[0].phase4_impacts_health[1]).unwrap();
        assert_eq!(deferred.actor, hero_wire);
        assert_eq!(deferred.resource(), ActorResource::Energy);
        assert_eq!(deferred.set_mode, 1);
        assert!((deferred.value - 235.63).abs() < 1e-4);
        let tail_regen = ResourceChange::read(&frames[0].phase4_impacts_health[2]).unwrap();
        assert_eq!(tail_regen.set_mode, 0);
        assert_eq!(tail_regen.value, 10.0);
    }

    #[test]
    fn phase4_flask_energy_is_staged_before_same_tick_phase3_cast_debit() {
        use halcyon_protocol::{ActorResource, ResourceChange};

        let hero_wire = u32::from(crate::replication::messages::wire_id(1));
        let cast_debit = ResourceChange {
            actor: hero_wire,
            value: -125.0,
            index: ActorResource::Energy.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let flask_energy = ResourceChange {
            actor: hero_wire,
            value: 7.38,
            index: ActorResource::Energy.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let other_regen = ResourceChange {
            actor: hero_wire,
            value: 5.0,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();

        let events = vec![Event::Item(halcyon_sim::ItemEvent::FlaskPulse {
            actor: 1,
            energy: 7.38,
            heal: 25.5,
            shields: None,
        })];
        let mut frames = vec![crate::replication::SeatTickFrame {
            phase3_cast_launch: vec![cast_debit],
            phase4_impacts_health: vec![flask_energy, other_regen],
            ..Default::default()
        }];

        stage_pre_cast_flask_energy(&events, &mut frames);
        assert_eq!(frames[0].phase2b_pre_cast_progress.len(), 1);
        let staged = ResourceChange::read(&frames[0].phase2b_pre_cast_progress[0]).unwrap();
        assert_eq!(staged.actor, hero_wire);
        assert_eq!(staged.resource(), ActorResource::Energy);
        assert_eq!(staged.set_mode, 0);
        assert!((staged.value - 7.38).abs() < 1e-4);
        assert_eq!(frames[0].phase3_cast_launch.len(), 1);
        assert_eq!(frames[0].phase4_impacts_health.len(), 1);
        assert_eq!(
            ResourceChange::read(&frames[0].phase4_impacts_health[0])
                .unwrap()
                .resource(),
            ActorResource::Hp
        );
    }

    #[test]
    fn sprint_precedes_only_the_wearers_sight_loss() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::BuffDefinition;
        let sprint = apply_buff(
            1502,
            1502,
            4195175,
            BuffDefinition::ItemJourneyBootsSprint,
            2.,
        )
        .unwrap();
        let loss = crate::Message::actor_visibility(1502, 2, 1, [0; 2]);
        let mut rows = vec![];
        let batch = std::slice::from_ref(&sprint);
        place_departing_sprint(3, 1, batch, &mut rows);
        assert!(rows.is_empty());
        rows.push(loss.clone());
        place_departing_sprint(3, 0, batch, &mut rows);
        place_departing_sprint(4, 1, batch, &mut rows);
        place_departing_sprint(
            3,
            1,
            &[apply_buff(1502, 1502, 41, BuffDefinition::FlickerCStealth, 8.).unwrap()],
            &mut rows,
        );
        assert_eq!(rows.as_slice(), std::slice::from_ref(&loss));
        place_departing_sprint(3, 1, batch, &mut rows);
        assert_eq!(rows, [sprint, loss]);
    }

    #[test]
    fn advertised_sprints_override_homeguard_but_passive_boots_do_not() {
        use halcyon_sim::SimBuffKind;
        assert!(overrides_homeguard(SimBuffKind::WarTreadsSpeed));
        assert!(overrides_homeguard(SimBuffKind::JourneyBootsSprint));
        assert!(!overrides_homeguard(SimBuffKind::SprintBootsEquipped));
    }

    #[test]
    fn hidden_homeguard_does_not_accelerate_an_unbuffed_mirror() {
        use crate::replication::{messages, mirror::ClientActorMirror};
        let world = halcyon_sim::World::new(7, 10);
        let hero = world.entities.view(0);
        let mut body = messages::hero_spawn_body(Some(&world), hero, &[], None);
        body.slot = 14;
        body.move_speed = 4.2;
        body.hp = 500.;
        let start = Position {
            x: body.position[0],
            y: body.position[2],
        };
        let goal = Position {
            x: start.x + 50.,
            ..start
        };
        for (visible, granted) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut view = ClientActorMirror::default();
            view.observe_declaration(&body.encode(), 0, visible);
            let speed = view.get(1).unwrap().effective_speed();
            assert!(speed > 0.);
            view.record_move_issued(1, goal, None, speed + 2., 0);
            let actor = view.get_mut(1).unwrap();
            if granted {
                actor.rise_homeguard = Some(17);
                actor.active_buffs.insert(17, 5 * TICK_HZ);
            }
            advance_hidden_departure(actor, TICK_HZ);
            actor.advance_prediction(TICK_HZ);
            let expected = speed + if granted { 2. } else { 0. };
            assert!((actor.predicted_pos.x - start.x - expected).abs() < 1e-4);
        }
    }

    #[tokio::test]
    async fn hidden_homeguard_tracks_enemy_bots_beyond_the_connected_seats() {
        let (_rooms, _id, shared, _rx, _opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                None,
                None,
                None,
            );
        let mut room = shared.lock().unwrap();
        assert_eq!(room.seats.len(), 1);
        room.world.tick = halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS
            + halcyon_sim::map_5v5::HOMEGUARD_MATCH_START_TICKS;
        room.tick();
        let enemy = room.world.entities[5].id;
        assert!(room.world.homeguard_remaining_ticks_5v5(enemy) > 0);
        let tick = room.world.tick;
        let mirror = &mut room.scene_views[0].mirror;
        let actor = mirror.get_mut(enemy).unwrap();
        actor.visible = false;
        actor.rise_homeguard = None;
        let speed = actor.effective_speed();
        let start = actor.predicted_pos;
        let goal = Position {
            x: start.x - 30.,
            ..start
        };
        mirror.record_move_issued(enemy, goal, None, speed + 2., tick);
        room.world.tick += TICK_HZ;
        room.advance_unadvertised_homeguard();
        let actor = room.scene_views[0].mirror.get(enemy).unwrap();
        assert_eq!(actor.predicted_tick, tick + TICK_HZ);
        assert!((start.x - actor.predicted_pos.x - speed).abs() < 1e-4);
    }

    #[test]
    fn rise_turret_hit_precedes_the_barrier_spent_by_shimmer_strike() {
        use halcyon_protocol::{ActorResource, ResourceChange};
        use halcyon_sim::{
            ActorShieldState, DamageOrigin, DamagePresentation, DamageSchool, ImpactEffect, Kind,
        };

        // Very Hard +1429, tick 33973. Tony's old barrier expired before
        // the turret hit. Only the following Idris pulse hit the new one.
        let barrier = |value| {
            ResourceChange {
                actor: 1506,
                value,
                index: ActorResource::Barrier.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let damage = |source, effect, hp, absorbed, shield| {
            Event::Combat(CombatEvent::Damage {
                source,
                target: 7,
                amount: hp,
                hp: 1707.8894,
                projectile: None,
                effect,
                presentation: Some(DamagePresentation {
                    origin: if source == 8 {
                        DamageOrigin::Ability
                    } else {
                        DamageOrigin::BasicAttack
                    },
                    school: if source == 8 {
                        DamageSchool::Crystal
                    } else {
                        DamageSchool::Weapon
                    },
                    source_kind: Some(if source == 8 { Kind::Hero } else { Kind::Tower }),
                    basic_projectile_release_tick: None,
                    critical: false,
                    unclamped_hp_damage: hp,
                    absorbed,
                    shield_before: ActorShieldState {
                        barrier: shield,
                        ..Default::default()
                    },
                    shield_after: ActorShieldState {
                        barrier: shield - absorbed,
                        ..Default::default()
                    },
                }),
            })
        };
        let events = [
            damage(508, ImpactEffect::Standard, 108.596016, 0., 0.),
            damage(8, ImpactEffect::IdrisPulse, 0., 73.16821, 432.),
        ];
        let earlier = vec![
            barrier(-278.05493),
            Message::health_impact(1506, 2007, -108.596016, 5, 3, 0),
        ];
        let cast = vec![
            barrier(432.),
            Message::health_impact(1506, 1507, -73.16821, 10, 1, 0),
        ];
        let visible = crate::replication::SeatTickFrame {
            phase3_cast_launch: cast.clone(),
            phase4_impacts_health: earlier.clone(),
            ..Default::default()
        };
        let mut seats = [visible.clone(), visible.clone()];
        seats[1].phase4_impacts_health.pop();
        stage_hits_before_cast_barriers(&events, &mut seats);
        assert_eq!(seats[0].phase2b_pre_cast_progress, earlier);
        assert_eq!(seats[0].phase3_cast_launch, cast);
        assert!(seats[0].phase4_impacts_health.is_empty());
        assert!(seats[1].phase2b_pre_cast_progress.is_empty());
        assert_eq!(seats[1].phase4_impacts_health, earlier[..1]);
        let mut reversed = [visible];
        let [tower, pulse] = events;
        stage_hits_before_cast_barriers(&[pulse, tower], &mut reversed);
        assert_eq!(reversed[0].phase4_impacts_health, earlier);
    }

    #[test]
    fn rise_flask_precedes_only_a_later_cast_hit_that_spent_it() {
        use halcyon_protocol::{ActorResource, ResourceChange};
        use halcyon_sim::{
            ActorShieldState, DamageOrigin, DamagePresentation, DamageSchool, ItemEvent, Kind,
        };

        // Rise Medium +401, tick 30658. Idris's final pulse is attached
        // to his recast. Inara has just activated her Flask.
        let balance = ActorShieldState {
            barrier: 500.,
            fortified_health: 0.,
        };
        let activate = Event::Item(ItemEvent::FlaskActivated {
            actor: 3,
            instance: 2000,
        });
        let pulse = Event::Item(ItemEvent::FlaskPulse {
            actor: 3,
            energy: 0.,
            heal: 0.,
            shields: Some(balance),
        });
        let damage = Event::Combat(CombatEvent::Damage {
            source: 8,
            target: 3,
            amount: 0.,
            hp: 1028.1321,
            projectile: None,
            effect: halcyon_sim::ImpactEffect::IdrisPulse,
            presentation: Some(DamagePresentation {
                origin: DamageOrigin::Ability,
                school: DamageSchool::Crystal,
                source_kind: Some(Kind::Hero),
                basic_projectile_release_tick: None,
                critical: false,
                unclamped_hp_damage: 0.,
                absorbed: 99.99466,
                shield_before: balance,
                shield_after: ActorShieldState {
                    barrier: 400.00534,
                    ..balance
                },
            }),
        });
        let grant = ResourceChange {
            actor: 1502,
            value: 500.,
            index: ActorResource::Barrier.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let hit = Message::health_impact(1502, 1507, -99.99466, 10, 1, 0);
        let other = Message::health_impact(1502, 1501, -99.99466, 10, 1, 0);
        let mut frames = [vec![hit], vec![other], vec![]].map(|phase3_cast_launch| {
            crate::replication::SeatTickFrame {
                phase3_cast_launch,
                phase4_impacts_health: vec![grant.clone()],
                ..Default::default()
            }
        });
        let mut events = [activate, pulse, damage];
        events.rotate_right(1);
        stage_pre_cast_flask_barrier(&events, &mut frames);
        assert!(
            frames
                .iter()
                .all(|f| f.phase2b_pre_cast_progress.is_empty())
        );
        events.rotate_left(1);
        stage_pre_cast_flask_barrier(&events, &mut frames);
        assert_eq!(
            frames[0].phase2b_pre_cast_progress,
            std::slice::from_ref(&grant)
        );
        assert!(frames[0].phase4_impacts_health.is_empty());
        for frame in &frames[1..] {
            assert_eq!(frame.phase4_impacts_health, std::slice::from_ref(&grant));
        }
    }

    #[test]
    fn lethal_mark_updates_precede_only_their_victims_death_and_keep_grant_order() {
        use crate::abilities::hero_wire::packets::apply_buff;
        use halcyon_protocol::{BuffChange, BuffDefinition, BuffMutation, BuffStack};

        let hit = Message::health_impact(1500, 1503, -80., 5, 0, 0);
        let death = Message::actor_death(1500, 1503);
        let other = Message::actor_death(1502, 1503);
        let stack = BuffStack {
            target: 1500,
            instance: 7995,
            count: 5,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let refresh = BuffMutation {
            target: 1500,
            instance: 7995,
            change: BuffChange::Duration(4.),
            padding: &[],
        }
        .to_message()
        .unwrap();
        let mut impacts = vec![hit.clone(), death.clone(), other.clone()];
        place_buff_update(&mut impacts, &stack);
        place_buff_update(&mut impacts, &refresh);
        assert_eq!(
            impacts,
            [hit, stack.clone(), refresh, death.clone(), other.clone()]
        );

        let grant =
            apply_buff(1500, 1503, 7995, BuffDefinition::BlackfeatherHeartThrob, 4.).unwrap();
        for before in [vec![other], vec![death, grant]] {
            let mut impacts = before.clone();
            place_buff_update(&mut impacts, &stack);
            assert_eq!(impacts.pop(), Some(stack.clone()));
            assert_eq!(impacts, before);
        }
    }

    #[test]
    fn rise_core_charge_debits_the_old_hp_pool_only_when_started_before_growth() {
        use halcyon_protocol::{ActorResource, LevelUpBody, ResourceChange};
        use halcyon_sim::{HeroAbilityEvent, ProgressionEvent};

        let start = Event::HeroAbility(HeroAbilityEvent::AlphaCoreChargeStarted {
            source: 4,
            health_cost: 23.389843,
        });
        let growth = Event::Progression(ProgressionEvent::Level { id: 4, level: 5 });
        let level = LevelUpBody {
            actor: 1503,
            operand: 1,
        }
        .encode_padded();
        let change = |actor, value| {
            ResourceChange {
                actor,
                value,
                index: ActorResource::Hp.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let cost = change(1503, -23.389843);
        let other = change(1504, -23.389843);
        let regen = change(1503, 5.19);
        let project = |events: &[Event]| {
            let mut frames = [crate::replication::SeatTickFrame {
                phase2b_pre_cast_progress: vec![regen.clone(), level.clone()],
                phase3_cast_launch: vec![other.clone(), cost.clone()],
                ..Default::default()
            }];
            stage_pre_level_cast_costs(events, &mut frames);
            let [frame] = frames;
            frame.into_combined()
        };
        assert_eq!(
            project(&[start.clone(), growth.clone()]),
            [cost.clone(), regen.clone(), level.clone(), other.clone()]
        );
        assert_eq!(project(&[growth, start]), [regen, level, other, cost]);
    }

    #[test]
    fn aral_growth_precedes_only_a_witnessed_post_level_cast_hit() {
        use halcyon_protocol::{ActorResource, AttributeChange, LevelUpBody, ResourceChange};
        use halcyon_sim::{ImpactEffect, ProgressionEvent};
        // ff8a37e1 +787, tick 4360. A final Shimmer Strike pulse on Varya
        // belongs after passive income takes her to level eight.
        let level = Event::Progression(ProgressionEvent::Level { id: 5, level: 8 });
        let damage = Event::Combat(CombatEvent::Damage {
            source: 1,
            target: 5,
            amount: 43.92932,
            hp: 993.73804,
            presentation: None,
            effect: ImpactEffect::IdrisPulse,
            projectile: None,
        });
        let hit = Message::health_impact(1504, 1500, -43.92932, 10, 1, 0);
        let other = Message::health_impact(1503, 1500, -43.92932, 10, 1, 0);
        let pulse = |resource: ActorResource, value| {
            ResourceChange {
                actor: 1504,
                value,
                index: resource.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let growth = vec![
            pulse(ActorResource::Hp, 0.467),
            pulse(ActorResource::SpendableGold, 1.5),
            pulse(ActorResource::Experience, 0.18),
            pulse(ActorResource::Energy, 7.4384995),
            LevelUpBody {
                actor: 1504,
                operand: 1,
            }
            .encode_padded(),
            AttributeChange {
                actor: 1504,
                source: u32::MAX,
                value: 160.,
                index: 39,
                layer: 0,
                set_mode: 1,
            }
            .message(),
        ];
        let project = |events: &[Event], cast: &Message| {
            let mut frame = crate::replication::SeatTickFrame {
                phase3_cast_launch: vec![cast.clone()],
                phase4_impacts_health: [vec![other.clone()], growth.clone(), vec![other.clone()]]
                    .concat(),
                ..Default::default()
            };
            stage_growth_before_cast_impacts(events, std::slice::from_mut(&mut frame));
            assert_eq!(frame.phase3_cast_launch, std::slice::from_ref(cast));
            frame
        };
        let events = [level.clone(), damage.clone()];
        let frame = project(&events, &hit);
        assert_eq!(frame.phase2b_pre_cast_progress, growth);
        assert_eq!(frame.phase4_impacts_health, [other.clone(), other.clone()]);
        assert!(
            project(&events, &other)
                .phase2b_pre_cast_progress
                .is_empty()
        );
        assert!(
            project(&[damage, level], &hit)
                .phase2b_pre_cast_progress
                .is_empty()
        );
    }

    #[test]
    fn rise_only_stages_received_damage_before_the_pre_cast_level() {
        use halcyon_protocol::LevelUpBody;
        use halcyon_sim::ProgressionEvent;
        let damage = Event::Combat(CombatEvent::Damage {
            source: 7,
            target: 2,
            amount: 91.63556,
            hp: 630.,
            presentation: None,
            effect: Default::default(),
            projectile: None,
        });
        let growth = Event::Progression(ProgressionEvent::Level { id: 2, level: 3 });
        let hit = Message::health_impact(1501, 1506, -91.63556, 5, 1, 0);
        let level = LevelUpBody {
            actor: 1501,
            operand: 1,
        }
        .encode_padded();
        let other = Message::health_impact(1500, 1506, -91.63556, 5, 1, 0);
        let mut frames = [crate::replication::SeatTickFrame {
            phase2b_pre_cast_progress: vec![level.clone()],
            phase4_impacts_health: vec![other.clone(), hit.clone(), hit.clone()],
            ..Default::default()
        }];
        stage_pre_level_damage(&[damage.clone(), growth, damage], &mut frames);
        assert_eq!(frames[0].phase2b_pre_cast_progress, [hit.clone(), level]);
        assert_eq!(frames[0].phase4_impacts_health, [other, hit]);
    }

    #[test]
    fn rise_pre_level_damage_precedes_passive_income_and_level_up() {
        use halcyon_protocol::{ActorResource, LevelUpBody, ResourceChange};
        use halcyon_sim::ProgressionEvent;
        let damage = Event::Combat(CombatEvent::Damage {
            source: 7,
            target: 2,
            amount: 10.387,
            hp: 630.,
            presentation: None,
            effect: Default::default(),
            projectile: None,
        });
        let growth = Event::Progression(ProgressionEvent::Level { id: 2, level: 10 });
        let hit = Message::health_impact(1501, 1506, -10.387, 5, 1, 0);
        let res = |resource: ActorResource, value: f32| {
            ResourceChange {
                actor: 1501,
                value,
                index: resource.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let hp_regen = res(ActorResource::Hp, 7.77);
        let gold = res(ActorResource::SpendableGold, 3.0);
        let xp = res(ActorResource::Experience, 0.6);
        let energy = res(ActorResource::Energy, 13.87);
        let level = LevelUpBody {
            actor: 1501,
            operand: 1,
        }
        .encode_padded();
        let mut frames = [crate::replication::SeatTickFrame {
            phase2b_pre_cast_progress: vec![
                hp_regen.clone(),
                gold.clone(),
                xp.clone(),
                energy.clone(),
                level.clone(),
            ],
            phase4_impacts_health: vec![hit.clone()],
            ..Default::default()
        }];
        stage_pre_level_damage(&[damage, growth], &mut frames);
        assert_eq!(
            frames[0].phase2b_pre_cast_progress,
            [hit, hp_regen, gold, xp, energy, level]
        );
        assert!(frames[0].phase4_impacts_health.is_empty());
    }

    #[test]
    fn rise_start_payment_precedes_regen_and_level_growth_even_when_release_follows() {
        use halcyon_protocol::{ActorResource, LevelUpBody, ResourceChange};
        use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, ProgressionEvent};

        let actor = u32::from(crate::replication::messages::wire_id(1));
        let energy = |value| {
            ResourceChange {
                actor,
                value,
                index: ActorResource::Energy.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let level = LevelUpBody { actor, operand: 1 }.encode_padded();
        let start = Event::Combat(CombatEvent::CastStarted {
            source: 1,
            slot: AbilitySlot::A,
            selector_override: None,
            target: CastTarget::SelfCast,
            windup_ticks: 0,
            aim_height: None,
            energy_spent: Some(20.),
        });
        let growth = Event::Progression(ProgressionEvent::Level { id: 1, level: 4 });
        let release = Event::Combat(CombatEvent::CastReleased {
            source: 1,
            slot: AbilitySlot::A,
            target: CastTarget::SelfCast,
            energy_spent: None,
        });
        let project = |events: &[Event]| {
            let mut frames = [crate::replication::SeatTickFrame {
                phase2b_pre_cast_progress: vec![energy(3.97), level.clone()],
                phase3_cast_launch: vec![energy(-20.)],
                ..Default::default()
            }];
            stage_pre_level_cast_costs(events, &mut frames);
            let [mut frame] = frames;
            frame
                .phase2b_pre_cast_progress
                .append(&mut frame.phase3_cast_launch);
            frame.phase2b_pre_cast_progress
        };
        // Kinetic at 240s: (134.88 - 20 + 3.97) * 229 / 209 = 130.2232.
        assert_eq!(
            project(&[start.clone(), growth.clone(), release.clone()]),
            [energy(-20.), energy(3.97), level.clone()]
        );
        assert_eq!(
            project(&[growth, start, release]),
            [energy(3.97), level.clone(), energy(-20.)]
        );
    }

    #[tokio::test]
    async fn rise_gift_of_fire_keeps_the_ranked_burn_after_projection() {
        use halcyon_protocol::{BuffDefinition, Fields};
        let (_rooms, _id, shared, _rx, _opening) =
            crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                None,
                None,
                None,
            );
        let mut room = shared.lock().unwrap();
        room.world.entities[0].type_id = halcyon_data::EntityTemplate::Adagio.as_raw();
        room.world.entities.set_ability_ranks(0, [5, 0, 0]);
        let cast = Event::Combat(CombatEvent::Cast {
            source: 1,
            slot: halcyon_sim::AbilitySlot::A,
            target: halcyon_sim::CastTarget::SelfCast,
            projectiles: Vec::new(),
        });
        let mut frames = [crate::replication::SeatTickFrame::default()];
        frames[0].phase4_impacts_health.push(
            crate::abilities::hero_wire::packets::apply_buff(
                1505,
                1500,
                31,
                BuffDefinition::AdagioArcaneFire,
                3.,
            )
            .unwrap(),
        );
        room.collect_modern_abilities_into_frames(&[cast], &mut frames);
        let grant = frames[0]
            .phase4_impacts_health
            .iter()
            .find_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(g)) if g.prefix.instance == 31 => Some(g.prefix),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            (grant.target, grant.source, grant.duration()),
            (1505, 1500, 7.)
        );
    }

    #[test]
    fn rise_arc_reward_keeps_the_net_expiry_and_both_grant_handles() {
        use halcyon_protocol::{ActorResource, BuffDefinition, ResourceChange};
        let actor = 1508;
        let grant = |id| {
            crate::abilities::hero_wire::packets::apply_buff(
                actor,
                actor,
                id,
                BuffDefinition::VaryaBBarrier,
                2.,
            )
            .unwrap()
        };
        let delta = |actor, value| {
            ResourceChange {
                actor,
                value,
                index: ActorResource::Barrier.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let expiry = delta(actor, -205.28247);
        let share = delta(actor, 68.31);
        let ally = delta(1507, 90.);
        assert!(arc_net_debit(&[expiry.clone(), ally.clone()], actor));
        assert!(!arc_net_debit(&[expiry.clone(), share.clone()], actor));
        let mut rows = vec![
            grant(1),
            share.clone(),
            grant(2),
            share,
            ally.clone(),
            expiry.clone(),
        ];
        keep_net_arc_debit(&mut rows, actor);
        assert_eq!(rows, [grant(1), grant(2), ally, expiry]);
    }

    #[test]
    fn flask_energy_stays_after_a_cast_paid_before_the_pulse() {
        use halcyon_protocol::{ActorResource, ResourceChange};
        use halcyon_sim::{AbilitySlot, CastTarget, CombatEvent, ItemEvent};

        let hero_wire = u32::from(crate::replication::messages::wire_id(1));
        let energy = |value: f32| {
            ResourceChange {
                actor: hero_wire,
                value,
                index: ActorResource::Energy.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message()
        };
        let pulse = Event::Item(ItemEvent::FlaskPulse {
            actor: 1,
            energy: 7.38,
            heal: 25.5,
            shields: None,
        });
        let started = |energy_spent| {
            Event::Combat(CombatEvent::CastStarted {
                source: 1,
                slot: AbilitySlot::A,
                selector_override: None,
                target: CastTarget::SelfCast,
                windup_ticks: 0,
                aim_height: None,
                energy_spent,
            })
        };
        let released = |energy_spent| {
            Event::Combat(CombatEvent::CastReleased {
                source: 1,
                slot: AbilitySlot::A,
                target: CastTarget::SelfCast,
                energy_spent,
            })
        };
        let staged = |events: &[Event]| {
            let mut frames = vec![crate::replication::SeatTickFrame {
                phase3_cast_launch: vec![energy(-125.0)],
                phase4_impacts_health: vec![energy(7.38)],
                ..Default::default()
            }];
            stage_pre_cast_flask_energy(events, &mut frames);
            assert_eq!(
                frames[0].phase2b_pre_cast_progress.len() + frames[0].phase4_impacts_health.len(),
                1
            );
            !frames[0].phase2b_pre_cast_progress.is_empty()
        };

        let heavy = Event::Combat(CombatEvent::LyraProjectile {
            source: 1,
            target: 2,
            projectile: halcyon_sim::ProjectileId::Hero(10),
            heavy: Some(halcyon_sim::LyraHeavyRelease {
                energy_before: 608.,
                energy_spent: 17.7,
                cooldown_seconds: 1.,
            }),
        });
        assert!(!staged(&[heavy.clone(), pulse.clone()]));
        assert!(staged(&[pulse.clone(), heavy]));
        // Paid between steps, then the pulse, then the free release.
        assert!(!staged(&[
            started(Some(125.0)),
            pulse.clone(),
            released(None)
        ]));
        // Paid at an earlier tick's windup; only the release lands here.
        assert!(!staged(&[pulse.clone(), released(None)]));
        // Paid after the pulse, at release or at an in-step start.
        assert!(staged(&[pulse.clone(), released(Some(125.0))]));
        assert!(staged(&[pulse, started(Some(125.0)), released(None)]));
    }
}
