//! ARAL, Standard Blitz and Sovereign's Rise starters occupy native slots independently of shop modifiers.
#[cfg(test)]
use crate::World;
use crate::{BasicItem, Entity, HeldItem, Room};

pub const ARAL_ITEM_CAPACITY: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AralItem {
    pub template: u32,
    pub instance: u32,
    pub stacks: u8,
}

impl AralItem {
    /// A stack adds units to a single action. Passive equipment owns none.
    /// Readiness and silence affect use, not the presence of the action.
    pub fn has_activation(self) -> bool {
        if matches!(self.instance, 0 | u32::MAX) || self.stacks == 0 {
            return false;
        }
        match AralStarter::from_instance(self.instance) {
            Some(starter) => self.template == starter.grant().template,
            None => BasicItem::from_template(self.template)
                .and_then(BasicItem::activation)
                .is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AralStarter {
    HealingFlask,
    VisionTotem,
}

impl AralStarter {
    pub(super) fn from_instance(instance: u32) -> Option<Self> {
        [Self::HealingFlask, Self::VisionTotem]
            .into_iter()
            .find(|starter| starter.grant().instance == instance)
    }

    pub const fn grant(self) -> AralItem {
        match self {
            Self::HealingFlask => AralItem {
                template: 457,
                instance: 2000,
                stacks: 1,
            },
            Self::VisionTotem => AralItem {
                template: 526,
                instance: 2001,
                stacks: 1,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AralInventory {
    slots: [Option<AralItem>; ARAL_ITEM_CAPACITY],
    next_instance: u32,
}

impl AralInventory {
    pub(crate) fn starting() -> Self {
        let mut slots = [None; ARAL_ITEM_CAPACITY];
        let totem = AralStarter::VisionTotem.grant();
        slots[0] = Some(AralStarter::HealingFlask.grant());
        slots[1] = Some(totem);
        Self {
            slots,
            next_instance: totem.instance + 1,
        }
    }

    pub fn slots(&self) -> &[Option<AralItem>; ARAL_ITEM_CAPACITY] {
        &self.slots
    }

    pub(crate) fn next_instance(&self) -> u32 {
        self.next_instance
    }

    /// Current grants can reproduce the exact native slots only with no internal gap.
    pub fn is_dense(&self) -> bool {
        let first_free = self
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.slots.len());
        self.slots[first_free..].iter().all(Option::is_none)
    }

    pub(crate) fn with_transient_grant(&self) -> Option<Self> {
        let mut next = self.clone();
        next.next_instance = self.next_instance.checked_add(1)?;
        Some(next)
    }

    pub(crate) fn partial_stack(&self, kind: BasicItem) -> Option<u32> {
        let capacity = kind.stack_capacity();
        if capacity == 1 {
            return None;
        }
        self.slots
            .iter()
            .flatten()
            .filter(|item| item.template == kind.template() && item.stacks < capacity)
            .map(|item| item.instance)
            .min()
    }

    /// Return true when the physical slot has become empty.
    fn remove_held(&mut self, held: HeldItem) -> Result<bool, &'static str> {
        let slot = self
            .slots
            .iter_mut()
            .find(|slot| {
                slot.is_some_and(|item| {
                    item.instance == held.instance && item.template == held.kind.template()
                })
            })
            .ok_or("item slot missing")?;
        if let Some(item) = slot
            && item.stacks > 1
        {
            item.stacks -= 1;
            return Ok(false);
        }
        *slot = None;
        Ok(true)
    }

    pub(crate) fn with_purchase(&self, consumed: &[HeldItem], granted: HeldItem) -> Option<Self> {
        let mut next = self.clone();
        for item in consumed {
            if !next.remove_held(*item).ok()? {
                return None;
            }
        }
        if let Some(stack) = next
            .slots
            .iter_mut()
            .flatten()
            .find(|s| s.instance == granted.instance)
        {
            if stack.template != granted.kind.template()
                || stack.stacks >= granted.kind.stack_capacity()
            {
                return None;
            }
            stack.stacks += 1;
        } else {
            let empty = next.slots.iter_mut().find(|slot| slot.is_none())?;
            *empty = Some(AralItem {
                template: granted.kind.template(),
                instance: granted.instance,
                stacks: 1,
            });
            next.next_instance = next.next_instance.max(granted.instance.checked_add(1)?);
        }
        Some(next)
    }
}

impl Entity {
    /// Keep the slot and the active item until the last unit is used or sold.
    pub(crate) fn consume_inventory_unit(&mut self, offset: usize) -> Result<(), &'static str> {
        let held = *self.inventory.get(offset).ok_or("item not held")?;
        if let Some(slots) = self.aral_inventory.as_mut()
            && !slots.remove_held(held)?
        {
            return Ok(());
        }
        self.inventory.remove(offset);
        Ok(())
    }
}

impl Room<'_> {
    /// A validated active connection may swap two occupied native ARAL positions.
    pub fn reorder_aral_items(&mut self, actor: u32, indices: [u8; 2]) -> bool {
        let Some(index) = self.index(actor) else {
            return false;
        };
        let Some(inventory) = self.entities[index].aral_inventory.as_mut() else {
            return false;
        };
        let [left, right] = indices.map(usize::from);
        if self.state.winner.is_some()
            || left == right
            || ![left, right]
                .into_iter()
                .all(|slot| inventory.slots.get(slot).is_some_and(Option::is_some))
        {
            return false;
        }
        inventory.slots.swap(left, right);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BasicItem::*;

    #[test]
    fn full_inventory_still_tops_up_a_stack_then_sells_one_unit_at_a_time() {
        let mut world = World::new(12, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(0, 50_000);
        world.entities.set_gold(1, 50_000);
        let trap = world.purchase(1, ScoutTrap).unwrap().granted;
        let other = world.purchase(2, ScoutTrap).unwrap().granted;
        assert_eq!(trap.instance, 2002);
        assert_eq!(other.instance, trap.instance);
        for _ in 0..5 {
            world.purchase(1, WeaponBlade).unwrap();
        }
        assert!(world.reorder_aral_items(1, [2, 7]));
        for count in 2..=5 {
            let before = world.entities.gold(0);
            let sale = world.purchase(1, ScoutTrap).unwrap();
            assert_eq!(sale.delivery, crate::PurchaseDelivery::Stack);
            assert_eq!(sale.granted, trap);
            assert_eq!(before - world.entities.gold(0), 50);
            assert_eq!(world.hero_item_wire_slots(0)[7].stacks, count);
        }
        let before = world.state_digest();
        assert!(world.purchase(1, ScoutTrap).is_err());
        assert_eq!(before, world.state_digest());
        for count in (0..5).rev() {
            let before = world.entities.gold(0);
            let sale = world.sell_item(1, trap.instance).unwrap();
            assert_eq!(world.entities.gold(0), before + sale.refund);
            let slots = world.hero_item_wire_slots(0);
            assert_eq!(slots.get(7).map_or(0, |s| s.stacks), count);
            assert_eq!(world.hero_item_wire_slots(1)[2].stacks, 1);
        }
        assert!(world.sell_item(1, trap.instance).is_err());
        assert_eq!(world.purchase(1, ScoutTrap).unwrap().granted.instance, 2008);
    }

    #[test]
    fn starter_items_and_recipe_keep_eight_native_positions() {
        let mut world = World::new(12, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let allocation = std::ptr::from_ref(world.entities[0].aral_inventory.as_deref().unwrap());
        world.use_aral_lane().unwrap();
        assert!(std::ptr::eq(
            allocation,
            world.entities[0].aral_inventory.as_deref().unwrap()
        ));
        assert!(
            world
                .entities
                .iter()
                .all(|e| e.aral_inventory.is_some() == (e.kind == crate::Kind::Hero))
        );
        let starter = world.entities[0].aral_inventory.as_ref().unwrap().slots()[..2].to_vec();
        assert_eq!(
            starter
                .iter()
                .flatten()
                .map(|held| held.template)
                .collect::<Vec<_>>(),
            [457, 526]
        );
        world.entities.set_gold(0, 20_000);
        let crystal = world.purchase(1, CrystalBit).unwrap().granted;
        let swift = world.purchase(1, SwiftShooter).unwrap().granted;
        let boots = world.purchase(1, SprintBoots).unwrap().granted;
        let salvo = world.purchase(1, BlazingSalvo).unwrap();
        assert_eq!(salvo.consumed, [swift]);
        let ac = world.purchase(1, AlternatingCurrent).unwrap();
        assert!(ac.consumed.contains(&crystal));
        assert!(ac.consumed.contains(&salvo.granted));
        let inventory = world.entities[0].aral_inventory.as_ref().unwrap();
        assert!(!inventory.is_dense());
        assert_eq!(inventory.slots()[2].unwrap().instance, ac.granted.instance);
        assert_eq!(inventory.slots()[3], None);
        assert_eq!(inventory.slots()[4].unwrap().instance, boots.instance);
        let before = world.state_digest();
        for denied in [[2, 2], [2, 3], [2, 8], [255, 1]] {
            assert!(!world.reorder_aral_items(1, denied));
        }
        assert_eq!(world.state_digest(), before);
        assert!(world.reorder_aral_items(1, [2, 4]));
        assert_eq!(
            world.entities[0].aral_inventory.as_ref().unwrap().slots()[2]
                .unwrap()
                .instance,
            boots.instance
        );
        assert!(world.reorder_aral_items(1, [2, 4]));
        assert_eq!(world.state_digest(), before);

        let replacement = world.purchase(1, LightArmor).unwrap();
        for _ in 0..3 {
            world.purchase(1, LightShield).unwrap();
        }
        let inventory = world.entities[0].aral_inventory.as_ref().unwrap();
        assert_eq!(inventory.slots()[..2], starter);
        assert_eq!(
            inventory.slots()[3].unwrap().instance,
            replacement.granted.instance
        );
        assert!(inventory.slots().iter().all(Option::is_some));
        assert!(world.reorder_aral_items(1, [6, 5]));
        let cap_state = world.state_digest();
        assert_eq!(world.try_purchase(1, Oakheart).unwrap(), None);
        assert_eq!(world.state_digest(), cap_state);
        assert!(std::ptr::eq(
            allocation,
            world.entities[0].aral_inventory.as_deref().unwrap()
        ));
    }
}
