//! Match the client's button with a live simulation override. The catalog
//! also lists sub-actions (e.g. Idris A) and Malene's alternate form under
//! Recast. Only buttons registered by a wire override require a live window.
use super::{AbilitySlot, CastTarget, CatalogSlotRole, SelectorSpec, slot_index};
use halcyon_data::{
    AbilitySlot as DataSlot, EntityTemplate,
    ability_profiles::{RecastWireSpec, hero_ability_profile},
    lookup_hero_ability_slots_by_raw,
};
use halcyon_sim::World;

pub(in crate::abilities) struct RecastButtons {
    pub(in crate::abilities) spec: &'static RecastWireSpec,
    second: Option<u8>,
}

impl RecastButtons {
    pub(in crate::abilities) fn for_slot(hero: u16, slot: AbilitySlot, form: u8) -> Option<Self> {
        let profile = hero_ability_profile(hero)?;
        let spec = profile
            .slot(DataSlot::ALL[slot_index(slot)], form)
            .recast
            .as_ref()?;
        // Three-Ring Circus advances A1 -> A2 -> A3. In ARAL 00 all
        // seven charged Arc Recursions accept 0412/5 then 0412/6.
        let second = match (profile.template, slot) {
            (EntityTemplate::Ozo, AbilitySlot::A) => Some("Ability__Ozo__A3"),
            (EntityTemplate::Varya, AbilitySlot::B) => Some("Ability__Varya__B_Move_Default"),
            _ => None,
        }
        .and_then(|name| lookup_hero_ability_slots_by_raw(hero)?.index_of(name));
        Some(Self { spec, second })
    }

    pub(in crate::abilities) fn selector(&self, stage: u8) -> u8 {
        if stage == 2 {
            self.second.unwrap_or(self.spec.override_selector)
        } else {
            self.spec.override_selector
        }
    }
}

impl SelectorSpec {
    pub(super) fn matches_action(
        &self,
        world: &World,
        actor: u32,
        hero: u16,
        target: CastTarget,
    ) -> bool {
        let slot = self.role.slot();
        let recast = self.role == CatalogSlotRole::Recast(slot);
        if hero == EntityTemplate::Idris.as_raw() && slot == AbilitySlot::C {
            // Shimmer Strike first attaches to a hero, then leaps to a point.
            let attached = world.actor_ability_recast_stage(actor, slot).is_some();
            return recast == attached
                && matches!(
                    (attached, target),
                    (true, CastTarget::Point(_)) | (false, CastTarget::Entity(_))
                );
        }
        let Some(buttons) = RecastButtons::for_slot(hero, slot, world.kit_form(actor)) else {
            return true;
        };
        // A staged sequence owns the whole button set, including the
        // original key. A played child such as Varya's 7 cannot advance it.
        // Rona's two targeted presses use distinct selectors even when
        // they strike the same victim (ARAL 04 #4995 and #5346).
        if buttons.second.is_some()
            || (hero == EntityTemplate::Rona.as_raw() && slot == AbilitySlot::B)
        {
            return match world.actor_ability_recast_stage(actor, slot) {
                Some((stage, _)) => recast && buttons.selector(stage) == self.selector,
                None => !recast,
            };
        }
        !recast
            || self.selector != buttons.spec.override_selector
            || world.actor_ability_recast_stage(actor, slot).is_some()
    }
}
