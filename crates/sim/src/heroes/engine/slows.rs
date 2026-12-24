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
    Barrage,
    Mortar,
    ChargedPlasma,
    HeavyMissile,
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
            Self::Barrage => SimBuffKind::SkyeBarrageSlow,
            Self::Mortar => SimBuffKind::BaronMortarSlow,
            Self::HeavyMissile => SimBuffKind::LyraHeavySlow,
            Self::ChargedPlasma => SimBuffKind::KineticA2Slow,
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
        self.apply_ticks(ctx, victim, strength, seconds_to_ticks(duration));
    }

    pub fn apply_ticks(
        self,
        ctx: &mut HeroKitContext<'_, '_>,
        victim: usize,
        strength: f32,
        ticks: u64,
    ) {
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
        let seconds = ticks as f32 / crate::TICK_HZ as f32;
        let buff = self.marker(source, target, seconds);
        if self == Self::Mortar && ctx.room.entities.hp(victim) > 0. {
            ctx.events.push(
                crate::HeroAbilityEvent::BaronMortarSlow {
                    source,
                    target,
                    instance: buff.instance,
                    seconds,
                    amount,
                }
                .into(),
            );
        }
        ctx.room.emit_sim_buff_applied(buff, ctx.events);
    }
}
