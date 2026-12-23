//! Compute the route before deciding what happens on a collision.
//! A sweep may set a common radius from its center, or move each
//! victim by the same distance. They agree only at the center.
use super::{HeroKitContext, Position, clamp_map_pos, dir_between};
use crate::ForcedMoveKind;

const TRACE_STEPS: u8 = 8;
const PRECISE_STEPS: u8 = 14;
const MIN_TRAVEL: f32 = 0.01;

#[derive(Clone, Copy)]
pub(crate) enum Reach {
    Distance(f32),
    Radius { range: f32, edge_snap: f32 },
    Point(Position),
}

#[derive(Clone, Copy)]
pub(crate) enum Wall {
    Ignore,
    Stun(f32),
    StunOnLanding(f32),
}

#[derive(Clone, Copy)]
pub(crate) struct Knockback {
    reach: Reach,
    speed: Option<f32>,
    response: Response,
}

#[derive(Clone, Copy)]
enum Response {
    Push { wall_stun: f32 },
    Locked { lift: f32, wall: Wall },
}

impl Knockback {
    pub(crate) fn push(distance: f32, speed: Option<f32>, stun: f32) -> Self {
        Self {
            reach: Reach::Distance(distance),
            speed,
            response: Response::Push { wall_stun: stun },
        }
    }

    pub(crate) fn locked(reach: Reach, speed: f32, lift: f32, wall: Wall) -> Self {
        Self {
            reach,
            speed: Some(speed),
            response: Response::Locked { lift, wall },
        }
    }

    fn route(
        self,
        ctx: &HeroKitContext<'_, '_>,
        from: Position,
        start: Position,
        steps: u8,
    ) -> Option<(Position, bool)> {
        if let Reach::Point(goal) = self.reach {
            let end = ctx.clip_motion(start, goal);
            return Some((end, end != goal));
        }
        let (dx, dy) = dir_between(from, start);
        let (base, distance) = match self.reach {
            Reach::Distance(distance) if distance > 0. => (start, distance),
            Reach::Radius { range, .. } if range > from.dist(start) => (from, range),
            _ => return None,
        };
        let goal = clamp_map_pos(Position {
            x: base.x + dx * distance,
            y: base.y + dy * distance,
        });
        if let Reach::Radius { edge_snap, .. } = self.reach
            && let Some(point) = ctx.room.project_lane_endpoint(goal, edge_snap)
            && ctx.room.spell_motion_clear(start, point)
        {
            // A projected point can be on the wall even though a line
            // from the victim to this *adjusted* point is walkable.
            return Some((point, point != goal));
        }
        let (end, clear) = ctx.trace_motion(start, steps, |t| match self.reach {
            Reach::Distance(_) => clamp_map_pos(Position {
                x: start.x + dx * (distance * t),
                y: start.y + dy * (distance * t),
            }),
            Reach::Radius { .. } | Reach::Point(_) => crate::heroes::kits::lerp_pos(start, goal, t),
        });
        Some((end, !clear))
    }

    pub(crate) fn apply(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        target: usize,
        from: Position,
    ) -> bool {
        self.resolve(ctx, target, from, TRACE_STEPS)
    }

    /// Knockout Punch uses a sub-millimetre clip over its ten-unit path.
    pub(crate) fn precise(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        target: usize,
        from: Position,
    ) -> bool {
        self.resolve(ctx, target, from, PRECISE_STEPS)
    }

    fn resolve(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        target: usize,
        from: Position,
        steps: u8,
    ) -> bool {
        let Some(victim) = ctx.room.entities.get(target) else {
            return false;
        };
        if crate::heroes::kits::kit_spec(victim.type_id)
            .is_some_and(|s| s.perk.unstoppable_cc_downgrade)
        {
            return false;
        }
        let actor = victim.id;
        // A controlled launch is one movement impairment, including
        // any deferred wall stun. A denied route emits one block.
        if matches!(self.response, Response::Locked { .. })
            && (ctx.room.entities.hp(target) <= 0. || ctx.reject_debuff(target, true))
        {
            return false;
        }
        let start = ctx.room.entities.position(target);
        let Some((end, wall)) = self.route(ctx, from, start, steps) else {
            return false;
        };
        let travel = start.dist(end);
        if !wall || travel > MIN_TRAVEL {
            ctx.room.place_spell_actor(target, end, ctx.events);
        }
        let reaction = match self.response {
            Response::Push { wall_stun } if wall_stun > 0. => Wall::Stun(wall_stun),
            Response::Push { .. } => Wall::Ignore,
            Response::Locked { wall, .. } => wall,
        };
        if travel > MIN_TRAVEL {
            let (speed, duration) = match self.speed {
                Some(speed) if speed.is_finite() && speed > 0. => (speed, travel / speed),
                _ => ((travel / 0.25).max(12.), 0.25),
            };
            match self.response {
                Response::Push { .. } => ctx.emit_forced_move(
                    actor,
                    ForcedMoveKind::Knockback,
                    start,
                    end,
                    speed,
                    0.,
                    duration,
                ),
                Response::Locked { lift, .. } => {
                    let hold = match reaction {
                        Wall::StunOnLanding(hold) if wall => Some(hold),
                        _ => None,
                    };
                    let source = ctx.caster_id();
                    let broke_dash = ctx.break_dash(target);
                    let lock = ctx.room.displace(target, source, duration, hold);
                    ctx.events.push(
                        crate::CombatEvent::ForcedMove {
                            actor,
                            source,
                            kind: ForcedMoveKind::Knockback,
                            origin: start,
                            destination: end,
                            speed,
                            height: lift,
                            duration_seconds: duration,
                            lock: Some(lock),
                        }
                        .into(),
                    );
                    if broke_dash {
                        ctx.report_broken_dash(actor, start);
                    }
                }
            }
        }
        if wall {
            match reaction {
                Wall::Stun(hold) => ctx.apply_stun(target, hold),
                Wall::StunOnLanding(hold) if travel <= MIN_TRAVEL => ctx.apply_stun(target, hold),
                Wall::Ignore | Wall::StunOnLanding(_) => {}
            }
        }
        wall
    }
}
