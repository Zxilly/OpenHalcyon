use super::components::{
    ActorAbilityRuntime, ActorBonusHp, ActorCombatClock, ActorIdentity, ActorLifecycle,
    ActorNavigation, ActorProgression, ActorReplicatedStats, ActorTransform, ActorVitals,
    HeroKitComponent, ItemRuntimeComponent, LongShotComponent, MobileBulwarkComponent,
    RebootComponent, SpeedLoaderComponent,
};
use crate::Entity;
use crate::Position;
use bevy_ecs::{
    component::{Component, Mutable},
    entity::Entity as Handle,
    query::{ReleaseStateQueryData, SingleEntityQueryData},
    world::World,
};
use std::collections::HashMap;
use std::num::NonZeroU8;
use std::ops::{Index, IndexMut};

/// Authoritative room ECS. The ordered index stores only generational handles;
/// gameplay IDs and payloads live on their actor component.
pub struct Actors<'w> {
    pub(crate) ecs: Storage<'w, World>,
    pub(crate) meta: Storage<'w, ActorMetadata>,
}
pub(crate) enum Storage<'w, T> {
    Owned(Box<T>),
    Scoped(&'w mut T),
}
impl<T> std::ops::Deref for Storage<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Self::Owned(t) => t,
            Self::Scoped(t) => t,
        }
    }
}
impl<T> std::ops::DerefMut for Storage<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        match self {
            Self::Owned(t) => t,
            Self::Scoped(t) => t,
        }
    }
}
#[derive(bevy_ecs::resource::Resource, Default)]
pub(crate) struct ActorHandleRegistry {
    live: HashMap<Handle, u32>,
    removed_ids: HashMap<Handle, u32>,
    remove_epoch: u64,
}

impl ActorHandleRegistry {
    pub(crate) fn insert_live(&mut self, handle: Handle, id: u32) {
        self.live.insert(handle, id);
    }

    /// Syncs an in-place `Entity.id` change for a live actor handle.
    pub(crate) fn sync_live_id(&mut self, handle: Handle, id: u32) {
        self.live.insert(handle, id);
    }

    pub(crate) fn move_to_removed(&mut self, handle: Handle, fallback_id: Option<u32>) {
        if let Some(id) = self.live.remove(&handle).or(fallback_id) {
            self.removed_ids.insert(handle, id);
        }
        self.remove_epoch = self.remove_epoch.wrapping_add(1);
    }

    pub(crate) fn take_removed(&mut self, handle: Handle) -> Option<u32> {
        self.removed_ids.remove(&handle)
    }

    #[cfg(test)]
    pub(crate) fn live_id(&self, handle: Handle) -> Option<u32> {
        self.live.get(&handle).copied()
    }

    pub(crate) fn remove_epoch(&self) -> u64 {
        self.remove_epoch
    }
}

/// Domain trigger fired when an actor dies (`hp <= 0.`) to reset its own
/// combat, ability, and targeting state via an ECS observer.
#[derive(bevy_ecs::event::Event, Debug, Clone, Copy)]
pub(crate) struct ActorDefeated {
    pub actor: Handle,
    pub actor_id: u32,
}

/// Domain trigger fired when a living actor becomes an invalid target
/// (stealthed or untargetable) so attackers drop active attack locks.
#[derive(bevy_ecs::event::Event, Debug, Clone, Copy)]
pub(crate) struct TargetInvalidated {
    pub target_id: u32,
    pub clear_last_seen: bool,
}

fn reset_defeated_actor_state(
    handle: Handle,
    expected_id: Option<u32>,
    actors: &mut bevy_ecs::prelude::Query<(
        &mut Entity,
        &mut ActorCombatClock,
        &mut ActorAbilityRuntime,
    )>,
    last_seen: &bevy_ecs::prelude::Query<(), bevy_ecs::prelude::With<LastSeenTarget>>,
    commands: &mut bevy_ecs::prelude::Commands,
) {
    if let Ok((mut entity, mut clock, mut ability)) = actors.get_mut(handle) {
        if expected_id.is_none_or(|id| entity.id == id) {
            entity.order = crate::Command::Stop;
        }
        clock.winding = None;
        ability.cast = None;
        ability.status = Default::default();
    }
    if last_seen.contains(handle) {
        commands.queue(move |world: &mut World| {
            if let Ok(mut entity) = world.get_entity_mut(handle) {
                entity.remove::<LastSeenTarget>();
            }
        });
    }
}

fn on_actor_defeated(
    event: bevy_ecs::observer::On<ActorDefeated>,
    mut actors: bevy_ecs::prelude::Query<(
        &mut Entity,
        &mut ActorCombatClock,
        &mut ActorAbilityRuntime,
    )>,
    last_seen: bevy_ecs::prelude::Query<(), bevy_ecs::prelude::With<LastSeenTarget>>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    reset_defeated_actor_state(
        event.actor,
        Some(event.actor_id),
        &mut actors,
        &last_seen,
        &mut commands,
    );
}

fn on_remove_actor_identity(
    event: bevy_ecs::observer::On<bevy_ecs::lifecycle::Remove<ActorIdentity>>,
    mut actors: bevy_ecs::prelude::Query<(
        &mut Entity,
        &mut ActorCombatClock,
        &mut ActorAbilityRuntime,
    )>,
    last_seen: bevy_ecs::prelude::Query<(), bevy_ecs::prelude::With<LastSeenTarget>>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    reset_defeated_actor_state(event.entity, None, &mut actors, &last_seen, &mut commands);
}

fn on_target_invalidated(
    event: bevy_ecs::observer::On<TargetInvalidated>,
    mut attackers: bevy_ecs::prelude::Query<(&mut Entity, &mut ActorCombatClock)>,
    last_seen: bevy_ecs::prelude::Query<(Handle, &LastSeenTarget)>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    let target_id = event.target_id;
    for (mut attacker, mut clock) in attackers.iter_mut() {
        if attacker.order == crate::Command::Attack(target_id) {
            attacker.order = crate::Command::Stop;
        }
        if clock.winding.is_some_and(|(_, target)| target == target_id) {
            clock.winding = None;
        }
    }
    if event.clear_last_seen {
        for (handle, memory) in last_seen.iter() {
            if memory.0 == target_id {
                commands.queue(move |world: &mut World| {
                    if let Ok(mut entity) = world.get_entity_mut(handle) {
                        entity.remove::<LastSeenTarget>();
                    }
                });
            }
        }
    }
}

#[derive(Default, bevy_ecs::resource::Resource)]
pub(crate) struct ActorMetadata {
    order: Vec<Handle>,
    gameplay_ids: Vec<u32>,
    scan: Option<(usize, bevy_ecs::query::QueryState<&'static Entity>)>,
    pub(crate) spell_jobs: Vec<Handle>,
    pub(crate) steering: crate::nav::steering::SteeringState,
    pruned_epoch: u64,
}
impl ActorMetadata {
    pub(crate) fn order(&self) -> &[Handle] {
        &self.order
    }
}
impl Default for Actors<'static> {
    fn default() -> Self {
        let mut ecs = World::default();
        ecs.init_resource::<ActorHandleRegistry>();
        ecs.add_observer(on_actor_defeated);
        ecs.add_observer(on_remove_actor_identity);
        ecs.add_observer(on_target_invalidated);
        Self {
            ecs: Storage::Owned(Box::new(ecs)),
            meta: Storage::Owned(Box::new(ActorMetadata {
                order: Vec::with_capacity(50),
                gameplay_ids: Vec::with_capacity(50),
                scan: None,
                spell_jobs: Vec::new(),
                steering: Default::default(),
                pruned_epoch: 0,
            })),
        }
    }
}
impl Actors<'_> {
    pub(crate) fn sync_removed_handles(&mut self) {
        let remove_epoch = self
            .ecs
            .get_resource::<ActorHandleRegistry>()
            .map_or(0, ActorHandleRegistry::remove_epoch);
        if self.meta.pruned_epoch == remove_epoch {
            return;
        }
        let ecs = &self.ecs;
        let meta = &mut *self.meta;
        if meta.order.iter().any(|&h| ecs.get::<Entity>(h).is_none()) {
            meta.gameplay_ids.clear();
            meta.order.retain(|&h| {
                if let Some(actor) = ecs.get::<Entity>(h) {
                    meta.gameplay_ids.push(actor.id);
                    true
                } else {
                    false
                }
            });
        }
        meta.pruned_epoch = remove_epoch;
    }

    pub(crate) fn notify_actor_defeated(&mut self, index: usize) {
        let Some(&actor) = self.meta.order.get(index) else {
            return;
        };
        let actor_id = self[index].id;
        self.ecs.trigger(ActorDefeated { actor, actor_id });
        self.ecs.flush();
    }

    pub(crate) fn invalidate_target(&mut self, target_id: u32, clear_last_seen: bool) {
        self.ecs.trigger(TargetInvalidated {
            target_id,
            clear_last_seen,
        });
        if clear_last_seen {
            self.ecs.flush();
        }
    }

    /// Move only lightweight index/scratch ownership to the ECS for an exclusive schedule.
    pub(crate) fn with_scoped_schedule<R>(&mut self, f: impl FnOnce(&mut World) -> R) -> R {
        assert!(
            !self.ecs.contains_resource::<ActorMetadata>(),
            "actor schedule is already active"
        );
        self.sync_removed_handles();
        self.ecs.insert_resource(std::mem::take(&mut *self.meta));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut self.ecs)));
        *self.meta = self
            .ecs
            .remove_resource()
            .expect("actor index restored by scoped systems");
        self.sync_removed_handles();
        match result {
            Ok(value) => value,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
    pub(crate) fn scope<R>(ecs: &mut World, f: impl FnOnce(Actors<'_>) -> R) -> R {
        ecs.resource_scope(
            |ecs, mut meta: bevy_ecs::change_detection::Mut<ActorMetadata>| {
                let mut actors = Actors {
                    ecs: Storage::Scoped(ecs),
                    meta: Storage::Scoped(&mut meta),
                };
                actors.sync_removed_handles();
                actors.refresh_scan();
                f(actors)
            },
        )
    }
}
pub struct ActorIter<'a> {
    ecs: &'a World,
    handles: std::slice::Iter<'a, Handle>,
}
impl<'a> Iterator for ActorIter<'a> {
    type Item = &'a Entity;
    fn next(&mut self) -> Option<Self::Item> {
        self.handles
            .next()
            .map(|id| self.ecs.get::<Entity>(*id).expect("live actor handle"))
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.handles.size_hint()
    }
}
impl DoubleEndedIterator for ActorIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.handles
            .next_back()
            .map(|id| self.ecs.get::<Entity>(*id).expect("live actor handle"))
    }
}
impl ExactSizeIterator for ActorIter<'_> {}
impl<'a> IntoIterator for &'a Actors<'_> {
    type Item = &'a Entity;
    type IntoIter = ActorIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
// Lazily present for any automated actor that has acquired a target. A sparse
// component keeps the actor table layout independent of its presence.
#[derive(Component)]
#[component(storage = "SparseSet")]
struct LastSeenTarget(u32, Position, u64);

impl Actors<'_> {
    pub(crate) fn last_seen(&self, index: usize) -> Option<(u32, Position, u64)> {
        let LastSeenTarget(target, position, tick) = self.ecs.get(*self.meta.order.get(index)?)?;
        Some((*target, *position, *tick))
    }

    pub(crate) fn remember_target(
        &mut self,
        index: usize,
        target: u32,
        position: Position,
        tick: u64,
    ) {
        let actor = self.meta.order[index];
        let sighting = LastSeenTarget(target, position, tick);
        if let Some(mut last_seen) = self.ecs.get_mut::<LastSeenTarget>(actor) {
            *last_seen = sighting;
        } else {
            self.ecs.entity_mut(actor).insert(sighting);
        }
    }

    pub(crate) fn begin_steering_step(&mut self, tick: u64) {
        let meta = &mut *self.meta;
        meta.steering
            .begin_step(&self.ecs, &meta.order, &meta.gameplay_ids, tick);
    }

    pub(crate) fn end_steering_step(&mut self) {
        self.meta.steering.end_step();
    }

    pub(crate) fn prepare_steering_if_needed(&mut self, tick: u64) {
        let meta = &mut *self.meta;
        if !meta.steering.in_step() {
            meta.steering
                .prepare(&self.ecs, &meta.order, &meta.gameplay_ids, tick);
        }
    }

    pub(crate) fn get_mut_with_steering(
        &mut self,
        i: usize,
    ) -> (
        &mut Entity,
        &mut ActorNavigation,
        &mut ActorAbilityRuntime,
        &mut crate::nav::steering::SteeringState,
    ) {
        let handle = self.meta.order[i];
        let (entity, navigation, ability) = self
            .ecs
            .entity_mut(handle)
            .into_components_mut::<(&mut Entity, &mut ActorNavigation, &mut ActorAbilityRuntime)>()
            .expect("live actor components");
        (
            entity.into_inner(),
            navigation.into_inner(),
            ability.into_inner(),
            &mut self.meta.steering,
        )
    }

    /// Borrow component `T` on the actor at `index`, if present.
    pub fn component<T: Component>(&self, index: usize) -> Option<&T> {
        self.ecs.get(*self.meta.order.get(index)?)
    }

    /// Mutably borrow component `T` on the actor at `index`, if present.
    pub fn component_mut<T: Component<Mutability = Mutable>>(
        &mut self,
        index: usize,
    ) -> Option<&mut T> {
        self.ecs
            .get_mut::<T>(*self.meta.order.get(index)?)
            .map(|v| v.into_inner())
    }

    /// Insert or replace component `T` on the actor at `index`.
    pub fn insert_component<T: Component>(&mut self, index: usize, component: T) {
        if let Some(&actor) = self.meta.order.get(index) {
            self.ecs.entity_mut(actor).insert(component);
        }
    }

    /// Remove component `T` from the actor at `index`, returning its value if present.
    pub fn remove_component<T: Component>(&mut self, index: usize) -> Option<T> {
        let actor = *self.meta.order.get(index)?;
        self.ecs.entity_mut(actor).take::<T>()
    }

    /// Returns `true` when the actor at `index` currently holds component `T`.
    pub fn has_component<T: Component>(&self, index: usize) -> bool {
        self.component::<T>(index).is_some()
    }

    /// Borrow or lazily insert default component `T` on the actor at `index`.
    pub fn get_or_insert_component<T: Component<Mutability = Mutable> + Default>(
        &mut self,
        index: usize,
    ) -> &mut T {
        let actor = self.meta.order[index];
        if self.ecs.get::<T>(actor).is_none() {
            self.ecs.entity_mut(actor).insert(T::default());
        }
        self.ecs
            .get_mut::<T>(actor)
            .expect("inserted component")
            .into_inner()
    }

    pub(crate) fn components_mut<Q: ReleaseStateQueryData + SingleEntityQueryData>(
        &mut self,
        index: usize,
    ) -> Option<Q::Item<'_, 'static>> {
        let handle = *self.meta.order.get(index)?;
        self.ecs.entity_mut(handle).into_components_mut::<Q>().ok()
    }

    pub(crate) fn navigation(&self, index: usize) -> &ActorNavigation {
        self.component(index).expect("live actor navigation")
    }

    pub(crate) fn navigation_mut(&mut self, index: usize) -> &mut ActorNavigation {
        self.component_mut(index).expect("live actor navigation")
    }

    pub(crate) fn combat_clock(&self, index: usize) -> &ActorCombatClock {
        self.component(index).expect("live actor combat clock")
    }

    pub(crate) fn combat_clock_mut(&mut self, index: usize) -> &mut ActorCombatClock {
        self.component_mut(index).expect("live actor combat clock")
    }

    pub(crate) fn ability_runtime(&self, index: usize) -> &ActorAbilityRuntime {
        self.component(index).expect("live actor ability runtime")
    }

    pub(crate) fn ability_runtime_mut(&mut self, index: usize) -> &mut ActorAbilityRuntime {
        self.component_mut(index)
            .expect("live actor ability runtime")
    }

    pub(crate) fn status(&self, index: usize) -> &crate::combat::Status {
        &self.ability_runtime(index).status
    }

    pub(crate) fn status_mut(&mut self, index: usize) -> &mut crate::combat::Status {
        &mut self.ability_runtime_mut(index).status
    }

    pub(crate) fn cooldown(&self, index: usize) -> &[u64; 3] {
        &self.ability_runtime(index).cooldown
    }

    pub(crate) fn cooldown_mut(&mut self, index: usize) -> &mut [u64; 3] {
        &mut self.ability_runtime_mut(index).cooldown
    }

    pub(crate) fn cast(&self, index: usize) -> Option<crate::combat::Cast> {
        self.ability_runtime(index).cast
    }

    pub(crate) fn cast_mut(&mut self, index: usize) -> &mut Option<crate::combat::Cast> {
        &mut self.ability_runtime_mut(index).cast
    }

    pub(crate) fn bonus_hp(&self, index: usize) -> f32 {
        self.component::<ActorBonusHp>(index)
            .expect("live actor bonus hp")
            .0
    }

    pub(crate) fn bonus_hp_mut(&mut self, index: usize) -> &mut f32 {
        &mut self
            .component_mut::<ActorBonusHp>(index)
            .expect("live actor bonus hp")
            .0
    }

    pub(crate) fn hero_kit(&self, index: usize) -> Option<&crate::heroes::engine::HeroKitState> {
        self.component::<HeroKitComponent>(index).map(|c| &*c.0)
    }

    pub(crate) fn hero_kit_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut crate::heroes::engine::HeroKitState> {
        self.component_mut::<HeroKitComponent>(index)
            .map(|c| &mut *c.0)
    }

    pub(crate) fn hero_kit_or_insert(
        &mut self,
        index: usize,
    ) -> &mut crate::heroes::engine::HeroKitState {
        let actor = self.meta.order[index];
        if self.ecs.get::<HeroKitComponent>(actor).is_none() {
            self.ecs
                .entity_mut(actor)
                .insert(HeroKitComponent(Box::default()));
        }
        &mut self
            .ecs
            .get_mut::<HeroKitComponent>(actor)
            .expect("inserted hero kit")
            .into_inner()
            .0
    }

    pub(crate) fn clear_hero_kit(&mut self, index: usize) {
        self.remove_component::<HeroKitComponent>(index);
    }

    pub(crate) fn item_runtime(
        &self,
        index: usize,
    ) -> Option<&crate::items::actives::ItemRuntimeState> {
        self.component::<ItemRuntimeComponent>(index).map(|c| &*c.0)
    }

    pub(crate) fn item_runtime_mut(
        &mut self,
        index: usize,
    ) -> Option<&mut crate::items::actives::ItemRuntimeState> {
        self.component_mut::<ItemRuntimeComponent>(index)
            .map(|c| &mut *c.0)
    }

    pub(crate) fn item_runtime_or_insert(
        &mut self,
        index: usize,
    ) -> &mut crate::items::actives::ItemRuntimeState {
        let actor = self.meta.order[index];
        if self.ecs.get::<ItemRuntimeComponent>(actor).is_none() {
            self.ecs
                .entity_mut(actor)
                .insert(ItemRuntimeComponent(Box::default()));
        }
        &mut self
            .ecs
            .get_mut::<ItemRuntimeComponent>(actor)
            .expect("inserted item runtime")
            .into_inner()
            .0
    }

    pub(crate) fn clear_item_runtime(&mut self, index: usize) {
        self.remove_component::<ItemRuntimeComponent>(index);
    }

    pub(crate) fn mobile_bulwark(&self, index: usize) -> Option<f32> {
        self.component::<MobileBulwarkComponent>(index).map(|c| c.0)
    }

    pub(crate) fn set_mobile_bulwark(&mut self, index: usize, value: Option<f32>) {
        match value {
            Some(v) => self.insert_component(index, MobileBulwarkComponent(v)),
            None => {
                self.remove_component::<MobileBulwarkComponent>(index);
            }
        }
    }

    pub(crate) fn long_shot(&self, index: usize) -> Option<crate::combat::native_combat::LongShot> {
        self.component::<LongShotComponent>(index).map(|c| c.0)
    }

    pub(crate) fn set_long_shot(
        &mut self,
        index: usize,
        value: Option<crate::combat::native_combat::LongShot>,
    ) {
        match value {
            Some(v) => self.insert_component(index, LongShotComponent(v)),
            None => {
                self.remove_component::<LongShotComponent>(index);
            }
        }
    }

    pub(crate) fn speed_loader(&self, index: usize) -> Option<NonZeroU8> {
        self.component::<SpeedLoaderComponent>(index).map(|c| c.0)
    }

    pub(crate) fn set_speed_loader(&mut self, index: usize, value: Option<NonZeroU8>) {
        match value {
            Some(v) => self.insert_component(index, SpeedLoaderComponent(v)),
            None => {
                self.remove_component::<SpeedLoaderComponent>(index);
            }
        }
    }

    pub(crate) fn reboot(&self, index: usize) -> Option<crate::heroes::native::reboot::Phase> {
        self.component::<RebootComponent>(index).map(|c| c.0)
    }

    pub(crate) fn set_reboot(
        &mut self,
        index: usize,
        value: Option<crate::heroes::native::reboot::Phase>,
    ) {
        match value {
            Some(v) => self.insert_component(index, RebootComponent(v)),
            None => {
                self.remove_component::<RebootComponent>(index);
            }
        }
    }

    pub(crate) fn is_rebooting(&self, index: usize) -> bool {
        matches!(
            self.reboot(index),
            Some(crate::heroes::native::reboot::Phase::Rebooting { .. })
        )
    }

    pub(crate) fn forget_steering(&mut self, id: u32) {
        self.meta.steering.forget(id);
    }

    pub(crate) fn steering_digest(&self, hash: &mut impl std::io::Write) {
        self.meta.steering.digest(hash);
    }
}

impl serde::Serialize for Actors<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}
impl Index<usize> for Actors<'_> {
    type Output = Entity;
    fn index(&self, i: usize) -> &Entity {
        self.get(i).expect("actor index out of bounds")
    }
}
impl IndexMut<usize> for Actors<'_> {
    fn index_mut(&mut self, i: usize) -> &mut Entity {
        self.get_mut(i).expect("actor index out of bounds")
    }
}
impl Actors<'_> {
    /// Only order-independent consumers may traverse Bevy tables directly.
    /// A new archetype with actors can appear during an exclusive system. Until
    /// the query has observed that generation the ordered handles remain exact.
    pub(crate) fn any_unordered<'w>(&'w self, predicate: impl FnMut(&'w Entity) -> bool) -> bool {
        if let Some((seen, query)) = &self.meta.scan
            && *seen == self.ecs.archetypes().len()
        {
            query.iter_manual(&self.ecs).any(predicate)
        } else {
            self.iter().any(predicate)
        }
    }
    pub(crate) fn for_each_unordered<'w>(&'w self, visit: impl FnMut(&'w Entity)) {
        if let Some((seen, query)) = &self.meta.scan
            && *seen == self.ecs.archetypes().len()
        {
            query.iter_manual(&self.ecs).for_each(visit);
        } else {
            self.iter().for_each(visit);
        }
    }
    pub fn iter(&self) -> ActorIter<'_> {
        ActorIter {
            ecs: &self.ecs,
            handles: self.meta.order.iter(),
        }
    }
    pub fn len(&self) -> usize {
        self.meta.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.meta.order.is_empty()
    }
    pub fn get(&self, i: usize) -> Option<&Entity> {
        self.ecs.get(*self.meta.order.get(i)?)
    }
    pub fn get_mut(&mut self, i: usize) -> Option<&mut Entity> {
        self.ecs
            .get_mut::<Entity>(*self.meta.order.get(i)?)
            .map(|v| v.into_inner())
    }
    pub fn find_mut(&mut self, predicate: impl FnMut(&Entity) -> bool) -> Option<&mut Entity> {
        let i = self.iter().position(predicate)?;
        self.get_mut(i)
    }
    pub fn last_mut(&mut self) -> Option<&mut Entity> {
        self.get_mut(self.len().checked_sub(1)?)
    }
    pub fn push(&mut self, e: Entity) {
        let gameplay_id = e.id;
        let identity = ActorIdentity::from_entity(&e);
        let transform = ActorTransform::from_entity(&e);
        let vitals = ActorVitals::from_entity(&e);
        let progression = ActorProgression::from_entity(&e);
        let stats = ActorReplicatedStats::from_entity(&e);
        let lifecycle = ActorLifecycle::from_entity(&e, 0);
        let handle = self
            .ecs
            .spawn((
                e,
                ActorNavigation::default(),
                ActorCombatClock::default(),
                ActorAbilityRuntime::default(),
                ActorBonusHp::default(),
                identity,
                transform,
                vitals,
                progression,
                stats,
                lifecycle,
            ))
            .id();
        self.meta.gameplay_ids.push(gameplay_id);
        self.meta.order.push(handle);
        self.refresh_scan();
    }
    fn refresh_scan(&mut self) {
        let generation = self.ecs.archetypes().len();
        match &mut self.meta.scan {
            Some((seen, query)) if *seen != generation => {
                query.update_archetypes(&self.ecs);
                *seen = generation;
            }
            None => self.meta.scan = Some((generation, self.ecs.query::<&Entity>())),
            _ => {}
        }
    }
    pub(crate) fn gameplay_index(&self, id: u32) -> Option<usize> {
        // Actor IDs are public: a caller can change one without a structural edit.
        // Recheck the live record before accepting an indexed hit. Preserve the
        // sorted search's last duplicate if an adjacent record acquired this ID.
        if let Ok(i) = self.meta.gameplay_ids.binary_search(&id)
            && self[i].id == id
            && self.get(i + 1).is_none_or(|next| next.id != id)
        {
            return Some(i);
        }
        self.binary_search_by_key(&id, |e| e.id).ok()
    }
    fn rebuild_gameplay_ids(&mut self) {
        let meta = &mut *self.meta;
        meta.gameplay_ids.clear();
        for &handle in &meta.order {
            let id = self.ecs.get::<Entity>(handle).unwrap().id;
            meta.gameplay_ids.push(id);
        }
    }
    pub fn binary_search_by_key<B: Ord>(
        &self,
        b: &B,
        mut f: impl FnMut(&Entity) -> B,
    ) -> Result<usize, usize> {
        self.meta
            .order
            .binary_search_by_key(b, |id| f(self.ecs.get(*id).expect("live actor handle")))
    }
    pub fn sort_unstable_by_key<K: Ord>(&mut self, mut f: impl FnMut(&Entity) -> K) {
        self.meta
            .order
            .sort_unstable_by_key(|id| f(self.ecs.get(*id).expect("live actor handle")));
        self.rebuild_gameplay_ids();
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&Entity) -> bool) {
        let mut removed = Vec::new();
        self.meta.order.retain(|id| {
            let actor = self.ecs.get::<Entity>(*id).expect("live actor handle");
            if keep(actor) {
                true
            } else {
                removed.push(*id);
                false
            }
        });
        for id in removed {
            self.ecs.despawn(id);
        }
        self.ecs.flush();
        self.rebuild_gameplay_ids();
    }
    pub fn truncate(&mut self, len: usize) {
        let start = len.min(self.len());
        self.meta.gameplay_ids.truncate(start);
        let drained: Vec<_> = self.meta.order.drain(start..).collect();
        for id in drained {
            self.ecs.despawn(id);
        }
        self.ecs.flush();
    }
}

/// Dead heroes and buildings remain addressable. Minions and neutral units
/// leave the ordered index before their ECS entities are despawned.
pub(crate) fn remove_defeated_units(
    actors: bevy_ecs::prelude::Query<&Entity>,
    mut meta: bevy_ecs::prelude::ResMut<ActorMetadata>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    let survives = |actor: &Entity| {
        !matches!(actor.kind, crate::Kind::Minion | crate::Kind::Neutral) || actor.hp > 0.
    };
    if actors.iter().all(survives) {
        return;
    }
    let ActorMetadata {
        order,
        gameplay_ids,
        ..
    } = &mut *meta;
    gameplay_ids.clear();
    order.retain(|&id| {
        let actor = actors.get(id).expect("live actor handle");
        if survives(actor) {
            gameplay_ids.push(actor.id);
            true
        } else {
            commands.entity(id).despawn();
            false
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_ecs::prelude::{Component, Query};

    #[derive(Component)]
    struct Marker;
    #[test]
    fn cleanup_keeps_dead_heroes_and_removes_defeated_units_from_both_indexes() {
        use bevy_ecs::system::RunSystemOnce;
        let mut world = crate::World::new(2, 10);
        let actors = &mut world.entities;
        actors.truncate(1);
        actors[0].hp = 0.;
        let hero = actors[0].id;
        for (id, kind, hp) in [
            (hero + 1, crate::Kind::Minion, 0.),
            (hero + 2, crate::Kind::Neutral, -1.),
            (hero + 3, crate::Kind::Minion, 1.),
        ] {
            let mut unit = actors[0].clone();
            (unit.id, unit.kind, unit.hp) = (id, kind, hp);
            actors.push(unit);
        }
        let removed = [actors.meta.order[1], actors.meta.order[2]];
        actors.with_scoped_schedule(|ecs| ecs.run_system_once(remove_defeated_units).unwrap());
        assert_eq!(actors.meta.gameplay_ids, [hero, hero + 3]);
        assert_eq!(
            actors.iter().map(|e| e.id).collect::<Vec<_>>(),
            [hero, hero + 3]
        );
        assert!(
            removed
                .into_iter()
                .all(|handle| actors.ecs.get::<Entity>(handle).is_none())
        );
    }

    #[test]
    fn gameplay_index_checks_public_edits_sorted_rebuild_and_generation_reuse() {
        let mut world = crate::World::new(7, 2);
        let actors = &mut world.entities;
        actors.truncate(4);
        actors[1].id = 3;
        assert_eq!(actors.gameplay_index(2), None);
        assert_eq!(actors.gameplay_index(3), Some(2));
        actors[3].id = 9;
        assert_eq!(actors.gameplay_index(9), Some(3));
        actors[0].id = 7;
        actors.sort_unstable_by_key(|e| e.id);
        assert_eq!(actors.gameplay_index(7), Some(2));
        actors.retain(|e| e.id != 3);
        let old = actors.meta.order[1];
        let e = actors[1].clone();
        actors.truncate(1);
        actors.push(e);
        assert_ne!(actors.meta.order[1], old);
        assert_eq!(actors.gameplay_index(9), Some(1));
    }
    #[test]
    fn unordered_scan_observes_archetype_changes_and_current_actor_values() {
        let mut room = crate::World::new(7, 4);
        let handle = room.entities.meta.order[1];
        let actor_id = room.entities[1].id;
        fn compare(actors: &Actors<'_>) {
            let mut actual = Vec::new();
            actors.any_unordered(|a| {
                actual.push((a.id, a.hp.to_bits()));
                false
            });
            actual.sort_unstable_by_key(|a| a.0);
            let mut expected: Vec<_> = actors.iter().map(|a| (a.id, a.hp.to_bits())).collect();
            expected.sort_unstable_by_key(|a| a.0);
            assert_eq!(actual, expected);
        }
        compare(&room.entities);
        room.entities.ecs.entity_mut(handle).insert(Marker);
        room.entities[1].hp = 37.;
        compare(&room.entities);
        let mut next = room.entities[1].clone();
        next.id = u32::MAX;
        room.entities.push(next);
        room.entities[1].hp = 0.;
        compare(&room.entities);
        room.entities.retain(|e| e.id != actor_id);
        compare(&room.entities);
    }
    #[test]
    fn scoped_schedule_updates_authoritative_actor_and_preserves_external_order() {
        let mut room = crate::World::new(7, 4);
        let ids: Vec<_> = room.entities.iter().map(|e| e.id).collect();
        let old = room.entities.meta.order[1];
        room.entities.with_scoped_schedule(|ecs| {
            let mut q = ecs.query::<&Entity>();
            assert_eq!(q.iter(ecs).count(), ids.len());
            ecs.entity_mut(old).insert(Marker);
            ecs.run_system_cached(
                |mut q: Query<&mut Entity, bevy_ecs::prelude::With<Marker>>| {
                    q.single_mut().unwrap().hp = 37.;
                },
            )
            .unwrap();
            Actors::scope(ecs, |mut actors| {
                assert_eq!(actors[1].hp, 37.);
                actors[1].hp = 38.;
                assert_eq!(actors.iter().map(|e| e.id).collect::<Vec<_>>(), ids);
                actors.retain(|e| e.id != ids[0]);
            });
        });
        assert_eq!(room.entities[0].hp, 38.);
        assert_eq!(room.entities.meta.order[0], old);
        assert_eq!(
            room.entities.iter().map(|e| e.id).collect::<Vec<_>>(),
            ids[1..]
        );
    }

    #[test]
    fn targeting_memory_is_private_and_bound_to_the_living_actor() {
        use crate::ecs::score::DamageSchool;
        use crate::ecs::world::base;
        use crate::{Command, ImpactEffect, Kind, TICK_HZ, World};

        let mut world = World::new(3, 0);
        world.entities.truncate(2);
        let visible_point = Position { x: 6., y: 0. };
        world.entities[1].position = visible_point;
        world.tick = 3;
        world.step();
        let observer = world.entities.meta.order[0];
        let sighting = Some((2, visible_point, world.tick));
        assert_eq!(world.entities.last_seen(0), sighting);
        let mut observed = world.entities.ecs.query::<(&Entity, &LastSeenTarget)>();
        let (actor, memory) = observed.get(&world.entities.ecs, observer).unwrap();
        assert_eq!(
            (actor.id, memory.0, memory.1, memory.2),
            (1, 2, visible_point, world.tick)
        );
        let snapshot = serde_json::to_value(&world.entities).unwrap();
        assert!(snapshot[0].get("last_seen").is_none());

        world.entities[1].position = base(1);
        assert!(!world.visible(0, &world.entities[1]));
        assert_eq!(world.decide(0), Command::MoveTo(visible_point));
        world.tick += 2 * TICK_HZ + 1;
        assert_ne!(world.decide(0), Command::MoveTo(visible_point));
        // Expiration only affects decisions. Checkpoints retain the last observation.
        assert_eq!(world.entities.last_seen(0), sighting);

        let hp = world.entities[0].hp;
        world.apply_damage(
            2,
            1,
            0,
            hp,
            (DamageSchool::Weapon, ImpactEffect::Standard),
            &mut Vec::new(),
        );
        assert_eq!(world.entities.last_seen(0), None);
        assert!(observed.get(&world.entities.ecs, observer).is_err());

        // A reused ECS slot and gameplay ID cannot inherit an old component.
        world.entities.remember_target(1, 1, base(0), world.tick);
        let old = world.entities.meta.order[1];
        world.entities.truncate(1);
        world.next_id = 2;
        assert_eq!(world.spawn(1, Kind::Hero, 0, base(1), true), 2);
        assert_ne!(world.entities.meta.order[1], old);
        assert_eq!(world.entities.last_seen(1), None);
        assert!(world.entities.ecs.get::<LastSeenTarget>(old).is_none());
    }

    #[test]
    fn automated_room_keeps_pre_migration_checkpoint() {
        let mut world = crate::World::new(0, 0);
        for _ in 0..8_000 {
            world.step();
        }
        assert!((0..world.entities.len()).any(|index| world.entities.last_seen(index).is_some()));
        assert_eq!(
            world.state_digest(),
            "5e6afe4771a219ccf220b3f33df28b565ddba8c4354a0f3b860be18a11550706"
        );
    }

    #[test]
    fn scoped_schedule_restores_index_after_unwind() {
        let mut room = crate::World::new(2, 4);
        let id = room.entities[0].id;
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            room.entities
                .with_scoped_schedule(|ecs| Actors::scope(ecs, |_| panic!("injected")))
        }));
        assert!(panic.is_err());
        assert_eq!(room.entities[0].id, id);
    }

    #[test]
    fn target_invalidated_observer_clears_attack_locks_winding_and_last_seen() {
        use crate::{Command, Position, World};

        let mut world = World::new(3, 4);
        world.entities.truncate(3);
        let target_a = world.entities[2].id;
        let target_b = world.entities[1].id;
        let seen_pos = Position { x: 12.0, y: 0.0 };

        world.entities[0].order = Command::Attack(target_a);
        world.entities.combat_clock_mut(0).winding = Some((10, target_a));
        world.entities.remember_target(0, target_a, seen_pos, 1);

        world.entities[1].order = Command::Attack(target_b);
        world.entities.combat_clock_mut(1).winding = Some((10, target_b));
        world.entities.remember_target(1, target_b, seen_pos, 1);

        // `clear_last_seen = false` drops attack locks and winding while keeping sighting memory.
        world.entities.invalidate_target(target_a, false);
        assert_eq!(world.entities[0].order, Command::Stop);
        assert_eq!(world.entities.combat_clock(0).winding, None);
        assert_eq!(world.entities.last_seen(0), Some((target_a, seen_pos, 1)));
        assert_eq!(world.entities[1].order, Command::Attack(target_b));
        assert_eq!(world.entities.combat_clock(1).winding, Some((10, target_b)));

        // Re-arm attacker 0 and trigger `clear_last_seen = true` -> removes `LastSeenTarget` too.
        world.entities[0].order = Command::Attack(target_a);
        world.entities.combat_clock_mut(0).winding = Some((12, target_a));
        world.entities.invalidate_target(target_a, true);
        assert_eq!(world.entities[0].order, Command::Stop);
        assert_eq!(world.entities.combat_clock(0).winding, None);
        assert_eq!(world.entities.last_seen(0), None);
        let handle0 = world.entities.meta.order()[0];
        assert!(world.entities.ecs.get::<LastSeenTarget>(handle0).is_none());

        // Unrelated target locks remain untouched.
        assert_eq!(world.entities[1].order, Command::Attack(target_b));
        assert_eq!(world.entities.combat_clock(1).winding, Some((10, target_b)));
        assert_eq!(world.entities.last_seen(1), Some((target_b, seen_pos, 1)));
    }

    #[test]
    fn stealth_and_untargetable_transitions_clear_attacker_locks_via_observer() {
        use crate::{AbilitySlot, CastTarget, Command, Position, World};

        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(11, 4, data).unwrap();
        world.assign_teams(&[0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Sayoc", data).unwrap();
        world.select_hero(1, "Ringo", data).unwrap();
        world.enable_builtin_hero_kits();
        world.entities.truncate(2);

        world.entities[0].position = Position { x: 20.0, y: 0.0 };
        world.entities[1].position = Position { x: 22.5, y: 0.0 };
        world.entities[0].skill_points = 3;
        world.entities[0].energy = 500.0;
        world.entities[0].max_energy = 500.0;

        let taka_id = world.entities[0].id;
        world
            .command(taka_id, Command::Learn(AbilitySlot::A))
            .unwrap();
        world
            .command(taka_id, Command::Learn(AbilitySlot::B))
            .unwrap();

        // Attacker locks onto Taka and starts windup.
        world.command(2, Command::Attack(taka_id)).unwrap();
        world.entities.combat_clock_mut(1).winding = Some((world.tick + 10, taka_id));
        assert_eq!(world.entities[1].order, Command::Attack(taka_id));

        // Taka casts Kaiten (A) -> `set_untargetable` fires `TargetInvalidated`, clearing lock & windup.
        world
            .command(
                taka_id,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(2),
                },
            )
            .unwrap();
        world.step();
        assert_eq!(world.entities[1].order, Command::Stop);
        assert_eq!(world.entities.combat_clock(1).winding, None);

        // Wait until Kaiten untargetable expires, re-lock, and cast Kaku (B) -> `set_stealth` clears lock.
        for _ in 0..20 {
            world.step();
        }
        world.entities[1].position = Position { x: 22.5, y: 0.0 };
        world.command(2, Command::Attack(taka_id)).unwrap();
        world.entities.combat_clock_mut(1).winding = Some((world.tick + 10, taka_id));
        world
            .command(
                taka_id,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        world.step();
        assert!(world.is_stealthed(0));
        assert_eq!(world.entities[1].order, Command::Stop);
        assert_eq!(world.entities.combat_clock(1).winding, None);
    }

    #[test]
    fn actor_defeated_and_remove_observers_clean_own_state() {
        use crate::ecs::score::DamageSchool;
        use crate::{Command, ImpactEffect, Position, World};

        let mut world = World::new(3, 4);
        world.entities.truncate(2);
        let pos = Position { x: 10.0, y: 0.0 };
        world.entities[0].order = Command::Attack(2);
        world.entities.combat_clock_mut(0).winding = Some((10, 2));
        world.entities.status_mut(0).slow_until = 99;
        world.entities.remember_target(0, 2, pos, 1);

        // Keep an opposing attacker targeting actor 0; ActorDefeated must preserve lazy attacker timing.
        world.entities[1].order = Command::Attack(1);
        world.entities.combat_clock_mut(1).winding = Some((10, 1));
        world.entities.remember_target(1, 1, pos, 1);

        let hp = world.entities[0].hp;
        world.apply_damage(
            2,
            1,
            0,
            hp,
            (DamageSchool::Weapon, ImpactEffect::Standard),
            &mut Vec::new(),
        );
        assert_eq!(world.entities[0].order, Command::Stop);
        assert_eq!(world.entities.combat_clock(0).winding, None);
        assert_eq!(world.entities.status(0).slow_until, 0);
        assert_eq!(world.entities.last_seen(0), None);
        assert_eq!(world.entities[1].order, Command::Attack(1));
        assert_eq!(world.entities.combat_clock(1).winding, Some((10, 1)));
        assert_eq!(world.entities.last_seen(1), Some((1, pos, 1)));

        // Removing `ActorIdentity` also runs `on_remove_actor_identity` cleanup on that entity.
        let handle1 = world.entities.meta.order()[1];
        world
            .entities
            .ecs
            .entity_mut(handle1)
            .remove::<ActorIdentity>();
        world.entities.ecs.flush();
        assert_eq!(world.entities[1].order, Command::Stop);
        assert_eq!(world.entities.combat_clock(1).winding, None);
        assert_eq!(world.entities.last_seen(1), None);
    }
}
