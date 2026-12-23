//! Solo c65272bb. A minimap icon exists before its first countdown. Its
//! visibility changes independently of both creature life and the timer.
use super::{
    Batch, CampMarkers, FIRST_SPAWN_COUNTDOWN, Phase, Projection, VIEWERS, camp_marker_body,
    is_visible,
};
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    CampVisibilityState, EntitySpawnBody, EntityStatMask, MASK_FULL, MASK_HIDDEN, MASK_NORMAL,
    Message, MinimapSpawnPhase, VISIBILITY_BIT_NORMAL,
};
use halcyon_sim::{MinimapCamp, TICK_HZ, World, map_5v5};

#[cfg(test)]
mod tests;

const MARKER_SNAPSHOT_HEALTH: f32 = 5000.;
const BLUE_VIEWER: u8 = 1;
const RED_VIEWER: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Declaration {
    Opening,
    Rejoin,
    Keyframe,
}

fn is_boss(camp: MinimapCamp) -> bool {
    matches!(
        camp.template,
        EntityTemplate::MinimapIconBlackclaw | EntityTemplate::MinimapIconGhostwing
    )
}

fn visibility(actor: u32, viewer: u8, mask: u8) -> Message {
    Message::actor_visibility(actor, viewer, VISIBILITY_BIT_NORMAL, [mask, 0])
}

impl Projection {
    fn seen(self) -> bool {
        matches!(
            self.visibility,
            CampVisibilityState::EmptyVisible | CampVisibilityState::PopulatedVisible
        )
    }

    pub(super) fn rise(
        world: &World,
        camp: MinimapCamp,
        viewer: u8,
        previous: Option<Self>,
    ) -> Option<Self> {
        let first = if is_boss(camp) {
            camp.first_spawn_tick?
        } else {
            map_5v5::CAMP_MARKER_ACTIVE_TICK
        };
        let tick = world.tick;
        if tick < first.saturating_sub(FIRST_SPAWN_COUNTDOWN) {
            return None;
        }
        let mut next = Self::next(
            camp,
            tick,
            viewer,
            is_visible(world, camp, viewer),
            previous,
        );
        if tick < first {
            // #7013..7120 arm the timers. The initial population change
            // (#10244..10339) follows the neutral declarations by four ticks.
            next.phase = Phase::Countdown { until_tick: first };
            next.visibility = if viewer != 0 && next.seen() {
                CampVisibilityState::EmptyVisible
            } else {
                CampVisibilityState::EmptyHidden
            };
        } else if matches!(next.phase, Phase::Countdown { until_tick } if until_tick - tick > FIRST_SPAWN_COUNTDOWN)
        {
            // None of the six visible clears advertises a full respawn timer.
            next.phase = Phase::Dormant;
        }
        Some(next)
    }

    pub(super) fn append_rise(
        self,
        out: &mut Batch,
        actor: u32,
        viewer: u8,
        tick: u64,
        previous: Option<Self>,
    ) {
        self.append_timer(out, actor, tick, previous);
        self.append_sight(out, actor, viewer, previous);
    }

    fn append_timer(self, out: &mut Batch, actor: u32, tick: u64, previous: Option<Self>) {
        if let Phase::Countdown { until_tick } = self.phase
            && previous.is_none_or(|prev| prev.phase != self.phase)
        {
            out.push(Message::minimap_spawn_phase(
                actor,
                (until_tick - tick) as f32 / TICK_HZ as f32,
                MinimapSpawnPhase::Countdown,
            ));
        }
    }

    fn append_sight(self, out: &mut Batch, actor: u32, viewer: u8, previous: Option<Self>) {
        if previous.is_some_and(|prev| prev.visibility == self.visibility) {
            return;
        }
        let toggle = viewer != 0 && previous.is_some_and(|prev| prev.seen() != self.seen());
        // Revealing a living unit updates its camp before the marker's own
        // sight row (#11220/11222). Empty reveals and hides come after it.
        let reveal_unit = self.visibility == CampVisibilityState::PopulatedVisible;
        if toggle && !reveal_unit {
            let mask = if self.seen() {
                MASK_NORMAL
            } else {
                MASK_HIDDEN
            };
            out.push(visibility(actor, viewer, mask));
        }
        out.push(Message::camp_visibility(actor, viewer, self.visibility));
        if toggle && reveal_unit {
            out.push(visibility(actor, viewer, MASK_NORMAL));
        }
    }
}

impl CampMarkers {
    fn project_rise(&self, world: &World, camp: MinimapCamp, viewer: u8) -> Option<Projection> {
        let previous = self
            .0
            .get(&camp.actor)
            .and_then(|states| states[usize::from(viewer)]);
        Projection::rise(world, camp, viewer, previous)
    }

    /// The only human in a Solo match receives every viewer's camp state.
    /// Each camp sends one timer and then its changed viewers in ascending order
    /// (#7013..7120, #10244..10339). The timer follows Blue's own knowledge, so a
    /// clear Blue has not seen does not reveal when the camp returns.
    pub(super) fn update_solo_rise(&mut self, world: &World) -> (Batch, [Batch; 2]) {
        let mut observer = Vec::new();
        let mut blue = Vec::new();
        let mut red = Vec::new();
        for camp in world.minimap_camps() {
            let next: [_; VIEWERS] =
                std::array::from_fn(|viewer| self.project_rise(world, camp, viewer as u8));
            let states = self.0.entry(camp.actor).or_default();
            let timer = usize::from(BLUE_VIEWER);
            if let Some(next) = next[timer] {
                next.append_timer(&mut blue, camp.actor, world.tick, states[timer]);
            }
            for (viewer, (previous, next)) in (0..).zip(states.iter_mut().zip(next)) {
                let Some(next) = next else { continue };
                next.append_sight(&mut blue, camp.actor, viewer, *previous);
                match viewer {
                    0 => next.append_rise(&mut observer, camp.actor, viewer, world.tick, *previous),
                    RED_VIEWER => {
                        next.append_rise(&mut red, camp.actor, viewer, world.tick, *previous);
                    }
                    _ => {}
                }
                *previous = Some(next);
            }
        }
        (observer, [blue, red])
    }

    pub(super) fn append_rise(
        &self,
        out: &mut Batch,
        world: &World,
        viewer: u8,
        mode: Declaration,
    ) {
        let mut camps = world.minimap_camps();
        camps.sort_unstable_by_key(|camp| camp.slot);
        if mode != Declaration::Opening {
            camps.reverse();
        }
        let mut updates = Vec::new();
        for &camp in &camps {
            let current = self.project_rise(world, camp, viewer);
            let mut body =
                camp_marker_body(camp.actor, camp.template.as_raw(), camp.slot, camp.position);
            body.forward = map_5v5::camp_marker_forward(camp.actor);
            if mode == Declaration::Opening {
                body.set_stat_mask(EntityStatMask::Pristine);
                body.visibility_mask[0] = EntitySpawnBody::VISIBILITY_PRISTINE_MASK;
            } else {
                body.hp = MARKER_SNAPSHOT_HEALTH;
                body.max_hp = MARKER_SNAPSHOT_HEALTH;
                body.set_stat_level(1.);
                // A Solo checkpoint carries both teams' sight. PvP only its own.
                let both_teams = mode == Declaration::Keyframe && world.is_solo_rise();
                for team in [BLUE_VIEWER, RED_VIEWER] {
                    if (team == viewer || both_teams)
                        && self
                            .project_rise(world, camp, team)
                            .is_some_and(Projection::seen)
                    {
                        body.visibility_mask[usize::from(team)] = MASK_NORMAL;
                    }
                }
            }
            out.push(body.encode());
            if mode == Declaration::Keyframe {
                continue;
            }
            if let Some(next) = current {
                next.append_rise(&mut updates, camp.actor, viewer, world.tick, None);
            } else if is_boss(camp) {
                updates.push(Message::minimap_spawn_phase(
                    camp.actor,
                    0.,
                    MinimapSpawnPhase::Dormant,
                ));
            }
        }
        if mode == Declaration::Opening && viewer == 0 {
            // The observer index is cleared and then activated around the
            // two dormant phase announcements (#3508..3610).
            out.extend(
                camps
                    .iter()
                    .rev()
                    .map(|c| visibility(c.actor, viewer, MASK_HIDDEN)),
            );
            out.extend(updates);
            out.extend(
                camps
                    .iter()
                    .rev()
                    .map(|c| visibility(c.actor, viewer, MASK_FULL)),
            );
        } else {
            out.extend(updates);
        }
    }
}
