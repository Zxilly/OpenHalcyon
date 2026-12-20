//! ARAL and Solo Rise reveal the tower after each rotation, including stop and idle.
use super::{Batch, Message, TowerAggro, TowerState, TurretAbilitySelector, View, World, messages};
use crate::replication::attack_reveal_buff_message;
use halcyon_protocol::BuffDefinition;

const PULSE_TICKS: u64 = halcyon_sim::TICK_HZ / 10;

impl TowerState {
    fn waiting_for_death_clear(&mut self, tick: u64) -> bool {
        // The original sends the clear about 100 ms after 0430. Movement
        // runs before deaths in a seat frame, so never clear on that tick.
        tick < *self.clear_at.get_or_insert(tick + PULSE_TICKS)
    }
}

fn clear(slot: u8) -> Message {
    TowerAggro {
        tower_slot: slot,
        target_slot: None,
    }
    .message()
    .unwrap()
}

impl View {
    pub(super) fn clear_fallen_aral_tower(
        &mut self,
        tower: u32,
        slot: u8,
        tick: u64,
        out: &mut Batch,
    ) {
        // All 35 tower deaths clear once, including three already idle
        // towers. A receiver which never saw the tower has no state.
        if let Some(previous) = self.previous.get_mut(&tower)
            && !previous.waiting_for_death_clear(tick)
        {
            self.previous.remove(&tower);
            out.push(clear(slot));
        }
    }

    pub(super) fn append_rotation(
        &mut self,
        world: &World,
        tower: u32,
        map_slot: u8,
        slot: u8,
        target: Option<(u32, u8)>,
        out: &mut Batch,
    ) {
        use TurretAbilitySelector::{Idle, RotateTowardsTarget, StopRotatingToTarget};
        let state = self.previous.entry(tower).or_default();
        // Six c65272bb acquisitions share the idle timestamp. Never
        // postpone a new Solo lock beyond its first attack reveal.
        if world.tick < state.idle_until
            && !(world.is_solo_rise()
                && target.is_some()
                && world
                    .entities
                    .gameplay_index(tower)
                    .is_some_and(|i| world.attack_revealed_this_tick(i)))
        {
            return;
        }
        // Defeated lane minions have already left the world by this phase.
        // Losing a receiver's slot alone still leaves a live gameplay actor.
        let fallen = state.target.is_some_and(|(actor, _)| {
            world
                .entities
                .gameplay_index(actor)
                .is_none_or(|i| world.entities.hp(i) <= 0.)
        });
        if fallen && state.waiting_for_death_clear(world.tick) {
            return;
        }

        // Scene slots can differ between observers. Use the canonical map
        // slot for the effect instance so both views see the same pulse.
        // Reserve four selectors per slot and 64 slots per tick. The high
        // byte separates these from the room's ordinary attack instances.
        const REVEAL_BASE: u32 = 0x3200_0000;
        const SLOTS_PER_TICK: u32 = 64;
        const TICKS_PER_CYCLE: u64 = 1 << 16;
        let tick = (world.tick % TICKS_PER_CYCLE) as u32;
        let base = REVEAL_BASE + (tick * SLOTS_PER_TICK + u32::from(map_slot)) * 4;
        let rotation = |batch: &mut Batch, actor, selector: TurretAbilitySelector| {
            batch.push(Message::ability_target_used(
                u32::from(messages::wire_id(tower)),
                u32::from(messages::wire_id(actor)),
                selector as u8,
            ));
            batch.extend(attack_reveal_buff_message(
                tower,
                base + selector as u32,
                BuffDefinition::Revealed,
            ));
        };

        if state.target.is_some() && (fallen || target.is_none()) {
            // A living target leaving range produces two clears. A fallen
            // target has only the clear between stop and idle.
            if !fallen {
                out.push(clear(slot));
            }
            rotation(out, tower, StopRotatingToTarget);
            out.push(clear(slot));
            rotation(out, tower, Idle);
            // The median delay to reacquisition was 106 ms in ARAL and
            // 140 ms in Solo Rise. Sample the current target next pulse.
            *state = TowerState {
                idle_until: world.tick + PULSE_TICKS,
                ..TowerState::default()
            };
            return;
        }
        if target.is_none() {
            out.push(clear(slot));
        }
        if let Some((id, target_slot)) = target {
            // A direct switch onto an attacking hero has no stop or idle.
            out.push(
                TowerAggro {
                    tower_slot: slot,
                    target_slot: Some(target_slot),
                }
                .message()
                .unwrap(),
            );
            rotation(out, id, RotateTowardsTarget);
        }
        *state = TowerState {
            target,
            ..TowerState::default()
        };
    }
}
