//! c65272bb: each of the 38 damaging impacts on Idris (1522), including
//! both hits at 35.020 s and the lethal hit at 99.385 s, immediately owns
//! one 826. Checkpoints retain the first instance until the window lapses.

use super::{
    AbilityWireState, BuffDefinition, CombatEvent, EntityTemplate, Event, Kind, Message, TICK_HZ,
    World, wire_id,
};
use halcyon_protocol::{BuffApplication, BuffExtras, BuffPrefix, ImpactBody, Opcode};

#[derive(Default)]
pub(super) struct BarrierLockout {
    first: u32,
    until: u64,
    last_tick: u64,
    // Event indices are shared by the two teams and the observer projection.
    hits: Vec<(usize, u32)>,
}

impl BarrierLockout {
    pub(super) fn snapshot(&self, actor: u32, tick: u64) -> Option<Message> {
        if self.until <= tick {
            return None;
        }
        let seconds = (self.until - tick) as f32 / TICK_HZ as f32;
        BuffApplication {
            prefix: BuffPrefix::timed_self(
                u32::from(wire_id(actor)),
                self.first,
                BuffDefinition::IdrisABarrierLockout,
                seconds,
            ),
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .ok()
    }
}

impl AbilityWireState {
    /// Attach the lockout to an actual negative impact in this view. A heal,
    /// a filtered hit or a self-cost cannot create an application by itself.
    pub(crate) fn append_idris_lockout(
        &mut self,
        world: &World,
        event: &Event,
        event_index: usize,
        batch: &mut Vec<Message>,
        start: usize,
    ) {
        let Event::Combat(CombatEvent::Damage { source, target, .. }) = *event else {
            return;
        };
        let Some(index) = world.entities.gameplay_index(target) else {
            return;
        };
        if source == target
            || source == 0
            || world.entities[index].kind != Kind::Hero
            || world.entities[index].type_id != EntityTemplate::Idris.as_raw()
            || world.entities.ability_ranks(index)[0] == 0
        {
            return;
        }
        let actor = u32::from(wire_id(target));
        if !batch.get(start).is_some_and(|hit| {
            hit.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&hit.body)
                    .is_ok_and(|body| body.target == actor && body.operand < 0.)
        }) {
            return;
        }
        let tick = world.tick;
        self.maybe_reset_for_tick(tick);
        let duration = world.idris_barrier_lockout_ticks(index);
        let previous = self
            .idris_lockouts
            .get(&target)
            .filter(|lock| lock.last_tick == tick)
            .and_then(|lock| lock.hits.iter().find(|(idx, _)| *idx == event_index))
            .map(|(_, instance)| *instance);
        let instance = previous.unwrap_or_else(|| {
            let id = self.alloc_buff();
            let lock = self.idris_lockouts.entry(target).or_default();
            if lock.until <= tick {
                lock.first = id;
            }
            if lock.last_tick != tick {
                lock.hits.clear();
            }
            lock.last_tick = tick;
            lock.until = tick + duration;
            lock.hits.push((event_index, id));
            id
        });
        batch.push(
            BuffApplication {
                prefix: BuffPrefix::timed_self(
                    actor,
                    instance,
                    BuffDefinition::IdrisABarrierLockout,
                    duration as f32 / TICK_HZ as f32,
                ),
                extras: None,
                suffix: &[0; 6],
            }
            .to_message()
            .expect("Idris lockout body"),
        );
    }
}
