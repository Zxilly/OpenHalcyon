//! Varya's Arc Recursion in ARAL 01 (ff8a37e1). The control buff and
//! the two button states close by their original instance IDs.
use super::{
    AbilityWireState, EntityTemplate, Message, TICK_HZ, World, packets, seconds_to_ticks, varya,
    wire_id,
};
use halcyon_protocol::{BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix};
use halcyon_sim::{AbilitySlot, ArcRecursionPhase};
use std::collections::BTreeMap;

const CONTROL: u16 = 0x4200;
const REDASH: u16 = 0x3f33;
const CHARGING: u16 = 0x3c66;
const UNTIL_CANCELLED: u16 = 0xbc00;

// ARAL 00 #26528..27293 and ARAL 07 #6954..7059. The move button
// changes only after the first dash lands, even if it hit no targets.
enum Movement {
    Charging {
        available: u32,
        double: Option<u32>,
    },
    Moving {
        phase: ArcRecursionPhase,
        landing: u64,
    },
    Again(u32),
}

pub(super) struct Window {
    wire: u32,
    started: u64,
    expires: u64,
    control: u32,
    icon: u32,
    charging: Option<u32>,
    pressable: Option<u32>,
    movement: Option<Movement>,
}

impl Window {
    fn apply(
        &self,
        instance: u32,
        definition: Def,
        duration_bits: u16,
        remaining: Option<u64>,
    ) -> Message {
        let mut prefix = BuffPrefix {
            target: self.wire,
            source: self.wire,
            duration_bits,
            instance,
            definition: definition.as_raw(),
        };
        if let Some(ticks) = remaining {
            prefix.set_duration(ticks as f32 / TICK_HZ as f32);
        }
        // The two extended applications carry the same scene time in seconds
        // (between the surrounding 0451 clocks), including on restoration.
        let timed = definition == Def::VaryaBChargingFx
            || definition == Def::VaryaBControl && instance == self.control;
        BuffApplication {
            prefix,
            extras: timed.then_some(BuffExtras {
                stacks: 1,
                words: [(self.started as f32 / TICK_HZ as f32).to_bits(), 0, 0, 0],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Varya Arc Recursion buff")
    }

    fn charge_end(&self) -> u64 {
        self.started + seconds_to_ticks(1.1)
    }

    fn icon(&self) -> Message {
        self.apply(
            self.icon,
            Def::VaryaBComboASwapInIcon,
            UNTIL_CANCELLED,
            None,
        )
    }

    fn pressable(&self, id: u32) -> Message {
        self.apply(id, Def::VaryaBComboAPressable, UNTIL_CANCELLED, None)
    }

    pub(super) fn snapshot(&self, tick: u64, batch: &mut Vec<Message>) {
        if tick >= self.expires {
            return;
        }
        batch.push(self.apply(
            self.control,
            Def::VaryaBControl,
            CONTROL,
            Some(self.expires - tick),
        ));
        batch.push(self.icon());
        if let Some(charging) = self.charging
            && tick < self.charge_end()
        {
            batch.push(self.apply(
                charging,
                Def::VaryaBChargingFx,
                CHARGING,
                Some(self.charge_end() - tick),
            ));
        }
        if let Some(pressable) = self.pressable {
            batch.push(self.pressable(pressable));
        }
        let remaining = Some(self.expires - tick);
        match self.movement {
            Some(Movement::Charging { available, double }) => {
                batch.push(self.apply(available, Def::VaryaBMoveAvailable, CONTROL, remaining));
                if let Some(double) = double {
                    batch.push(self.apply(double, Def::VaryaBDoubleDash, CONTROL, remaining));
                }
            }
            Some(Movement::Again(button)) => {
                batch.push(self.apply(button, Def::VaryaBMoveDefaultAvailable, REDASH, remaining));
            }
            _ => {}
        }
    }

    pub(super) fn last_dash(&self) -> bool {
        matches!(
            self.movement,
            Some(Movement::Moving {
                phase: ArcRecursionPhase::Early | ArcRecursionPhase::Redash,
                ..
            })
        )
    }

    fn stop_movement(&mut self, batch: &mut Vec<Message>) {
        let ids = match self.movement.take() {
            Some(Movement::Charging { available, double }) => [Some(available), double],
            Some(Movement::Again(button)) => [Some(button), None],
            _ => return,
        };
        for id in ids.into_iter().flatten() {
            batch.extend(packets::end_buff(self.wire, id, false));
        }
    }

    fn stop_charging(&mut self, tick: u64, batch: &mut Vec<Message>) {
        if let Some(id) = self.charging.take()
            && tick < self.charge_end()
        {
            batch.extend(packets::end_buff(self.wire, id, false));
        }
    }

    pub(super) fn close_control(&mut self, tick: u64, batch: &mut Vec<Message>) {
        self.stop_charging(tick, batch);
        self.stop_movement(batch);
        batch.extend(packets::end_buff(self.wire, self.control, false));
    }

    pub(super) fn close_buttons(&self, batch: &mut Vec<Message>) {
        batch.extend(packets::end_buff(self.wire, self.icon, false));
        if let Some(id) = self.pressable {
            batch.extend(packets::end_buff(self.wire, id, false));
        }
    }
}

pub(in crate::abilities) fn start(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
) -> Option<Vec<Message>> {
    let idx = world.entities.gameplay_index(source)?;
    if world.entities[idx].type_id != EntityTemplate::Varya.as_raw()
        || state.arc_recursions.contains_key(&source)
    {
        return None;
    }
    let (1, remaining) = world.actor_ability_recast_stage(source, AbilitySlot::B)? else {
        return None;
    };
    let control = state.alloc_buff();
    let charging = state.alloc_buff();
    let available = world.is_aral_lane().then(|| state.alloc_buff());
    let window = Window {
        wire: u32::from(wire_id(source)),
        started: world.tick,
        expires: world.tick + seconds_to_ticks(remaining),
        control,
        icon: state.alloc_buff(),
        charging: Some(charging),
        pressable: None,
        movement: available.map(|available| Movement::Charging {
            available,
            double: None,
        }),
    };
    let mut batch = vec![
        window.apply(control, Def::VaryaBControl, CONTROL, None),
        window.icon(),
        window.apply(charging, Def::VaryaBChargingFx, CHARGING, None),
    ];
    if let Some(button) = available {
        batch.push(window.apply(button, Def::VaryaBMoveAvailable, CONTROL, None));
    }
    state.arc_recursions.insert(source, window);
    Some(batch)
}

pub(in crate::abilities) fn dash(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    phase: ArcRecursionPhase,
    batch: &mut Vec<Message>,
) {
    if (phase == ArcRecursionPhase::Early && !world.is_aral_lane())
        || !state.arc_recursions.contains_key(&source)
    {
        return;
    }
    let quick = varya::quick_spear(state, source, world.tick);
    let refresh = state.alloc_buff();
    let window = state
        .arc_recursions
        .get_mut(&source)
        .expect("active Arc Recursion");
    window.stop_charging(world.tick, batch);
    if world.is_aral_lane() {
        window.stop_movement(batch);
        window.movement = Some(Movement::Moving {
            phase,
            landing: world.tick + seconds_to_ticks(ArcRecursionPhase::DASH_SECONDS),
        });
    }
    if let Some((2, remaining)) = world.actor_ability_recast_stage(source, AbilitySlot::B) {
        window.expires = world.tick + seconds_to_ticks(remaining);
    }
    batch.push(quick);
    batch.push(window.apply(refresh, Def::VaryaBControl, REDASH, None));
}

pub(super) fn interrupt(
    state: &mut AbilityWireState,
    source: u32,
    tick: u64,
    batch: &mut Vec<Message>,
) {
    if let Some(mut window) = state.arc_recursions.remove(&source) {
        window.close_control(tick, batch);
        window.close_buttons(batch);
    }
}

// ff8a37e1 i=36578..36582 and ARAL 07 #7055..7059. Both final moves
// cancel A_Queue after removing the control and both button states.
pub(in crate::abilities) fn finish_redash(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    batch: &mut Vec<Message>,
) {
    let Some(mut window) = state.arc_recursions.remove(&source) else {
        return;
    };
    window.close_control(world.tick, batch);
    if let Some([_, ready, _]) = world.actor_cooldowns(source)
        && ready > world.tick
    {
        batch.push(packets::modify_cooldown(
            window.wire,
            super::fnv1a_32("Ability__Varya__B"),
            (ready - world.tick) as f32 / TICK_HZ as f32,
            halcyon_protocol::CooldownMode::Set,
        ));
    }
    window.close_buttons(batch);
    let queue = super::lookup_hero_ability_slots_by_raw(EntityTemplate::Varya.as_raw())
        .and_then(|slots| slots.index_of("Ability__Varya__A_Queue"))
        .expect("Varya spear queue");
    batch.push(packets::cancel_ability(window.wire, queue, false));
}

pub(in crate::abilities) fn land(
    world: &World,
    state: &mut AbilityWireState,
) -> BTreeMap<u32, Vec<Message>> {
    let arrivals: Vec<_> = state
        .arc_recursions
        .iter()
        .filter_map(|(&source, window)| match window.movement {
            Some(Movement::Moving { phase, landing }) if world.tick >= landing => {
                Some((source, phase))
            }
            _ => None,
        })
        .collect();
    let mut updates = BTreeMap::<u32, Vec<Message>>::new();
    for (source, phase) in arrivals {
        let batch = updates.entry(source).or_default();
        if phase == ArcRecursionPhase::Charged
            && world
                .actor_ability_recast_stage(source, AbilitySlot::B)
                .is_some()
        {
            let button = state.alloc_buff();
            let window = state
                .arc_recursions
                .get_mut(&source)
                .expect("active movement");
            window.movement = Some(Movement::Again(button));
            batch.push(window.apply(button, Def::VaryaBMoveDefaultAvailable, REDASH, None));
        } else {
            finish_redash(world, state, source, batch);
        }
    }
    updates
}

pub(in crate::abilities) fn tick(
    world: &World,
    state: &mut AbilityWireState,
    cleanup: &mut BTreeMap<u32, Vec<Message>>,
) {
    if state.arc_recursions.is_empty() {
        return;
    }
    let mut windows = std::mem::take(&mut state.arc_recursions);
    windows.retain(|&source, window| {
        if let Some(Movement::Moving { landing, .. }) = window.movement {
            if landing == world.tick && window.last_dash() {
                cleanup
                    .entry(source)
                    .or_default()
                    .push(packets::modify_cooldown(
                        window.wire,
                        crate::abilities::cooldowns::SHARED_ATTACK_KEY,
                        0.,
                        halcyon_protocol::CooldownMode::Set,
                    ));
            }
            return true;
        }
        if world.tick >= window.expires
            || world
                .actor_ability_recast_stage(source, AbilitySlot::B)
                .is_none()
        {
            if world
                .entities
                .gameplay_index(source)
                .is_some_and(|idx| world.entities.hp(idx) > 0.)
            {
                let batch = cleanup.entry(source).or_default();
                window.close_control(world.tick, batch);
                window.close_buttons(batch);
            }
            return false;
        }
        // ARAL 01: all seven 971s arrived one 10 Hz resource update after 970.
        if window.pressable.is_none()
            && world.tick >= window.started + seconds_to_ticks(0.1)
            && world.varya_quick_spear_ready(source)
            && world.entities.gameplay_index(source).is_some_and(|idx| {
                world.entities.hp(idx) > 0.
                    && world.entities.ability_ranks(idx)[super::sim_slot_idx(AbilitySlot::A)] > 0
            })
        {
            let instance = state.alloc_buff();
            window.pressable = Some(instance);
            cleanup
                .entry(source)
                .or_default()
                .push(window.pressable(instance));
        }
        // The double-dash hint appears 0.7–0.8 s after the opening play
        // in each of the seven observed charged moves.
        if let Some(Movement::Charging { ref mut double, .. }) = window.movement
            && double.is_none()
            && world.tick >= window.started + seconds_to_ticks(0.8)
        {
            let instance = state.alloc_buff();
            *double = Some(instance);
            cleanup.entry(source).or_default().push(window.apply(
                instance,
                Def::VaryaBDoubleDash,
                CONTROL,
                None,
            ));
        }
        true
    });
    state.arc_recursions = windows;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varya_charge_words_and_compact_refresh_match_aral_01() {
        // Unpadded ff8a37e1 bodies at i=36036 and 36340. Normalize the
        // scene time to the nearest simulation tick.
        let w = Window {
            wire: 1504,
            started: 3467,
            expires: 3527,
            control: 8585,
            charging: Some(8586),
            icon: 8587,
            pressable: None,
            movement: None,
        };
        const CLOCK_WORD: std::ops::Range<usize> = 18..22;
        let mut body: [u8; 34] = [
            0, 0, 5, 224, 0, 0, 5, 224, 0x42, 0, 0, 0, 0x21, 0x89, 0x03, 0xc9, 0, 1, 0x43, 0x2d,
            0x57, 0x76, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        body[CLOCK_WORD].copy_from_slice(&173.35f32.to_be_bytes());
        let control = w.apply(w.control, Def::VaryaBControl, CONTROL, None);
        assert_eq!(&control.body[..], &body);
        let refresh = w.apply(8647, Def::VaryaBControl, REDASH, None);
        assert_eq!(
            &refresh.body[..],
            &[
                0, 0, 5, 224, 0, 0, 5, 224, 0x3f, 0x33, 0, 0, 0x21, 0xc7, 0x03, 0xc9
            ]
        );
    }
}
