use crate::Actors;
use crate::BotDiagnostics;
use crate::Room;
use crate::RoomState;
use crate::TICK_HZ;
use crate::{CombatEvent, Event, Kind};
use bevy_ecs::prelude::{
    IntoScheduleConfigs, Mut, Res, ResMut, Resource, Schedule, Schedules, SystemSet, World as Ecs,
};
use bevy_ecs::schedule::ScheduleLabel;
use std::ops::{Deref, DerefMut};

pub(crate) enum StateSlot<'a> {
    Owned(Option<Box<RoomState>>),
    Scoped(&'a mut RoomState),
}
impl StateSlot<'_> {
    /// Commands between steps publish on the next tick. Orders from actor
    /// turns publish in the frame already being simulated.
    pub(crate) fn pending_event_tick(&self) -> u64 {
        self.tick + u64::from(matches!(self, Self::Owned(_)))
    }

    pub fn owned(state: RoomState) -> Self {
        Self::Owned(Some(Box::new(state)))
    }
}
impl Deref for StateSlot<'_> {
    type Target = RoomState;
    fn deref(&self) -> &RoomState {
        match self {
            Self::Owned(s) => s.as_deref().expect("room state outside schedule"),
            Self::Scoped(s) => s,
        }
    }
}
impl DerefMut for StateSlot<'_> {
    fn deref_mut(&mut self) -> &mut RoomState {
        match self {
            Self::Owned(s) => s.as_deref_mut().expect("room state outside schedule"),
            Self::Scoped(s) => s,
        }
    }
}

#[derive(ScheduleLabel, Clone, Debug, Hash, PartialEq, Eq)]
struct FixedTick;

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum TickPhase {
    TickClockAndDevices,
    SpellFamilies,
    SpawnersAndEconomy,
    ItemsAndPassives,
    MapModes,
    ActorTurns,
    CleanupAndMilestones,
    ApplyDeferred,
    ReplicationDeltas,
}

#[derive(Resource)]
pub(crate) struct Frame {
    pub(crate) state: Box<RoomState>,
    events: Vec<Event>,
    diagnostics: Option<BotDiagnostics>,
    after_effects: bool,
}

impl Room<'static> {
    pub fn step(&mut self) -> Vec<Event> {
        self.run_fixed_tick(None)
    }
    pub fn step_diagnosed(&mut self, diagnostics: &mut BotDiagnostics) -> Vec<Event> {
        self.run_fixed_tick(Some(diagnostics))
    }
    fn run_fixed_tick(&mut self, mut diagnostics: Option<&mut BotDiagnostics>) -> Vec<Event> {
        let events = std::mem::take(&mut self.state.pending_item_events);
        if self.state.winner.is_some() {
            return events;
        }
        let human_attackers: Vec<u32> = (0..self.entities.len())
            .filter_map(|index| self.entities.get(index).map(|actor| (index, actor)))
            .take_while(|(_, actor)| actor.kind == Kind::Hero)
            .filter(|(index, actor)| !actor.bot && self.entities.attack_target(*index).is_some())
            .map(|(_, actor)| actor.id)
            .collect();
        let StateSlot::Owned(slot) = &mut self.state else {
            unreachable!()
        };
        let state = slot.take().expect("owned scalar state");
        let (frame, outcome) = self.entities.with_scoped_schedule(|ecs| {
            install(ecs);
            ecs.insert_resource(Frame {
                state,
                events,
                diagnostics: diagnostics.as_deref_mut().map(std::mem::take),
                after_effects: false,
            });
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ecs.run_schedule(FixedTick)
            }));
            if outcome.is_ok() {
                ecs.clear_trackers();
            }
            (
                ecs.remove_resource::<Frame>().expect("restored tick state"),
                outcome,
            )
        });
        *slot = Some(frame.state);
        if let Some(output) = diagnostics {
            *output = frame.diagnostics.expect("diagnosed tick")
        }
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic)
        }
        let mut events = frame.events;
        if self.winner.is_some() {
            let end = events
                .iter()
                .position(|event| {
                    matches!(event, Event::Lifecycle(crate::LifecycleEvent::End { .. }))
                })
                .unwrap_or(events.len());
            // The killing shot reports its arrival after the crystal falls, and
            // shots that advance later in the step end there too. Every
            // projectile still has to end before the match does.
            let (late_ends, after_end): (Vec<_>, Vec<_>) =
                events.split_off(end).into_iter().partition(|event| {
                    matches!(event, Event::Combat(CombatEvent::ProjectileEnded { .. }))
                });
            events.extend(late_ends);
            events.extend(self.finish_projectiles());
            events.extend(after_end);
        }
        let native_seats = self.native_counter_seats();
        super::score::tally_combat_counters(&mut self.state.scores, &events, native_seats);
        events.extend(human_attackers.into_iter().filter_map(|actor| {
            let idx = self.entities.gameplay_index(actor)?;
            self.entities.attack_target(idx).is_none().then_some(
                CombatEvent::BasicTargetChanged {
                    actor,
                    target: None,
                }
                .into(),
            )
        }));
        events
    }
}

/// One serial schedule per physical room. A turn commits movement, purchases,
/// damage and deaths before the next actor sees the battlefield.
fn install(ecs: &mut Ecs) {
    if ecs
        .get_resource::<Schedules>()
        .is_some_and(|s| s.contains(FixedTick))
    {
        return;
    }
    let mut schedule = Schedule::new(FixedTick);
    schedule.set_executor(bevy_ecs::schedule::SingleThreadedExecutor::new());
    schedule.configure_sets(
        (
            TickPhase::TickClockAndDevices,
            TickPhase::SpellFamilies,
            TickPhase::SpawnersAndEconomy.run_if(contested),
            TickPhase::ItemsAndPassives.run_if(contested),
            TickPhase::MapModes.run_if(contested),
            TickPhase::ActorTurns.run_if(contested),
            TickPhase::CleanupAndMilestones,
            TickPhase::ApplyDeferred,
            TickPhase::ReplicationDeltas,
        )
            .chain(),
    );
    schedule.add_systems((
        (
            tick_clock,
            crate::ecs::components::expire_timed_visibility,
            advance_devices,
        )
            .chain()
            .in_set(TickPhase::TickClockAndDevices),
        spell_families.in_set(TickPhase::SpellFamilies),
        (spawn_tick_waves, team_upkeep)
            .chain()
            .in_set(TickPhase::SpawnersAndEconomy),
        // Include ARAL's 270th / 570th payment, even when pulse ten
        // settles on the boundary. A terminal impact still gets a sample.
        milestones
            .run_if(milestone_due::<true>)
            .after(TickPhase::SpawnersAndEconomy)
            .before(TickPhase::ItemsAndPassives),
        (advance_active_effects, advance_passives)
            .chain()
            .in_set(TickPhase::ItemsAndPassives),
        advance_5v5.in_set(TickPhase::MapModes),
        actor_turns.in_set(TickPhase::ActorTurns),
        (
            crate::ecs::actors::remove_defeated_units.run_if(contested),
            milestones.run_if(milestone_due::<false>),
            finish_effects_and_sync_visibility,
        )
            .chain()
            .in_set(TickPhase::CleanupAndMilestones),
        bevy_ecs::schedule::ApplyDeferred.in_set(TickPhase::ApplyDeferred),
        (
            crate::ecs::components::sync_derived_replicated_stats,
            crate::ecs::components::collect_actor_replication_deltas,
        )
            .chain()
            .in_set(TickPhase::ReplicationDeltas),
    ));
    ecs.add_schedule(schedule);
}
fn contested(frame: Res<Frame>) -> bool {
    frame.after_effects
}
fn milestone_due<const ARAL: bool>(frame: Res<Frame>) -> bool {
    matches!(frame.state.tick,t if t==300*TICK_HZ || t==600*TICK_HZ)
        && matches!(frame.state.layout, super::rules::Layout::Aral { .. }) == ARAL
}

fn with_room<R>(
    ecs: &mut Ecs,
    f: impl FnOnce(&mut Room<'_>, &mut Vec<Event>, Option<&mut BotDiagnostics>) -> R,
) -> R {
    ecs.resource_scope(|ecs, mut frame: Mut<Frame>| {
        let Frame {
            state,
            events,
            diagnostics,
            ..
        } = frame.as_mut();
        Actors::scope(ecs, |entities| {
            let mut room = Room {
                entities,
                state: StateSlot::Scoped(state),
                impact_projectile: None,
            };
            f(&mut room, events, diagnostics.as_mut())
        })
    })
}
fn tick_clock(mut frame: ResMut<Frame>) {
    frame.state.tick += 1;
}

fn advance_devices(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| {
        if room.is_aral_lane() {
            expire_frostguard(room, events);
        }
        room.tally_alive_ticks();
        room.advance_devices();
        room.state.nav_budget = 6;
    });
}

// Frostguard publishes individual gains before their hits. If a new gain
// lands on the expiry tick it replaces the old pool before the end-of-tick
// shield pass can see the loss. Publish the signed expiry first.
fn expire_frostguard(room: &mut Room<'_>, events: &mut Vec<Event>) {
    let tick = room.tick;
    for i in 0..room.entities.len() {
        let actor = &room.entities[i];
        if actor.kind != Kind::Hero {
            break;
        }
        if actor.type_id != halcyon_data::EntityTemplate::Reim.as_raw()
            || !room
                .entities
                .hero_kit(i)
                .is_some_and(|kit| kit.fortified_until == tick)
        {
            continue;
        }
        let source = actor.id;
        let before = room.entities.shield_state(i).fortified_health;
        room.entities.sync_shield_state(i, tick);
        let after = room.entities.shield_state(i).fortified_health;
        if before > after {
            events.push(
                crate::HeroAbilityEvent::ReimFortified {
                    source,
                    amount: after - before,
                    after,
                }
                .into(),
            );
        }
    }
}

fn spell_families(ecs: &mut Ecs) {
    let contested = with_room(ecs, |room, events, _| {
        room.advance_turrets(events);
        room.advance_spell_family::<crate::combat::SpellEffect>(events);
        room.advance_spell_family::<crate::heroes::native::reim::Frost>(events);
        room.advance_spell_family::<crate::heroes::native::chakram::Chakram>(events);
        room.advance_spell_family::<crate::heroes::native::lorelai::Water>(events);
        room.advance_spell_family::<crate::heroes::native::bulwark::Field>(events);
        room.advance_spell_family::<crate::heroes::native::arcane_fire::Pulse>(events);
        room.advance_spell_family::<crate::heroes::native::twister::Dash>(events);
        room.advance_spell_family::<crate::heroes::native::sigil::Field>(events);
        room.advance_spell_family::<crate::heroes::engine::KitEffect>(events);
        room.winner.is_none()
    });
    ecs.resource_mut::<Frame>().after_effects = contested;
}
fn spawn_tick_waves(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| room.spawn_tick_waves(events));
}
fn team_upkeep(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| room.team_upkeep(events));
}
fn advance_active_effects(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| {
        room.advance_ace_buffs(events);
        room.advance_captains(events);
        crate::items::actives::advance_active_effects(room, events);
    });
}
fn advance_passives(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| {
        crate::items::passives::advance_passives(room, events);
    });
}
fn advance_5v5(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| room.advance_5v5(events));
}
fn actor_turns(ecs: &mut Ecs) {
    with_room(ecs, |room, events, diagnostics| {
        match diagnostics {
            Some(d) => room.resolve_actor_turns::<true>(events, Some(d)),
            None => room.resolve_actor_turns::<false>(events, None),
        }
        events.append(&mut room.state.pending_item_events);
        room.resolve_aces(events);
    });
}
fn milestones(ecs: &mut Ecs) {
    with_room(ecs, |room, _, _| {
        room.record_milestone(room.tick == 300 * TICK_HZ)
    });
}
fn finish_effects_and_sync_visibility(ecs: &mut Ecs) {
    with_room(ecs, |room, events, _| {
        for i in 0..room.entities.len() {
            if room.entities[i].kind != Kind::Hero {
                break;
            }
            room.finish_effect_cooldown(i, events);
        }
        room.sync_expirations_and_map_visibility();
        if room.winner.is_none() {
            room.reconcile_sim_buffs(events);
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::LifecycleEvent;

    use super::*;
    use crate::{Command, Position, World};

    #[test]
    fn frostguard_expiry_precedes_a_new_grant_on_the_same_tick() {
        let data = halcyon_data::GameData::builtin();
        let mut room = World::from_data(8033, 6, data).unwrap();
        room.use_six_human_roster().unwrap();
        room.select_hero(0, "Reim", data).unwrap();
        room.enable_builtin_hero_kits();
        room.use_aral_lane().unwrap();
        room.tick = 30 * TICK_HZ;
        let mut events = Vec::new();
        room.reim_fortified(1, 1, 100., &mut events);
        let expiry = room.entities.hero_kit(0).unwrap().fortified_until;
        room.tick = expiry - 2;
        let before = room.entities.shield_state(0).fortified_health;
        assert!(before > 0.);
        let changes = |events: &[Event]| {
            events
                .iter()
                .filter_map(|event| match *event {
                    Event::HeroAbility(crate::HeroAbilityEvent::ReimFortified {
                        source: 1,
                        amount,
                        after,
                    }) => Some((amount, after)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(changes(&room.step()).is_empty());
        let mut events = room.step();
        room.reim_fortified(1, 1, 200., &mut events);
        let after = room.entities.shield_state(0).fortified_health;
        assert!(after > before);
        assert_eq!(changes(&events), [(-before, 0.), (after, after)]);
        assert!(changes(&room.step()).is_empty());
    }

    #[test]
    fn simultaneous_lethal_basic_attacks_resolve_in_seeded_turn_order() {
        for (seed, winner) in [(0, 2), (1, 1)] {
            let mut room = World::new(seed, 10);
            room.entities.retain(|actor| actor.id <= 2);
            for i in 0..2 {
                room.entities[i].stats.range = 2.;
                let target = 2 - i as u32;
                let mut view = room.entities.mut_view(i);
                view.set_position(Position {
                    x: 29. + i as f32,
                    y: 0.,
                });
                view.set_hp(1.);
                view.set_order(Command::Attack(target));
                let clock = room.entities.combat_clock_mut(i);
                clock.next_attack = 0;
                clock.winding = Some((1, target));
            }
            let events = room.step();
            let deaths: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Lifecycle(LifecycleEvent::Death { id, killer }) => Some((*id, *killer)),
                    _ => None,
                })
                .collect();
            assert_eq!(deaths, [(3 - winner, winner)]);
        }
    }

    #[test]
    fn exclusive_system_panic_restores_scalar_and_actor_ownership() {
        let mut room = World::new(15, 10);
        room.step();
        let before = room.entities.len();
        room.entities.with_scoped_schedule(|ecs| {
            ecs.resource_mut::<Schedules>()
                .get_mut(FixedTick)
                .unwrap()
                .add_systems(
                    (|ecs: &mut Ecs| with_room(ecs, |_, _, _| panic!("injected phase failure")))
                        .after(TickPhase::ActorTurns),
                );
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| room.step()));
        assert!(result.is_err());
        assert_eq!(room.entities.len(), before);
        assert_eq!(room.tick, 2);
    }

    #[test]
    fn diagnosed_tick_and_spell_win_preserve_stage_gating_and_diagnostics() {
        let mut room = World::new(3, 0);
        let mut diag = BotDiagnostics::new(&room);
        for _ in 0..10 {
            room.step_diagnosed(&mut diag);
        }
        assert!(diag.heroes().values().any(|h| h.decisions > 0));

        // Kill enemy crystal via `SpellEffect` in `SpellFamilies`; downstream contested stages must skip
        // while `ReplicationDeltas` and `diag` restoration still complete cleanly.
        let crystal_idx = room
            .entities
            .iter()
            .position(|e| e.kind == crate::Kind::Crystal && e.team == 1)
            .unwrap();
        let crystal_id = room.entities[crystal_idx].id;
        room.entities.set_hp(crystal_idx, 1.0);

        let defeated_minion = room.spawn(
            0,
            crate::Kind::Minion,
            4,
            Position { x: 20.0, y: 0.0 },
            false,
        );
        let minion_idx = room.index(defeated_minion).unwrap();
        room.entities.set_hp(minion_idx, 0.0);

        let due_tick = room.tick + 1;
        room.entities
            .spawn_spell(crate::combat::SpellEffect::impact(
                due_tick,
                1,
                0,
                crystal_id,
                10.0,
                crate::ecs::score::DamageSchool::True,
            ));

        let decisions_before: u64 = diag.heroes().values().map(|h| h.decisions).sum();
        let events = room.step_diagnosed(&mut diag);
        let decisions_after: u64 = diag.heroes().values().map(|h| h.decisions).sum();

        assert_eq!(room.winner, Some(0));
        assert!(events.contains(&Event::Lifecycle(LifecycleEvent::End { winner: 0 })));
        assert_eq!(decisions_after, decisions_before);
        // `remove_defeated_units` is gated on `contested`, so the defeated minion remains uncollected.
        assert!(room.index(defeated_minion).is_some());
        assert!(
            room.take_actor_deltas()
                .vitals_changed
                .contains(&crystal_id)
        );
    }
}
