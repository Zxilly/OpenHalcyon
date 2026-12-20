//! ARAL passive activations are tied to the damage component that caused
//! them. Repeated hits on the opening tick get distinct effect IDs and
//! share one timer and one delayed burst.
use crate::{BasicItem, DefensiveItem, ItemEvent, Room};

impl Room<'_> {
    fn aral_defense(&self, index: usize, item: DefensiveItem) -> Option<ItemEvent> {
        let rt = self.entities.item_runtime(index)?;
        let owner = &self.entities[index];
        let (instance, ready, until) = match item {
            DefensiveItem::SeraphicShell if owner.has_item(BasicItem::SeraphicShell) => (
                rt.seraphic_effect?,
                rt.seraphic_ready,
                rt.seraphic_window_until,
            ),
            DefensiveItem::Pulseweave if owner.has_item(BasicItem::Pulseweave) => (
                rt.pulseweave_effect?,
                rt.pulseweave_ready,
                rt.pulseweave_burst.map_or(0, |b| b.detonate_tick),
            ),
            _ => return None,
        };
        (ready > self.state.tick).then(|| ItemEvent::DefenseTriggered {
            actor: owner.id,
            item,
            instance,
            cooldown_ticks: ready - self.state.tick,
            duration_ticks: until.saturating_sub(self.state.tick),
        })
    }

    pub fn aral_defenses(&self, actor: u32) -> impl Iterator<Item = ItemEvent> + '_ {
        let index = self.index(actor);
        [DefensiveItem::SeraphicShell, DefensiveItem::Pulseweave]
            .into_iter()
            .filter_map(move |item| self.aral_defense(index?, item))
    }

    pub(super) fn trigger_defense(
        &mut self,
        index: usize,
        item: DefensiveItem,
    ) -> Option<ItemEvent> {
        let instance = self.state.next_id;
        self.state.next_id = instance.checked_add(1)?;
        let rt = self.entities.item_runtime_or_insert(index);
        match item {
            DefensiveItem::SeraphicShell => rt.seraphic_effect = Some(instance),
            DefensiveItem::Pulseweave => rt.pulseweave_effect = Some(instance),
        }
        self.aral_defense(index, item)
    }
}
