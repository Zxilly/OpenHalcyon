//! Team-wipe effects. 043E is self-sourced. The client needs separate
//! attribute deltas for the lane-unit bonuses and a single level increment.
use super::messages::wire_id;
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix,
    LevelUpBody, Message,
};
use halcyon_sim::{AceBuff, AceChange, AceEffect, TICK_HZ, World};

const SPEED_LAYER_TWO: u8 = 28;
const ATTACK_SPEED: u8 = 15;

fn definition(buff: AceBuff) -> BuffDefinition {
    match buff {
        AceBuff::Regeneration => BuffDefinition::Ace,
        AceBuff::Minion => BuffDefinition::MinionAce,
    }
}

pub(crate) fn append(out: &mut Vec<Message>, target: u32, effect: AceEffect, change: AceChange) {
    let actor = u32::from(wire_id(target));
    let instance = u32::from(wire_id(0)) + effect.instance;
    let seconds = effect.remaining_ticks as f32 / TICK_HZ as f32;
    match change {
        AceChange::Apply { .. } => {
            out.push(
                BuffApplication {
                    prefix: BuffPrefix::timed_self(
                        actor,
                        instance,
                        definition(effect.buff),
                        seconds,
                    ),
                    extras: None,
                    suffix: &[],
                }
                .to_message()
                .expect("compact ace buff"),
            );
        }
        AceChange::Refresh => {
            out.push(
                BuffMutation {
                    target: actor,
                    instance,
                    change: BuffChange::Duration(seconds),
                    padding: &[],
                }
                .to_message()
                .expect("renew ace buff"),
            );
            return;
        }
        AceChange::Remove => {}
    }
    if effect.buff != AceBuff::Minion {
        return;
    }
    // Both 3v3 wipes use exactly these three additive layers. On death the
    // same three negative deltas follow 0430. The awarded level persists.
    let sign = if change == AceChange::Remove { -1. } else { 1. };
    let speed = AttributeChange::flat_move_speed(actor, sign * AceBuff::MOVE_SPEED);
    out.extend([
        speed.message(),
        AttributeChange {
            index: SPEED_LAYER_TWO,
            layer: 2,
            ..speed
        }
        .message(),
        AttributeChange {
            index: ATTACK_SPEED,
            value: sign * AceBuff::ATTACK_SPEED,
            ..speed
        }
        .message(),
    ]);
    if let AceChange::Apply { level_up: true } = change {
        out.push(LevelUpBody { actor, operand: 1 }.encode_padded());
    }
}

pub(crate) fn append_snapshot(out: &mut Vec<Message>, world: &World, target: u32) {
    if let Some(effect) = world.ace_effect(target) {
        append(out, target, effect, AceChange::Apply { level_up: false });
    }
}

pub(crate) fn recordable(buff: BuffApplication<'_>, kind: AceBuff) -> bool {
    let p = buff.prefix;
    p.source == p.target
        && p.instance > u32::from(wire_id(0))
        && buff.extras.is_none()
        && p.duration() > 0.
        && p.duration() <= kind.duration() as f32 / TICK_HZ as f32
        && match kind {
            AceBuff::Regeneration => (1500..=1509).contains(&p.target),
            AceBuff::Minion => (1510..u32::from(u16::MAX)).contains(&p.target),
        }
}

#[cfg(test)]
mod tests;
