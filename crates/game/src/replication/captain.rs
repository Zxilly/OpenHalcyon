//! The captain's permanent 216 and its 217 pulses use separate instances.
//! Live messages are compact. VGR checkpoints use the extended one-stack form.
use super::messages::wire_id;
use halcyon_protocol::{BuffApplication, BuffDefinition, BuffExtras, BuffPrefix, Message};
use halcyon_sim::{Kind, TICK_HZ, World, maps::rise_lane::CaptainEffect};

pub(crate) fn apply(actor: u32, effect: CaptainEffect, tick: u64, checkpoint: bool) -> Message {
    let (definition, duration_bits) = if actor == effect.source {
        (
            BuffDefinition::MinionCaptain,
            BuffApplication::INFINITE_DURATION_BITS,
        )
    } else {
        let seconds = effect.remaining(tick) as f32 / TICK_HZ as f32;
        (
            BuffDefinition::MinionCaptainBuff,
            BuffPrefix::truncated_duration_bits(seconds),
        )
    };
    BuffApplication {
        prefix: BuffPrefix {
            target: u32::from(wire_id(actor)),
            source: u32::from(wire_id(effect.source)),
            duration_bits,
            instance: u32::from(wire_id(0)) + effect.instance,
            definition: definition.as_raw(),
        },
        extras: checkpoint.then_some(BuffExtras {
            stacks: 1,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("captain buff layout")
}

/// Restore an existing aura when the last of its two actors enters
/// the viewer's scene. Pulses from this tick follow in the event phase.
pub(super) fn on_declaration(
    out: &mut Vec<Message>,
    world: &World,
    known: impl Fn(u32) -> bool,
    added: impl Fn(u32) -> bool,
) {
    for actor in world
        .entities
        .iter_views()
        .filter(|a| a.kind == Kind::Minion && known(a.id))
    {
        let (passive, aura) = world.captain_effects(actor.id);
        for effect in [passive, aura].into_iter().flatten() {
            if effect.started < world.tick
                && known(effect.source)
                && (added(actor.id) || added(effect.source))
            {
                out.push(apply(actor.id, effect, world.tick, false));
            }
        }
    }
}

/// A captain can appear later than its recipients in declaration order.
pub(crate) fn snapshot(
    out: &mut Vec<Message>,
    world: &World,
    declared: impl Fn(u32) -> bool,
    checkpoint: bool,
) {
    for actor in world
        .entities
        .iter_views()
        .filter(|a| a.kind == Kind::Minion && declared(a.id))
    {
        let (passive, aura) = world.captain_effects(actor.id);
        for effect in [passive, aura].into_iter().flatten() {
            if declared(effect.source) {
                out.push(apply(actor.id, effect, world.tick, checkpoint));
            }
        }
    }
}
