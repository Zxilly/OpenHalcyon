//! Fixed endpoints are captured once at release. The client slide, the
//! simulation clock and the landing callback all use that same path.
use serde::Serialize;

use super::{FixedDashKind, HeroKitContext, KitEffectKind, LanceLanding, seconds_to_ticks};
use crate::heroes::kits;
use crate::{CombatEvent, Event, ForcedMoveKind, Position, Room, TICK_HZ};

/// A launch description. Fixed-time dashes use their full duration even
/// when clipped. A speed-driven jump instead ends on its last partial step.
pub(crate) struct Travel {
    origin: Position,
    goal: Position,
    speed: f32,
    seconds: f32,
    ticks: u64,
    motion: Motion,
}

enum Motion {
    Dash,
    Arc { height: f32 },
}

impl Travel {
    pub(crate) fn timed(origin: Position, goal: Position, seconds: f32, elevation: f32) -> Self {
        Self {
            origin,
            goal,
            speed: origin.dist(goal).hypot(elevation) / seconds,
            seconds,
            ticks: seconds_to_ticks(seconds),
            motion: Motion::Dash,
        }
    }

    /// ARAL 04 Blood for Blood has a minimum impact delay, even on the spot.
    pub(crate) fn dash(origin: Position, goal: Position, speed: f32, min_ticks: u64) -> Self {
        let seconds = origin.dist(goal) / speed;
        Self {
            origin,
            goal,
            speed,
            seconds,
            ticks: seconds_to_ticks(seconds).max(min_ticks),
            motion: Motion::Dash,
        }
    }

    pub(crate) fn arc(origin: Position, goal: Position, speed: f32, height: f32) -> Self {
        let seconds = origin.dist(goal) / speed;
        Self {
            origin,
            goal,
            speed,
            seconds,
            ticks: (seconds * TICK_HZ as f32).ceil() as u64,
            motion: Motion::Arc { height },
        }
    }

    pub(crate) fn ticks(&self) -> u64 {
        self.ticks
    }

    pub(crate) fn launch(self, ctx: &mut HeroKitContext<'_, '_>, kind: FixedDashKind) {
        self.launch_with(ctx, |_| kind);
    }

    /// Launch-time contacts and attached projectiles follow the movement
    /// anchor and precede the first sweep. Only one effect owns the landing.
    pub(crate) fn launch_with(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        begin: impl FnOnce(&mut HeroKitContext<'_, '_>) -> FixedDashKind,
    ) {
        let start_tick = ctx.tick;
        let impact_tick = start_tick + self.ticks;
        let (movement, height, speed_per_tick) = match self.motion {
            Motion::Dash => (ForcedMoveKind::Dash, 0., None),
            Motion::Arc { height } => (
                ForcedMoveKind::Bounce,
                height,
                Some(self.speed / TICK_HZ as f32),
            ),
        };
        if self.ticks > 0 {
            // The last partial arc step is still movement this tick.
            // SpellFamilies runs before ActorTurns, including queued walks.
            let resume = impact_tick + u64::from(speed_per_tick.is_some());
            let kit = ctx.kit_or_insert();
            kit.forced_move_lock_until = kit.forced_move_lock_until.max(resume);
        }
        if self.origin != self.goal {
            ctx.emit_motion(
                ctx.caster_id(),
                movement,
                self.origin,
                self.goal,
                self.speed,
                height,
                self.seconds,
                Some(impact_tick),
            );
        }
        let mut kind = begin(ctx);
        if let FixedDashKind::Amael(sweep) = &mut kind {
            sweep.advance(ctx, self.origin, self.goal, 0, self.ticks);
        }
        if self.ticks == 0 {
            kind.land(ctx, self.origin, self.goal);
            return;
        }
        ctx.spawn_effect(
            KitEffectKind::FixedDash(Flight {
                start_tick,
                impact_tick,
                kind,
                speed_per_tick,
                displaced: None,
            }),
            self.origin,
            self.goal,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) enum Displacement {
    /// Another motion owns the position, but the cast still resolves.
    Superseded,
    /// The dash was broken. Stop contacts along the abandoned path.
    Interrupted,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Flight {
    start_tick: u64,
    impact_tick: u64,
    pub(super) kind: FixedDashKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed_per_tick: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    displaced: Option<Displacement>,
}

impl Flight {
    pub(super) fn supersede(&mut self, reason: Displacement) {
        // Only the flight that still owns the actor can be interrupted.
        self.displaced.get_or_insert(reason);
    }

    pub(super) fn advance(
        &mut self,
        ctx: &mut HeroKitContext<'_, '_>,
        origin: Position,
        goal: Position,
    ) -> bool {
        if self.displaced == Some(Displacement::Interrupted)
            && matches!(self.kind, FixedDashKind::Amael(_))
        {
            return false;
        }
        let elapsed = ctx.tick.saturating_sub(self.start_tick);
        let span = self.impact_tick - self.start_tick;
        let aral = ctx.room.is_aral_lane();
        if let FixedDashKind::Amael(sweep) = &self.kind
            && aral
            && sweep.redirected(elapsed, ctx.room.entities.order(ctx.caster))
        {
            ctx.room.release_dash(ctx.caster, self.impact_tick);
            ctx.events.push(
                CombatEvent::ForcedMoveRedirected {
                    actor: ctx.caster_id(),
                    position: ctx.caster_pos(),
                }
                .into(),
            );
            return false;
        }
        let next = if let Some(step) = self.speed_per_tick
            && elapsed < span
        {
            origin.advance(goal, step * elapsed as f32)
        } else {
            origin.timed_step(goal, elapsed, span)
        };
        if self.displaced.is_none() && ctx.room.bulwark_blocks_leap(ctx.caster, next) {
            let resume = self.impact_tick + u64::from(self.speed_per_tick.is_some());
            ctx.room
                .interrupt_at_bulwark(ctx.caster, resume, ctx.events);
            return false;
        }
        if self.displaced.is_none()
            && (self.kind.crosses_terrain(aral)
                || ctx.room.spell_motion_clear(ctx.caster_pos(), next))
        {
            ctx.room.place_spell_actor(ctx.caster, next, ctx.events);
        }
        if let FixedDashKind::Amael(sweep) = &mut self.kind
            && elapsed > 0
        {
            sweep.advance(ctx, origin, goal, elapsed, span);
        }
        if ctx.tick < self.impact_tick {
            return true;
        }
        self.kind.land(ctx, origin, goal);
        false
    }
}

impl FixedDashKind {
    fn crosses_terrain(&self, aral: bool) -> bool {
        match self {
            Self::Amael(_)
            | Self::Backstep
            | Self::Lance(LanceLanding::CombatRoll {
                path_damage: Some(_),
                ..
            }) => aral,
            Self::Lance(_) | Self::OnceMore => false,
            Self::PrimeDirective
            | Self::CoreCharge { .. }
            | Self::Trampoline
            | Self::ArdanStrike { .. }
            | Self::ArdanVanguard { .. }
            | Self::ArcRecursion { .. }
            | Self::Strike(_)
            | Self::ShimmerStrike
            | Self::IntoTheFray { .. }
            | Self::Gauntlet { .. }
            | Self::JumpJets { .. } => true,
        }
    }

    fn land(&self, ctx: &mut HeroKitContext<'_, '_>, origin: Position, goal: Position) {
        match *self {
            Self::CoreCharge { rank, target } => kits::land_core_charge(ctx, rank, target),
            Self::Gauntlet { rank } => kits::gauntlet::land(ctx, origin, rank),
            Self::ArdanStrike { rank, target } => kits::ardan_strike::land(ctx, rank, target),
            Self::ArdanVanguard { rank, target } => kits::ardan_vanguard::land(ctx, rank, target),
            Self::ArcRecursion { rank, phase } => {
                crate::heroes::native::varya::arc_contacts(ctx, goal, rank, phase);
            }
            Self::Strike(strike) => strike.land(ctx),
            Self::IntoTheFray { rank } => kits::land_into_the_fray(ctx, origin, rank),
            Self::Lance(landing) => kits::land_lance_dash(ctx, origin, landing),
            Self::JumpJets { rank } => kits::jump_jets::land(ctx, rank),
            Self::Amael(_)
            | Self::Backstep
            | Self::OnceMore
            | Self::Trampoline
            | Self::PrimeDirective
            | Self::ShimmerStrike => {}
        }
    }
}

impl Room<'_> {
    pub(crate) fn forced_motion_active(&self, i: usize) -> bool {
        self.tick < self.entities.combat_clock(i).displaced_until
            || self
                .entities
                .hero_kit(i)
                .is_some_and(|kit| self.tick < kit.forced_move_lock_until)
    }

    pub(super) fn release_dash(&mut self, i: usize, landing_tick: u64) {
        let tick = self.tick;
        let kit = self.entities.hero_kit_or_insert(i);
        if kit.forced_move_lock_until == landing_tick {
            kit.forced_move_lock_until = tick;
        }
        self.entities.combat_clock_mut(i).dashing_until = 0;
    }

    pub(super) fn interrupt_at_bulwark(
        &mut self,
        i: usize,
        landing_tick: u64,
        events: &mut Vec<Event>,
    ) {
        self.release_dash(i, landing_tick);
        events.push(
            CombatEvent::ForcedMoveInterrupted {
                actor: self.entities[i].id,
                position: self.entities.position(i),
                reason: crate::ForcedMoveInterruption::BrightBulwark,
            }
            .into(),
        );
    }
}
