use super::actions::surrender;
use super::state::Room;
use crate::abilities;
use crate::host::admin_views::{RoomEndReason, RoomPhase};
use crate::modes::{aral, fold_blitz, fun_modes, scene};
use crate::replication::npc_projectile;
use crate::transport;
use halcyon_protocol::ce::{KnownQueue, NativeMode};
use halcyon_sim::Event;
use halcyon_sim::{CombatEvent, LifecycleEvent};
use std::time::{Duration, Instant};

impl Room {
    pub(crate) fn tick(&mut self) {
        let _ = self.tick_inner(halcyon_sim::World::step);
    }

    #[cfg(test)]
    pub(crate) fn tick_capturing_events(&mut self) -> Vec<Event> {
        self.tick_inner(halcyon_sim::World::step)
    }

    #[cfg(test)]
    pub(crate) fn tick_with_bot_diagnostics(
        &mut self,
        diagnostics: &mut halcyon_sim::BotDiagnostics,
    ) -> Vec<Event> {
        self.tick_inner(|world| world.step_diagnosed(diagnostics))
    }

    fn tick_inner(
        &mut self,
        step: impl FnOnce(&mut halcyon_sim::World) -> Vec<Event>,
    ) -> Vec<Event> {
        if !self.admitted {
            return Vec::new();
        }
        if self.phase == RoomPhase::Ending && self.reason == Some(RoomEndReason::Completed) {
            self.advance_ending();
            return Vec::new();
        }
        if matches!(self.phase, RoomPhase::Ending | RoomPhase::Ended) {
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
        let roster_interval = if legacy {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(1)
        };
        if self.solo_scene() && self.phase == RoomPhase::Loading {
            self.solo_loading();
        }
        if (self.phase == RoomPhase::HeroSelect
            || !legacy && self.phase == RoomPhase::Loading && !self.seats[0].loading_roster_sent)
            && self.last_roster.elapsed() >= roster_interval
        {
            self.last_roster = Instant::now();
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
        if self.phase != RoomPhase::Running || self.tutorial_paused {
            return Vec::new();
        }
        if self.world.tick == 0 && self.solo_scene() && self.seats[0].control_world {
            self.solo_structure_snapshot.start();
            scene::initial_structures(self);
        }
        let next_tick = self.world.tick + 1;
        if next_tick.is_multiple_of(transport::recording::CHUNK_TICKS)
            && self.replay_bytes.load(std::sync::atomic::Ordering::Relaxed) != 0
        {
            self.replay_keyframe = Some(transport::recording::keyframe::Snapshot::capture(
                self, 0, next_tick,
            ));
        }
        #[cfg(feature = "qa-ai-owner")]
        let automate_owner = crate::room::qa_ai_owner::activate(self);
        #[cfg(feature = "qa-ai-owner")]
        if automate_owner {
            self.world.entities[0].bot = true;
        }
        let events = step(&mut self.world);
        #[cfg(feature = "qa-ai-owner")]
        if automate_owner {
            self.world.entities[0].bot = false;
        }
        let actor_deltas = self.world.take_actor_deltas();
        self.practice.observe_tick(&mut self.world, &events);
        fun_modes::on_tick(self, &events);
        fold_blitz::publish_tick(self, &events);
        let (observer_camps, team_camps) = self.collect_camp_messages();
        self.solo_structure_snapshot.observe(&events);
        if self.tracks_absences() && self.world.winner.is_none() {
            self.advance_absences();
        }
        aral::death::flush(self, self.world.tick);
        aral::death::schedule(self, &events);
        aral::death::publish_approaches(self, &events);
        self.publish_aral_items(&events);
        self.record_combat_metrics(&events);
        abilities::publish_before_impacts(self, &events);
        let attack_parities = self.next_attack_parities(&events);
        let attack_reveals = self.next_attack_reveals();
        self.tick_observers_with_parities(&events, &attack_parities, &attack_reveals);
        if !observer_camps.is_empty() {
            self.publish_observers(&observer_camps);
        }
        self.replicate_with_camps_and_parities(
            &events,
            &actor_deltas,
            &team_camps,
            &attack_parities,
            &attack_reveals,
        );
        npc_projectile::publish(self, &events, &attack_parities);
        if legacy {
            aral::announcements::publish(self, &events);
        }
        scene::spawn_stage::publish(self);
        scene::sync_shops(self);
        if legacy || self.solo_scene() {
            self.flush_scene_views();
        }
        abilities::publish(self, &events);
        if self.world.winner.is_none() {
            self.advance_ballots();
        }
        if self.world.winner.is_some() {
            self.reason = Some(RoomEndReason::Completed);
            self.phase(RoomPhase::Ending);
            if self.known_queue.map(KnownQueue::mode) != Some(NativeMode::Aral) {
                self.finish_world();
            }
        }
        events
    }

    fn advance_ending(&mut self) {
        if !self.dead_actors.is_empty() {
            let elapsed =
                self.phase_start.elapsed().as_millis() * u128::from(halcyon_sim::TICK_HZ) / 1000;
            aral::death::flush(self, self.world.tick.saturating_add(elapsed as u64));
        }
        let delay = if self.surrender.iter().any(surrender::Ballot::passed) {
            15
        } else {
            6
        };
        if self.phase_start.elapsed() >= Duration::from_secs(delay) {
            self.finish_world();
        }
    }

    fn record_combat_metrics(&mut self, events: &[Event]) {
        for event in events {
            match *event {
                Event::Lifecycle(LifecycleEvent::Death { id, killer })
                    if (1..=10).contains(&id) =>
                {
                    self.combat[(id - 1) as usize].deaths += 1;
                    if (1..=10).contains(&killer) {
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

    fn flush_scene_views(&mut self) {
        for (i, (seat, actor)) in self.seats.iter().zip(&self.world.entities).enumerate() {
            if !seat.world_actor_written || !seat.preamble.confirmed() || seat.peers[1].is_some() {
                continue;
            }
            if let Some(peer) = &seat.peers[0] {
                let mut output = Vec::new();
                let visible = &self.visible[usize::from(actor.team)];
                self.scene_views[i].append(&self.world, |id| visible.contains(&id), &mut output);
                if !output.is_empty() {
                    peer.send(transport::Delivery::Private(output));
                }
            }
        }
    }
}
