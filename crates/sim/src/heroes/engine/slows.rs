//! Named ability slows keep the casting actor through refresh, cleanse and
//! reconnect. Independent effects coexist. Movement takes the strongest factor.
use super::{HeroKitContext, seconds_to_ticks};
use crate::{ActiveSimBuff, SimBuffKind};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum AbilitySlow {
    Vanguard,
    Achilles,
    Termination,
    Buckshot,
    Dance,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct ActiveSlow {
    pub rule: AbilitySlow,
    pub source: u32,
    pub factor: f32,
    pub until: u64,
}

impl AbilitySlow {
    pub fn kind(self) -> SimBuffKind {
        match self {
            Self::Vanguard => SimBuffKind::ArdanVanguardSlow,
            Self::Achilles => SimBuffKind::RingoAchillesSlow,
            Self::Termination => SimBuffKind::AlphaTerminationSlow,
            Self::Buckshot => SimBuffKind::GwenBuckshotSlow,
            Self::Dance => SimBuffKind::InaraDanceSlow,
        }
    }

    pub fn marker(self, source: u32, target: u32, duration: f32) -> ActiveSimBuff {
        let kind = self.kind();
        ActiveSimBuff {
            source,
            target,
            kind,
            instance: crate::ecs::world::sim_buff_instance(target, kind),
            stacks: 1,
            remaining_seconds: duration,
        }
    }

    pub fn apply(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        victim: usize,
        strength: f32,
        duration: f32,
    ) {
        let ticks = seconds_to_ticks(duration);
        if ticks == 0 {
            return;
        }
        let Some(amount) = ctx.accepted_slow(victim, strength) else {
            return;
        };
        let target = ctx.room.entities[victim].id;
        let source = ctx.caster_id();
        let active = &mut ctx.room.entities.status_mut(victim).ability_slows;
        active.retain(|s| s.rule != self && s.until > ctx.tick);
        active.push(ActiveSlow {
            rule: self,
            source,
            factor: 1. - amount,
            until: ctx.tick + ticks,
        });
        ctx.room
            .emit_sim_buff_applied(self.marker(source, target, duration), ctx.events);
    }
}
