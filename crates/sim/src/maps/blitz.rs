use crate::Event;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use crate::ecs::rules::point;
use crate::ecs::world::Physiology;
use crate::ecs::world::Stats;
use crate::maps::fold_3v3::{FIRST_DYNAMIC_ACTOR, FIRST_STATIC_ACTOR};
use crate::{LifecycleEvent, ObjectiveEvent, ProgressionEvent};
use halcyon_data::EntityTemplate;
use halcyon_data::GameData;
use serde::Deserialize;
use serde::Serialize;

pub const BLITZ_PREP_TICKS: u64 = 15 * TICK_HZ;
pub const BLITZ_STAGE_SPEED_PULSE_TICKS: u64 = TICK_HZ / 2;
pub const BLITZ_STAGE_SPEED_DURATION_TICKS: u64 = 20 * TICK_HZ;
pub const BLITZ_STAGE_RECHARGE_DURATION_TICKS: u64 = 3 * TICK_HZ / 2;
// Native buff 254 (ActionSpeedBoost @ 0xd40e58) calibrated to official Blitz captures
// (`shadow-policy-visibility1128/reference`, `OFF_NEXT_1125`, `OFF_PREV_1125`: +2.3..2.5 u/s).
const BLITZ_STAGE_INITIAL_SPEED: f32 = 2.45;
// Mid-match fountain recharge (def=256) heals without injecting independent stat[18] speed.
const BLITZ_STAGE_RECHARGE_SPEED: f32 = 0.;
const TRAVEL_STACK_SPEED: f32 = 1. / 6.;
const TRAVEL_MAX_STACKS: u8 = 3;
const TRAVEL_RECOVERY_DELAY: u64 = 5 * TICK_HZ;
pub const BLITZ_DURATION_TICKS: u64 = 5 * 60 * TICK_HZ;
pub const BLITZ_TARGET_POINTS: u32 = 15;
pub const BLITZ_START_GOLD: u32 = 6000;
pub const BLITZ_START_LEVEL: u8 = 9;
// Quantize the native spawn timer to the first simulation tick after expiry.
// The first three wave births in 24 Standard Blitz captures have median
// world times of 5.059, 28.143 and 51.162 seconds.
pub const BLITZ_WAVE_START: u64 = 5 * TICK_HZ + 1;
pub(crate) const LANE_MOVEMENT_TICKS: u64 = TICK_HZ / 10;
pub const BLITZ_CAMP_START: u64 = 25 * TICK_HZ;
pub const BLITZ_WAVE_INTERVAL: u64 = 23 * TICK_HZ + 1;
pub const BLITZ_OBJECTIVE_RESPAWN_TICKS: u64 = 35 * TICK_HZ;

/// Returns the controlled lane's native birth anchor for blue or red.
pub fn blitz_lane_spawn_position(team: u8) -> Position {
    Position {
        x: if team == 0 { -71.28 } else { 71.28 },
        y: 12.93,
    }
}

const STANDARD_LANE_APPROACH: [(f32, f32); 10] = [
    (-64.13, 10.62),
    (-57.27, 7.08),
    (-49.54, 6.04),
    (-41.85, 5.04),
    (-34.09, 4.63),
    (-26.34, 4.95),
    (-18.60, 5.66),
    (-10.85, 5.52),
    (-3.13, 4.47),
    (4.60, 4.48),
];
// In two six-seat recordings, the MoveTo and position published together at
// a handoff place the minion within two world units of the outgoing waypoint.
const STANDARD_LANE_WAYPOINT_RADIUS: f32 = 2.;

pub(crate) fn reached_standard_lane_waypoint(team: u8, position: Position, goal: Position) -> bool {
    position.dist(goal) <= STANDARD_LANE_WAYPOINT_RADIUS && is_standard_lane_waypoint(team, goal)
}

pub(crate) fn is_standard_lane_waypoint(team: u8, goal: Position) -> bool {
    let x = if team == 0 { goal.x } else { -goal.x };
    STANDARD_LANE_APPROACH.contains(&(x, goal.y))
}

/// The native march steers via A001_nav corners on two of the announced
/// legs. At the observed entry positions the first heading covers five whole
/// units on blue and three on red before turning to the advertised waypoint.
pub(crate) fn advance_lane_march(
    team: u8,
    nav: &mut crate::ecs::components::ActorNavigation,
    from: Position,
    goal: Position,
    distance: f32,
) -> Position {
    let (leg, corner, sign) = if team == 0 {
        (
            1,
            Position {
                x: -62.097_763,
                y: 8.913_406,
            },
            1.,
        )
    } else {
        (
            3,
            Position {
                x: 48.902_237,
                y: 5.913_406,
            },
            -1.,
        )
    };
    if (sign * goal.x, goal.y) != STANDARD_LANE_APPROACH[leg] {
        nav.lane_turn = None;
        return from.advance(goal, distance);
    }
    if nav
        .walked
        .and_then(|step| step.route.0)
        .is_some_and(|(previous, followed)| {
            followed.is_none() && (sign * previous.x, previous.y) == STANDARD_LANE_APPROACH[leg - 1]
        })
        && sign * (corner.x - from.x) > 0.
    {
        let corner_distance = from.dist(corner);
        let scale = corner_distance.ceil() / corner_distance;
        nav.lane_turn = Some(Position {
            x: from.x + (corner.x - from.x) * scale,
            y: from.y + (corner.y - from.y) * scale,
        });
    }
    if let Some(turn) = nav.lane_turn {
        let remaining = from.dist(turn);
        if remaining > distance {
            return from.advance(turn, distance);
        }
        nav.lane_turn = None;
        return turn.advance(goal, distance - remaining);
    }
    from.advance(goal, distance)
}

/// Standard Blitz's mirrored approach, witnessed in six-seat MoveTo frames.
/// The movement coordinates stay continuous. After the witnessed segment,
/// use the existing lane corridor to reach the opposing base.
pub(crate) fn standard_lane_march_goal(
    team: u8,
    position: Position,
    objective: Position,
) -> Position {
    let direction = if team == 0 { 1. } else { -1. };
    STANDARD_LANE_APPROACH
        .iter()
        .find(|&&(x, y)| {
            direction * position.x < x
                && position.dist(Position {
                    x: direction * x,
                    y,
                }) > STANDARD_LANE_WAYPOINT_RADIUS
        })
        .map_or_else(
            || crate::maps::aral::march_goal(team, position, objective),
            |&(x, y)| Position {
                x: direction * x,
                y,
            },
        )
}

/// Each Standard Blitz lane birth applies this bonus above the unit's native base speed.
pub fn blitz_lane_move_bonus(level: u8) -> f32 {
    // Stock 041C stat[18] layer 1 adds +0.4/+0.5/+0.6 on level 4/5/6 births.
    f32::from(level) / 10.
}

pub(crate) fn combat_cell(position: Position) -> Position {
    Position {
        x: position.x.floor() + 0.5,
        y: position.y.floor() + 0.5,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LaneContact {
    Unrestricted,
    Cell(Position),
    Wait,
}

impl Room<'_> {
    pub(crate) fn track_blitz_tank_peer(&mut self, source: usize, target: usize) {
        let tank = EntityTemplate::TankMinion.as_raw();
        if self.entities[source].type_id != tank || !self.uses_standard_blitz_basic_attack_phases()
        {
            return;
        }
        let previous = self.entities.combat_clock(source).tank_peer;
        if self.entities[target].type_id != tank {
            if previous.is_some() {
                self.entities.combat_clock_mut(source).tank_peer = None;
            }
            return;
        }
        let id = self.entities[target].id;
        if previous.is_some_and(|peer| peer.id == id) || self.entities.hp(target) <= 0. {
            return;
        }
        let position = self.entities.position(source);
        let enemy = combat_cell(self.entities.position(target));
        let replacing = position == combat_cell(position)
            && (position.x - enemy.x)
                .abs()
                .max((position.y - enemy.y).abs())
                > 1.
            && previous.is_some_and(|peer| {
                self.index(peer.id)
                    .is_none_or(|i| self.entities.hp(i) <= 0.)
            });
        self.entities.combat_clock_mut(source).tank_peer = Some(crate::ecs::components::TankPeer {
            id,
            approach_started: replacing.then_some(self.tick),
        });
    }

    /// Standard Blitz lane units stop on combat cells when engaging a peer or a hero.
    pub(crate) fn blitz_lane_contact_goal(&self, source: usize, target: usize) -> LaneContact {
        let attacker = &self.entities[source];
        if attacker.kind != Kind::Minion
            || !matches!(self.entities[target].kind, Kind::Minion | Kind::Hero)
            || !self
                .blitz_state()
                .is_some_and(|mode| mode.variant == BlitzVariant::Standard)
        {
            return LaneContact::Unrestricted;
        }
        let from = self.entities.position(source);
        let here = combat_cell(from);
        let opening_sample = self
            .entities
            .combat_clock(source)
            .opening_tank_phase
            .filter(|_| self.entities[target].type_id == EntityTemplate::TankMinion.as_raw());
        let opening_duel = opening_sample.is_some()
            && self.entities.order(target) == crate::Command::Attack(attacker.id);
        let contact_position = |actor: crate::ActorView<'_>| {
            opening_sample
                .and_then(|_| actor.walk_origin(self.tick))
                .unwrap_or_else(|| actor.position())
        };
        let target_position = contact_position(self.entities.view(target));
        let enemy = combat_cell(target_position);
        // Lane peers occupy grid cells, while a hero can stop on a cell boundary.
        // Rounding the hero east and north makes the holding range depend on
        // which side of the hero the minion is approaching from.
        let center = if self.entities[target].kind == Kind::Hero {
            target_position
        } else {
            enemy
        };
        let half_extent = if attacker.type_id == EntityTemplate::RangedMinion.as_raw()
            && self.entities[target].kind == Kind::Hero
        {
            0.5
        } else {
            1.
        };
        let gap = ((here.x - center.x).abs() - half_extent)
            .max(0.)
            .hypot(((here.y - center.y).abs() - half_extent).max(0.));
        let clear = |cell| {
            self.layout.clear(cell, target_position)
                && self
                    .native_navigation
                    .as_ref()
                    .is_none_or(|map| map.ground_segment(cell, target_position))
        };
        let victim = &self.entities[target];
        if attacker.type_id != EntityTemplate::TankMinion.as_raw() || victim.kind == Kind::Hero {
            let range =
                attacker.stats.range + crate::ecs::world::basic_attack_collision_radius(victim);
            let tank_chasing_hero = attacker.type_id == EntityTemplate::TankMinion.as_raw()
                && victim.kind == Kind::Hero;
            // A tank already trading attacks can settle back onto the cell it
            // still occupies after an assistance order starts it moving.
            let can_settle = !tank_chasing_hero || from == here || {
                let ready = self.entities.combat_clock(source).next_attack;
                ready != 0
                    && self.tick <= ready + self.basic_attack_interval(source, 0.)
                    && self
                        .entities
                        .movement_step(source, self.tick.saturating_sub(1))
                        .is_some_and(|(_, previous)| previous.is_some_and(|id| id != victim.id))
            };
            let goal = if gap < range && here != enemy && can_settle {
                here
            } else if tank_chasing_hero {
                // Announced melee approaches use the near side of the hero
                // footprint and the tank's weapon reach in its approach direction.
                let radius = crate::ecs::world::basic_attack_collision_radius(victim);
                let swing = target_position.advance(from, attacker.stats.range);
                combat_cell(Position {
                    x: swing.x + (from.x - target_position.x).clamp(-radius, radius),
                    y: swing.y + (from.y - target_position.y).clamp(-radius, radius),
                })
            } else if victim.kind == Kind::Hero {
                combat_cell(target_position.advance(here, range))
            } else {
                let reach = if attacker.type_id == EntityTemplate::RangedMinion.as_raw() {
                    range
                } else {
                    attacker.stats.range
                };
                combat_cell(target_position.advance(from, reach))
            };
            if tank_chasing_hero {
                return self
                    .blitz_tank_hero_contact(source, goal, target_position, range, clear)
                    .map_or(LaneContact::Wait, LaneContact::Cell);
            }
            return clear(goal)
                .then_some(goal)
                .map_or(LaneContact::Unrestricted, LaneContact::Cell);
        }
        let approach_age = self
            .entities
            .combat_clock(source)
            .tank_peer
            .filter(|peer| peer.id == victim.id)
            .and_then(|peer| peer.approach_started)
            .map(|started| self.tick - started);
        let new_approach = approach_age == Some(0);
        // Between native movement samples the previous approach continues.
        if (opening_sample.is_some_and(|phase| self.tick % LANE_MOVEMENT_TICKS != phase)
            || approach_age.is_some_and(|age| age > 0 && age < LANE_MOVEMENT_TICKS))
            && let Some(walk) = self.entities.navigation(source).walked
            && walk.tick + 1 == self.tick
            && let Some((goal, Some(peer))) = walk.route.0
            && peer == victim.id
            && goal == combat_cell(goal)
        {
            return LaneContact::Cell(goal);
        }
        let in_contact = here != enemy && gap <= attacker.stats.range;
        if !new_approach && here == from && in_contact && clear(here) {
            return LaneContact::Cell(here);
        }
        // An arriving tank approaches the nearest free neighbor of a settled,
        // fighting tank. Two tanks still closing for their first swing use the
        // ordinary weapon-range approach.
        let arriving_at_engaged_tank = !in_contact
            && victim.type_id == EntityTemplate::TankMinion.as_raw()
            && target_position == enemy
            && self.entities.combat_clock(source).next_attack == 0
            && self.entities.combat_clock(target).next_attack != 0;
        let previous_approach = self
            .entities
            .navigation(source)
            .walked
            .filter(|walk| walk.tick + 1 == self.tick)
            .and_then(|walk| walk.route.0);
        let mut occupied = [[false; 3]; 3];
        let mut here_occupied = false;
        let mut approaching = Vec::new();
        for (i, view) in self.entities.iter_views().enumerate() {
            if i == source || view.hp() <= 0. {
                continue;
            }
            let position = contact_position(view);
            let cell = combat_cell(position);
            here_occupied |= cell == here;
            if i != target
                && view.entity().team != attacker.team
                && view.entity().type_id == EntityTemplate::TankMinion.as_raw()
                && let Some((destination, Some(peer))) = view.lane_step()
                && peer != attacker.id
                && view.order() == crate::Command::Attack(peer)
                && destination == combat_cell(destination)
                && cell.dist(destination) <= 1.
            {
                approaching.push((destination, cell.dist(destination), view.entity().id));
            }
            let x = cell.x - enemy.x;
            let y = cell.y - enemy.y;
            // Opening tanks can approach the same cell until the front tank stops in it.
            let ally_still_closing = opening_sample.is_some()
                && view.team == attacker.team
                && view.type_id == EntityTemplate::TankMinion.as_raw()
                && view.order() == crate::Command::Attack(victim.id)
                && position != cell
                && (view.walk_origin(self.tick).is_some()
                    || view.walk_origin(self.tick.saturating_sub(1)).is_some());
            // A hero standing on the edge does not reserve the cell on its
            // positive side for an arriving tank.
            let hero_on_edge = arriving_at_engaged_tank
                && view.kind == Kind::Hero
                && (position.x.fract() == 0. || position.y.fract() == 0.);
            let ally_crossing_approach = arriving_at_engaged_tank
                && view.team == attacker.team
                && view.type_id == EntityTemplate::TankMinion.as_raw()
                && previous_approach == Some((cell, Some(victim.id)))
                && view
                    .lane_step()
                    .is_some_and(|(goal, _)| combat_cell(goal) != cell)
                && (view.walk_origin(self.tick).is_some()
                    || view.walk_origin(self.tick.saturating_sub(1)).is_some());
            if !(ally_still_closing || hero_on_edge || ally_crossing_approach)
                && x.abs() <= 1.
                && y.abs() <= 1.
            {
                occupied[(x + 1.) as usize][(y + 1.) as usize] = true;
            }
        }
        // All 48 opening tanks in the six-seat captures settle inside their current cell.
        if (opening_duel || approach_age == Some(LANE_MOVEMENT_TICKS))
            && in_contact
            && !here_occupied
            && clear(here)
        {
            return LaneContact::Cell(here);
        }
        // A replacement order initially approaches a neighboring cell of the new peer.
        // After one movement sample the tank can settle back into its current cell.
        let ideal = if arriving_at_engaged_tank {
            from
        } else if new_approach {
            let dx = here.x - enemy.x;
            let dy = here.y - enemy.y;
            let span = dx.abs().max(dy.abs()).max(1.);
            combat_cell(Position {
                x: enemy.x + dx / span,
                y: enemy.y + dy / span,
            })
        } else {
            target_position.advance(from, attacker.stats.range)
        };
        let mut best: Option<Position> = None;
        for (x, column) in occupied.iter().enumerate() {
            for (y, taken) in column.iter().enumerate() {
                if *taken || (x == 1 && y == 1) {
                    continue;
                }
                let cell = Position {
                    x: enemy.x + x as f32 - 1.,
                    y: enemy.y + y as f32 - 1.,
                };
                if !clear(cell) {
                    continue;
                }
                if best.is_none_or(|other| cell.dist(ideal) < other.dist(ideal)) {
                    best = Some(cell);
                }
            }
        }
        // When two opposing tanks close on other peers in adjacent cells,
        // let one finish. Equal remaining cell counts use stable actor order.
        let goal = if !new_approach
            && let Some(goal) = best
            && in_contact
            && !here_occupied
            && clear(here)
            && here.dist(goal) == 1.
            && approaching.iter().any(|&(cell, remaining, id)| {
                cell.dist(goal) <= 1. && (remaining < 1. || id < attacker.id)
            }) {
            Some(here)
        } else {
            best
        };
        // The trailing tank may enter a corner of this cell before it can
        // settle at the centre. Continue its incoming leg while it closes.
        if goal == Some(here)
            && self
                .entities
                .combat_clock(source)
                .opening_tank_phase
                .is_some()
            && !opening_duel
            && from.dist(here) > crate::ecs::world::basic_attack_collision_radius(attacker)
            && let Some(walk) = self.entities.navigation(source).walked
            && walk.tick + 1 == self.tick
            && let Some((waypoint, Some(peer))) = walk.route.0
            && peer == victim.id
            && waypoint != here
            && waypoint == combat_cell(waypoint)
            && from
                .advance(waypoint, attacker.stats.speed / TICK_HZ as f32)
                .dist(here)
                < from.dist(here)
        {
            return LaneContact::Cell(waypoint);
        }
        goal.map_or(LaneContact::Unrestricted, LaneContact::Cell)
    }

    pub(crate) fn advance_blitz_tank_contacts(&mut self) {
        if !self.uses_standard_blitz_basic_attack_phases() {
            return;
        }
        let tick = self.tick;
        let mut resumed = Vec::new();
        for i in 0..self.entities.len() {
            let clock = self.entities.combat_clock(i);
            let Some(mut contact) = clock.interrupted_contact else {
                continue;
            };
            // Renewed aid can outlive the tank's recovery from attacking its
            // previous peer. Only that recovery permits a return to the peer.
            let Some(aid) = clock
                .lane_assist
                .filter(|aid| tick < aid.until && tick <= clock.next_attack)
            else {
                self.entities.combat_clock_mut(i).interrupted_contact = None;
                continue;
            };
            let Some(j) = self.index(contact.peer) else {
                self.entities.combat_clock_mut(i).interrupted_contact = None;
                continue;
            };
            let tank = self.entities.view(i);
            let peer = self.entities.view(j);
            if tank.hp() <= 0. || peer.hp() <= 0. || !self.visible_index(tank.team, j) {
                self.entities.combat_clock_mut(i).interrupted_contact = None;
                continue;
            }
            let (a, b) = (tank.position(), peer.position());
            let separation = a.dist(b);
            let reach =
                tank.stats.range + crate::ecs::world::basic_attack_collision_radius(peer.entity());
            if separation > reach {
                continue;
            }
            if let (Some(from), Some(other_from)) =
                (tank.walk_origin(tick - 1), peer.walk_origin(tick - 1))
                && from.dist(other_from) > reach
                && from.dist(b) > separation
                && a.dist(other_from) > separation
            {
                contact.entered_reach = Some(tick);
                self.entities.combat_clock_mut(i).interrupted_contact = Some(contact);
            }
            if contact
                .entered_reach
                .is_some_and(|at| tick - at < LANE_MOVEMENT_TICKS)
                && let Some(other) = self.entities.combat_clock(j).lane_assist
                && tick - aid.requested.min(other.requested) < LANE_MOVEMENT_TICKS
                && aid.attacker == other.victim
                && aid.victim == other.attacker
            {
                resumed.push((i, contact.peer));
            }
        }
        // Resolve both sides from the same movement and assistance sample.
        for (i, peer) in resumed {
            if self.order(i, crate::Command::Attack(peer)).is_ok() {
                let clock = self.entities.combat_clock_mut(i);
                clock.interrupted_contact = None;
                clock.lane_assist = None;
            }
        }
    }

    fn blitz_tank_hero_contact(
        &self,
        source: usize,
        goal: Position,
        target: Position,
        range: f32,
        clear: impl Fn(Position) -> bool,
    ) -> Option<Position> {
        let attacker = &self.entities[source];
        let from = self.entities.position(source);
        let mut occupied = [[false; 3]; 3];
        for ally in self.entities.iter_views() {
            if ally.team != attacker.team
                || ally.id == attacker.id
                || ally.kind != Kind::Minion
                || ally.hp() <= 0.
            {
                continue;
            }
            let pos = ally.position();
            if pos != combat_cell(pos) || (pos == from && ally.id > attacker.id) {
                continue;
            }
            let x = pos.x - goal.x;
            let y = pos.y - goal.y;
            if x.abs() <= 1. && y.abs() <= 1. {
                occupied[(x + 1.) as usize][(y + 1.) as usize] = true;
            }
        }
        if !occupied[1][1] && clear(goal) {
            return Some(goal);
        }
        let mut best: Option<Position> = None;
        for (x, column) in occupied.iter().enumerate() {
            for (y, taken) in column.iter().enumerate() {
                let candidate = Position {
                    x: goal.x + x as f32 - 1.,
                    y: goal.y + y as f32 - 1.,
                };
                if !taken
                    && candidate != combat_cell(target)
                    && candidate.dist(target)
                        <= range + crate::ecs::world::basic_attack_collision_radius(attacker)
                    && best.is_none_or(|other| candidate.dist(from) < other.dist(from))
                    && clear(candidate)
                {
                    best = Some(candidate);
                }
            }
        }
        best
    }
}

/// Raw lane-minion damage against another lane minion in Standard Blitz.
pub fn blitz_lane_peer_weapon(template: EntityTemplate, level: u8) -> Option<f32> {
    let growth = f32::from(level.saturating_sub(1));
    match template {
        // Stock 040D raw operands at levels 4/5/6: 64.5/73.5/82.5 and 86/98/110.
        EntityTemplate::RangedMinion => Some(37.5 + 9. * growth),
        EntityTemplate::LeadMinion => Some(50. + 12. * growth),
        // The tank has no projectile. Stock 041E gives raw 26/29 at levels 4/5.
        EntityTemplate::TankMinion => Some(17. + 3. * growth),
        _ => None,
    }
}

const BLITZ_TOWERS: [(u8, usize, f32, f32); 5] = [
    (3, 6, 75.48, 11.96),
    (4, 6, 68.59, 19.97),
    (5, 5, 54.0, 2.92),
    (6, 4, 35.78, 1.17),
    (7, 3, 17.06, 1.93),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum BlitzTalentSlot {
    Slot0 = 0,
    Slot1 = 1,
    Slot2 = 2,
    NoTalent = 255,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum BlitzObjectiveKind {
    MiddleSentry,
    AllySentryLeft,
    AllySentryRight,
    HealCamp,
    NeutralCamp,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlitzObjective {
    pub kind: BlitzObjectiveKind,
    pub team: u8,
    pub anchor: Position,
    pub rotation: f32,
    pub members: [Option<u32>; 2],
    pub respawn_tick: Option<u64>,
    pub(crate) first_spawn_tick: Option<u64>,
    respawn_after: u64,
    #[serde(skip)]
    spawned_at: Option<u64>,
    last_combat_tick: [u64; 2],
    positions: [Position; 2],
    #[serde(skip)]
    template: EntityTemplate,
    member_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct BlitzTalentApplied {
    pub slot: BlitzTalentSlot,
    pub level: u8,
    pub weapon_bonus: f32,
    pub crystal_bonus: f32,
    pub hp_bonus: f32,
    pub armor_bonus: f32,
    pub shield_bonus: f32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct BlitzUnits {
    /// Stock lane units, structure tiers, and both variants of Blitz jungle units.
    pub(crate) rows: [Stats; 15],
}

fn phys(attack_speed: f32, gold_bounty: f32, xp_bounty: f32) -> Option<Physiology> {
    Some(Physiology {
        hp_regen: 0.0,
        hp_regen_growth: 0.0,
        energy_regen: 0.0,
        energy_regen_growth: 0.0,
        attack_speed,
        attack_speed_growth: 0.0,
        as_scale_weight: 1.0,
        attack_delay: 0.3,
        collision_radius: 0.6,
        sight: 10.0,
        gold_bounty,
        xp_bounty,
    })
}

fn with_phys(mut s: Stats, hp: f32, wp: f32, p: Option<Physiology>) -> Stats {
    s.growth.hp = hp;
    s.growth.weapon = wp;
    if s.physiology.is_none() {
        s.physiology = p;
    }
    s
}

impl Default for BlitzUnits {
    fn default() -> Self {
        Self {
            rows: [
                with_phys(
                    Stats::new(EntityTemplate::RangedMinion, 350.0, 10.0, 0.0, 4.5, 3.2),
                    56.0,
                    4.0,
                    phys(1.0, 35.0, 6.0),
                ),
                with_phys(
                    Stats::new(EntityTemplate::LeadMinion, 522.0, 32.0, 0.0, 2.9, 3.2),
                    272.0,
                    15.0,
                    phys(1.0, 80.0, 12.0),
                ),
                with_phys(
                    Stats::new(EntityTemplate::TankMinion, 400.0, 13.0, 0.0, 1.2, 3.2),
                    96.0,
                    3.0,
                    phys(1.0, 35.0, 6.0),
                ),
                Stats::new(EntityTemplate::Turret, 2500.0, 200.0, 100.0, 9.0, 0.0),
                Stats::new(EntityTemplate::Turret, 3000.0, 250.0, 100.0, 9.0, 0.0),
                Stats::new(EntityTemplate::Turret, 3500.0, 300.0, 100.0, 9.0, 0.0),
                Stats::new(EntityTemplate::VainTurret, 3000.0, 300.0, 100.0, 9.0, 0.0),
                Stats::new(
                    EntityTemplate::VainCrystalHome3v3,
                    10000.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                ),
                Stats::new(
                    EntityTemplate::VainCrystalAway3v3,
                    10000.0,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                ),
                jungle_stats(EntityTemplate::JungleMinionBlitzMiddleSentry),
                jungle_stats(EntityTemplate::BlitzMiddleSentry),
                jungle_stats(EntityTemplate::BlitzAllySentry),
                jungle_stats(EntityTemplate::JungleMinionTreeEnt),
                jungle_stats(EntityTemplate::NeutralJungleMinionDefaultBig),
                jungle_stats(EntityTemplate::NeutralJungleMinionDefaultSmall),
            ],
        }
    }
}

impl BlitzUnits {
    pub fn load(&mut self, data: &GameData) {
        const NAMES: [&str; 15] = [
            "RangedMinion",
            "LeadMinion",
            "TankMinion",
            "Turret",
            "Turret",
            "Turret",
            "VainTurret",
            "VainCrystal_Home_3v3",
            "VainCrystal_Away_3v3",
            "JungleMinion_Blitz_MiddleSentry",
            "JungleMinion_BlitzRevamp_MiddleSentry",
            "JungleMinion_Blitz_AllySentry",
            "JungleMinion_TreeEnt",
            "Neutral_JungleMinion_DefaultBig",
            "Neutral_JungleMinion_DefaultSmall",
        ];
        for (stats, name) in self.rows.iter_mut().zip(NAMES) {
            if let Some(unit) = data.unit(name) {
                let mut loaded = Stats::load(stats.id, unit, data);
                if let Some(fallback) = stats.physiology {
                    let mut physiology = loaded.physiology.unwrap_or(fallback);
                    if physiology.attack_speed <= 0.0 {
                        physiology.attack_speed = fallback.attack_speed;
                    }
                    loaded.physiology = Some(physiology);
                }
                *stats = loaded;
            }
        }
    }
}

fn jungle_stats(template: EntityTemplate) -> Stats {
    use EntityTemplate::*;
    let (hp, hp_growth, wp, wp_growth, armor, armor_growth, range, speed, gold, xp, sight) =
        match template {
            JungleMinionBlitzMiddleSentry | BlitzMiddleSentry => {
                (3600., 700., 100., 12., 60., 5., 5., 1.65, 125., 15., 10.)
            }
            BlitzAllySentry => (1800., 350., 120., 15., 65., 4., 5., 1.65, 125., 15., 10.),
            JungleMinionTreeEnt => (480., 90., 48., 8., 60., 5., 2.4, 1., 25., 28.5, 13.),
            NeutralJungleMinionDefaultBig => (360., 65., 36., 8., 60., 5., 2.2, 1., 70., 15., 13.),
            NeutralJungleMinionDefaultSmall => {
                (300., 60., 28., 6., 60., 5., 1.8, 1., 20., 10., 13.)
            }
            _ => unreachable!("Blitz jungle template"),
        };
    let mut stats = with_phys(
        Stats::new(template, hp, wp, armor, range, 3.2),
        hp_growth,
        wp_growth,
        phys(speed, gold, xp),
    );
    stats.growth.armor = armor_growth;
    stats.growth.shield = armor_growth;
    stats
        .physiology
        .as_mut()
        .expect("Blitz jungle physiology")
        .sight = sight;
    stats
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlitzVariant {
    #[default]
    Standard,
    Revamp,
}

impl BlitzVariant {
    pub const fn prep_ticks(self) -> u64 {
        match self {
            Self::Standard => BLITZ_PREP_TICKS,
            Self::Revamp => 10 * TICK_HZ,
        }
    }

    pub const fn duration_ticks(self) -> u64 {
        match self {
            Self::Standard => BLITZ_DURATION_TICKS,
            Self::Revamp => 150 * TICK_HZ,
        }
    }

    const fn first_wave_tick(self) -> u64 {
        match self {
            Self::Standard => BLITZ_WAVE_START,
            Self::Revamp => self.prep_ticks() + 10 * TICK_HZ,
        }
    }

    pub const fn start_level(self) -> u8 {
        match self {
            Self::Standard => BLITZ_START_LEVEL,
            Self::Revamp => 12,
        }
    }

    const fn wave_interval(self) -> u64 {
        match self {
            Self::Standard => BLITZ_WAVE_INTERVAL,
            Self::Revamp => 20 * TICK_HZ,
        }
    }

    const fn wave_units(self) -> &'static [usize] {
        match self {
            Self::Standard => &[2, 2, 1, 0],
            Self::Revamp => &[2, 2, 2, 1, 0],
        }
    }

    const fn hero_points(self) -> u8 {
        match self {
            Self::Standard => 1,
            Self::Revamp => 2,
        }
    }
}

fn blitz_objectives(variant: BlitzVariant) -> [BlitzObjective; 11] {
    use crate::maps::native_camps::NEUTRAL_TEAM;
    use BlitzObjectiveKind::*;
    use EntityTemplate::*;
    let revamp = variant == BlitzVariant::Revamp;
    let sentry_start = if revamp { 25 } else { 30 };
    let sentry_respawn = if revamp {
        45 * TICK_HZ
    } else {
        BLITZ_OBJECTIVE_RESPAWN_TICKS
    };
    [
        (
            MiddleSentry,
            NEUTRAL_TEAM,
            if revamp {
                BlitzMiddleSentry
            } else {
                JungleMinionBlitzMiddleSentry
            },
            if revamp { (0.2, 36.0) } else { (0., 23.6) },
            180.,
            None,
        ),
        (
            AllySentryLeft,
            0,
            BlitzAllySentry,
            if revamp {
                (-34.45, 20.18)
            } else {
                (-35.19, 36.034)
            },
            -90.,
            None,
        ),
        (
            AllySentryRight,
            1,
            BlitzAllySentry,
            if revamp {
                (34.45, 20.05)
            } else {
                (35.19, 35.73)
            },
            -270.,
            None,
        ),
        (
            HealCamp,
            NEUTRAL_TEAM,
            JungleMinionTreeEnt,
            (-40.915, 20.251),
            118.,
            None,
        ),
        (
            HealCamp,
            NEUTRAL_TEAM,
            JungleMinionTreeEnt,
            (-21.95, 24.),
            27.,
            None,
        ),
        (
            HealCamp,
            NEUTRAL_TEAM,
            JungleMinionTreeEnt,
            (40.586, 20.749),
            -102.,
            None,
        ),
        (
            HealCamp,
            NEUTRAL_TEAM,
            JungleMinionTreeEnt,
            (22.5, 23.5),
            -15.,
            None,
        ),
        (
            NeutralCamp,
            NEUTRAL_TEAM,
            NeutralJungleMinionDefaultBig,
            (-44.42, 31.91),
            200.,
            Some([(-1.11, 0.32), (1., -0.8)]),
        ),
        (
            NeutralCamp,
            NEUTRAL_TEAM,
            NeutralJungleMinionDefaultSmall,
            (-13.47, 37.67),
            39.,
            Some([(-0.93, 0.), (0.96, 0.)]),
        ),
        (
            NeutralCamp,
            NEUTRAL_TEAM,
            NeutralJungleMinionDefaultBig,
            (44.6, 31.6),
            162.,
            Some([(-1.11, -0.32), (1., 0.8)]),
        ),
        (
            NeutralCamp,
            NEUTRAL_TEAM,
            NeutralJungleMinionDefaultSmall,
            (14.85, 38.12),
            -40.,
            Some([(0., 0.), (-1.96, -1.38)]),
        ),
    ]
    .map(|(kind, team, template, (x, y), rotation, offsets)| {
        let anchor = Position { x, y };
        let member_count = if offsets.is_some() { 2 } else { 1 };
        let positions = offsets.unwrap_or([(0., 0.); 2]).map(|(x, y)| Position {
            x: anchor.x + x,
            y: anchor.y + y,
        });
        let (initial, respawn_after) = match kind {
            HealCamp => (
                if revamp {
                    None
                } else {
                    Some(BLITZ_CAMP_START / TICK_HZ)
                },
                45 * TICK_HZ,
            ),
            NeutralCamp => (
                if revamp {
                    None
                } else {
                    Some(BLITZ_CAMP_START / TICK_HZ)
                },
                50 * TICK_HZ,
            ),
            _ => (Some(sentry_start), sentry_respawn),
        };
        let first_spawn_tick = initial.map(|seconds| seconds * TICK_HZ);
        BlitzObjective {
            kind,
            team,
            anchor,
            rotation,
            members: [None; 2],
            first_spawn_tick,
            respawn_tick: first_spawn_tick,
            spawned_at: None,
            respawn_after,
            last_combat_tick: [0; 2],
            positions,
            template,
            member_count,
        }
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct BlitzState {
    pub units: BlitzUnits,
    pub variant: BlitzVariant,
    pub remaining_ticks: u64,
    pub team_points: [u32; 2],
    pub player_points: [u32; 6],
    pub target_points: u32,
    pub sudden_death: bool,
    pub objectives: [BlitzObjective; 11],
    pub talents: [Option<BlitzTalentApplied>; 6],
    #[serde(skip_serializing_if = "Option::is_none")]
    surrender_winner: Option<u8>,
    #[serde(skip_serializing_if = "no_spawn_speed_deadlines")]
    spawn_speed_until: [u64; 6],
    #[serde(skip_serializing_if = "no_spawn_speed_deadlines")]
    spawn_recharge_until: [u64; 6],
    #[serde(skip_serializing_if = "no_match_start_grants")]
    match_start_speed_granted: [bool; 6],
    travel_stacks: [u8; 6],
    travel_ready_at: [u64; 6],
}

fn no_spawn_speed_deadlines(deadlines: &[u64; 6]) -> bool {
    *deadlines == [0; 6]
}

fn no_match_start_grants(flags: &[bool; 6]) -> bool {
    *flags == [false; 6]
}

impl BlitzState {
    fn new(units: BlitzUnits, variant: BlitzVariant) -> Self {
        Self {
            units,
            variant,
            remaining_ticks: variant.duration_ticks(),
            team_points: [0, 0],
            player_points: [0; 6],
            target_points: BLITZ_TARGET_POINTS,
            sudden_death: false,
            objectives: blitz_objectives(variant),
            talents: [None; 6],
            surrender_winner: None,
            spawn_speed_until: [0; 6],
            spawn_recharge_until: [0; 6],
            match_start_speed_granted: [false; 6],
            travel_stacks: [u8::from(variant == BlitzVariant::Standard); 6],
            travel_ready_at: [0; 6],
        }
    }

    pub fn remaining_seconds(&self) -> f32 {
        self.remaining_ticks as f32 / TICK_HZ as f32
    }
}

pub(crate) fn respawn_ticks(variant: BlitzVariant) -> u64 {
    match variant {
        BlitzVariant::Standard => 12 * TICK_HZ,
        BlitzVariant::Revamp => 4 * TICK_HZ,
    }
}

impl Room<'_> {
    /// Activate Standard 3v3 Blitz after team assignment.
    pub fn use_blitz(&mut self) -> Result<(), String> {
        self.use_blitz_variant(BlitzVariant::Standard)
    }

    pub fn use_blitz_variant(&mut self, variant: BlitzVariant) -> Result<(), String> {
        if self.tick != 0 {
            return Err("Blitz requires an unstarted world".into());
        }
        if let Some(state) = self.blitz_state() {
            return if state.variant == variant {
                Ok(())
            } else {
                Err("Blitz variant already selected".into())
            };
        }
        let mut starts = [Position::default(); 6];
        let mut counts = [0usize; 2];
        for hero in self.entities.iter().filter(|e| e.kind == Kind::Hero) {
            let t = usize::from(hero.team);
            let &(x, z) = crate::maps::aral::PADS[t]
                .get(counts[t])
                .ok_or("Blitz requires three seats on each team")?;
            let spot = starts
                .get_mut((hero.id - 1) as usize)
                .ok_or("Blitz requires six roster seats")?;
            *spot = Position { x, y: z };
            counts[t] += 1;
        }
        if counts != [3, 3] {
            return Err("Blitz requires three seats on each team".into());
        }
        self.layout = Layout::Blitz {
            hero_starts: starts,
            variant,
        };
        self.entities.retain(|actor| actor.kind == Kind::Hero);
        let units = BlitzUnits::default();
        for idx in 0..self.entities.len() {
            let (id, team, kind) = {
                let hero = &self.entities[idx];
                (hero.id, hero.team, hero.kind)
            };
            let home = self.state.layout.home(id, team, kind);
            self.entities.set_position(idx, home);
            {
                let mut prog = self.entities.progression(idx);
                prog.level = variant.start_level();
                prog.skill_points = variant.start_level();
                prog.gold = BLITZ_START_GOLD;
                self.entities.set_progression(idx, prog);
            }
            self.entities.apply_growth(idx, variant.start_level() - 1);
            self.state.scores[(id - 1) as usize]
                .gold_income
                .starting_balance = BLITZ_START_GOLD;
        }
        for team in 0..2 {
            let first = FIRST_STATIC_ACTOR + u32::from(team) * 8;
            self.next_id = first + 1;
            self.spawn_with_stats(
                team,
                Kind::Crystal,
                units.rows[7 + usize::from(team)],
                self.layout.objective(team),
                false,
            );
            for (slot, row_idx, x, z) in BLITZ_TOWERS {
                self.next_id = first + u32::from(slot);
                self.spawn_with_stats(
                    team,
                    Kind::Tower,
                    units.rows[row_idx],
                    point(team, x, z),
                    false,
                );
            }
        }
        self.next_id = FIRST_DYNAMIC_ACTOR;
        self.state.blitz = Some(Box::new(BlitzState::new(units, variant)));
        Ok(())
    }

    pub fn blitz_state(&self) -> Option<&BlitzState> {
        self.state.blitz.as_deref()
    }

    /// Keep a Standard Blitz world live while its host delivers a passed ballot's
    /// final combat window. Score and death still update, but the result is locked.
    pub fn begin_blitz_surrender(&mut self, winner: u8) -> bool {
        if winner > 1 || self.winner.is_some() {
            return false;
        }
        let Some(blitz) = self.state.blitz.as_mut().filter(|blitz| {
            blitz.variant == BlitzVariant::Standard && blitz.surrender_winner.is_none()
        }) else {
            return false;
        };
        blitz.surrender_winner = Some(winner);
        true
    }

    pub fn pending_blitz_surrender(&self) -> Option<u8> {
        self.blitz_state()?.surrender_winner
    }

    pub fn finish_blitz_surrender(&mut self) {
        if let Some(winner) = self
            .state
            .blitz
            .as_mut()
            .and_then(|state| state.surrender_winner.take())
        {
            self.winner = Some(winner);
        }
    }

    pub fn blitz_spawn_rotation(&self, id: u32) -> Option<f32> {
        self.blitz_state()?
            .objectives
            .iter()
            .find(|camp| camp.members.contains(&Some(id)))
            .map(|camp| camp.rotation)
    }

    /// The Revealed buff at camp birth grants brush sight independently of normal sight.
    pub fn blitz_camp_spawn_revealed(&self, actor: u32) -> bool {
        self.blitz_state().is_some_and(|blitz| {
            blitz.objectives.iter().any(|camp| {
                camp.members.contains(&Some(actor))
                    && camp
                        .spawned_at
                        .is_some_and(|start| self.tick < start + crate::ATTACK_REVEAL_TICKS)
            })
        })
    }

    pub fn blitz_structure_slot(&self, actor: u32) -> Option<u8> {
        if !matches!(self.layout, Layout::Blitz { .. }) {
            return None;
        }
        let slot = actor.checked_sub(FIRST_STATIC_ACTOR)?;
        let kind = self.entities[self.index(actor)?].kind;
        (slot < 16 && matches!(kind, Kind::Crystal | Kind::Tower)).then_some(slot as u8)
    }

    pub(crate) fn is_blitz_outer_tower(&self, actor_idx: usize) -> bool {
        let actor = &self.entities[actor_idx];
        actor.kind == Kind::Tower
            && matches!(self.layout, Layout::Blitz { .. })
            && self.entities.position(actor_idx) == point(actor.team, 17.06, 1.93)
    }

    pub(crate) fn install_blitz_units(&mut self, data: &GameData) {
        if let Some(blitz) = &mut self.state.blitz {
            blitz.units.load(data);
        }
        let Some(units) = self.state.blitz.as_ref().map(|b| b.units) else {
            return;
        };
        for entity in 0..self.entities.len() {
            let id = self.entities[entity].id;
            if let Some(slot) = self.blitz_structure_slot(id) {
                let team = usize::from(self.entities[entity].team);
                let replacement = match slot % 8 {
                    1 => units.rows[7 + team],
                    3 | 4 => units.rows[6],
                    5 => units.rows[5],
                    6 => units.rows[4],
                    7 => units.rows[3],
                    _ => continue,
                };
                {
                    let target = &mut self.entities[entity];
                    target.type_id = replacement.id;
                    target.stats = replacement;
                }
                let mut vitals = self.entities.vitals(entity);
                vitals.max_hp = replacement.hp;
                vitals.hp = replacement.hp;
                self.entities.set_vitals(entity, vitals);
            }
        }
    }

    /// Equips and applies a Blitz talent for a hero seat, reverting any prior talent modifiers.
    pub fn equip_blitz_talent(
        &mut self,
        actor: u32,
        slot: BlitzTalentSlot,
        level: u8,
        data: Option<&GameData>,
    ) -> Result<(), &'static str> {
        if !matches!(self.layout, Layout::Blitz { .. }) {
            return Err("Blitz talent requires Blitz mode");
        }
        let i = self.index(actor).ok_or("unknown actor")?;
        let seat = (actor.checked_sub(1).ok_or("invalid hero actor")?) as usize;
        if seat >= 6 || self.entities[i].kind != Kind::Hero {
            return Err("not a hero");
        }
        if slot == BlitzTalentSlot::NoTalent && level != 0 {
            return Err("NoTalent requires level zero");
        }
        if slot != BlitzTalentSlot::NoTalent && level == 0 {
            return Err("equipped talent requires non-zero level");
        }
        // Revert any previous Blitz generic modifiers cleanly.
        let prev = self
            .state
            .blitz
            .as_mut()
            .and_then(|b| b.talents[seat].take());
        if let Some(old) = prev {
            *self.entities.bonus_hp_mut(i) = (self.entities.bonus_hp(i) - old.hp_bonus).max(0.0);
            {
                let h = &mut self.entities[i];
                h.stats.weapon = (h.stats.weapon - old.weapon_bonus).max(0.0);
                h.item_stats.crystal = (h.item_stats.crystal - old.crystal_bonus).max(0.0);
                h.stats.armor = (h.stats.armor - old.armor_bonus).max(0.0);
                h.stats.shield = (h.stats.shield - old.shield_bonus).max(0.0);
            }
            let mut vitals = self.entities.vitals(i);
            vitals.max_hp = (vitals.max_hp - old.hp_bonus).max(1.0);
            vitals.hp = vitals.hp.min(vitals.max_hp);
            self.entities.set_vitals(i, vitals);
        }
        // Clear any modeled or HeroKit talent state first, then re-apply if the active slot resolves.
        self.entities.set_long_shot(i, None);
        self.entities.set_mobile_bulwark(i, None);
        self.entities.set_speed_loader(i, None);
        if let Some(k) = self.entities.hero_kit_mut(i) {
            k.talent = None;
        }
        if slot == BlitzTalentSlot::NoTalent {
            return Ok(());
        }
        let mut applied_real_talent = false;
        if let Some(d) = data
            && let Some(nz) = std::num::NonZeroU8::new(level)
        {
            let type_id = self.entities[i].type_id;
            if let Some(name) = Self::hero_talent_id(type_id, slot as u8, Some(d)) {
                applied_real_talent = self.set_named_talent(actor, Some((name, nz)), d).is_ok();
            }
        }
        if applied_real_talent {
            return Ok(());
        }
        let lvl = f32::from(level);
        let applied = match slot {
            BlitzTalentSlot::Slot0 => BlitzTalentApplied {
                slot,
                level,
                weapon_bonus: 3.0 * lvl,
                crystal_bonus: 2.0 * lvl,
                hp_bonus: 15.0 * lvl,
                armor_bonus: 0.0,
                shield_bonus: 0.0,
            },
            BlitzTalentSlot::Slot1 => BlitzTalentApplied {
                slot,
                level,
                weapon_bonus: 1.5 * lvl,
                crystal_bonus: 3.5 * lvl,
                hp_bonus: 25.0 * lvl,
                armor_bonus: 1.5 * lvl,
                shield_bonus: 1.5 * lvl,
            },
            BlitzTalentSlot::Slot2 => BlitzTalentApplied {
                slot,
                level,
                weapon_bonus: 2.0 * lvl,
                crystal_bonus: 5.0 * lvl,
                hp_bonus: 20.0 * lvl,
                armor_bonus: 1.0 * lvl,
                shield_bonus: 1.0 * lvl,
            },
            BlitzTalentSlot::NoTalent => unreachable!(),
        };
        *self.entities.bonus_hp_mut(i) += applied.hp_bonus;
        {
            let h = &mut self.entities[i];
            h.stats.weapon += applied.weapon_bonus;
            h.item_stats.crystal += applied.crystal_bonus;
            h.stats.armor += applied.armor_bonus;
            h.stats.shield += applied.shield_bonus;
        }
        let mut vitals = self.entities.vitals(i);
        vitals.max_hp += applied.hp_bonus;
        if vitals.hp > 0.0 {
            vitals.hp = (vitals.hp + applied.hp_bonus).min(vitals.max_hp);
        }
        self.entities.set_vitals(i, vitals);
        if let Some(blitz) = &mut self.state.blitz {
            blitz.talents[seat] = Some(applied);
        }
        Ok(())
    }

    pub fn blitz_prep_active(&self) -> bool {
        self.blitz_prep_remaining_ticks() > 0
    }

    pub fn blitz_prep_remaining_ticks(&self) -> u64 {
        self.blitz_state().map_or(0, |state| {
            state.variant.prep_ticks().saturating_sub(self.tick)
        })
    }

    pub fn blitz_spawn_speed_remaining_ticks(&self, actor: u32) -> u64 {
        actor
            .checked_sub(1)
            .and_then(|seat| self.blitz_state()?.spawn_speed_until.get(seat as usize))
            .map_or(0, |until| until.saturating_sub(self.tick))
    }

    pub(crate) fn blitz_travel_stacks(&self, actor: u32) -> u8 {
        actor
            .checked_sub(1)
            .and_then(|seat| self.blitz_state()?.travel_stacks.get(seat as usize))
            .copied()
            .unwrap_or(0)
    }

    pub fn blitz_travel_speed(&self, actor: u32) -> f32 {
        f32::from(self.blitz_travel_stacks(actor)) * TRAVEL_STACK_SPEED
    }

    pub(crate) fn blitz_spawn_stage_speed(&self, actor: u32) -> f32 {
        let match_start = BLITZ_STAGE_INITIAL_SPEED
            * self.blitz_spawn_speed_remaining_ticks(actor) as f32
            / BLITZ_STAGE_SPEED_DURATION_TICKS as f32;
        let recharge = BLITZ_STAGE_RECHARGE_SPEED
            * self.blitz_spawn_recharge_remaining_ticks(actor) as f32
            / BLITZ_STAGE_RECHARGE_DURATION_TICKS as f32;
        match_start.max(recharge)
    }

    pub(crate) fn interrupt_blitz_travel(&mut self, seat: usize, events: &mut Vec<Event>) {
        let tick = self.tick;
        let Some(state) = self
            .state
            .blitz
            .as_mut()
            .filter(|b| b.variant == BlitzVariant::Standard)
        else {
            return;
        };
        let Some(stacks) = state.travel_stacks.get_mut(seat) else {
            return;
        };
        state.travel_ready_at[seat] = tick + TRAVEL_RECOVERY_DELAY;
        if *stacks > 0 {
            let actor = self.entities[seat].id;
            let delta = -f32::from(*stacks) * TRAVEL_STACK_SPEED;
            *stacks = 0;
            events.push(ProgressionEvent::TravelSpeedChanged { id: actor, delta }.into());
            self.emit_sim_buff_removed(actor, crate::SimBuffKind::TravelSpeed, false, events);
        }
    }

    /// Cancels opening Homeguard (`SpawnStageMatchStartSpeedBoost`, `def=254`) immediately
    /// upon entering combat (dealing or taking combat damage), matching official Blitz captures.
    pub(crate) fn interrupt_blitz_spawn_speed(&mut self, seat: usize, events: &mut Vec<Event>) {
        let tick = self.tick;
        let Some(state) = self.state.blitz.as_mut() else {
            return;
        };
        let Some(until) = state.spawn_speed_until.get_mut(seat) else {
            return;
        };
        if *until > tick {
            *until = 0;
            let actor = self.entities[seat].id;
            self.emit_sim_buff_removed(
                actor,
                crate::SimBuffKind::SpawnStageMatchStartSpeedBoost,
                false,
                events,
            );
        }
    }

    fn advance_blitz_travel(&mut self, events: &mut Vec<Event>) {
        let tick = self.tick;
        if tick % TICK_HZ != TICK_HZ / 2 {
            return;
        }
        let mut updates = Vec::new();
        {
            let Some(state) = self
                .state
                .blitz
                .as_mut()
                .filter(|b| b.variant == BlitzVariant::Standard)
            else {
                return;
            };
            for (seat, stacks) in state.travel_stacks.iter_mut().enumerate() {
                if *stacks < TRAVEL_MAX_STACKS
                    && tick >= state.travel_ready_at[seat]
                    && self.entities.hp(seat) > 0.
                {
                    *stacks += 1;
                    updates.push((self.entities[seat].id, u32::from(*stacks)));
                }
            }
        }
        for (actor, stacks) in updates {
            events.push(
                ProgressionEvent::TravelSpeedChanged {
                    id: actor,
                    delta: TRAVEL_STACK_SPEED,
                }
                .into(),
            );
            self.emit_sim_buff_applied(
                crate::ActiveSimBuff {
                    instance: crate::ecs::world::sim_buff_instance(
                        actor,
                        crate::SimBuffKind::TravelSpeed,
                    ),
                    target: actor,
                    source: actor,
                    kind: crate::SimBuffKind::TravelSpeed,
                    remaining_seconds: -1.0,
                    stacks,
                },
                events,
            );
        }
    }

    pub fn blitz_spawn_recharge_remaining_ticks(&self, actor: u32) -> u64 {
        actor
            .checked_sub(1)
            .and_then(|seat| self.blitz_state()?.spawn_recharge_until.get(seat as usize))
            .map_or(0, |until| until.saturating_sub(self.tick))
    }

    pub(crate) fn advance_blitz(&mut self, events: &mut Vec<Event>) {
        if !matches!(self.layout, Layout::Blitz { .. }) {
            return;
        }
        self.advance_blitz_travel(events);
        self.advance_blitz_timer(events);
        if self.state.winner.is_some() {
            return;
        }
        self.refresh_blitz_spawn_speed(events);
        self.spawn_blitz_wave(events);
        self.advance_blitz_objectives(events);
    }

    fn refresh_blitz_spawn_speed(&mut self, events: &mut Vec<Event>) {
        if self.blitz_prep_active()
            || !self
                .blitz_state()
                .is_some_and(|blitz| blitz.variant == BlitzVariant::Standard)
        {
            return;
        }
        let tick = self.tick;
        let is_unlock = tick == BLITZ_PREP_TICKS;
        if !is_unlock && !tick.is_multiple_of(BLITZ_STAGE_SPEED_PULSE_TICKS) {
            return;
        }
        let mut applied = Vec::new();
        for slot in 0..self.entities.len().min(6) {
            let hero = self.entities.view(slot);
            if hero.kind == Kind::Hero
                && hero.hp() > 0.
                && self.in_spawn_stage(hero.team, hero.position())
            {
                let actor_id = hero.id;
                let blitz = self.state.blitz.as_mut().unwrap();
                if is_unlock && !blitz.match_start_speed_granted[slot] {
                    blitz.match_start_speed_granted[slot] = true;
                    blitz.spawn_speed_until[slot] = tick + BLITZ_STAGE_SPEED_DURATION_TICKS;
                    applied.push(crate::ActiveSimBuff {
                        instance: crate::ecs::world::sim_buff_instance(
                            actor_id,
                            crate::SimBuffKind::SpawnStageMatchStartSpeedBoost,
                        ),
                        target: actor_id,
                        source: actor_id,
                        kind: crate::SimBuffKind::SpawnStageMatchStartSpeedBoost,
                        remaining_seconds: BLITZ_STAGE_SPEED_DURATION_TICKS as f32 / TICK_HZ as f32,
                        stacks: 1,
                    });
                }
                blitz.spawn_recharge_until[slot] = tick + BLITZ_STAGE_RECHARGE_DURATION_TICKS;
                applied.push(crate::ActiveSimBuff {
                    instance: crate::ecs::world::sim_buff_instance(
                        actor_id,
                        crate::SimBuffKind::SpawnStageRechargeAndSpeed,
                    ),
                    target: actor_id,
                    source: actor_id,
                    kind: crate::SimBuffKind::SpawnStageRechargeAndSpeed,
                    remaining_seconds: BLITZ_STAGE_RECHARGE_DURATION_TICKS as f32 / TICK_HZ as f32,
                    stacks: 1,
                });
            }
        }
        for buff in applied {
            self.emit_sim_buff_applied(buff, events);
        }
    }

    fn advance_blitz_timer(&mut self, events: &mut Vec<Event>) {
        let tick = self.state.tick;
        let Some(blitz) = &mut self.state.blitz else {
            return;
        };
        let prep = blitz.variant.prep_ticks();
        if tick < prep {
            return;
        }
        if tick == prep {
            events.push(ObjectiveEvent::BlitzPrepEnded.into());
            return;
        }
        if blitz.remaining_ticks == 0 {
            return;
        }
        blitz.remaining_ticks -= 1;
        if blitz.remaining_ticks == 0 && blitz.surrender_winner.is_none() {
            let [a, b] = blitz.team_points;
            if a != b {
                let winner = u8::from(b > a);
                self.state.winner = Some(winner);
                events.push(LifecycleEvent::End { winner }.into());
            } else if !blitz.sudden_death {
                blitz.sudden_death = true;
                events.push(ObjectiveEvent::BlitzSuddenDeath.into());
            }
        }
    }

    fn spawn_blitz_wave(&mut self, events: &mut Vec<Event>) {
        let Some(blitz) = self.state.blitz.as_ref() else {
            return;
        };
        let first_wave = blitz.variant.first_wave_tick();
        let Some(elapsed) = self.tick.checked_sub(first_wave) else {
            return;
        };
        let offset = elapsed % blitz.variant.wave_interval();
        if !offset.is_multiple_of(TICK_HZ) {
            return;
        }
        let Some(&slot) = blitz.variant.wave_units().get((offset / TICK_HZ) as usize) else {
            return;
        };
        let stats = blitz.units.rows[slot];
        for team in 0..2 {
            self.spawn_lane_minion(team, stats, self.layout.wave(team, 0), events);
        }
    }

    fn advance_blitz_objectives(&mut self, events: &mut Vec<Event>) {
        let tick = self.state.tick;
        let Some(mut blitz) = self.state.blitz.take() else {
            return;
        };
        let level = (1 + tick / (60 * TICK_HZ)).min(12) as u8;
        for camp in &mut blitz.objectives {
            let grow_in_place = blitz.variant == BlitzVariant::Standard
                && matches!(
                    camp.kind,
                    BlitzObjectiveKind::MiddleSentry
                        | BlitzObjectiveKind::AllySentryLeft
                        | BlitzObjectiveKind::AllySentryRight
                );
            for (index, member) in camp.members.into_iter().enumerate() {
                if let Some(id) = member {
                    // Standard sentries observed with the same actor ID gain health
                    // tiers in play. Use the existing spawn-level cadence until
                    // the native transition clock can be established.
                    if grow_in_place
                        && let Some(actor) = self.index(id)
                        && self.entities.hp(actor) > 0.0
                    {
                        let levels = level.saturating_sub(self.entities.level(actor));
                        if levels != 0 {
                            self.entities.apply_growth(actor, levels);
                            self.entities.set_level(actor, level);
                        }
                    }
                    self.leash_neutral_unit(
                        id,
                        camp.positions[index],
                        &mut camp.last_combat_tick[index],
                    );
                }
            }
            if camp.respawn_tick.is_some_and(|due| tick >= due) {
                camp.respawn_tick = None;
                camp.spawned_at = Some(tick);
                let extra = f32::from(level - 1);
                let mut stats = *blitz
                    .units
                    .rows
                    .iter()
                    .find(|row| row.id == camp.template.as_raw())
                    .expect("Blitz camp unit stats");
                stats.hp += stats.growth.hp * extra;
                stats.weapon += stats.growth.weapon * extra;
                stats.armor += stats.growth.armor * extra;
                stats.shield += stats.growth.shield * extra;
                for index in 0..camp.member_count {
                    let id = self.spawn_with_stats(
                        camp.team,
                        Kind::Neutral,
                        stats,
                        camp.positions[index],
                        false,
                    );
                    self.entities.set_level(self.entities.len() - 1, level);
                    camp.members[index] = Some(id);
                    camp.last_combat_tick[index] = tick;
                    events.push(LifecycleEvent::Spawn { id }.into());
                }
            }
        }
        self.state.blitz = Some(blitz);
    }

    pub(crate) fn award_blitz_points(
        &mut self,
        team: u8,
        points: u8,
        source: u32,
        target: u32,
        events: &mut Vec<Event>,
    ) {
        if team >= 2 || points == 0 || self.state.blitz.is_none() {
            return;
        }
        let player = self.index(source).filter(|&idx| {
            let e = &self.entities[idx];
            (1..=6).contains(&source) && e.kind == Kind::Hero && e.team == team
        });
        let Some(blitz) = &mut self.state.blitz else {
            return;
        };
        if let Some(index) = player {
            let earned = &mut blitz.player_points[(source - 1) as usize];
            *earned += u32::from(points);
            self.entities.set_mode_score(index, *earned);
        }
        blitz.team_points[usize::from(team)] += u32::from(points);
        let total = blitz.team_points[usize::from(team)];
        let target_points = blitz.target_points;
        let sudden_death = blitz.sudden_death;
        let [a, b] = blitz.team_points;
        events.push(
            ObjectiveEvent::BlitzPoints {
                team,
                points,
                source,
                target,
                total,
            }
            .into(),
        );
        if blitz.surrender_winner.is_none()
            && (total >= target_points || (sudden_death && a != b))
            && self.state.winner.is_none()
        {
            self.state.winner = Some(team);
            events.push(LifecycleEvent::End { winner: team }.into());
        }
    }

    /// Applies Blitz point scoring and objective respawn scheduling upon entity lethal defeat.
    pub(crate) fn on_blitz_lethal(
        &mut self,
        victim_idx: usize,
        killer_id: u32,
        killer_team: u8,
        events: &mut Vec<Event>,
    ) -> bool {
        if !matches!(self.layout, Layout::Blitz { .. }) {
            return false;
        }
        let v = &self.entities[victim_idx];
        let v_id = v.id;
        let v_kind = v.kind;
        let v_team = v.team;
        let bounty = v
            .stats
            .physiology
            .map_or((0, 0.0), |p| (p.gold_bounty as u32, p.xp_bounty));
        if v_kind == Kind::Hero && killer_team < 2 && killer_team != v_team {
            let points = self
                .blitz_state()
                .expect("Blitz state")
                .variant
                .hero_points();
            self.award_blitz_points(killer_team, points, killer_id, v_id, events);
            return false;
        }
        if v_kind == Kind::Tower && killer_team < 2 && killer_team != v_team {
            self.award_blitz_points(killer_team, 3, killer_id, v_id, events);
            return false;
        }
        let tick = self.state.tick;
        let Some(blitz) = &mut self.state.blitz else {
            return false;
        };
        let Some((camp, member)) = blitz.objectives.iter_mut().find_map(|camp| {
            camp.members
                .iter()
                .position(|&id| id == Some(v_id))
                .map(|member| (camp, member))
        }) else {
            return false;
        };
        camp.members[member] = None;
        if camp.members.iter().all(Option::is_none) {
            camp.respawn_tick = Some(tick + camp.respawn_after);
        }
        if matches!(
            camp.kind,
            BlitzObjectiveKind::HealCamp | BlitzObjectiveKind::NeutralCamp
        ) {
            return false;
        }
        if killer_team < 2 && killer_team != v_team {
            // Award +3 points and objective bounty to killer team heroes.
            if bounty.0 > 0 {
                let per_hero = bounty.0 / 3;
                for seat in 0..self.entities.len().min(6) {
                    if self.entities[seat].kind == Kind::Hero
                        && self.entities[seat].team == killer_team
                    {
                        let cur_gold = self.entities.gold(seat);
                        self.entities.set_gold(seat, cur_gold + per_hero);
                        let hid = self.entities[seat].id;
                        self.state.scores[(hid - 1) as usize]
                            .gold_income
                            .lane_proximity_awards += u64::from(per_hero);
                        events.push(
                            ProgressionEvent::GoldAward {
                                id: hid,
                                amount: per_hero,
                                reward: crate::RewardSource::Bounty,
                            }
                            .into(),
                        );
                    }
                }
            }
            if let Some(index) = self.index(killer_id)
                && self.entities[index].kind == Kind::Hero
                && self.entities[index].team == killer_team
            {
                self.award_xp(index, bounty.1, events);
            }
            self.award_blitz_points(killer_team, 3, killer_id, v_id, events);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{LifecycleEvent, ObjectiveEvent};

    use super::*;

    use crate::BasicItem;
    use crate::World;
    use crate::ecs::score::DamageSchool;
    fn blitz_world() -> World {
        let mut w = World::new(21, 6);
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.use_blitz().unwrap();
        w
    }

    #[test]
    fn standard_lane_march_uses_witnessed_mirrored_approach() {
        let goal = Position { x: 76.12, y: 19.9 };
        for team in [0, 1] {
            let side: f32 = if team == 0 { 1. } else { -1. };
            let at = |x, y| Position { x: side * x, y };
            assert_eq!(
                standard_lane_march_goal(team, blitz_lane_spawn_position(team), goal),
                at(-64.13, 10.62)
            );
            assert_eq!(
                standard_lane_march_goal(team, at(-65.713, 11.1314), goal),
                at(-57.27, 7.08)
            );
            assert_eq!(
                standard_lane_march_goal(team, at(-66.2, 11.3), goal),
                at(-64.13, 10.62)
            );
            assert_eq!(
                standard_lane_march_goal(team, at(-10.82, 5.53), goal),
                at(-3.13, 4.47)
            );
            assert_eq!(
                standard_lane_march_goal(team, at(-3.16, 4.47), goal),
                at(4.60, 4.48)
            );
            let beyond_approach = at(4.61, 4.48);
            assert_eq!(
                standard_lane_march_goal(team, beyond_approach, goal),
                crate::maps::aral::march_goal(team, beyond_approach, goal)
            );
        }
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        let tank = world.blitz_state().unwrap().units.rows[2];
        for team in [0, 1] {
            world.spawn_lane_minion(team, tank, blitz_lane_spawn_position(team), &mut Vec::new());
            let minion = world.entities.len() - 1;
            let x = if team == 0 { -64.13 } else { 64.13 };
            assert_eq!(world.entities.order(minion), world.decide(minion));
            assert_eq!(
                world.decide(minion),
                crate::Command::MoveTo(Position { x, y: 10.62 })
            );
        }
    }

    #[test]
    fn first_blitz_lane_pair_declares_its_origin_then_advances_and_turns_together() {
        let mut world = blitz_world();
        world.tick = BLITZ_WAVE_START - 1;
        world.step();
        let pair: Vec<_> = world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.kind == Kind::Minion).then_some((i, e.team)))
            .collect();
        assert_eq!(pair.len(), 2);
        for &(i, team) in &pair {
            assert_eq!(world.entities.position(i), blitz_lane_spawn_position(team));
            assert!(world.entities.movement_step(i, world.tick).is_some());
        }
        world.step();
        let mut turns = Vec::new();
        for _ in 0..2 * TICK_HZ {
            for &(i, team) in &pair {
                let position = world.entities.position(i);
                assert_ne!(position, blitz_lane_spawn_position(team));
                let goal = world.entities.order(i);
                let first = standard_lane_march_goal(
                    team,
                    blitz_lane_spawn_position(team),
                    world.layout.objective(1 - team),
                );
                if goal != crate::Command::MoveTo(first)
                    && !turns.iter().any(|&(actor, _)| actor == i)
                {
                    let origin = world.entities.view(i).walk_origin(world.tick).unwrap();
                    assert!(origin.dist(first) > 1.6 && origin.dist(first) <= 2.);
                    assert!(world.tick.is_multiple_of(TICK_HZ / 10));
                    turns.push((i, world.tick));
                }
            }
            world.step();
        }
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].1, turns[1].1);
    }

    #[test]
    fn second_lane_leg_tracks_native_poses_and_keeps_the_announced_destination() {
        let mut world = blitz_world();
        world
            .install_map_data(halcyon_data::GameData::builtin())
            .unwrap();
        world.tick = BLITZ_WAVE_START - 1;
        world.step();
        let pair: Vec<_> = world
            .entities
            .iter_views()
            .enumerate()
            .filter(|(_, actor)| actor.kind == Kind::Minion)
            .map(|(i, actor)| (i, actor.team as usize))
            .collect();
        assert_eq!(pair.len(), 2);
        // Start both units at the paired 042E origins of the second leg.
        // Compare where each outgoing bearing crosses |x|=60, before either
        // can hand off the next waypoint on a different simulation tick.
        for &(i, team) in &pair {
            world.entities.set_position(
                i,
                Position {
                    x: if team == 0 { -65.713 } else { 65.713 },
                    y: 11.1314,
                },
            );
        }
        let observed = [(-58.8944_f32, 7.6382_f32), (58.7677, 7.7987)];
        let mut measured = [false; 2];
        for _ in 0..5 * TICK_HZ {
            world.step();
            for &(i, team) in &pair {
                let actor = world.entities.view(i);
                let Some(from) = actor.walk_origin(world.tick) else {
                    continue;
                };
                let pos = actor.position();
                let (last_x, last_z) = observed[team];
                let direction = last_x.signum();
                let x = direction * 60.;
                let z = last_z + (x - last_x) * (7.08 - last_z) / (direction * 57.27 - last_x);
                if from.x.abs() > x.abs() && pos.x.abs() <= x.abs() {
                    let actual = from.y + (pos.y - from.y) * (x - from.x) / (pos.x - from.x);
                    assert!((actual - z).abs() < 0.001, "team {team}: {actual}");
                    measured[team] = true;
                }
                if from.x.abs() < 65. && pos.x.abs() > 60. {
                    let (destination, following) = actor.lane_step().unwrap();
                    assert!(following.is_none());
                    assert_eq!((destination.x.abs(), destination.y), (57.27, 7.08));
                }
            }
        }
        assert_eq!(measured, [true, true]);
    }

    #[test]
    fn red_fourth_leg_spends_the_same_distance_as_its_straight_blue_peer() {
        use crate::ecs::components::{ActorNavigation, LaneStep, WalkStep};
        let start = Position {
            x: 51.1701,
            y: 6.3507,
        };
        let goal = Position { x: 41.85, y: 5.04 };
        let mut nav = ActorNavigation {
            walked: Some(WalkStep {
                tick: 0,
                route: LaneStep(Some((Position { x: 49.54, y: 6.04 }, None))),
                goal: Position { x: 49.54, y: 6.04 },
                origin: start,
                position: start,
            }),
            ..Default::default()
        };
        let distance = Position {
            x: -51.2705,
            y: 6.3357,
        }
        .dist(Position {
            x: -43.6174,
            y: 5.2831,
        });
        let end = advance_lane_march(1, &mut nav, start, goal, distance);
        assert!(
            end.dist(Position {
                x: 43.531,
                y: 5.2359
            }) < 0.001
        );
        assert!(nav.lane_turn.is_none());
    }

    #[test]
    fn tank_approaches_the_near_edge_of_a_hero_from_either_side() {
        let mut world = blitz_world();
        let tank = world.blitz_state().unwrap().units.rows[2];
        for sign in [1., -1.] {
            let hero = 0;
            world
                .entities
                .set_position(hero, Position { x: -sign, y: 1. });
            world.spawn_lane_minion(
                1,
                tank,
                Position {
                    x: sign * 1.5,
                    y: 5.5,
                },
                &mut Vec::new(),
            );
            let source = world.entities.len() - 1;
            assert_eq!(
                world.blitz_lane_contact_goal(source, hero),
                LaneContact::Cell(Position {
                    x: sign * 0.5,
                    y: 2.5
                })
            );
        }
    }

    #[test]
    fn tank_repeating_from_one_cell_uses_its_ordinary_swing_preparation() {
        let mut world = blitz_world();
        world.tick = 600;
        let tank = world.blitz_state().unwrap().units.rows[2];
        let target = world.entities[0].id;
        world.entities.set_position(0, Position { x: -3., y: 4.5 });
        world.spawn_lane_minion(1, tank, Position { x: -1.5, y: 5.5 }, &mut Vec::new());
        let source = world.entities.len() - 1;
        world.order(source, crate::Command::Attack(target)).unwrap();
        world.step();
        let first = world.entities.combat_clock(source).winding.unwrap();
        assert_eq!(first, (world.tick + TICK_HZ / 5, target));
        while world.tick < first.0 {
            world.step();
        }
        let ready = world.entities.combat_clock(source).next_attack;
        while world.tick < ready {
            world.step();
        }
        let repeat = world.entities.combat_clock(source).winding.unwrap();
        assert_eq!(
            repeat,
            (ready + crate::ecs::world::BASIC_ATTACK_WINDUP_TICKS, target)
        );
        while world.tick < repeat.0 {
            world.step();
        }
        world
            .entities
            .set_position(source, Position { x: -1.5, y: 3.5 });
        let ready = world.entities.combat_clock(source).next_attack;
        while world.tick < ready {
            world.step();
        }
        assert_eq!(
            world.entities.combat_clock(source).winding,
            Some((ready + TICK_HZ / 5, target))
        );
    }

    #[test]
    fn a_settled_tank_reacquires_its_lane_peer_with_the_shorter_swing() {
        for (opening, windup) in [(true, TICK_HZ / 4), (false, TICK_HZ / 5)] {
            let mut world = blitz_world();
            world.tick = 600;
            let tank = world.blitz_state().unwrap().units.rows[2];
            let stop = Position { x: 1.5, y: 5.5 };
            world.spawn_lane_minion(0, tank, Position { x: -0.5, y: 5.5 }, &mut Vec::new());
            let peer = world.entities[world.entities.len() - 1].id;
            world.spawn_lane_minion(1, tank, stop, &mut Vec::new());
            let source = world.entities.len() - 1;
            world.order(source, crate::Command::Attack(peer)).unwrap();
            if !opening {
                world.entities.combat_clock_mut(source).next_attack = world.tick;
            }
            world.entities.navigation_mut(source).walked = Some(crate::ecs::components::WalkStep {
                tick: world.tick,
                route: crate::ecs::components::LaneStep(Some((stop, Some(peer)))),
                goal: stop,
                origin: Position { x: 1.25, y: 5.25 },
                position: stop,
            });
            world.step();
            assert_eq!(
                world.entities.combat_clock(source).winding,
                Some((world.tick + windup, peer))
            );
        }
    }

    #[test]
    fn a_tank_retargeting_mid_swing_can_hold_either_side_of_a_hero() {
        let mut world = blitz_world();
        let hero = 0;
        world
            .entities
            .set_position(hero, Position { x: 2., y: 4.5 });
        let tank = world.blitz_state().unwrap().units.rows[2];
        world.spawn_lane_minion(1, tank, Position { x: -0.5, y: 4.5 }, &mut Vec::new());
        let i = world.entities.len() - 1;
        world.entities.combat_clock_mut(i).next_attack = world.tick + 1;
        for (from_x, stop_x) in [(-0.34, -0.5), (4.34, 4.5)] {
            let from = Position { x: from_x, y: 4.18 };
            world.tick = 10;
            world.entities.set_position(i, from);
            world.entities.navigation_mut(i).walked = Some(crate::ecs::components::WalkStep {
                tick: world.tick - 1,
                route: crate::ecs::components::LaneStep(Some((from, Some(world.entities[2].id)))),
                goal: from,
                origin: Position { x: stop_x, y: 4.5 },
                position: from,
            });
            assert_eq!(
                world.blitz_lane_contact_goal(i, hero),
                LaneContact::Cell(Position { x: stop_x, y: 4.5 })
            );
        }
    }

    #[test]
    fn blitz_tanks_wait_for_a_free_hero_contact_cell() {
        let mut world = blitz_world();
        let tank = world.blitz_state().unwrap().units.rows[2];
        let hero = 0;
        world
            .entities
            .set_position(hero, Position { x: -3., y: 4.5 });
        world.spawn_lane_minion(1, tank, Position { x: 4.2, y: 4.5 }, &mut Vec::new());
        let mover = world.entities.len() - 1;
        let LaneContact::Cell(goal) = world.blitz_lane_contact_goal(mover, hero) else {
            panic!("expected an open approach");
        };
        world.spawn_lane_minion(1, tank, goal, &mut Vec::new());
        let blocker = world.entities.len() - 1;
        let LaneContact::Cell(alternate) = world.blitz_lane_contact_goal(mover, hero) else {
            panic!("expected an adjacent approach");
        };
        assert_ne!(alternate, goal);
        for x in -1..=1 {
            for y in -1..=1 {
                if (x, y) != (0, 0) {
                    let cell = Position {
                        x: goal.x + x as f32,
                        y: goal.y + y as f32,
                    };
                    world.spawn_lane_minion(1, tank, cell, &mut Vec::new());
                }
            }
        }
        assert_eq!(
            world.blitz_lane_contact_goal(mover, hero),
            LaneContact::Wait
        );
        world.entities.set_hp(blocker, 0.);
        assert_eq!(
            world.blitz_lane_contact_goal(mover, hero),
            LaneContact::Cell(goal)
        );
    }

    #[test]
    fn opposing_assists_resume_a_recovering_tank_only_on_mutual_approach() {
        use crate::ecs::components::{LaneStep, WalkStep};
        use crate::{Command, ImpactEffect};

        // First red aid and the reciprocal trade in ticks since red2's eighth
        // Play. The repeat approached within 0.0001 units of the original.
        for (initial_aid, trade, red_pos, blue_pos, reverse, crossing, red_resumes) in [
            (
                16,
                20,
                (1.27373, 4.82118),
                (-0.38686, 5.16058),
                false,
                true,
                true,
            ),
            (
                22,
                26,
                (1.27370, 4.82111),
                (-0.38692, 5.16076),
                true,
                true,
                false,
            ),
            (
                18,
                22,
                (1.26189, 4.78566),
                (-0.37582, 5.12747),
                true,
                true,
                true,
            ),
            (
                20,
                25,
                (1.26561, 4.79684),
                (-0.38650, 5.15950),
                true,
                true,
                false,
            ),
            (16, 20, (1.5, 5.5), (-0.38686, 5.16058), false, false, false),
        ] {
            let mut world = blitz_world();
            world.tick = 700;
            let as_pos = |(x, y)| Position { x, y };
            let blue_from = as_pos((-0.5, 5.5));
            let red_from = as_pos((1.5, 5.5));
            world.entities.set_position(0, as_pos((-3., 4.5)));
            world.entities.set_position(1, as_pos((2., 4.5)));
            world.entities.set_position(2, as_pos((-1., 1.)));
            world.entities.set_position(3, as_pos((2., 1.)));
            let tank = world.blitz_state().unwrap().units.rows[2];
            let blue = world.entities.len();
            let red = blue + 1;
            world.spawn_lane_minion(0, tank, blue_from, &mut Vec::new());
            world.spawn_lane_minion(1, tank, red_from, &mut Vec::new());
            for (i, peer) in [(red, blue), (blue, red)] {
                let id = world.entities[peer].id;
                world.entities.set_order(i, Command::Attack(id));
                let recovery = world.basic_attack_interval(i, 0.);
                world.entities.combat_clock_mut(i).next_attack =
                    world.tick + if i == red { recovery } else { trade + 2 };
            }
            world.tick += initial_aid;
            world.apply_damage(
                world.entities[2].id,
                world.entities[2].team,
                3,
                1.,
                (DamageSchool::Weapon, ImpactEffect::Standard),
                &mut Vec::new(),
            );
            assert_eq!(
                world
                    .entities
                    .combat_clock(red)
                    .interrupted_contact
                    .unwrap()
                    .peer,
                world.entities[blue].id
            );
            world.tick += trade - initial_aid;
            let impacts = if reverse {
                [(1, 0), (0, 1)]
            } else {
                [(0, 1), (1, 0)]
            };
            for (source, victim) in impacts {
                world.apply_damage(
                    world.entities[source].id,
                    world.entities[source].team,
                    victim,
                    1.,
                    (DamageSchool::Weapon, ImpactEffect::Standard),
                    &mut Vec::new(),
                );
            }
            for (i, from, to) in [
                (red, red_from, as_pos(red_pos)),
                (blue, blue_from, as_pos(blue_pos)),
            ] {
                world.entities.set_position(i, to);
                world.entities.navigation_mut(i).walked = Some(WalkStep {
                    tick: world.tick - 1,
                    goal: to,
                    origin: from,
                    position: to,
                    route: LaneStep::default(),
                });
            }
            world.advance_blitz_tank_contacts();
            for (i, peer, enemy_hero, resumes) in
                [(red, blue, 0, red_resumes), (blue, red, 1, crossing)]
            {
                let target = if resumes { peer } else { enemy_hero };
                assert_eq!(
                    world.entities.order(i),
                    Command::Attack(world.entities[target].id)
                );
            }
        }
    }

    #[test]
    fn arriving_tank_uses_the_nearest_free_cell_of_an_engaged_peer() {
        let mut world = blitz_world();
        let tank = world.blitz_state().unwrap().units.rows[2];
        let source = world.entities.len();
        let pos = |x, y| Position { x, y };
        world.spawn_lane_minion(0, tank, pos(-8.17, 5.035), &mut Vec::new());
        world.spawn_lane_minion(1, tank, pos(-1.5, 3.5), &mut Vec::new());
        let target = source + 1;
        world.entities.set_position(0, pos(-3., 4.5));
        let goal = |world: &World| world.blitz_lane_contact_goal(source, target);
        assert_eq!(goal(&world), LaneContact::Cell(pos(-2.5, 3.5)));
        world.entities.combat_clock_mut(target).next_attack = 100;
        assert_eq!(goal(&world), LaneContact::Cell(pos(-2.5, 4.5)));
        world.spawn_lane_minion(0, tank, pos(-2.5, 4.5), &mut Vec::new());
        assert_eq!(goal(&world), LaneContact::Cell(pos(-2.5, 3.5)));
        let ally = target + 1;
        let contact = pos(-2.5, 4.5);
        let beyond = pos(0.5, 4.5);
        let peer = world.entities[target].id;
        world.tick = 2;
        world.entities.navigation_mut(source).walked = Some(crate::ecs::components::WalkStep {
            tick: world.tick - 1,
            goal: contact,
            origin: pos(-8.35, 5.05),
            position: world.entities.position(source),
            route: crate::ecs::components::LaneStep(Some((contact, Some(peer)))),
        });
        world.entities.set_lane_step(ally, Some((beyond, None)));
        world.entities.navigation_mut(ally).walked = Some(crate::ecs::components::WalkStep {
            tick: world.tick,
            goal: beyond,
            origin: pos(-2.68, 4.5),
            position: contact,
            route: crate::ecs::components::LaneStep(Some((beyond, None))),
        });
        assert_eq!(goal(&world), LaneContact::Cell(contact));
        world.entities.set_lane_step(ally, Some((contact, None)));
        assert_eq!(goal(&world), LaneContact::Cell(pos(-2.5, 3.5)));
    }

    #[test]
    fn opening_tanks_share_an_approach_until_the_front_tank_settles() {
        use crate::ecs::components::{LaneStep, WalkStep};
        let mut world = blitz_world();
        let tank = world.blitz_state().unwrap().units.rows[2];
        let rear = world.entities.len();
        let front = rear + 1;
        let enemy = rear + 2;
        let pos = |x, y| Position { x, y };
        let middle = pos(0.5, 4.5);
        let approaching = pos(0.806, 4.558);
        for (team, p) in [
            (1, pos(4.468, 4.644)),
            (1, approaching),
            (0, pos(-0.894, 4.563)),
        ] {
            world.spawn_lane_minion(team, tank, p, &mut Vec::new());
        }
        world.tick = 500;
        let target = world.entities[enemy].id;
        for i in [rear, front] {
            world.entities.set_order(i, crate::Command::Attack(target));
            world.entities.combat_clock_mut(i).opening_tank_phase = Some(0);
        }
        world.entities.navigation_mut(front).walked = Some(WalkStep {
            tick: world.tick - 1,
            goal: middle,
            origin: pos(0.986, 4.567),
            position: approaching,
            route: LaneStep(Some((middle, Some(target)))),
        });
        assert_eq!(
            world.blitz_lane_contact_goal(rear, enemy),
            LaneContact::Cell(middle)
        );
        world.tick += LANE_MOVEMENT_TICKS;
        world.entities.set_position(front, middle);
        assert_eq!(
            world.blitz_lane_contact_goal(rear, enemy),
            LaneContact::Cell(pos(0.5, 5.5))
        );
    }

    #[test]
    fn tank_replacing_a_defeated_peer_approaches_before_checking_its_holding_cell() {
        let data = GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        let tank = world.blitz_state().unwrap().units.rows[2];
        let source = world.entities.len();
        let home = Position { x: -0.5, y: 4.5 };
        let next = Position { x: 1.5, y: 5.5 };
        let goal = Position { x: 0.5, y: 5.5 };
        for (team, p) in [(0, home), (1, next), (1, Position { x: 0.5, y: 4.5 })] {
            world.spawn_lane_minion(team, tank, p, &mut Vec::new());
        }
        let target = source + 1;
        let old = world.entities[source + 2].id;
        world.track_blitz_tank_peer(source, source + 2);
        assert_eq!(
            world.blitz_lane_contact_goal(source, target),
            LaneContact::Cell(home)
        );
        world.entities.retain(|actor| actor.id != old);
        world.track_blitz_tank_peer(source, target);
        assert_eq!(
            world.blitz_lane_contact_goal(source, target),
            LaneContact::Cell(goal)
        );
        world.tick += LANE_MOVEMENT_TICKS;
        world.entities.set_position(
            source,
            Position {
                x: -0.24765,
                y: 4.75235,
            },
        );
        world.track_blitz_tank_peer(source, target);
        assert_eq!(
            world.blitz_lane_contact_goal(source, target),
            LaneContact::Cell(home)
        );
    }

    #[test]
    fn opening_ranged_contact_keeps_marching_until_the_next_movement_sample() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..30 * TICK_HZ {
            world.step();
            let contact = world.entities.iter().enumerate().find_map(|(i, unit)| {
                let (due, target) = world.entities.combat_clock(i).opening_contact?;
                let opponent = world.index(target)?;
                let distance = world
                    .entities
                    .position(i)
                    .dist(world.entities.position(opponent));
                (distance > unit.stats.sight()).then_some((i, due, target))
            });
            if let Some((i, due, target)) = contact {
                assert_eq!(due - world.tick, LANE_MOVEMENT_TICKS);
                let origin = world.entities.position(i);
                let opponent = world.index(target).unwrap();
                let initial_target_position = world.entities.position(opponent);
                while world.tick < due {
                    assert!(matches!(world.entities.order(i), crate::Command::MoveTo(_)));
                    world.step();
                }
                assert_ne!(world.entities.position(i), origin);
                assert_eq!(world.entities.order(i), crate::Command::Attack(target));
                assert!(world.entities.combat_clock(i).opening_contact.is_none());
                // Scan again at the exact separation that first triggered pursuit.
                world.entities.set_position(i, origin);
                world
                    .entities
                    .set_position(opponent, initial_target_position);
                assert_eq!(world.choose_target(i), Some(opponent));
                world.entities.set_hp(opponent, 0.);
                assert_ne!(world.choose_target(i), Some(opponent));
                return;
            }
        }
        panic!("no opening ranged unit acquired a tank beyond center sight");
    }

    #[test]
    fn trailing_tank_enters_its_opening_contact_cell_before_settling() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        for _ in 0..30 * TICK_HZ {
            world.step();
            let Some((index, tank)) = world
                .entities
                .iter()
                .enumerate()
                .filter(|(_, e)| e.team == 1 && e.type_id == EntityTemplate::TankMinion.as_raw())
                .nth(1)
            else {
                continue;
            };
            let Some(walk) = world.entities.navigation(index).walked else {
                continue;
            };
            if walk.tick == world.tick
                && let Some((goal, Some(_))) = walk.route.0
                && goal == combat_cell(walk.origin)
                && goal == walk.position
                && walk.origin != goal
            {
                assert!(
                    walk.origin.dist(goal)
                        <= crate::ecs::world::basic_attack_collision_radius(tank)
                );
                return;
            }
        }
        panic!("trailing red tank never settled into its first contact cell");
    }

    #[test]
    fn opening_tank_peers_settle_on_their_observed_side_of_the_cell_boundary() {
        // Paired move/position frames from two independent six-seat openings.
        for (blue_x, red_x, blue_stop) in [
            (-0.893_803_3, 0.805_778, -0.5),
            (-1.000_274_4, 0.914_776_7, -1.5),
        ] {
            let mut world = blitz_world();
            let tank = world.blitz_state().unwrap().units.rows[2];
            let blue = world.entities.len();
            let red = blue + 1;
            world.spawn_lane_minion(0, tank, Position { x: blue_x, y: 4.57 }, &mut Vec::new());
            world.spawn_lane_minion(1, tank, Position { x: red_x, y: 4.56 }, &mut Vec::new());
            for (source, target) in [(blue, red), (red, blue)] {
                world
                    .order(source, crate::Command::Attack(world.entities[target].id))
                    .unwrap();
            }
            for (source, target, x) in [(blue, red, blue_stop), (red, blue, 0.5)] {
                assert_eq!(
                    world.blitz_lane_contact_goal(source, target),
                    LaneContact::Cell(Position { x, y: 4.5 })
                );
            }
        }
    }

    #[test]
    fn stopped_tank_rechecks_a_closer_peer_and_keeps_a_more_distant_one_out() {
        use crate::Command;
        let mut world = blitz_world();
        let tank = world.blitz_state().unwrap().units.rows[2];
        let mut add = |team, x, y| {
            world.spawn_lane_minion(team, tank, Position { x, y }, &mut Vec::new());
            world.entities.len() - 1
        };
        let red = add(1, 1.5, 5.5);
        let first = add(0, -0.5, 4.5);
        let second = add(0, -1.5, 5.5);
        let original = Command::Attack(world.entities[first].id);
        let closer = Command::Attack(world.entities[second].id);
        world.entities.set_order(red, original);
        let scan = |world: &mut World, tick| {
            world.tick = tick;
            let proposed = world.decide(red);
            world.confirm_blitz_peer(red, proposed)
        };
        // No nearer challenger in the independent baseline-repeat recording.
        assert_eq!(scan(&mut world, 500), original);
        assert_eq!(scan(&mut world, 560), original);
        world
            .entities
            .set_position(second, Position { x: -0.5, y: 5.5 });
        assert_eq!(scan(&mut world, 600), original);
        assert_eq!(scan(&mut world, 626), original);
        assert_eq!(scan(&mut world, 652), closer);
        assert_eq!(
            world.blitz_lane_contact_goal(red, second),
            LaneContact::Cell(world.entities.position(red))
        );
        world.entities.set_hp(first, 0.);
        assert_eq!(scan(&mut world, 653), closer);
    }

    #[test]
    fn passed_standard_blitz_ballot_locks_winner_across_score_cap_and_timer() {
        let mut world = blitz_world();
        world.tick = BLITZ_PREP_TICKS + 1;
        assert!(world.begin_blitz_surrender(0));
        assert!(!world.begin_blitz_surrender(1));
        let mut events = Vec::new();
        let target = world.blitz_state().unwrap().target_points as u8;
        world.award_blitz_points(1, target, 2, 1, &mut events);
        assert_eq!(
            world.blitz_state().unwrap().team_points,
            [0, u32::from(target)]
        );
        world.state.blitz.as_mut().unwrap().remaining_ticks = 1;
        events.extend(world.step());
        assert_eq!(world.blitz_state().unwrap().remaining_ticks, 0);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Lifecycle(LifecycleEvent::End { .. })))
        );
        assert_eq!(world.winner, None);
        world.finish_blitz_surrender();
        assert_eq!(world.winner, Some(0));
        assert_eq!(world.pending_blitz_surrender(), None);
    }

    #[test]
    fn standard_blitz_living_sentry_grows_to_spawn_level_without_full_heal() {
        let mut w = blitz_world();
        w.tick = 30 * TICK_HZ;
        w.advance_blitz_objectives(&mut Vec::new());
        let id = w.blitz_state().unwrap().objectives[0].members[0].unwrap();
        let actor = w.index(id).unwrap();
        let initial_hp = w.entities.view(actor).max_hp();
        let neutral_id = w
            .blitz_state()
            .unwrap()
            .objectives
            .iter()
            .find(|camp| camp.kind == BlitzObjectiveKind::NeutralCamp)
            .unwrap()
            .members[0]
            .unwrap();
        w.entities.set_hp(actor, initial_hp - 125.0);
        w.tick = 60 * TICK_HZ;
        w.state.blitz.as_mut().unwrap().objectives[0].last_combat_tick[0] = w.tick;
        w.advance_blitz_objectives(&mut Vec::new());
        let sentry = w.entities.view(actor);
        assert_eq!(sentry.level(), 2);
        assert_eq!(sentry.max_hp(), initial_hp + 700.0);
        assert_eq!(sentry.hp(), sentry.max_hp() - 125.0);
        assert_eq!(w.entities.level(w.index(neutral_id).unwrap()), 1);

        w.apply_damage(
            1,
            0,
            actor,
            100_000.0,
            (DamageSchool::True, crate::ImpactEffect::default()),
            &mut Vec::new(),
        );
        let camp = &w.blitz_state().unwrap().objectives[0];
        assert!(camp.members[0].is_none());
        w.tick = camp.respawn_tick.unwrap();
        w.advance_blitz_objectives(&mut Vec::new());
        let new_id = w.blitz_state().unwrap().objectives[0].members[0].unwrap();
        assert_ne!(new_id, id);
        let respawned = w.entities.view(w.index(new_id).unwrap());
        assert_eq!(respawned.level(), (1 + w.tick / (60 * TICK_HZ)) as u8);
        assert_eq!(
            respawned.max_hp(),
            initial_hp + f32::from(respawned.level() - 1) * 700.0
        );
        assert_eq!(respawned.hp(), respawned.max_hp());
    }

    #[test]
    fn blitz_starts_at_level_9_with_6000_gold_sentries_and_5_minute_timer() {
        let mut w = blitz_world();
        w.use_blitz().unwrap();
        assert_eq!(
            w.entities.iter().filter(|e| e.kind == Kind::Hero).count(),
            6
        );
        for i in 0..6 {
            let p = w.entities.progression(i);
            assert_eq!(p.level, BLITZ_START_LEVEL);
            assert_eq!(p.gold, BLITZ_START_GOLD);
            assert_eq!(p.skill_points, BLITZ_START_LEVEL);
        }
        let b = w.blitz_state().unwrap();
        assert_eq!(b.remaining_ticks, BLITZ_DURATION_TICKS);
        assert_eq!(b.team_points, [0, 0]);
        assert!(!b.sudden_death);
        assert_eq!(b.objectives.len(), 11);
        assert!(b.objectives.iter().all(|camp| camp.members == [None; 2]));
        assert_eq!(w.entities.len(), 18);
        w.tick = 25 * TICK_HZ;
        w.advance_blitz_objectives(&mut Vec::new());
        assert_eq!(w.entities.len(), 30);
        w.tick = 30 * TICK_HZ;
        w.advance_blitz_objectives(&mut Vec::new());
        assert_eq!(w.entities.len(), 33);
    }

    #[test]
    fn standard_blitz_progression_uses_native_thresholds_and_income() {
        let mut world = blitz_world();
        // Native Solo Bots replays e9f74687 and 2df0cbcd publish 90 XP at level 9.
        // e9f74687 publishes 180, 190 and 200 after LevelUp #4939, #5900 and #10098.
        assert_eq!(
            [9, 10, 11, 12].map(|level| world.native_xp_required(level)),
            [Some(90.), Some(180.), Some(190.), Some(200.)],
        );
        let mut events = Vec::new();
        world.award_xp(0, 89., &mut events);
        assert_eq!(world.entities.level(0), 9);
        world.award_xp(0, 181., &mut events);
        assert_eq!(world.entities.level(0), 11);
        assert_eq!(world.entities.xp(0), 0.);
        world.award_xp(0, 195., &mut events);
        assert_eq!(world.entities.level(0), 12);
        assert_eq!(world.entities.xp(0), 5.);

        // Both native recordings first show the recurring reward after the
        // 25-second camp opening. Model it on the next whole-second upkeep.
        world.tick = 25 * TICK_HZ;
        world.team_upkeep(&mut events);
        for index in 1..6 {
            assert_eq!(world.entities.gold(index), BLITZ_START_GOLD);
            assert_eq!(world.entities.xp(index), 0.);
        }
        world.tick += TICK_HZ;
        world.team_upkeep(&mut events);
        for index in 1..6 {
            assert_eq!(world.entities.gold(index), BLITZ_START_GOLD + 25);
            assert_eq!(world.entities.xp(index), 2.2);
        }

        let mut revamp = World::new(21, 6);
        revamp.use_six_human_roster().unwrap();
        revamp.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        revamp.use_blitz_variant(BlitzVariant::Revamp).unwrap();
        assert_eq!(revamp.native_xp_required(9), Some(196.));
        assert_eq!(revamp.native_xp_required(12), Some(244.));
        revamp.tick = world.tick;
        revamp.native_passive_income(&mut events);
        assert_eq!(revamp.entities.gold(0), BLITZ_START_GOLD + 10);
        assert_eq!(revamp.entities.xp(0), 1.5);
    }

    #[test]
    fn standard_blitz_lane_xp_reaches_distant_and_dead_teammates_without_hero_kill_xp() {
        let mut world = blitz_world();
        world.entities.set_hp(2, 0.);
        let mut events = Vec::new();
        world.entities.set_hp(1, 1.);
        world.hurt(1, 0, 1, 50., DamageSchool::True, &mut events);
        assert_eq!(world.entities.xp(0), 0.);
        for (row, xp) in [(2, 10.5), (1, 31.5)] {
            let unit = world.blitz_state().unwrap().units.rows[row];
            world.spawn_lane_minion(1, unit, Position { x: 2., y: 4.5 }, &mut events);
            let index = world.entities.len() - 1;
            world.entities.set_hp(index, 1.);
            world.hurt(1, 0, index, 50., DamageSchool::True, &mut events);
            for i in [0, 2, 4] {
                assert_eq!(world.entities.xp(i), xp);
            }
            assert_eq!(world.entities.xp(3), 0.);
            assert_eq!(world.entities.hp(2), 0.);
        }
    }

    #[test]
    fn blitz_neutral_camps_spawn_at_native_world_coordinates() {
        let mut world = blitz_world();
        world.tick = 25 * TICK_HZ;
        world.advance_blitz_objectives(&mut Vec::new());

        // Native Blitz Bots Solo replay e9f74687, EntitySpawn records 3321–3370.
        let expected = [
            (303, -45.53, 32.23),
            (303, -43.42, 31.11),
            (308, -14.40, 37.67),
            (308, -12.51, 37.67),
            (303, 43.49, 31.28),
            (303, 45.60, 32.40),
            (308, 14.85, 38.12),
            (308, 12.89, 36.74),
        ];
        let actual: Vec<_> = world
            .blitz_state()
            .unwrap()
            .objectives
            .iter()
            .filter(|camp| camp.kind == BlitzObjectiveKind::NeutralCamp)
            .flat_map(|camp| camp.members.iter())
            .map(|member| {
                let index = world
                    .index(member.expect("camp spawned at 25 seconds"))
                    .unwrap();
                (
                    world.entities[index].type_id,
                    world.entities.position(index),
                )
            })
            .collect();
        assert_eq!(actual.len(), expected.len());
        for ((template, position), (expected_template, x, y)) in actual.into_iter().zip(expected) {
            assert_eq!(template, expected_template);
            assert!((position.x - x).abs() < 0.001, "{position:?} vs ({x}, {y})");
            assert!((position.y - y).abs() < 0.001, "{position:?} vs ({x}, {y})");
        }
    }

    #[test]
    fn blitz_points_hero_1_turret_and_objectives_3_reach_15_to_win() {
        let mut w = blitz_world();
        let mut ev = Vec::new();
        // 3 hero kills on team 1 (+3 pts for team 0).
        for hero_idx in [1, 3, 5] {
            w.entities.set_hp(hero_idx, 1.0);
            w.hurt(1, 0, hero_idx, 50.0, DamageSchool::True, &mut ev);
        }
        assert_eq!(w.blitz_state().unwrap().team_points, [3, 0]);
        assert!(w.winner.is_none());

        // Official Standard Blitz constant 12.0s respawn timer.
        let respawn = w.respawn_seconds(w.entities[1].id).unwrap();
        assert!((respawn - 12.0).abs() <= 0.1);

        // Destroy 2 enemy turrets (+6 -> 9 pts) and two sentries (+6 -> 15 pts).
        // The tower shields drop in lane order, from outer to inner.
        let enemy_towers = [15, 14].map(|slot| FIRST_STATIC_ACTOR + slot);
        for tid in enemy_towers {
            let idx = w.index(tid).unwrap();
            w.hurt(1, 0, idx, 10_000.0, DamageSchool::True, &mut ev);
        }
        assert_eq!(w.blitz_state().unwrap().team_points, [9, 0]);

        w.tick = 30 * TICK_HZ;
        w.advance_blitz_objectives(&mut ev);
        let mid_sentry = w.blitz_state().unwrap().objectives[0].members[0].unwrap();
        let m_idx = w.index(mid_sentry).unwrap();
        w.hurt(1, 0, m_idx, 10_000.0, DamageSchool::True, &mut ev);
        assert_eq!(w.blitz_state().unwrap().team_points, [12, 0]);
        assert!(w.winner.is_none());

        let ally_sentry = w.blitz_state().unwrap().objectives[2].members[0].unwrap();
        let g_idx = w.index(ally_sentry).unwrap();
        w.hurt(1, 0, g_idx, 10_000.0, DamageSchool::True, &mut ev);
        assert_eq!(w.blitz_state().unwrap().team_points, [15, 0]);
        assert_eq!(w.winner, Some(0));
        assert_eq!(w.blitz_state().unwrap().player_points, [15, 0, 0, 0, 0, 0]);
        assert_eq!(w.entities.mode_score(0), 15);
        assert!(ev.contains(&Event::Lifecycle(LifecycleEvent::End { winner: 0 })));
    }

    #[test]
    fn revamp_starts_at_twelve_with_sentry_only_and_two_points_per_hero() {
        let mut world = World::new(21, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_blitz_variant(BlitzVariant::Revamp).unwrap();
        assert_eq!(world.blitz_prep_remaining_ticks(), 10 * TICK_HZ);
        assert_eq!(world.blitz_state().unwrap().remaining_seconds(), 150.0);
        assert_eq!(world.entities.level(0), 12);

        let mut events = Vec::new();
        world.tick = 25 * TICK_HZ;
        world.advance_blitz_objectives(&mut events);
        assert_eq!(events.len(), 3);
        let sentry = world.blitz_state().unwrap().objectives[0].members[0].unwrap();
        assert_eq!(
            world.entities[world.index(sentry).unwrap()].type_id,
            EntityTemplate::BlitzMiddleSentry.as_raw()
        );
        assert!(
            world.blitz_state().unwrap().objectives[3..]
                .iter()
                .all(|camp| camp.respawn_tick.is_none())
        );

        world.entities.set_hp(1, 1.0);
        world.hurt(1, 0, 1, 10.0, DamageSchool::True, &mut events);
        world.award_blitz_points(0, 3, sentry, 2, &mut events);
        assert_eq!(world.blitz_state().unwrap().team_points, [5, 0]);
        assert_eq!(
            world.blitz_state().unwrap().player_points,
            [2, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn standard_camp_waits_for_both_monsters_then_scales_respawn() {
        let mut world = blitz_world();
        let mut events = Vec::new();
        world.tick = 25 * TICK_HZ;
        world.advance_blitz_objectives(&mut events);
        let [Some(first), Some(second)] = world.blitz_state().unwrap().objectives[7].members else {
            panic!("two monsters should spawn together");
        };
        let first_index = world.index(first).unwrap();
        assert_eq!(
            world.entities[first_index].type_id,
            EntityTemplate::NeutralJungleMinionDefaultBig.as_raw()
        );
        world.hurt(1, 0, first_index, 10_000.0, DamageSchool::True, &mut events);
        assert_eq!(
            world.blitz_state().unwrap().objectives[7].respawn_tick,
            None
        );
        let second_index = world.index(second).unwrap();
        world.hurt(
            1,
            0,
            second_index,
            10_000.0,
            DamageSchool::True,
            &mut events,
        );
        assert_eq!(world.blitz_state().unwrap().team_points, [0, 0]);
        let until = world.blitz_state().unwrap().objectives[7]
            .respawn_tick
            .unwrap();
        assert_eq!(until, world.tick + 50 * TICK_HZ);
        world.tick = until;
        world.advance_blitz_objectives(&mut events);
        let respawned = world.blitz_state().unwrap().objectives[7].members[0].unwrap();
        let index = world.index(respawned).unwrap();
        assert_eq!(world.entities.level(index), 2);
        assert_eq!(world.entities.max_hp(index), 425.0);
        assert_eq!(world.entities[index].stats.armor, 65.0);
        assert_eq!(world.entities[index].stats.shield, 65.0);
    }

    #[test]
    fn blitz_timeout_higher_score_wins_and_tie_enters_sudden_death() {
        // Case 1: Higher score at 5:00 wins immediately.
        let mut w = blitz_world();
        let mut ev = Vec::new();
        w.entities.set_hp(1, 1.0);
        w.hurt(1, 0, 1, 100.0, DamageSchool::True, &mut ev);
        assert_eq!(w.blitz_state().unwrap().team_points, [1, 0]);
        w.tick = BLITZ_PREP_TICKS + 1;
        w.state.blitz.as_mut().unwrap().remaining_ticks = 1;
        let events = w.step();
        assert_eq!(w.winner, Some(0));
        assert!(events.contains(&Event::Lifecycle(LifecycleEvent::End { winner: 0 })));

        // Case 2: Tied at 5:00 triggers sudden death, then next point wins.
        let mut w2 = blitz_world();
        w2.tick = BLITZ_PREP_TICKS + 1;
        w2.state.blitz.as_mut().unwrap().remaining_ticks = 1;
        let sd_events = w2.step();
        assert!(w2.winner.is_none());
        assert!(w2.blitz_state().unwrap().sudden_death);
        assert!(sd_events.contains(&Event::Objective(ObjectiveEvent::BlitzSuddenDeath)));

        w2.entities.set_hp(0, 1.0);
        let mut kill_ev = Vec::new();
        w2.hurt(2, 1, 0, 100.0, DamageSchool::True, &mut kill_ev);
        assert_eq!(w2.winner, Some(1));
        assert!(kill_ev.contains(&Event::Lifecycle(LifecycleEvent::End { winner: 1 })));
    }

    #[test]
    fn blitz_talent_equip_scales_with_level_and_reverts_cleanly_deterministically() {
        let mut a = blitz_world();
        let mut b = blitz_world();
        let base_weapon = a.entities[0].weapon_power();
        let base_hp = a.entities.max_hp(0);

        a.equip_blitz_talent(1, BlitzTalentSlot::Slot0, 10, None)
            .unwrap();
        b.equip_blitz_talent(1, BlitzTalentSlot::Slot0, 10, None)
            .unwrap();
        assert!(a.entities[0].weapon_power() > base_weapon);
        assert!(a.entities.max_hp(0) > base_hp);
        assert_eq!(a.state_digest(), b.state_digest());

        // Switching to Slot1 and unequipping reverts exact stats without leaking modifiers.
        a.equip_blitz_talent(1, BlitzTalentSlot::Slot1, 5, None)
            .unwrap();
        assert!((a.entities[0].weapon_power() - (base_weapon + 7.5)).abs() < 0.001);
        a.equip_blitz_talent(1, BlitzTalentSlot::NoTalent, 0, None)
            .unwrap();
        assert!((a.entities[0].weapon_power() - base_weapon).abs() < 0.001);
        assert!((a.entities.max_hp(0) - base_hp).abs() < 0.001);
    }

    #[test]
    fn standard_blitz_lane_wave_spawns_and_marches_during_hero_prep() {
        let mut world = blitz_world();
        let mut births = Vec::new();
        let mut first = None;
        for _ in 0..BLITZ_WAVE_START + BLITZ_WAVE_INTERVAL + 3 * TICK_HZ {
            for event in world.step() {
                let Event::Lifecycle(LifecycleEvent::Spawn { id }) = event else {
                    continue;
                };
                let index = world.index(id).unwrap();
                let entity = &world.entities[index];
                if entity.kind == Kind::Minion && entity.team == 0 {
                    births.push((world.tick, entity.type_id));
                    first.get_or_insert((index, world.entities.position(index)));
                }
            }
            if world.tick == 10 * TICK_HZ {
                let (actor, start) = first.unwrap();
                assert!(world.blitz_prep_active());
                assert!(world.entities.position(actor).x > start.x + 5.);
            }
        }
        // Original Solo Bots e9f74687 and 2df0cbcd both show 289/289/288/287
        // at about 5/6/7/8 seconds and the same rotation 23 seconds later.
        assert_eq!(
            births,
            [
                (5 * TICK_HZ + 1, 289),
                (6 * TICK_HZ + 1, 289),
                (7 * TICK_HZ + 1, 288),
                (8 * TICK_HZ + 1, 287),
                (28 * TICK_HZ + 2, 289),
                (29 * TICK_HZ + 2, 289),
                (30 * TICK_HZ + 2, 288),
                (31 * TICK_HZ + 2, 287)
            ]
        );

        let mut revamp = World::new(21, 6);
        revamp.use_six_human_roster().unwrap();
        revamp.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        revamp.use_blitz_variant(BlitzVariant::Revamp).unwrap();
        for _ in 0..20 * TICK_HZ - 1 {
            revamp.step();
        }
        assert!(
            !revamp
                .entities
                .iter()
                .any(|entity| entity.kind == Kind::Minion)
        );
        revamp.step();
        assert_eq!(
            revamp
                .entities
                .iter()
                .filter(|entity| entity.kind == Kind::Minion)
                .count(),
            2
        );
    }

    #[test]
    fn blitz_uncontested_lane_waves_march_past_turrets_to_mid() {
        let mut w = blitz_world();
        let mut furthest = [f32::NEG_INFINITY; 2];
        for _ in 0..(55 * TICK_HZ) {
            w.step();
            for i in 0..w.entities.len() {
                let actor = &w.entities[i];
                if actor.kind == Kind::Minion && w.entities.hp(i) > 0.0 {
                    let team = usize::from(actor.team);
                    let x = w.entities.position(i).x;
                    furthest[team] = furthest[team].max(if team == 0 { x } else { -x });
                }
            }
        }
        assert!(
            furthest.iter().all(|x| *x > -8.0),
            "Both Blitz waves must reach mid: {furthest:?}"
        );
    }

    #[test]
    fn blitz_bots_push_lane_and_minions_advance_until_hero_contact() {
        let mut w = blitz_world();
        w.set_modern_ai(true);
        for idx in 0..w.entities.len() {
            if w.entities[idx].kind == Kind::Hero {
                w.entities[idx].bot = true;
            }
        }
        // An enemy hero can draw a wave back before the two waves meet.
        let mut wave_reached_hero = [false; 2];
        let mut team0_primary_max_x = f32::NEG_INFINITY;
        let mut team1_primary_min_x = f32::INFINITY;
        for _ in 0..(55 * TICK_HZ) {
            w.step();
            for i in 0..w.entities.len() {
                let e = &w.entities[i];
                if e.kind == Kind::Minion
                    && w.entities.hp(i) > 0.0
                    && w.entities.position(i).x.abs() < BLITZ_TOWERS[3].2
                    && let crate::Command::Attack(target) = w.entities.order(i)
                    && let Some(enemy) = w.index(target)
                    && w.entities[enemy].kind == Kind::Hero
                    && w.entities[enemy].team != e.team
                    && w.entities.hp(enemy) > 0.0
                    && w.visible_index(e.team, enemy)
                {
                    wave_reached_hero[usize::from(e.team)] = true;
                }
            }
            if let Some(p0_idx) = (0..w.entities.len())
                .find(|&i| w.entities[i].kind == Kind::Hero && w.entities[i].team == 0)
                && w.entities.position(p0_idx).y < 18.0
            {
                team0_primary_max_x = team0_primary_max_x.max(w.entities.position(p0_idx).x);
            }
            if let Some(p1_idx) = (0..w.entities.len())
                .find(|&i| w.entities[i].kind == Kind::Hero && w.entities[i].team == 1)
                && w.entities.position(p1_idx).y < 18.0
            {
                team1_primary_min_x = team1_primary_min_x.min(w.entities.position(p1_idx).x);
            }
        }
        assert_eq!(wave_reached_hero, [true; 2]);

        assert!(
            team0_primary_max_x > -25.0,
            "Team 0 primary laner must push lane instead of stalling/jungling: max_x={team0_primary_max_x}"
        );
        assert!(
            team1_primary_min_x < 25.0,
            "Team 1 primary laner must push lane instead of stalling/jungling: min_x={team1_primary_min_x}"
        );
    }

    #[test]
    fn blitz_loads_a001_navmesh_blitz_store_sentries_and_modeled_talents() {
        let data = GameData::builtin();
        let mut w = World::from_data(9, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Ringo", data).unwrap();
        w.select_hero(1, "Lyra", data).unwrap();
        w.select_hero(2, "Baron", data).unwrap();
        w.use_blitz().unwrap();
        w.use_catalog_store(halcyon_data::items::StoreSettings::BlitzRevamp);
        if let Some(entries) =
            data.store_for_settings(halcyon_data::items::StoreSettings::BlitzRevamp.key())
        {
            w.use_item_store(entries);
        }
        w.install_map_data(data).unwrap();
        assert!(matches!(w.layout, Layout::Blitz { .. }));
        assert!(w.native_navigation.is_some());
        assert_eq!(w.entities.level(0), BLITZ_START_LEVEL);
        assert_eq!(w.entities.gold(0), BLITZ_START_GOLD);

        // Infusions are disallowed in ItemStore_Blitz_3v3_Revamp.
        assert_eq!(
            w.purchase(1, BasicItem::WeaponInfusion),
            Err("item unavailable")
        );
        // Sorrowblade succeeds with 6,000 starting Blitz gold.
        w.purchase(1, BasicItem::Sorrowblade).unwrap();

        // Equip Ringo LongShot (Slot0, Lv5) + Lyra MobileBulwark (Slot1, Lv10) + Baron Epic (Slot1, Lv10).
        let baron_wp_before = w.entities[2].weapon_power();
        w.equip_blitz_talent(1, BlitzTalentSlot::Slot0, 5, Some(data))
            .unwrap();
        assert!(w.entities.long_shot(0).is_some());
        w.equip_blitz_talent(2, BlitzTalentSlot::Slot1, 10, Some(data))
            .unwrap();
        assert!(w.entities.mobile_bulwark(1).is_some());
        w.equip_blitz_talent(3, BlitzTalentSlot::Slot1, 10, Some(data))
            .unwrap();
        assert_eq!(
            w.entities
                .hero_kit(2)
                .and_then(|k| k.talent.as_ref())
                .map(|t| (t.id.as_str(), t.level.get())),
            Some(("Talent_Baron_EndlessMortars", 10))
        );
        assert!(
            (w.entities[2].weapon_power() - baron_wp_before).abs() < 0.001,
            "real Baron talent must not add synthetic flat weapon bonuses"
        );

        // Verify real A001 navmesh lane marching for minions and bots without turret stalls.
        w.set_modern_ai(true);
        for idx in 0..w.entities.len() {
            if w.entities[idx].kind == Kind::Hero {
                w.entities[idx].bot = true;
            }
        }
        // Observe forward progress over several waves. Bot builds change when fights
        // clear a wave, so a single end-of-window snapshot can miss the advancing wave.
        let mut max_t0_minion_x = f32::NEG_INFINITY;
        let mut min_t1_minion_x = f32::INFINITY;
        for _ in 0..(65 * TICK_HZ) {
            w.step();
            for view in w.entities.iter_views() {
                if view.entity().kind != Kind::Minion || view.hp() <= 0.0 {
                    continue;
                }
                if view.entity().team == 0 {
                    max_t0_minion_x = max_t0_minion_x.max(view.position().x);
                } else {
                    min_t1_minion_x = min_t1_minion_x.min(view.position().x);
                }
            }
        }
        assert!(
            max_t0_minion_x > -10.0,
            "A001 navmesh Team 0 Blitz minions stalled: max_x={max_t0_minion_x}"
        );
        assert!(
            min_t1_minion_x < 10.0,
            "A001 navmesh Team 1 Blitz minions stalled: min_x={min_t1_minion_x}"
        );
    }

    #[test]
    fn blitz_prep_locks_hero_movement_attacks_and_casts_until_15s() {
        use crate::{AbilitySlot, BasicItem, CastTarget, Command};

        let data = GameData::builtin();
        let mut w = World::from_data(21, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        w.select_hero(0, "Ringo", data).unwrap();
        w.use_blitz().unwrap();
        for idx in 1..w.entities.len() {
            if w.entities[idx].kind == Kind::Hero {
                w.entities[idx].bot = true;
            }
        }
        let start_positions: Vec<Position> = (0..w.entities.len())
            .filter(|&i| w.entities[i].kind == Kind::Hero)
            .map(|i| w.entities.position(i))
            .collect();

        assert!(w.blitz_prep_active());
        assert_eq!(w.blitz_prep_remaining_ticks(), BLITZ_PREP_TICKS);

        // During prep, movement, attacks, and casts are rejected while Buy/Learn succeed.
        assert!(
            w.command(1, Command::MoveTo(Position { x: 0.0, y: 0.0 }))
                .is_err()
        );
        assert!(w.command(1, Command::Attack(2)).is_err());
        assert!(
            w.command(
                1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .is_err()
        );
        assert!(w.command(1, Command::Learn(AbilitySlot::A)).is_ok());
        assert!(w.command(1, Command::Buy(BasicItem::WeaponBlade)).is_ok());

        let mut prep_ended_count = 0usize;
        for _ in 0..(BLITZ_PREP_TICKS - 1) {
            let events = w.step();
            prep_ended_count += events
                .iter()
                .filter(|e| matches!(e, Event::Objective(ObjectiveEvent::BlitzPrepEnded)))
                .count();
        }
        assert_eq!(prep_ended_count, 0);
        assert!(w.blitz_prep_active());
        assert_eq!(
            w.blitz_state().unwrap().remaining_ticks,
            BLITZ_DURATION_TICKS
        );
        let during_prep_positions: Vec<Position> = (0..w.entities.len())
            .filter(|&i| w.entities[i].kind == Kind::Hero)
            .map(|i| w.entities.position(i))
            .collect();
        assert_eq!(during_prep_positions, start_positions);

        // Tick BLITZ_PREP_TICKS (15.0s): BlitzPrepEnded emits once and heroes unlock.
        let unlock_events = w.step();
        prep_ended_count += unlock_events
            .iter()
            .filter(|e| matches!(e, Event::Objective(ObjectiveEvent::BlitzPrepEnded)))
            .count();
        assert_eq!(prep_ended_count, 1);
        assert!(!w.blitz_prep_active());
        assert_eq!(
            w.blitz_state().unwrap().remaining_ticks,
            BLITZ_DURATION_TICKS
        );

        assert!(
            w.command(1, Command::MoveTo(Position { x: 0.0, y: 0.0 }))
                .is_ok()
        );
        w.step();
        assert_eq!(
            w.blitz_state().unwrap().remaining_ticks,
            BLITZ_DURATION_TICKS - 1
        );
    }
}
