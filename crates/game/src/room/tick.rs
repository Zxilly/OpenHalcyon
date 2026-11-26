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
                    | CombatEvent::GwenProjectile { .. }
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
        if !self.admitted || *self.stop.borrow() {
            return Vec::new();
        }
        let surrender_tail =
            self.phase == RoomPhase::Ending && self.world.pending_blitz_surrender().is_some();
        if self.phase == RoomPhase::Ending && self.reason == Some(RoomEndReason::Completed) {
            self.advance_ending();
            if !surrender_tail || *self.stop.borrow() {
                return Vec::new();
            }
        }
        if self.phase == RoomPhase::Ended || (self.phase == RoomPhase::Ending && !surrender_tail) {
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
        if !(self.phase == RoomPhase::Running || surrender_tail) || self.tutorial_paused {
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
        self.trace_projectiles(&events);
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
        if !surrender_tail && self.tracks_absences() && self.world.winner.is_none() {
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
        if !surrender_tail && self.world.winner.is_none() {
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
        if self.world.pending_blitz_surrender().is_none() && !self.dead_actors.is_empty() {
            let elapsed =
                self.phase_start.elapsed().as_millis() * u128::from(halcyon_sim::TICK_HZ) / 1000;
            aral::death::flush(self, self.world.tick.saturating_add(elapsed as u64));
        }
        let delay = if self.surrender.iter().any(surrender::Ballot::passed) {
            SURRENDER_SETTLEMENT_DELAY
        } else {
            Duration::from_secs(6)
        };
        if self.phase_start.elapsed() >= delay {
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

#[cfg(test)]
mod surrender_tail_tests {
    use super::*;
    use crate::{Message, Opcode, Rooms};
    use halcyon_protocol::{EndMatchBody, EndMatchReason, RequestModifyBasicAttackTargetBody};
    use halcyon_sim::{Command, Position, TICK_HZ};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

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
        room.world.tick = 16 * TICK_HZ;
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
}
