//! Fixed-time strikes approach a ground point locked at release. The
//! victim is still an actor and must remain a valid enemy at impact.
use super::{FixedDashKind, HeroKitContext, launch_fixed_dash, lerp_pos, seconds_to_ticks};
use crate::{CastTarget, Kind};

#[cfg(test)]
mod tests;

impl HeroKitContext<'_, '_> {
    /// Sample speed at contact, before any boost from this strike. The
    /// simulation deadline rounds to ticks, the shared timer keeps seconds.
    pub(super) fn strike_recovery(&mut self, base: f32) -> f32 {
        let caster = &self.room.entities[self.caster];
        let speed = caster
            .base_attack_speed(self.room.entities.level(self.caster))
            .unwrap_or(1.)
            + caster.item_stats.attack_speed
            + self.room.kit_bonus_stats(self.caster).attack_speed;
        let seconds = base / speed.max(0.01);
        self.room.entities.combat_clock_mut(self.caster).next_attack =
            self.tick + seconds_to_ticks(seconds);
        seconds
    }

    pub(super) fn strike_recovery_on_grant(&mut self, base: f32, grant: crate::SimBuffKind) {
        let seconds = self.strike_recovery(base);
        self.events.push(
            crate::HeroAbilityEvent::AttackRecoveryOnGrant {
                source: self.caster_id(),
                grant,
                seconds,
            }
            .into(),
        );
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub(crate) enum TargetedStrike {
    CrimsonFang { rank: u8, target: u32 },
    Foesplitter { rank: u8, target: u32 },
}

impl TargetedStrike {
    fn target(self) -> u32 {
        match self {
            Self::CrimsonFang { target, .. } | Self::Foesplitter { target, .. } => target,
        }
    }

    fn standoff(self, kind: Kind) -> f32 {
        let structure = matches!(kind, Kind::Tower | Kind::Armory | Kind::Crystal);
        // Crimson Fang: ARAL 01 #4235, 07 #3272 and #23583.
        // Foesplitter: ARAL 04 #9257, #53284, #30494 and #83424.
        match self {
            Self::CrimsonFang { .. } if structure => 2.8,
            Self::CrimsonFang { .. } if kind == Kind::Minion => 2.3,
            Self::CrimsonFang { .. } => 1.7,
            Self::Foesplitter { .. } if structure => 3.1,
            Self::Foesplitter { .. } if kind == Kind::Minion => 2.6,
            Self::Foesplitter { .. } => 2.,
        }
    }

    pub(super) fn launch(self, ctx: &mut HeroKitContext<'_, '_>, duration: f32) {
        let Some(victim) = ctx.resolve_target_idx(CastTarget::Entity(self.target())) else {
            return;
        };
        let start = ctx.caster_pos();
        let aim = ctx.room.entities.position(victim);
        let distance = start.dist(aim);
        let standoff = self.standoff(ctx.room.entities[victim].kind);
        let goal = if distance > standoff {
            let desired = lerp_pos(start, aim, 1. - standoff / distance);
            ctx.room
                .project_lane_endpoint(desired, 0.25)
                .unwrap_or(desired)
        } else {
            start
        };
        if ctx.room.bulwark_blocks_leap(ctx.caster, goal) {
            return;
        }
        // ARAL 04 #4995, 07 #35147 and 08 #25126 are already in
        // range. They have a distinct impact frame but no 0403.
        const MELEE_DELAY: f32 = 0.1;
        let travel = if goal == start { MELEE_DELAY } else { duration };
        launch_fixed_dash(ctx, goal, travel, FixedDashKind::Strike(self), None);
    }

    pub(crate) fn land(self, ctx: &mut HeroKitContext<'_, '_>) {
        let Some(victim) = ctx.resolve_target_idx(CastTarget::Entity(self.target())) else {
            return;
        };
        if ctx.room.entities[victim].team == ctx.caster_team()
            || ctx.room.entities.hp(victim) <= 0.
            || ctx.room.is_untargetable(victim)
        {
            return;
        }
        match self {
            Self::CrimsonFang { rank, .. } => super::ylva::land(ctx, rank, victim),
            Self::Foesplitter { rank, .. } => {
                super::warriors_brawlers::land_foesplitter(ctx, rank, victim)
            }
        }
    }
}
