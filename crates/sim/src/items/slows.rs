//! Equipment slows keep their caster and deadline. The strongest factor
//! still wins against other slows, including a shorter ability slow.
use crate::{Event, ItemEvent, ItemSlow, Kind, Room};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct TimedSlow {
    pub source: u32,
    pub item: ItemSlow,
    pub factor: f32,
    pub until: u64,
    instance: u32,
}

impl TimedSlow {
    fn event(self, target: u32, tick: u64) -> ItemEvent {
        ItemEvent::EquipmentSlow {
            source: self.source,
            target,
            item: self.item,
            instance: self.instance,
            duration_ticks: self.until.saturating_sub(tick),
        }
    }
}

impl Room<'_> {
    pub fn aral_item_slows(&self, actor: u32) -> impl Iterator<Item = ItemEvent> + '_ {
        self.index(actor)
            .into_iter()
            .flat_map(|i| &self.entities.status(i).item_slows)
            .filter(|s| s.until > self.state.tick)
            .map(move |s| s.event(actor, self.state.tick))
    }

    pub(super) fn apply_item_slow(
        &mut self,
        source: u32,
        index: usize,
        item: ItemSlow,
        strength: f32,
        events: &mut Vec<Event>,
    ) {
        if let Some(slow) = self.attach_item_slow(source, index, item, strength) {
            // Pulseweave's slows follow all of its burst damage (04 #70599..70617).
            events.push(slow.into());
        }
    }

    pub(super) fn attach_item_slow(
        &mut self,
        source: u32,
        index: usize,
        item: ItemSlow,
        strength: f32,
    ) -> Option<ItemEvent> {
        let rules = &self.state.shop.effect_rules.passive;
        let duration = match item {
            ItemSlow::Frostburn => rules.frostburn_duration,
            ItemSlow::Pulseweave => rules.pulseweave_slow_duration,
        };
        let tick = self.state.tick;
        if !self.is_aral_lane() {
            super::actives::apply_slow(&mut self.entities, source, index, tick, strength, duration);
            return None;
        }
        if duration == 0 || self.entities.status(index).blocks_movement_impairment(tick) {
            return None;
        }
        let instance = self.state.next_id;
        self.state.next_id = instance.checked_add(1)?;
        let target = self.entities[index].id;
        let slow = TimedSlow {
            source,
            item,
            factor: (1. - strength).clamp(0.1, 1.),
            until: tick + duration,
            instance,
        };
        if self.entities.hp(index) > 0. && self.entities[index].kind != Kind::Crystal {
            let active = &mut self.entities.status_mut(index).item_slows;
            active.retain(|s| s.until > tick && (s.item, s.source) != (item, source));
            active.push(slow);
        }
        Some(slow.event(target, tick))
    }
}
