use crate::Event;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use crate::ecs::rules::point;
use crate::ecs::world::Stats;
use halcyon_data::EntityTemplate;
use halcyon_data::GameData;
use serde::Serialize;

/// Official CFF0 `GameplaySettings[+0x00]` opening countdown for ARAL (`15.0s`).
pub const ARAL_PREP_TICKS: u64 = 15 * TICK_HZ;

// Slots 0, 2, 8 and 10 are presentation-only shop/beacon declarations.
// Native scene IDs use simulation ID + 1499. Opening actors and tower attachments occupy wire IDs through 2083.
const FIRST_STATIC_ACTOR: u32 = 501;
const FIRST_DYNAMIC_ACTOR: u32 = FIRST_STATIC_ACTOR + 84;

pub(crate) const PADS: [[(f32, f32); 3]; 2] = [
    [(-78.18, 0.88), (-81.81, 1.97), (-77.03, -1.94)],
    [(79.66, -0.91), (78.6, -5.06), (83.22, 0.72)],
];

// Original placement index within one side, template, unsigned X and world Z.
const TOWERS: [(u8, EntityTemplate, f32, f32); 5] = [
    (3, EntityTemplate::VainTurret, 75.48, 11.96),
    (4, EntityTemplate::VainTurret, 68.59, 19.97),
    (5, EntityTemplate::Turret, 54., 2.92),
    (6, EntityTemplate::Turret, 35.78, 1.17),
    (7, EntityTemplate::Turret, 17.06, 1.93),
];

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Units([Stats; 7]);
impl Default for Units {
    fn default() -> Self {
        let mut rows = [
            Stats::new(EntityTemplate::RangedMinion, 350., 10., 0., 4.5, 3.2),
            Stats::new(EntityTemplate::LeadMinion, 522., 32., 0., 2.9, 3.2),
            Stats::new(EntityTemplate::TankMinion, 400., 13., 0., 1.2, 3.2),
            Stats::new(EntityTemplate::VainCrystalHome3v3, 10000., 0., 0., 0., 0.),
            Stats::new(EntityTemplate::VainCrystalAway3v3, 10000., 0., 0., 0., 0.),
            Stats::new(EntityTemplate::Turret, 3500., 300., 100., 9., 0.),
            Stats::new(EntityTemplate::VainTurret, 2600., 400., 100., 9., 0.),
        ];
        for (s, (hp, weapon)) in rows.iter_mut().zip([(56., 4.), (272., 15.), (96., 3.)]) {
            s.growth.hp = hp;
            s.growth.weapon = weapon;
        }
        Self(rows)
    }
}
impl Units {
    pub fn load(&mut self, data: &GameData) {
        for (stats, name) in self.0.iter_mut().zip([
            "RangedMinion",
            "LeadMinion",
            "TankMinion",
            "VainCrystal_Home_3v3",
            "VainCrystal_Away_3v3",
            "Turret",
            "VainTurret",
        ]) {
            if let Some(unit) = data.unit(name) {
                let mut loaded = Stats::load(stats.id, unit, data);
                if matches!(name, "Turret" | "VainTurret") {
                    // Official ARAL turrets carry 100 armor / 100 shield.
                    loaded.armor = 100.;
                    loaded.shield = 100.;
                }
                *stats = loaded;
            }
        }
    }
}

/// Official v7 CFF0 ARAL respawn curve: `10s` (0–6m) linearly ramping to `50s` (35m).
pub(crate) fn respawn_ticks(tick: u64) -> u64 {
    const MIN_TICKS: u64 = 10 * TICK_HZ;
    const MAX_TICKS: u64 = 50 * TICK_HZ;
    const START_RAMP: u64 = 6 * 60 * TICK_HZ;
    const END_RAMP: u64 = 35 * 60 * TICK_HZ;
    if tick <= START_RAMP {
        MIN_TICKS
    } else if tick >= END_RAMP {
        MAX_TICKS
    } else {
        MIN_TICKS + (tick - START_RAMP) * (MAX_TICKS - MIN_TICKS) / (END_RAMP - START_RAMP)
    }
}

impl Room<'_> {
    /// Activate once after assigning the six human ARAL seats, before the first simulated tick.
    pub fn use_aral_lane(&mut self) -> Result<(), String> {
        if self.tick != 0 {
            return Err("ARAL layout requires an unstarted world".into());
        }
        if matches!(self.layout, Layout::Aral { .. }) {
            return Ok(());
        }
        let mut starts = [Position::default(); 6];
        let mut counts = [0usize; 2];
        for hero in self.entities.iter().filter(|e| e.kind == Kind::Hero) {
            let t = usize::from(hero.team);
            let &(x, z) = PADS[t]
                .get(counts[t])
                .ok_or("ARAL requires three seats on each team")?;
            let spot = starts
                .get_mut((hero.id - 1) as usize)
                .ok_or("ARAL requires six roster seats")?;
            *spot = Position { x, y: z };
            counts[t] += 1;
        }
        if counts != [3, 3] {
            return Err("ARAL requires three seats on each team".into());
        }
        self.layout = Layout::Aral {
            hero_starts: starts,
        };
        self.aral_left_spawn = [false; 6];
        self.entities.retain(|actor| actor.kind == Kind::Hero);
        for idx in 0..self.entities.len() {
            let (id, team, kind) = {
                let hero = &self.entities[idx];
                (hero.id, hero.team, hero.kind)
            };
            let home = self.state.layout.home(id, team, kind);
            self.entities.set_position(idx, home);
            {
                let mut prog = self.entities.progression(idx);
                prog.level = 4;
                prog.skill_points = 4;
                prog.gold = 2000;
                self.entities.set_progression(idx, prog);
            }
            self.entities.apply_growth(idx, 3);
            self.entities[idx].aral_inventory = Some(Box::new(crate::AralInventory::starting()));
            self.state.scores[(id - 1) as usize]
                .gold_income
                .starting_balance = 2000;
        }
        for team in 0..2 {
            let first = FIRST_STATIC_ACTOR + u32::from(team) * 8;
            self.next_id = first + 1;
            self.spawn_with_stats(
                team,
                Kind::Crystal,
                self.aral_units.0[3 + usize::from(team)],
                self.layout.objective(team),
                false,
            );
            for (slot, template, x, z) in TOWERS {
                self.next_id = first + u32::from(slot);
                let stats = self.aral_units.0[if template == EntityTemplate::Turret {
                    5
                } else {
                    6
                }];
                self.spawn_with_stats(team, Kind::Tower, stats, point(team, x, z), false);
            }
        }
        self.next_id = FIRST_DYNAMIC_ACTOR;
        Ok(())
    }

    pub fn aral_structure_slot(&self, actor: u32) -> Option<u8> {
        if !matches!(self.layout, Layout::Aral { .. }) {
            return None;
        }
        let slot = actor.checked_sub(FIRST_STATIC_ACTOR)?;
        let kind = self.entities[self.index(actor)?].kind;
        (slot < 16 && matches!(kind, Kind::Crystal | Kind::Tower)).then_some(slot as u8)
    }

    pub(crate) fn is_outer_tower(&self, actor_idx: usize) -> bool {
        let actor = &self.entities[actor_idx];
        let pos = self.entities.position(actor_idx);
        actor.kind == Kind::Tower
            && match self.layout {
                Layout::SoloMid { .. } => actor.type_id == EntityTemplate::OuterTurret5v5.as_raw(),
                Layout::Aral { .. } => pos == point(actor.team, 17.06, 1.93),
                Layout::HalcyonFold { .. } => self.is_halcyon_fold_outer_tower(actor_idx),
                Layout::Blitz { .. } => self.is_blitz_outer_tower(actor_idx),
                Layout::Validation => true,
            }
    }

    pub(crate) fn spawn_aral_wave(&mut self, events: &mut Vec<Event>) {
        let Some(elapsed) = self.tick.checked_sub(15 * TICK_HZ) else {
            return;
        };
        let offset = elapsed % (23 * TICK_HZ);
        if !offset.is_multiple_of(TICK_HZ) {
            return;
        }
        let Some(&slot) = [2, 2, 1, 0].get((offset / TICK_HZ) as usize) else {
            return;
        };
        for team in 0..2 {
            self.spawn_lane_minion(
                team,
                self.aral_units.0[slot],
                self.layout.wave(team, 0),
                events,
            );
        }
    }

    pub(crate) fn aral_march_goal(&self, idx: usize) -> Position {
        let actor = &self.entities[idx];
        let team = actor.team;
        let pos = self.entities.position(idx);
        let objective = self.layout.objective(1 - team);
        let goal = if actor.kind == Kind::Minion
            && self
                .blitz_state()
                .is_some_and(|blitz| blitz.variant == crate::maps::blitz::BlitzVariant::Standard)
        {
            // Native lane orders sample the approach at 10 Hz. Published
            // handoff origins span one 100 ms step inside the two-unit radius.
            if !self.tick.is_multiple_of(TICK_HZ / 10)
                && let crate::Command::MoveTo(current) = self.entities.order(idx)
                && crate::maps::blitz::is_standard_lane_waypoint(team, current)
            {
                current
            } else {
                crate::maps::blitz::standard_lane_march_goal(team, pos, objective)
            }
        } else {
            march_goal(team, pos, objective)
        };
        if pos.y > 11.0
            && matches!(
                self.layout,
                crate::ecs::rules::Layout::HalcyonFold { .. }
                    | crate::ecs::rules::Layout::Blitz { .. }
            )
            && self.native_navigation.is_none()
            && !crate::nav::fold_mesh::segment_clear(pos, goal)
        {
            return crate::nav::fold_mesh::next_waypoint(pos, goal).unwrap_or(goal);
        }
        goal
    }

    /// Computes a full-map polyanya route across Blitz/ARAL lane and jungle corridors, using the
    /// native mesh when present and the built-in `fold_mesh` fallback otherwise.
    pub fn blitz_navmesh_route(&self, from: Position, to: Position) -> Option<Vec<Position>> {
        if let Some(nav) = self.native_navigation.as_ref() {
            nav.route_waypoints(from, to)
        } else {
            crate::nav::fold_mesh::route(from, to)
        }
    }
}

const LANE_WAYPOINTS: [(f32, f32); 15] = [
    (-63.0, 7.5),
    (-54.0, 7.2),
    (-45.0, 5.5),
    (-35.78, 5.8),
    (-26.0, 5.5),
    (-17.06, 6.5),
    (0.0, 5.0),
    (17.06, 6.5),
    (26.0, 5.5),
    (35.78, 5.8),
    (45.0, 5.5),
    (54.0, 7.2),
    (63.0, 7.5),
    (68.0, 12.5),
    (71.28, 12.93),
];

pub(crate) fn march_goal(team: u8, pos: Position, objective: Position) -> Position {
    // Route along the navmesh-verified lane corridor clear of turret obstacles.
    let direction = if team == 0 { 1. } else { -1. };
    for &(x, z) in &LANE_WAYPOINTS {
        if direction * pos.x < x - 1.0 {
            return Position {
                x: direction * x,
                y: z,
            };
        }
    }
    objective
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, LifecycleEvent};

    use super::*;

    use crate::AbilitySlot;
    use crate::CastTarget;
    use crate::Command;
    use crate::World;
    fn lane() -> World {
        let mut w = World::new(7, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[1, 0, 1, 0, 0, 1]).unwrap();
        w.use_aral_lane().unwrap();
        w
    }

    #[test]
    fn measured_seats_static_slots_and_staggered_waves() {
        let mut w = lane();
        w.use_aral_lane().unwrap();
        assert_eq!(w.entities.len(), 18);
        assert!(
            w.entities
                .iter()
                .is_sorted_by(|left, right| left.id < right.id)
        );
        let sim_slots: Vec<_> = w
            .entities
            .iter()
            .skip(6)
            .map(|e| e.id - FIRST_STATIC_ACTOR)
            .collect();
        assert_eq!(sim_slots, [1, 3, 4, 5, 6, 7, 9, 11, 12, 13, 14, 15]);
        for slot in [0, 2, 8, 10] {
            assert!(w.index(FIRST_STATIC_ACTOR + slot).is_none());
        }
        assert_eq!(w.next_id, FIRST_DYNAMIC_ACTOR);
        for team in [0, 1] {
            let positions: Vec<_> = (0..6)
                .filter(|&i| w.entities[i].team == team)
                .map(|i| {
                    let pos = w.entities.position(i);
                    (pos.x, pos.y)
                })
                .collect();
            assert_eq!(positions, PADS[usize::from(team)]);
            let mut slots: Vec<_> = (0..w.entities.len())
                .filter(|&i| w.entities[i].team == team)
                .filter_map(|i| {
                    let e = &w.entities[i];
                    w.aral_structure_slot(e.id)
                        .map(|slot| (slot - team * 8, e.type_id, w.entities.hp(i) as u32))
                })
                .collect();
            slots.sort();
            assert_eq!(
                slots,
                [
                    (1, 292 + u16::from(team), 10000),
                    (3, 301, 2600),
                    (4, 301, 2600),
                    (5, 300, 3500),
                    (6, 300, 3500),
                    (7, 300, 3500)
                ]
            );
        }
        let mut rows = Vec::new();
        for _ in 0..39 * TICK_HZ {
            for ev in w.step() {
                if let Event::Lifecycle(LifecycleEvent::Spawn { id }) = ev
                    && let Some(i) = w.index(id)
                {
                    let pos = w.entities.position(i);
                    let e = &w.entities[i];
                    assert!(id >= 517);
                    if e.kind == Kind::Minion && e.team == 0 {
                        assert!(pos.dist(point(0, 71.28, 12.93)) < 0.2);
                        rows.push((w.tick / TICK_HZ, e.type_id));
                    }
                }
            }
        }
        assert_eq!(
            rows,
            [
                (15, 289),
                (16, 289),
                (17, 288),
                (18, 287),
                (38, 289),
                (39, 289)
            ]
        );
        assert!(w.use_aral_lane().is_err());
    }

    #[test]
    fn four_archived_idris_inputs_fit_range_and_playable_geometry() {
        for (px, pz, x, z) in [
            (-38.417, 0.785, -40.8939, 1.4944),
            (-65.077, 12.327, -58.2402, 14.9417),
            (-46.192, 8.335, -44.1787, 3.5794),
            (-36.317, 5.817, -34.1510, -0.7185),
        ] {
            let mut w = lane();
            w.entities[0].type_id = 273;
            w.entities.set_position(0, Position { x: px, y: pz });
            w.command(1, Command::Learn(AbilitySlot::B)).unwrap();
            let target = CastTarget::Point(Position { x, y: z });
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target,
                },
            )
            .unwrap();
            assert!((0..5).flat_map(|_| w.step()).any(|e| matches!(
                e,
                Event::Combat(CombatEvent::Cast {
                    source: 1,
                    slot: AbilitySlot::B,
                    ..
                })
            )));
        }
    }

    #[test]
    fn native_lane_can_finish_via_normal_commands_and_crystal_combat() {
        let mut w = lane();
        for _ in 0..(60 * 45 * TICK_HZ) {
            if w.tick.is_multiple_of(4) {
                for i in 0..6 {
                    let order = w.decide(i);
                    if w.entities.hp(i) > 0. && w.entities.order(i) != order {
                        let _ = w.command(w.entities[i].id, order);
                    }
                }
            }
            w.step();
            if w.winner.is_some() {
                break;
            }
        }
        let winner = w
            .winner
            .expect("six active heroes and staggered waves reach a crystal");
        assert_eq!(
            w.team_scores()[usize::from(winner)]
                .structure_kills
                .crystals,
            1
        );
        assert!((0..w.entities.len()).any(|i| {
            w.entities[i].kind == Kind::Crystal
                && w.entities[i].team != winner
                && w.entities.hp(i) == 0.
        }));
    }

    #[test]
    fn blitz_fallback_polyanya_routes_from_jungle_objectives_without_native_assets() {
        let mut w = World::new(13, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_blitz().unwrap();
        assert!(w.native_navigation.is_none());

        let lane = Position { x: -24.0, y: 0.0 };
        let gold_mine = Position { x: 0.2, y: 39.5 };
        let kraken = Position { x: 0.0, y: 23.6 };
        for goal in [gold_mine, kraken] {
            let route = w
                .blitz_navmesh_route(lane, goal)
                .expect("blitz route exists");
            assert!(!route.is_empty());
            assert!(route.last().unwrap().dist(goal) < 2.0);
        }
        w.entities.set_position(0, gold_mine);
        let march = w.aral_march_goal(0);
        assert!(crate::nav::fold_mesh::has_ground(march));
    }
}
