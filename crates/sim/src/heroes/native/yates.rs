use crate::CombatEvent;
use crate::Command;
use crate::Event;
use crate::ForcedMoveInterruption;
use crate::ForcedMoveKind;
use crate::Kind;
use crate::LifecycleEvent;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::combat::native_combat::{Damage, ranks};
use crate::ecs::score::DamageSchool;
use halcyon_data::GameData;
use halcyon_data::{AbilityParameter as P, DamageOperand};
use serde::Serialize;
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Flail {
    damage: Damage<5>,
    range: [f32; 5],
    speed: [f32; 5],
    pull: [f32; 5],
    offset: [f32; 5],
}
#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct Shot {
    position: Position,
    end: Position,
    speed: f32,
    pull: f32,
    offset: f32,
    damage: f32,
    hooked: Option<u32>,
    pull_goal: Option<Position>,
}
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Leap {
    damage: Damage<3>,
    channel: [f32; 3],
    radius: [f32; 3],
    slow: [f32; 3],
    slow_duration: [f32; 3],
    barrier: [f32; 3],
    barrier_cp: f32,
    barrier_duration: [f32; 3],
}
impl Flail {
    pub fn load(d: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = d.ability("Yates", "Ability__Yates__A") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::UppercaseDamage)?,
            range: ranks(a, P::Range)?,
            speed: ranks(a, P::ShotSpeed)?,
            pull: ranks(a, P::PullSpeed)?,
            offset: ranks(a, P::PullDistance)?,
        }))
    }
}
impl Leap {
    pub fn load(d: &GameData) -> Result<Option<Self>, String> {
        let Some(a) = d.ability("Yates", "Ability__Yates__C") else {
            return Ok(None);
        };
        Ok(Some(Self {
            damage: Damage::named(a, DamageOperand::UppercaseDamage)?,
            channel: ranks(a, P::ChannelTime)?,
            radius: ranks(a, P::LandingRadius)?,
            slow: ranks(a, P::LandingSlow)?,
            slow_duration: ranks(a, P::LandingSlowDuration)?,
            barrier: ranks(a, P::LandingBarrier)?,
            barrier_cp: a
                .variable(P::LandingBarrier.as_str())
                .ok_or("missing barrier strength")?
                .cp_ratio,
            barrier_duration: ranks(a, P::LandingBarrierDuration)?,
        }))
    }
    pub fn windup(&self, r: usize) -> u64 {
        (self.channel[r] * TICK_HZ as f32).round() as u64
    }
}
impl Room<'_> {
    pub(crate) fn spell_motion_clear(&self, a: Position, b: Position) -> bool {
        self.native_navigation
            .as_ref()
            .map_or_else(|| self.layout.clear(a, b), |m| m.ground_segment(a, b))
    }
    pub(crate) fn place_spell_actor(&mut self, i: usize, point: Position, events: &mut Vec<Event>) {
        if self.entities.position(i) == point {
            return;
        }
        let id = self.entities[i].id;
        self.entities.set_position(i, point);
        if let Some(map) = &mut self.state.native_navigation {
            map.forget_route(id);
            map.moved(id, point);
        }
        events.push(
            LifecycleEvent::Move {
                id,
                position: point,
            }
            .into(),
        );
    }
    fn flail_pull_goal(
        &self,
        start: Position,
        origin: Position,
        offset: f32,
        step: f32,
    ) -> Position {
        let mut cur = start;
        for _ in 0..64 {
            let remaining = (cur.dist(origin) - offset).max(0.);
            if remaining <= 0.001 {
                break;
            }
            let next = cur.advance(origin, step.min(remaining));
            if next == cur || !self.spell_motion_clear(cur, next) {
                break;
            }
            cur = next;
        }
        cur
    }
    pub(crate) fn launch_flail(&mut self, i: usize, r: usize, aim: Position) {
        let a = self.state.abilities.flail.as_ref().unwrap();
        let start = self.entities.position(i);
        let crystal = self.entities[i].item_stats.crystal;
        let distance = start.dist(aim);
        let scale = a.range[r] / distance;
        let end = Position {
            x: start.x + (aim.x - start.x) * scale,
            y: start.y + (aim.y - start.y) * scale,
        };
        self.entities.status_mut(i).captain_effects.arm().flail = Some(Shot {
            position: start,
            end,
            speed: a.speed[r],
            pull: a.pull[r],
            offset: a.offset[r].abs(),
            damage: a.damage.at(r, crystal, 0.),
            hooked: None,
            pull_goal: None,
        });
    }
    pub(crate) fn advance_flail(&mut self, i: usize, events: &mut Vec<Event>) {
        let Some(mut s) = self
            .entities
            .status_mut(i)
            .captain_effects
            .active_mut()
            .and_then(|state| state.flail.take())
        else {
            return;
        };
        let e = &self.entities[i];
        let (team, src, origin, pierce) = (
            e.team,
            e.id,
            self.entities.position(i),
            e.item_stats.shield_pierce,
        );
        if let Some(id) = s.hooked {
            let Some(j) = self.index(id) else { return };
            let start = self.entities.position(j);
            if self.entities.hp(j) <= 0. {
                return;
            }
            let step = s.pull / TICK_HZ as f32;
            let remaining = (start.dist(origin) - s.offset).max(0.);
            let next = start.advance(origin, step.min(remaining));
            if next == start || !self.spell_motion_clear(start, next) {
                if s.pull_goal.is_some() {
                    events.push(
                        CombatEvent::ForcedMoveInterrupted {
                            actor: id,
                            position: start,
                            reason: ForcedMoveInterruption::Unspecified,
                        }
                        .into(),
                    );
                }
                return;
            }
            if s.pull_goal.is_none() && s.pull > 0. {
                let goal = self.flail_pull_goal(start, origin, s.offset, step);
                let dist = start.dist(goal);
                if dist > 0.01 {
                    let duration_seconds = dist / s.pull;
                    let ticks = (duration_seconds * TICK_HZ as f32).ceil() as u64;
                    self.replace_motion(j, ticks);
                    events.push(
                        CombatEvent::ForcedMove {
                            actor: id,
                            source: src,
                            kind: ForcedMoveKind::Pull,
                            origin: start,
                            destination: goal,
                            speed: s.pull,
                            height: 0.,
                            duration_seconds,
                            lock: None,
                        }
                        .into(),
                    );
                    s.pull_goal = Some(goal);
                }
            }
            self.place_spell_actor(j, next, events);
            if next.dist(origin) > s.offset + 0.001 {
                self.entities.status_mut(i).captain_effects.arm().flail = Some(s)
            } else if let Some(announced) = s.pull_goal
                && next.dist(announced) > 0.05
            {
                events.push(
                    CombatEvent::ForcedMoveInterrupted {
                        actor: id,
                        position: next,
                        reason: ForcedMoveInterruption::Unspecified,
                    }
                    .into(),
                );
            }
            return;
        }
        let next = s.position.advance(s.end, s.speed / TICK_HZ as f32);
        if !self.spell_motion_clear(s.position, next) {
            return;
        }
        // The first circle entered along the segment wins, including overlapping circles.
        let segment = s.position.dist(next);
        if segment <= 0. {
            return;
        }
        let dx = (next.x - s.position.x) / segment;
        let dy = (next.y - s.position.y) / segment;
        let hit = (0..self.entities.len())
            .filter_map(|j| {
                let t = &self.entities[j];
                if t.team == team
                    || self.entities.hp(j) <= 0.
                    || !matches!(t.kind, Kind::Hero | Kind::Minion | Kind::Neutral)
                {
                    return None;
                }
                let t_pos = self.entities.position(j);
                let x = t_pos.x - s.position.x;
                let y = t_pos.y - s.position.y;
                let along = x * dx + y * dy;
                let side = x * dy - y * dx;
                let radius = t.stats.physiology.map_or(0., |p| p.collision_radius);
                if side.abs() > radius {
                    return None;
                }
                let chord = (radius * radius - side * side).sqrt();
                let enter = (along - chord).max(0.);
                (along + chord >= 0.
                    && enter <= segment
                    && self.spell_motion_clear(s.position, t_pos))
                .then_some((j, enter))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((j, _)) = hit {
            s.hooked = Some(self.entities[j].id);
            let actual =
                crate::items::shop::mitigated(s.damage, self.entities[j].stats.shield, pierce);
            self.hurt(src, team, j, actual, DamageSchool::Crystal, events);
            if self.entities.hp(j) > 0. && !self.entities.status(j).blocks_debuffs(self.tick) {
                self.entities.set_order(j, Command::Stop);
                self.entities.combat_clock_mut(j).winding = None;
                self.entities.status_mut(i).captain_effects.arm().flail = Some(s);
            } else {
                self.blocked_debuff(j, team, events);
            }
        } else if next != s.end {
            s.position = next;
            self.entities.status_mut(i).captain_effects.arm().flail = Some(s);
        }
    }
    pub(crate) fn land_mandate(
        &mut self,
        i: usize,
        r: usize,
        pos: Position,
        events: &mut Vec<Event>,
    ) {
        let pos = self
            .native_navigation
            .as_ref()
            .and_then(|map| map.project(pos))
            .unwrap_or(pos);
        let a = self.abilities.leap.as_ref().unwrap();
        let e = &self.entities[i];
        let (src, team, cp, pierce) = (
            e.id,
            e.team,
            e.item_stats.crystal,
            e.item_stats.shield_pierce,
        );
        let (dmg, rad, slow, barrier) = (
            a.damage.at(r, cp, 0.),
            a.radius[r],
            1. - a.slow[r],
            a.barrier[r] + cp * a.barrier_cp,
        );
        let slow_end = self.tick + (a.slow_duration[r] * TICK_HZ as f32).round() as u64;
        let barrier_end = self.tick + (a.barrier_duration[r] * TICK_HZ as f32).round() as u64;
        let start = self.entities.position(i);
        self.place_spell_actor(i, pos, events);
        if pos != start {
            events.push(
                CombatEvent::ForcedMove {
                    actor: src,
                    source: src,
                    kind: ForcedMoveKind::Blink,
                    origin: start,
                    destination: pos,
                    speed: 80.,
                    height: 0.,
                    duration_seconds: 0.,
                    lock: None,
                }
                .into(),
            );
        }
        for j in 0..self.entities.len() {
            let t = &self.entities[j];
            let t_pos = self.entities.position(j);
            if self.entities.hp(j) <= 0.
                || t_pos.dist(pos) > rad
                || !self.spell_motion_clear(pos, t_pos)
            {
                continue;
            }
            let (t_team, t_kind, t_shield) = (t.team, t.kind, t.stats.shield);
            if t_team == team {
                if t_kind == Kind::Hero {
                    let tick = self.state.tick;
                    let barrier = barrier * self.entities.recovery_multiplier(j);
                    {
                        let status = self.entities.status_mut(j);
                        let previous = if status.barrier_until > tick {
                            status.barrier
                        } else {
                            0.
                        };
                        status.barrier = barrier.max(previous);
                        status.barrier_until = status.barrier_until.max(barrier_end);
                    }
                    self.entities.sync_shield_state(j, tick);
                }
            } else if matches!(t_kind, Kind::Hero | Kind::Minion | Kind::Neutral) {
                let tick = self.state.tick;
                let status = self.entities.status_mut(j);
                if !status.blocks_movement_impairment(tick) {
                    status.slow_from(src, slow, slow_end, tick);
                } else {
                    self.blocked_debuff(j, team, events);
                }
                let amount = crate::items::shop::mitigated(dmg, t_shield, pierce);
                self.hurt(src, team, j, amount, DamageSchool::Crystal, events);
            }
        }
        if self
            .entities
            .status(i)
            .captain_effects
            .read()
            .overwhelm
            .is_some()
        {
            self.advance_overwhelm(i, events)
        }
    }
}
