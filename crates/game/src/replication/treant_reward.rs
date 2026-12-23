//! Treant recovery on the last hitter. Solo c65272bb #42456..42461 lands a
//! Healing Treant orb: both 043E grants, the barrier, then the first pulse.
//! Every record keeps the defeated treant as its source.
use super::messages::{STANDARD_PRESENTATION, wire_id};
use halcyon_protocol::{
    ActorResource, BuffApplication, BuffDefinition, BuffExtras, BuffPrefix, HealthImpactType,
    Message, ResourceChange,
};
use halcyon_sim::{
    ActorShieldState, TICK_HZ, World,
    map_5v5::{ActiveTreantBuff, TreantBuff, TreantRewardChange},
};

const DURATION_SECONDS: f32 = 15.;
/// The native compact grant ends with six zero bytes.
const COMPACT_PADDING: [u8; 6] = [0; 6];
const SINGLE_STACK: BuffExtras = BuffExtras {
    stacks: 1,
    words: [0; 4],
};

fn prefix(target: u32, source: u32, instance: u32, buff: TreantBuff, seconds: f32) -> BuffPrefix {
    let definition = match buff {
        TreantBuff::Recovery => BuffDefinition::TreantRecovery,
        TreantBuff::Barrier => BuffDefinition::HealingTreantBarrier,
    };
    BuffPrefix {
        source: u32::from(wire_id(source)),
        ..BuffPrefix::timed_self(
            u32::from(wire_id(target)),
            u32::from(wire_id(0)) + instance,
            definition,
            seconds,
        )
    }
}

fn grant(target: u32, source: u32, instance: u32, buff: TreantBuff) -> Message {
    BuffApplication {
        prefix: prefix(target, source, instance, buff, DURATION_SECONDS),
        extras: None,
        suffix: &COMPACT_PADDING,
    }
    .to_message()
    .expect("compact treant buff")
}

fn active(target: u32, active: ActiveTreantBuff) -> Message {
    let seconds = active.remaining_ticks as f32 / TICK_HZ as f32;
    BuffApplication {
        prefix: prefix(target, active.source, active.instance, active.buff, seconds),
        extras: Some(SINGLE_STACK),
        suffix: &[],
    }
    .to_message()
    .expect("extended treant buff")
}

/// `barrier` writes the shield change against the recipient's own mirror.
pub(crate) fn append(
    out: &mut Vec<Message>,
    target: u32,
    source: u32,
    change: TreantRewardChange,
    barrier: impl FnOnce(&mut Vec<Message>, ActorShieldState),
) {
    match change {
        // The shot depends on each receiver's slots. See npc_projectile.
        TreantRewardChange::Launched { .. } => {}
        TreantRewardChange::Granted {
            recovery,
            barrier: shield,
        } => {
            out.push(grant(target, source, recovery, TreantBuff::Recovery));
            if let Some(shield) = shield {
                out.push(grant(target, source, shield.instance, TreantBuff::Barrier));
                barrier(out, shield.shields);
            }
        }
        TreantRewardChange::Pulse { hp, energy } => {
            let actor = u32::from(wire_id(target));
            out.push(Message::health_impact(
                actor,
                u32::from(wire_id(source)),
                hp,
                STANDARD_PRESENTATION,
                HealthImpactType::Weapon.raw(),
                0,
            ));
            out.push(
                ResourceChange {
                    actor,
                    value: energy,
                    index: ActorResource::Energy.raw(),
                    set_mode: 0,
                    flags: [1, 0],
                }
                .message(),
            );
        }
    }
}

pub(crate) fn append_snapshot(out: &mut Vec<Message>, world: &World, target: u32) {
    out.extend(
        world
            .active_treant_buffs(target)
            .map(|buff| active(target, buff)),
    );
}

#[cfg(test)]
mod tests;
