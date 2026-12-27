//! ARAL 04, actor 1504. The speed bonus and Devil's Dust channel each
//! have their own client instance. Extra volleys refresh only the latter.
use std::collections::BTreeMap;

use super::{AbilityWireState, Message, Position, TICK_HZ, World, field, packets, wire_id};
use halcyon_protocol::{BuffDefinition as Def, Opcode, PlayPointAbilityBody};
use halcyon_sim::AbilitySlot;

#[derive(Default)]
pub(super) struct State {
    volleys: BTreeMap<u32, Volley>,
    active: Vec<Effect>,
}

struct Volley {
    released: u8,
    total: u8,
}

struct Effect {
    caster: u32,
    instance: u32,
    definition: Def,
    expires: u64,
}

impl Effect {
    fn message(&self, tick: u64) -> Message {
        let actor = u32::from(wire_id(self.caster));
        packets::grant_effect(
            actor,
            actor,
            self.instance,
            self.definition,
            self.expires.saturating_sub(tick) as f32 / TICK_HZ as f32,
            None,
        )
    }
}

impl State {
    pub(super) fn retain(&mut self, world: &World) {
        let alive = |id| {
            world
                .entities
                .gameplay_index(id)
                .is_some_and(|i| world.entities.hp(i) > 0.)
        };
        self.active
            .retain(|e| e.expires > world.tick && alive(e.caster));
        self.volleys.retain(|id, _| alive(*id));
    }

    pub(super) fn resume(&self, tick: u64, visible: impl Fn(u32) -> bool, out: &mut Vec<Message>) {
        out.extend(
            self.active
                .iter()
                .filter(|e| e.expires > tick && visible(e.caster))
                .map(|e| e.message(tick)),
        );
    }
}

fn grant(
    state: &mut AbilityWireState,
    caster: u32,
    definition: Def,
    tick: u64,
    duration: u64,
) -> Message {
    let instance = state.alloc_buff();
    let effect = Effect {
        caster,
        instance,
        definition,
        expires: tick + duration,
    };
    let message = effect.message(tick);
    state.karas.active.push(effect);
    message
}

pub(in crate::abilities) fn cast(
    state: &mut AbilityWireState,
    world: &World,
    index: usize,
    slot: AbilitySlot,
    out: &mut Vec<Message>,
) {
    let source = world.entities[index].id;
    if slot == AbilitySlot::A
        && let Some(message) = out.last().filter(|m| m.is(Opcode::PlayPointAbility))
        && let Ok(play) = PlayPointAbilityBody::read_body(&message.body)
    {
        state.primary_aim.insert(source, play.coordinates);
    }
    field::reveal_cast(source, world.entities.position(index), state, out);
    if slot == AbilitySlot::C {
        let rank = world.entities.ability_ranks(index)[2].clamp(1, 3);
        state.karas.volleys.insert(
            source,
            Volley {
                released: 0,
                total: 6 + 2 * rank,
            },
        );
        out.push(grant(
            state,
            source,
            Def::KarasDevilsDust,
            world.tick,
            TICK_HZ * 18 / 10,
        ));
    }
    mistral(state, source, world.tick, out);
}

pub(in crate::abilities) fn mistral(
    state: &mut AbilityWireState,
    source: u32,
    tick: u64,
    out: &mut Vec<Message>,
) {
    out.push(grant(
        state,
        source,
        Def::KarasMistralSpeed,
        tick,
        TICK_HZ * 5,
    ));
}

pub(super) fn extension(state: &mut AbilityWireState, source: u32, tick: u64) -> Option<Message> {
    let volley = state.karas.volleys.get_mut(&source)?;
    volley.released += 1;
    if volley.released >= volley.total {
        state.karas.volleys.remove(&source);
        return None;
    }
    // #45048..49 and #75192..93/#75305..06. Only ranks that still
    // have shots left emit the half-second extension after shots 8/10.
    if !matches!(volley.released, 8 | 10) {
        return None;
    }
    Some(grant(
        state,
        source,
        Def::KarasDevilsDust,
        tick,
        TICK_HZ / 2,
    ))
}

pub(super) fn dust_height(world: &World, origin: Position) -> f32 {
    const OFFSET: f32 = 0.27;
    crate::replication::messages::movement_point(world, origin)[1] + OFFSET
}
