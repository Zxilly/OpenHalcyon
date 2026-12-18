//! Project 03F3 inventory snapshots and their incremental 043D / 044B actions.
//! The handle namespace belongs to a single actor.
use crate::{ConsumeItemBody, HeroSpawnBody, ItemGrantBody, Message};
use std::{collections::BTreeMap, io};

pub type ItemStacks = BTreeMap<u32, ItemStack>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemStack {
    pub template: u32,
    pub count: u32,
}

impl ItemStack {
    /// Largest stack in either shipped catalog (Item_*.def +0x38).
    pub const MAX_COUNT: u32 = 5;

    pub const fn single(template: u32) -> Self {
        Self { template, count: 1 }
    }
}

impl HeroSpawnBody {
    pub fn inventory_stacks(&self) -> io::Result<ItemStacks> {
        let count = self.item_count as usize;
        if count > self.item_ids.len() {
            return Err(io::Error::other("invalid hero item count"));
        }
        let mut items = ItemStacks::new();
        for i in 0..count {
            let handle = self.item_handles[i];
            let stack = ItemStack {
                template: self.item_ids[i],
                count: self.item_stacks[i],
            };
            if matches!(handle, 0 | ItemGrantBody::STACK_EXISTING)
                || stack.template == 0
                || !(1..=ItemStack::MAX_COUNT).contains(&stack.count)
            {
                return Err(io::Error::other("invalid embedded hero item"));
            }
            if items.insert(handle, stack).is_some() {
                return Err(io::Error::other("duplicate embedded item instance"));
            }
        }
        Ok(items)
    }
}

impl ItemGrantBody {
    /// No new handle. Add a unit to the first non-full stack of this template.
    pub const STACK_EXISTING: u32 = u32::MAX;

    /// Returns the affected handle. Duplicate physical grants are idempotent.
    pub fn apply_to(&self, items: &mut ItemStacks) -> Option<u32> {
        if self.instance == Self::STACK_EXISTING {
            let (&handle, stack) = items.iter_mut().find(|(_, stack)| {
                stack.template == self.item && stack.count < ItemStack::MAX_COUNT
            })?;
            stack.count += 1;
            Some(handle)
        } else if self.instance == 0 || self.item == 0 || items.contains_key(&self.instance) {
            None
        } else {
            items.insert(self.instance, ItemStack::single(self.item));
            Some(self.instance)
        }
    }
}

impl Message {
    /// The nine full-inventory infusions use mode 0 with the buyer as target.
    /// The other six activations use mode 2 with a later explicit 044B.
    pub fn self_targeted_item(&self) -> Option<(u32, u32)> {
        let crate::Fields::Live(crate::LiveFields::Item(crate::ItemAction::Activation {
            actor,
            instance,
            target_word,
            mode: crate::ItemActivationMode::Target,
            ..
        })) = self.fields().ok()?
        else {
            return None;
        };
        (target_word == actor).then_some((actor, instance))
    }
}

impl ItemStack {
    pub fn consume_self_targeted(items: &mut ItemStacks, instance: u32) -> bool {
        const WEAPON_INFUSION: u32 = 493;
        const CRYSTAL_INFUSION: u32 = 494;
        if items
            .get(&instance)
            .is_some_and(|s| matches!(s.template, WEAPON_INFUSION | CRYSTAL_INFUSION))
        {
            items.remove(&instance);
            return true;
        }
        false
    }
}

impl ConsumeItemBody {
    /// One action removes one unit. Intermediate actions leave the handle usable.
    pub fn apply_to(&self, items: &mut ItemStacks) -> bool {
        let Some(stack) = items.get_mut(&self.instance) else {
            return false;
        };
        if stack.count > 1 {
            stack.count -= 1;
        } else {
            items.remove(&self.instance);
        }
        true
    }
}

/// Retire stale handles before allocating new ones. The sentinel has no target
/// handle, so lower handles of the same template must be full when adding
/// units to a later stack. Defer their final decrements until after grants.
pub fn reconcile_inventory(actor: u32, live: &ItemStacks, target: &ItemStacks) -> Vec<Message> {
    let mut out = Vec::new();
    let mut deferred = Vec::new();
    let units = |items: &ItemStacks, instance, template| {
        items
            .get(&instance)
            .filter(|s| s.template == template)
            .map_or(0, |s| s.count)
    };
    let remove = |instance| {
        ConsumeItemBody {
            actor,
            instance,
            flags: 0,
        }
        .encode()
    };
    for (&instance, stack) in live {
        if units(target, instance, stack.template) == 0 {
            out.extend((0..stack.count).map(|_| remove(instance)));
        }
    }
    for (&instance, stack) in target {
        let have = units(live, instance, stack.template);
        let blocks_later_grant = target
            .range((
                std::ops::Bound::Excluded(instance),
                std::ops::Bound::Unbounded,
            ))
            .any(|(&id, later)| {
                later.template == stack.template
                    && later.count > units(live, id, stack.template).max(1)
            });
        let fill = if blocks_later_grant {
            ItemStack::MAX_COUNT
        } else {
            stack.count
        };
        for n in have..fill {
            out.push(
                ItemGrantBody {
                    actor,
                    item: stack.template,
                    instance: if n == 0 {
                        instance
                    } else {
                        ItemGrantBody::STACK_EXISTING
                    },
                }
                .encode(),
            );
        }
        deferred.extend((stack.count..have.max(fill)).map(|_| remove(instance)));
    }
    out.extend(deferred);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traps(first: u32, second: u32) -> ItemStacks {
        [first, second]
            .into_iter()
            .enumerate()
            .filter(|(_, n)| *n > 0)
            .map(|(i, count)| {
                (
                    2004 + i as u32,
                    ItemStack {
                        template: 495,
                        count,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn two_partial_stacks_reconcile_per_handle_without_granting_the_sentinel_as_an_item() {
        let states: Vec<_> = (0..=5)
            .flat_map(|i| (0..=5).map(move |j| traps(i, j)))
            .collect();
        for before in &states {
            for after in &states {
                let mut visible = before.clone();
                let diff = reconcile_inventory(1504, before, after);
                assert_eq!(diff.is_empty(), before == after);
                for message in diff {
                    if message.is(crate::Opcode::ItemGrant) {
                        let grant = ItemGrantBody::read_exact(&message.body).unwrap();
                        assert!(grant.apply_to(&mut visible).is_some());
                    } else {
                        let remove = ConsumeItemBody::read_exact(&message.body).unwrap();
                        assert!(remove.apply_to(&mut visible));
                    }
                    assert!(!visible.contains_key(&u32::MAX));
                }
                assert_eq!(&visible, after, "from {before:?}");
            }
        }
    }
}
