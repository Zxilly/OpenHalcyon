use std::collections::HashMap;

use halcyon_protocol::{CampVisibilityState, Message, MinimapSpawnPhase};
use halcyon_sim::{MinimapCamp, TICK_HZ, World};

use super::{Batch, messages::camp_marker_spawn};

const FIRST_SPAWN_COUNTDOWN: u64 = 20 * TICK_HZ;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Inactive,
    Dormant,
    Countdown { until_tick: u64 },
    Active,
}

#[derive(Clone, Copy)]
struct Projection {
    visibility: CampVisibilityState,
    phase: Phase,
}

#[derive(Default)]
pub(crate) struct CampMarkers(HashMap<u32, [Option<Projection>; 3]>);

fn is_populated(state: CampVisibilityState) -> bool {
    matches!(
        state,
        CampVisibilityState::PopulatedHidden | CampVisibilityState::PopulatedVisible
    )
}

impl Projection {
    fn next(
        camp: MinimapCamp,
        tick: u64,
        viewer: u8,
        visible: bool,
        previous: Option<Self>,
    ) -> Self {
        use CampVisibilityState::*;
        let visibility = camp.cached_visibility[usize::from(viewer)]
            .map(|state| CampVisibilityState::from_wire(state as u8))
            .unwrap_or_else(|| {
                if visible {
                    if camp.populated {
                        PopulatedVisible
                    } else {
                        EmptyVisible
                    }
                } else if camp.populated
                    || previous.is_some_and(|prev| is_populated(prev.visibility))
                {
                    PopulatedHidden
                } else {
                    EmptyHidden
                }
            });
        let phase = if is_populated(visibility) {
            Phase::Active
        } else if let Some(until_tick) = camp.next_spawn_tick.filter(|&until| until > tick) {
            if Some(until_tick) != camp.first_spawn_tick
                || until_tick - tick <= FIRST_SPAWN_COUNTDOWN
            {
                Phase::Countdown { until_tick }
            } else {
                Phase::Dormant
            }
        } else {
            Phase::Inactive
        };
        Self { visibility, phase }
    }

    fn append(self, out: &mut Batch, actor: u32, viewer: u8, tick: u64, previous: Option<Self>) {
        if previous.is_none_or(|prev| prev.visibility != self.visibility) {
            out.push(Message::camp_visibility(actor, viewer, self.visibility));
        }
        if previous.is_none_or(|prev| prev.phase != self.phase) {
            let (phase, duration_seconds) = match self.phase {
                Phase::Inactive => (MinimapSpawnPhase::Inactive, 0.0),
                Phase::Dormant => (MinimapSpawnPhase::Dormant, 0.0),
                Phase::Countdown { until_tick } => (
                    MinimapSpawnPhase::Countdown,
                    until_tick.saturating_sub(tick) as f32 / TICK_HZ as f32,
                ),
                Phase::Active => (MinimapSpawnPhase::Active, 0.0),
            };
            out.push(Message::minimap_spawn_phase(actor, duration_seconds, phase));
        }
    }
}

fn is_visible(world: &World, camp: MinimapCamp, viewer: u8) -> bool {
    if viewer == 0 {
        camp.populated
            || camp
                .first_spawn_tick
                .is_some_and(|first| world.tick >= first)
    } else {
        camp.cached_visibility[usize::from(viewer)].is_none()
            && world.sees_position(viewer - 1, camp.position)
    }
}

impl CampMarkers {
    pub(crate) fn append_opening(&self, out: &mut Batch, world: &World, viewer: u8) {
        // Official Standard Blitz never emits opening `0x042C CampVisibility` / `0x0478` frames (`#114`).
        if world.uses_standard_blitz_basic_attack_phases() {
            return;
        }
        for camp in world.minimap_camps() {
            out.push(camp_marker_spawn(
                camp.actor,
                camp.template.as_raw(),
                camp.slot,
                camp.position,
            ));
            let previous = self
                .0
                .get(&camp.actor)
                .and_then(|states| states[usize::from(viewer)]);
            Projection::next(
                camp,
                world.tick,
                viewer,
                is_visible(world, camp, viewer),
                previous,
            )
            .append(out, camp.actor, viewer, world.tick, None);
        }
    }

    /// Appends camp marker declarations and visibility for a 10s replay keyframe without
    /// re-emitting `0x0478 SetMinimapSpawnPhase` frames (matching official `OFF_SOLO_5V5`,
    /// where `ci > 0` keyframe chunks emit zero `0x0478` and only `update()` emits transitions).
    pub(crate) fn append_keyframe(&self, out: &mut Batch, world: &World, viewer: u8) {
        if world.uses_standard_blitz_basic_attack_phases() {
            return;
        }
        for camp in world.minimap_camps() {
            out.push(camp_marker_spawn(
                camp.actor,
                camp.template.as_raw(),
                camp.slot,
                camp.position,
            ));
            let previous = self
                .0
                .get(&camp.actor)
                .and_then(|states| states[usize::from(viewer)]);
            let proj = Projection::next(
                camp,
                world.tick,
                viewer,
                is_visible(world, camp, viewer),
                previous,
            );
            out.push(Message::camp_visibility(
                camp.actor,
                viewer,
                proj.visibility,
            ));
        }
    }

    pub(crate) fn update(&mut self, world: &World) -> (Batch, [Batch; 2]) {
        if world.uses_standard_blitz_basic_attack_phases() {
            return (Vec::new(), [Vec::new(), Vec::new()]);
        }
        let mut out = std::array::from_fn::<_, 3, _>(|_| Vec::new());
        for camp in world.minimap_camps() {
            let states = self.0.entry(camp.actor).or_default();
            for (viewer, (previous, messages)) in (0..).zip(states.iter_mut().zip(&mut out)) {
                let next = Projection::next(
                    camp,
                    world.tick,
                    viewer,
                    is_visible(world, camp, viewer),
                    *previous,
                );
                next.append(messages, camp.actor, viewer, world.tick, *previous);
                *previous = Some(next);
            }
        }
        let [observer, blue, red] = out;
        (observer, [blue, red])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::{Opcode, SetMinimapSpawnPhaseBody};
    use halcyon_sim::Position;

    #[test]
    fn countdown_arms_at_twenty_seconds_and_a_hidden_clear_waits_for_scouting() {
        let mut camp = MinimapCamp {
            actor: 6580,
            template: halcyon_data::EntityTemplate::MinimapIconSpawnCamp,
            slot: 40,
            position: Position::default(),
            populated: false,
            next_spawn_tick: Some(25 * TICK_HZ),
            first_spawn_tick: Some(25 * TICK_HZ),
            cached_visibility: [None; 3],
        };
        let dormant = Projection::next(camp, 0, 1, false, None);
        assert!(matches!(dormant.phase, Phase::Dormant));
        let tick = 5 * TICK_HZ;
        let countdown = Projection::next(camp, tick, 1, false, Some(dormant));
        let mut messages = Vec::new();
        countdown.append(&mut messages, camp.actor, 1, tick, Some(dormant));
        assert_eq!(messages.len(), 1);
        assert!(messages[0].is(Opcode::SetMinimapSpawnPhase));
        assert_eq!(
            SetMinimapSpawnPhaseBody::read_exact_or_padded(&messages[0].body)
                .unwrap()
                .duration_seconds,
            20.0
        );

        camp.populated = true;
        camp.next_spawn_tick = None;
        let spawned = Projection::next(camp, 25 * TICK_HZ, 1, false, Some(countdown));
        assert_eq!(spawned.visibility, CampVisibilityState::PopulatedHidden);

        camp.populated = false;
        camp.next_spawn_tick = Some(80 * TICK_HZ);
        let hidden_clear = Projection::next(camp, 30 * TICK_HZ, 1, false, Some(spawned));
        assert_eq!(
            hidden_clear.visibility,
            CampVisibilityState::PopulatedHidden
        );
        assert!(matches!(hidden_clear.phase, Phase::Active));
        let scouted = Projection::next(camp, 33 * TICK_HZ, 1, true, Some(hidden_clear));
        messages.clear();
        scouted.append(
            &mut messages,
            camp.actor,
            1,
            33 * TICK_HZ,
            Some(hidden_clear),
        );
        assert_eq!(messages.len(), 2);
        assert!(messages[0].is(Opcode::CampVisibility));
        let countdown = SetMinimapSpawnPhaseBody::read_exact_or_padded(&messages[1].body).unwrap();
        assert_eq!(countdown.phase, MinimapSpawnPhase::Countdown);
        assert_eq!(countdown.duration_seconds, 47.0);
    }

    #[test]
    fn keyframe_suppresses_redundant_0478_for_static_camps() {
        let mut world = World::new(7, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let markers = CampMarkers::default();
        let mut opening = Vec::new();
        markers.append_opening(&mut opening, &world, 1);
        let opening_0478 = opening
            .iter()
            .filter(|m| m.is(Opcode::SetMinimapSpawnPhase))
            .count();
        assert!(opening_0478 > 0);

        let mut keyframe = Vec::new();
        markers.append_keyframe(&mut keyframe, &world, 1);
        let keyframe_0478 = keyframe
            .iter()
            .filter(|m| m.is(Opcode::SetMinimapSpawnPhase))
            .count();
        assert!(
            keyframe_0478 < opening_0478,
            "keyframe must not re-emit 0x0478 for static Dormant/Active camps (opening={opening_0478}, keyframe={keyframe_0478})"
        );
    }
}
