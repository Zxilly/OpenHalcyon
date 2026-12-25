use super::components::{
    ActorAbilityRuntime, ActorAttackTarget, ActorBonusHp, ActorCombatClock, ActorIdentity,
    ActorLifecycle, ActorModeScore, ActorNavigation, ActorOrder, ActorProgression,
    ActorReplicatedStats, ActorShieldState, ActorTransform, ActorVisibilityState, ActorVitals,
    HeroKitComponent, ItemRuntimeComponent, LaneStep, LongShotComponent, MobileBulwarkComponent,
    RebootComponent, SpeedLoaderComponent,
};
use crate::{Command, Entity, Kind, Position};
use bevy_ecs::{
    change_detection::{DetectChangesMut, Mut},
    component::{Component, Mutable},
    entity::Entity as Handle,
    query::{ReleaseStateQueryData, SingleEntityQueryData},
    world::World,
};
use std::collections::HashMap;
use std::num::NonZeroU8;
use std::ops::{Index, IndexMut};

/// Why a production write to health or energy needs no event at the call site.
/// `tests/vitals_accounting.rs` rejects writes that do not name one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SilentVitalsReason {
    /// Full pools of an actor that is announced by its spawn or respawn.
    SpawnInit,
    /// The level event carries the new pools.
    LevelGrowth,
    ItemStatDelta,
    BlitzTalentDelta,
    /// Round, practice and structure resets that restart from a fresh state.
    RoundReset,
    NeutralTierUpgrade,
    /// Published by the cast start, release or cancellation.
    CastEnergyPayment,
    /// Undone within the tick, before anything was published.
    CastReservationRollback,
    /// The caller publishes the change or adds it to a pending regen total.
    ExplicitEventEmitted,
    /// The validation layout keeps its legacy, event-free fountain curve.
    ValidationLayoutFountain,
}

/// Why a production write to gold, level, XP or progression needs no separate
/// event at the call site. `tests/vitals_accounting.rs` rejects writes outside
/// `ecs/actors.rs` that do not name one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SilentProgressionReason {
    /// Opening match setup or a newly spawned actor announced by its spawn.
    SpawnInit,
    /// Round or practice resets that restart from a fresh state.
    RoundReset,
    /// In-place neutral tier scaling (e.g. Blitz sentries) before native tier events.
    NeutralTierUpgrade,
    /// ARAL turret level schedule replicated directly via `aral_turret_level_tick()`.
    AralTurretSchedule,
    /// Out-of-band practice command whose caller returns the updated hero state.
    PracticeCommand,
    /// Temporary affordability override and rollback while mirroring a remote purchase.
    ObservedPurchaseMirror,
    /// The caller publishes its own progression, item, combat, or objective event.
    ExplicitEventEmitted,
}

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

type DefeatedActorState = (
    &'static Entity,
    &'static mut ActorOrder,
    &'static mut ActorAttackTarget,
    &'static mut ActorCombatClock,
    &'static mut ActorAbilityRuntime,
    &'static mut ActorVisibilityState,
    &'static mut ActorShieldState,
);

fn reset_defeated_actor_state(
    handle: Handle,
    expected_id: Option<u32>,
    actors: &mut bevy_ecs::prelude::Query<DefeatedActorState>,
    last_seen: &bevy_ecs::prelude::Query<(), bevy_ecs::prelude::With<LastSeenTarget>>,
    commands: &mut bevy_ecs::prelude::Commands,
) {
    if let Ok((entity, mut order, mut attack_target, mut clock, mut ability, mut vis, mut shield)) =
        actors.get_mut(handle)
    {
        if expected_id.is_none_or(|id| entity.id == id) {
            order.set_if_neq(ActorOrder(Command::Stop));
            attack_target.set_if_neq(ActorAttackTarget { target: None });
        }
        clock.interrupt_attack();
        clock.displaced_until = 0;
        clock.dashing_until = 0;
        ability.cast = None;
        ability.status = Default::default();
        if expected_id.is_some() {
            let mut next_vis = *vis;
            next_vis.stealthed = false;
            next_vis.untargetable = false;
            next_vis.attack_revealed_mask = 0;
            next_vis.true_sight_mask = 0;
            vis.set_if_neq(next_vis);
            shield.set_if_neq(ActorShieldState::default());
        }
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
    mut actors: bevy_ecs::prelude::Query<DefeatedActorState>,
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
    mut actors: bevy_ecs::prelude::Query<DefeatedActorState>,
    last_seen: bevy_ecs::prelude::Query<(), bevy_ecs::prelude::With<LastSeenTarget>>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    reset_defeated_actor_state(event.entity, None, &mut actors, &last_seen, &mut commands);
}

fn on_target_invalidated(
    event: bevy_ecs::observer::On<TargetInvalidated>,
    mut attackers: bevy_ecs::prelude::Query<(
        &mut ActorOrder,
        &mut ActorAttackTarget,
        &ActorVitals,
        &mut ActorCombatClock,
    )>,
    last_seen: bevy_ecs::prelude::Query<(Handle, &LastSeenTarget)>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    let target_id = event.target_id;
    for (mut order, mut attack_target, vitals, mut clock) in attackers.iter_mut() {
        if order.0 == Command::Attack(target_id) {
            order.set_if_neq(ActorOrder(Command::Stop));
            attack_target.set_if_neq(ActorAttackTarget::derive(Command::Stop, vitals.hp));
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

pub(crate) type ActorScanTuple = (
    &'static Entity,
    &'static ActorTransform,
    &'static ActorVitals,
);

#[derive(Default, bevy_ecs::resource::Resource)]
pub(crate) struct ActorMetadata {
    order: Vec<Handle>,
    gameplay_ids: Vec<u32>,
    scan: Option<(usize, bevy_ecs::query::QueryState<ActorScanTuple>)>,
    pub(crate) spell_jobs: crate::combat::persistent_spells::Agenda,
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

/// A read-only view of an actor and its authoritative gameplay components.
#[derive(Clone, Copy)]
pub struct ActorView<'a> {
    actors: &'a Actors<'a>,
    index: usize,
}

impl<'a> ActorView<'a> {
    pub fn entity(self) -> &'a Entity {
        &self.actors[self.index]
    }

    pub fn position(self) -> Position {
        self.actors.position(self.index)
    }

    pub fn replicated_stats(self) -> ActorReplicatedStats {
        ActorReplicatedStats::from_entity_level(self.entity(), self.level())
    }

    pub fn vitals(self) -> ActorVitals {
        self.actors.vitals(self.index)
    }

    pub fn hp(self) -> f32 {
        self.vitals().hp
    }

    pub fn max_hp(self) -> f32 {
        self.vitals().max_hp
    }

    pub fn energy(self) -> f32 {
        self.vitals().energy
    }

    pub fn max_energy(self) -> f32 {
        self.vitals().max_energy
    }

    pub fn progression(self) -> ActorProgression {
        self.actors.progression(self.index)
    }

    pub fn gold(self) -> u32 {
        self.progression().gold
    }

    pub fn level(self) -> u8 {
        self.progression().level
    }

    pub fn xp(self) -> f32 {
        self.progression().xp
    }

    pub fn skill_points(self) -> u8 {
        self.progression().skill_points
    }

    pub fn ability_ranks(self) -> [u8; 3] {
        self.progression().ability_ranks
    }

    pub fn lifecycle(self) -> ActorLifecycle {
        self.actors.lifecycle(self.index)
    }

    pub fn order(self) -> Command {
        self.actors.order(self.index)
    }

    pub fn attack_target(self) -> Option<u32> {
        self.actors.attack_target(self.index)
    }

    /// Attacker named by this tick's request to defend an allied hero.
    pub fn lane_assist_target(self, tick: u64) -> Option<u32> {
        self.actors
            .combat_clock(self.index)
            .lane_assist
            .filter(|aid| aid.requested == tick)
            .map(|aid| aid.attacker)
    }

    /// A moving lane unit republishes its first contact path on the next movement sample.
    pub fn renews_lane_path(self, tick: u64, target: u32) -> bool {
        self.actors.combat_clock(self.index).opening_path_refresh == Some((tick, target))
            || self.lane_assist_target(tick) == Some(target)
    }

    pub fn visibility_state(self) -> ActorVisibilityState {
        self.actors.visibility_state(self.index)
    }

    pub fn shield_state(self) -> ActorShieldState {
        self.actors.shield_state(self.index)
    }

    pub fn mode_score(self) -> u32 {
        self.actors.mode_score(self.index)
    }

    /// Position before this tick's movement, for the origin of a newly published path.
    pub fn walk_origin(self, tick: u64) -> Option<Position> {
        let step = self.actors.navigation(self.index).walked?;
        (step.tick == tick).then_some(step.origin)
    }

    pub fn walked_goal(self, tick: u64) -> Option<Position> {
        self.actors.walked_goal(self.index, tick)
    }

    pub fn route_goal(self) -> Option<Position> {
        self.actors.route_goal(self.index)
    }

    pub fn lane_step(self) -> Option<(Position, Option<u32>)> {
        self.actors.lane_step(self.index)
    }

    pub fn solo_side(self) -> i8 {
        self.actors.solo_side(self.index)
    }
}

impl std::ops::Deref for ActorView<'_> {
    type Target = Entity;

    fn deref(&self) -> &Entity {
        self.entity()
    }
}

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

    #[allow(clippy::type_complexity)]
    pub(crate) fn get_mut_with_steering(
        &mut self,
        i: usize,
    ) -> (
        &Entity,
        Mut<'_, ActorTransform>,
        &ActorOrder,
        Mut<'_, ActorNavigation>,
        &mut ActorAbilityRuntime,
        &mut crate::nav::steering::SteeringState,
    ) {
        let handle = self.meta.order[i];
        let (entity, transform, order, navigation, ability) = self
            .ecs
            .entity_mut(handle)
            .into_components_mut::<(
                &Entity,
                &mut ActorTransform,
                &ActorOrder,
                &mut ActorNavigation,
                &mut ActorAbilityRuntime,
            )>()
            .expect("live actor components");
        (
            entity,
            transform,
            order,
            navigation,
            ability.into_inner(),
            &mut self.meta.steering,
        )
    }

    /// Borrow component `T` on the actor at `index`, if present.
    pub fn component<T: Component>(&self, index: usize) -> Option<&T> {
        self.ecs.get(*self.meta.order.get(index)?)
    }

    /// Mutably borrow component `T` on the actor at `index`, if present.
    fn component_mut<T: Component<Mutability = Mutable>>(
        &mut self,
        index: usize,
    ) -> Option<&mut T> {
        self.ecs
            .get_mut::<T>(*self.meta.order.get(index)?)
            .map(|v| v.into_inner())
    }

    /// Insert or replace component `T` on the actor at `index`.
    fn insert_component<T: Component>(&mut self, index: usize, component: T) {
        if let Some(&actor) = self.meta.order.get(index) {
            self.ecs.entity_mut(actor).insert(component);
        }
    }

    /// Remove component `T` from the actor at `index`, returning its value if present.
    fn remove_component<T: Component>(&mut self, index: usize) -> Option<T> {
        let actor = *self.meta.order.get(index)?;
        self.ecs.entity_mut(actor).take::<T>()
    }

    /// Returns `true` when the actor at `index` currently holds component `T`.
    pub fn has_component<T: Component>(&self, index: usize) -> bool {
        self.component::<T>(index).is_some()
    }

    /// Borrow or lazily insert default component `T` on the actor at `index`.
    pub(crate) fn components_mut<Q: ReleaseStateQueryData + SingleEntityQueryData>(
        &mut self,
        index: usize,
    ) -> Option<Q::Item<'_, 'static>> {
        let handle = *self.meta.order.get(index)?;
        self.ecs.entity_mut(handle).into_components_mut::<Q>().ok()
    }

    /// Borrow a multi-component mutable view of the actor at `index` using bit-exact `set_if_neq`.
    pub fn mut_view(&mut self, index: usize) -> MutView<'_> {
        let handle = self.meta.order[index];
        let (entity, transform, vitals, progression, order, attack_target, lifecycle, navigation) =
            self.ecs
                .entity_mut(handle)
                .into_components_mut::<(
                    &mut Entity,
                    &mut ActorTransform,
                    &mut ActorVitals,
                    &mut ActorProgression,
                    &mut ActorOrder,
                    &mut ActorAttackTarget,
                    &mut ActorLifecycle,
                    &mut ActorNavigation,
                )>()
                .expect("live actor components");
        MutView {
            entity,
            transform,
            vitals,
            progression,
            order,
            attack_target,
            lifecycle,
            navigation,
        }
    }

    pub fn position(&self, index: usize) -> Position {
        self.component::<ActorTransform>(index)
            .expect("live actor transform")
            .position
    }

    pub fn set_position(&mut self, index: usize, position: Position) -> bool {
        let handle = self.meta.order[index];
        self.ecs
            .get_mut::<ActorTransform>(handle)
            .expect("live actor transform")
            .set_if_neq(ActorTransform { position })
    }

    pub fn vitals(&self, index: usize) -> ActorVitals {
        *self
            .component::<ActorVitals>(index)
            .expect("live actor vitals")
    }

    pub fn set_vitals(&mut self, index: usize, vitals: ActorVitals) -> bool {
        let handle = self.meta.order[index];
        let (mut cur_vitals, mut life, order, mut attack_target) = self
            .ecs
            .entity_mut(handle)
            .into_components_mut::<(
                &mut ActorVitals,
                &mut ActorLifecycle,
                &ActorOrder,
                &mut ActorAttackTarget,
            )>()
            .expect("live actor vitals");
        let changed = cur_vitals.set_if_neq(vitals);
        let respawn_tick = life.respawn_tick;
        life.set_if_neq(ActorLifecycle::from_vitals(vitals.hp, respawn_tick));
        attack_target.set_if_neq(ActorAttackTarget::derive(order.0, vitals.hp));
        changed
    }

    pub(crate) fn set_vitals_accounted(
        &mut self,
        index: usize,
        vitals: ActorVitals,
        _reason: SilentVitalsReason,
    ) -> bool {
        self.set_vitals(index, vitals)
    }

    pub(crate) fn set_hp_accounted(
        &mut self,
        index: usize,
        hp: f32,
        _reason: SilentVitalsReason,
    ) -> bool {
        self.set_hp(index, hp)
    }

    pub(crate) fn set_energy_accounted(
        &mut self,
        index: usize,
        energy: f32,
        _reason: SilentVitalsReason,
    ) -> bool {
        self.set_energy(index, energy)
    }

    pub fn hp(&self, index: usize) -> f32 {
        self.vitals(index).hp
    }

    pub fn set_hp(&mut self, index: usize, hp: f32) -> bool {
        let mut vitals = self.vitals(index);
        vitals.hp = hp;
        self.set_vitals(index, vitals)
    }

    pub fn max_hp(&self, index: usize) -> f32 {
        self.vitals(index).max_hp
    }

    pub fn set_max_hp(&mut self, index: usize, max_hp: f32) -> bool {
        let mut vitals = self.vitals(index);
        vitals.max_hp = max_hp;
        self.set_vitals(index, vitals)
    }

    pub fn pending_hp_regen(&self, index: usize) -> f32 {
        self.combat_clock(index).pending_hp_regen
    }

    pub fn pending_energy_regen(&self, index: usize) -> f32 {
        self.combat_clock(index).pending_energy_regen
    }

    pub fn energy(&self, index: usize) -> f32 {
        self.vitals(index).energy
    }

    pub fn set_energy(&mut self, index: usize, energy: f32) -> bool {
        let mut vitals = self.vitals(index);
        vitals.energy = energy;
        self.set_vitals(index, vitals)
    }

    pub fn max_energy(&self, index: usize) -> f32 {
        self.vitals(index).max_energy
    }

    pub fn set_max_energy(&mut self, index: usize, max_energy: f32) -> bool {
        let mut vitals = self.vitals(index);
        vitals.max_energy = max_energy;
        self.set_vitals(index, vitals)
    }

    pub fn progression(&self, index: usize) -> ActorProgression {
        *self
            .component::<ActorProgression>(index)
            .expect("live actor progression")
    }

    pub fn set_progression(&mut self, index: usize, progression: ActorProgression) -> bool {
        let handle = self.meta.order[index];
        self.ecs
            .get_mut::<ActorProgression>(handle)
            .expect("live actor progression")
            .set_if_neq(progression)
    }

    pub(crate) fn set_progression_accounted(
        &mut self,
        index: usize,
        progression: ActorProgression,
        _reason: SilentProgressionReason,
    ) -> bool {
        self.set_progression(index, progression)
    }

    pub(crate) fn set_gold_accounted(
        &mut self,
        index: usize,
        gold: u32,
        _reason: SilentProgressionReason,
    ) -> bool {
        self.set_gold(index, gold)
    }

    pub(crate) fn set_level_accounted(
        &mut self,
        index: usize,
        level: u8,
        _reason: SilentProgressionReason,
    ) -> bool {
        self.set_level(index, level)
    }

    pub(crate) fn set_xp_accounted(
        &mut self,
        index: usize,
        xp: f32,
        _reason: SilentProgressionReason,
    ) -> bool {
        self.set_xp(index, xp)
    }

    pub fn gold(&self, index: usize) -> u32 {
        self.progression(index).gold
    }

    pub fn set_gold(&mut self, index: usize, gold: u32) -> bool {
        let mut prog = self.progression(index);
        prog.gold = gold;
        self.set_progression(index, prog)
    }

    pub fn level(&self, index: usize) -> u8 {
        self.progression(index).level
    }

    pub fn set_level(&mut self, index: usize, level: u8) -> bool {
        let mut prog = self.progression(index);
        prog.level = level;
        self.set_progression(index, prog)
    }

    pub fn xp(&self, index: usize) -> f32 {
        self.progression(index).xp
    }

    pub fn set_xp(&mut self, index: usize, xp: f32) -> bool {
        let mut prog = self.progression(index);
        prog.xp = xp;
        self.set_progression(index, prog)
    }

    pub fn skill_points(&self, index: usize) -> u8 {
        self.progression(index).skill_points
    }

    pub fn set_skill_points(&mut self, index: usize, skill_points: u8) -> bool {
        let mut prog = self.progression(index);
        prog.skill_points = skill_points;
        self.set_progression(index, prog)
    }

    pub fn ability_ranks(&self, index: usize) -> [u8; 3] {
        self.progression(index).ability_ranks
    }

    pub fn set_ability_ranks(&mut self, index: usize, ability_ranks: [u8; 3]) -> bool {
        let mut prog = self.progression(index);
        prog.ability_ranks = ability_ranks;
        self.set_progression(index, prog)
    }

    pub fn lifecycle(&self, index: usize) -> ActorLifecycle {
        *self
            .component::<ActorLifecycle>(index)
            .expect("live actor lifecycle")
    }

    pub fn respawn_tick(&self, index: usize) -> u64 {
        self.lifecycle(index).respawn_tick
    }

    pub fn set_respawn(&mut self, index: usize, respawn_tick: u64) -> bool {
        let handle = self.meta.order[index];
        let mut life = self
            .ecs
            .get_mut::<ActorLifecycle>(handle)
            .expect("live actor lifecycle");
        let alive = life.alive;
        life.set_if_neq(ActorLifecycle {
            alive,
            respawn_tick,
        })
    }

    pub fn order(&self, index: usize) -> Command {
        self.component::<ActorOrder>(index)
            .expect("live actor order")
            .0
    }

    pub fn set_order(&mut self, index: usize, order: Command) -> bool {
        let handle = self.meta.order[index];
        let (mut cur_order, mut attack_target, vitals) = self
            .ecs
            .entity_mut(handle)
            .into_components_mut::<(&mut ActorOrder, &mut ActorAttackTarget, &ActorVitals)>()
            .expect("live actor order");
        let changed = cur_order.set_if_neq(ActorOrder(order));
        attack_target.set_if_neq(ActorAttackTarget::derive(order, vitals.hp));
        changed
    }

    pub fn attack_target(&self, index: usize) -> Option<u32> {
        self.component::<ActorAttackTarget>(index)
            .expect("live actor attack target")
            .target
    }

    pub fn visibility_state(&self, index: usize) -> ActorVisibilityState {
        *self
            .component::<ActorVisibilityState>(index)
            .expect("live actor visibility state")
    }

    pub fn set_visibility_state(&mut self, index: usize, state: ActorVisibilityState) -> bool {
        let handle = self.meta.order[index];
        self.ecs
            .get_mut::<ActorVisibilityState>(handle)
            .expect("live actor visibility state")
            .set_if_neq(state)
    }

    pub fn shield_state(&self, index: usize) -> ActorShieldState {
        *self
            .component::<ActorShieldState>(index)
            .expect("live actor shield state")
    }

    pub fn set_shield_state(&mut self, index: usize, state: ActorShieldState) -> bool {
        let handle = self.meta.order[index];
        self.ecs
            .get_mut::<ActorShieldState>(handle)
            .expect("live actor shield state")
            .set_if_neq(state)
    }

    pub fn mode_score(&self, index: usize) -> u32 {
        self.component::<ActorModeScore>(index)
            .expect("live actor mode score")
            .points
    }

    pub fn set_mode_score(&mut self, index: usize, points: u32) -> bool {
        let handle = self.meta.order[index];
        self.ecs
            .get_mut::<ActorModeScore>(handle)
            .expect("live actor mode score")
            .set_if_neq(ActorModeScore { points })
    }

    /// The waypoint and pursuit target used by this actor's movement during the current tick.
    pub fn movement_step(&self, index: usize, tick: u64) -> Option<(Position, Option<u32>)> {
        let step = self.navigation(index).walked?;
        (step.tick == tick).then_some(step.route.0).flatten()
    }

    /// Position reached by ordinary walking, independent of any direct placement this tick.
    pub fn walked_position(&self, index: usize, tick: u64) -> Option<Position> {
        let step = self.navigation(index).walked?;
        (step.tick == tick).then_some(step.position)
    }

    /// Final navigation goal for the walk step taken during `tick`.
    pub fn walked_goal(&self, index: usize, tick: u64) -> Option<Position> {
        let step = self.navigation(index).walked?;
        (step.tick == tick).then_some(step.goal)
    }

    /// Most recent authoritative navigation destination for this actor.
    pub fn route_goal(&self, index: usize) -> Option<Position> {
        self.navigation(index).route_goal
    }

    pub fn lane_step(&self, index: usize) -> Option<(Position, Option<u32>)> {
        self.navigation(index).lane_step.0
    }

    pub fn set_lane_step(
        &mut self,
        index: usize,
        lane_step: Option<(Position, Option<u32>)>,
    ) -> bool {
        self.ecs
            .get_mut::<ActorNavigation>(self.meta.order[index])
            .expect("live actor navigation")
            .map_unchanged(|nav| &mut nav.lane_step)
            .set_if_neq(LaneStep(lane_step))
    }

    pub fn solo_side(&self, index: usize) -> i8 {
        self.navigation(index).solo_side
    }

    pub fn set_solo_side(&mut self, index: usize, solo_side: i8) -> bool {
        self.ecs
            .get_mut::<ActorNavigation>(self.meta.order[index])
            .expect("live actor navigation")
            .map_unchanged(|nav| &mut nav.solo_side)
            .set_if_neq(solo_side)
    }

    pub(crate) fn apply_growth(&mut self, index: usize, levels: u8) {
        self.mut_view(index).apply_growth(levels);
    }

    pub(crate) fn recovery_multiplier(&self, index: usize) -> f32 {
        crate::heroes::kits::recovery_received_multiplier(self[index].type_id, self.level(index))
    }

    /// The shield totals that the actor's live barrier and fortified sources add up to.
    pub(crate) fn shield_state_from_sources(&self, index: usize, tick: u64) -> ActorShieldState {
        let handle = self.meta.order[index];
        let ability = self
            .ecs
            .get::<ActorAbilityRuntime>(handle)
            .expect("live actor ability runtime");
        let kit = self.ecs.get::<HeroKitComponent>(handle);
        let rt = self.ecs.get::<ItemRuntimeComponent>(handle);
        let mut barrier = 0.0_f32;
        if ability.status.barrier_until > tick {
            barrier += ability.status.barrier;
        }
        if let Some(detonation) = ability.status.alpha_detonation
            && tick < detonation.release_tick
        {
            barrier += detonation.barrier;
        }
        if tick < ability.status.flask_until {
            barrier += ability.status.flask_barrier;
        }
        if let Some(reflex) = ability.status.reflex
            && tick < reflex.until
        {
            barrier += reflex.barrier;
        }
        let mut fortified_health = 0.0_f32;
        if let Some(verse) = ability.cast.as_ref().and_then(|c| c.verse.as_ref()) {
            fortified_health += verse.fortified;
        }
        if let Some(rt) = rt
            && tick < rt.0.slumbering_fortify_until
        {
            fortified_health += rt.0.slumbering_fortified;
        }
        if let Some(kit) = kit {
            if tick < kit.0.fortified_until {
                fortified_health += kit.0.fortified_health;
            }
            if let Some(state) = kit.0.rona_whirlwind_fortification.as_ref()
                && !state.expired(tick)
            {
                fortified_health += state.amount;
            }
        }
        ActorShieldState {
            barrier,
            fortified_health,
        }
    }

    pub(crate) fn sync_shield_state(&mut self, index: usize, tick: u64) -> bool {
        let state = self.shield_state_from_sources(index, tick);
        self.set_shield_state(index, state)
    }

    pub(crate) fn sync_visibility_flags(&mut self, index: usize, tick: u64) -> bool {
        let handle = self.meta.order[index];
        let ability = self
            .ecs
            .get::<ActorAbilityRuntime>(handle)
            .expect("live actor ability runtime");
        let kit = self.ecs.get::<HeroKitComponent>(handle);
        let cur = self.visibility_state(index);
        let stealthed = kit.is_some_and(|k| tick < k.0.stealth_until);
        let untargetable = kit.is_some_and(|k| tick < k.0.effective_untargetable_until());
        let attack_revealed_mask = (u8::from(ability.status.attack_reveal_until[0] > tick))
            | (u8::from(ability.status.attack_reveal_until[1] > tick) << 1);
        self.set_visibility_state(
            index,
            ActorVisibilityState {
                in_brush: cur.in_brush,
                stealthed,
                untargetable,
                attack_revealed_mask,
                true_sight_mask: cur.true_sight_mask,
            },
        )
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

    pub fn has_active_cast(&self, index: usize) -> bool {
        self.cast(index).is_some()
    }

    pub(crate) fn cast_mut(&mut self, index: usize) -> &mut Option<crate::combat::Cast> {
        &mut self.ability_runtime_mut(index).cast
    }

    pub(crate) fn take_cast(&mut self, index: usize, tick: u64) -> Option<crate::combat::Cast> {
        let cast = self.cast(index)?;
        *self.cast_mut(index) = None;
        if cast.verse.is_some() {
            self.sync_shield_state(index, tick);
        }
        Some(cast)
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

    pub(crate) fn set_attack_health(
        &mut self,
        index: usize,
        rule: crate::heroes::engine::summon::AttackHealth,
    ) {
        self.insert_component(index, rule);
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

/// Multi-component mutable view of a single actor that applies all updates via `set_if_neq`.
pub struct MutView<'w> {
    entity: Mut<'w, Entity>,
    transform: Mut<'w, ActorTransform>,
    vitals: Mut<'w, ActorVitals>,
    progression: Mut<'w, ActorProgression>,
    order: Mut<'w, ActorOrder>,
    attack_target: Mut<'w, ActorAttackTarget>,
    lifecycle: Mut<'w, ActorLifecycle>,
    navigation: Mut<'w, ActorNavigation>,
}

impl MutView<'_> {
    pub fn entity(&self) -> &Entity {
        &self.entity
    }

    pub fn entity_mut(&mut self) -> &mut Entity {
        &mut self.entity
    }

    pub fn position(&self) -> Position {
        self.transform.position
    }

    pub fn set_position(&mut self, position: Position) -> bool {
        self.transform.set_if_neq(ActorTransform { position })
    }

    pub fn vitals(&self) -> ActorVitals {
        *self.vitals
    }

    pub fn set_vitals(&mut self, vitals: ActorVitals) -> bool {
        let changed = self.vitals.set_if_neq(vitals);
        let respawn_tick = self.lifecycle.respawn_tick;
        self.lifecycle
            .set_if_neq(ActorLifecycle::from_vitals(vitals.hp, respawn_tick));
        let ord = self.order.0;
        self.attack_target
            .set_if_neq(ActorAttackTarget::derive(ord, vitals.hp));
        changed
    }

    pub(crate) fn set_vitals_accounted(
        &mut self,
        vitals: ActorVitals,
        _reason: SilentVitalsReason,
    ) -> bool {
        self.set_vitals(vitals)
    }

    pub(crate) fn set_hp_accounted(&mut self, hp: f32, _reason: SilentVitalsReason) -> bool {
        self.set_hp(hp)
    }

    pub(crate) fn set_energy_accounted(
        &mut self,
        energy: f32,
        _reason: SilentVitalsReason,
    ) -> bool {
        self.set_energy(energy)
    }

    pub fn hp(&self) -> f32 {
        self.vitals.hp
    }

    pub fn set_hp(&mut self, hp: f32) -> bool {
        let mut vitals = *self.vitals;
        vitals.hp = hp;
        self.set_vitals(vitals)
    }

    pub fn max_hp(&self) -> f32 {
        self.vitals.max_hp
    }

    pub fn set_max_hp(&mut self, max_hp: f32) -> bool {
        let mut vitals = *self.vitals;
        vitals.max_hp = max_hp;
        self.set_vitals(vitals)
    }

    pub fn energy(&self) -> f32 {
        self.vitals.energy
    }

    pub fn set_energy(&mut self, energy: f32) -> bool {
        let mut vitals = *self.vitals;
        vitals.energy = energy;
        self.set_vitals(vitals)
    }

    pub fn max_energy(&self) -> f32 {
        self.vitals.max_energy
    }

    pub fn set_max_energy(&mut self, max_energy: f32) -> bool {
        let mut vitals = *self.vitals;
        vitals.max_energy = max_energy;
        self.set_vitals(vitals)
    }

    pub fn progression(&self) -> ActorProgression {
        *self.progression
    }

    pub fn set_progression(&mut self, progression: ActorProgression) -> bool {
        self.progression.set_if_neq(progression)
    }

    pub(crate) fn set_progression_accounted(
        &mut self,
        progression: ActorProgression,
        _reason: SilentProgressionReason,
    ) -> bool {
        self.set_progression(progression)
    }

    pub(crate) fn set_gold_accounted(
        &mut self,
        gold: u32,
        _reason: SilentProgressionReason,
    ) -> bool {
        self.set_gold(gold)
    }

    pub fn gold(&self) -> u32 {
        self.progression.gold
    }

    pub fn set_gold(&mut self, gold: u32) -> bool {
        let mut prog = *self.progression;
        prog.gold = gold;
        self.progression.set_if_neq(prog)
    }

    pub fn level(&self) -> u8 {
        self.progression.level
    }

    pub fn set_level(&mut self, level: u8) -> bool {
        let mut prog = *self.progression;
        prog.level = level;
        self.progression.set_if_neq(prog)
    }

    pub fn xp(&self) -> f32 {
        self.progression.xp
    }

    pub fn set_xp(&mut self, xp: f32) -> bool {
        let mut prog = *self.progression;
        prog.xp = xp;
        self.progression.set_if_neq(prog)
    }

    pub fn skill_points(&self) -> u8 {
        self.progression.skill_points
    }

    pub fn set_skill_points(&mut self, skill_points: u8) -> bool {
        let mut prog = *self.progression;
        prog.skill_points = skill_points;
        self.progression.set_if_neq(prog)
    }

    pub fn ability_ranks(&self) -> [u8; 3] {
        self.progression.ability_ranks
    }

    pub fn set_ability_ranks(&mut self, ability_ranks: [u8; 3]) -> bool {
        let mut prog = *self.progression;
        prog.ability_ranks = ability_ranks;
        self.progression.set_if_neq(prog)
    }

    pub fn order(&self) -> Command {
        self.order.0
    }

    pub fn set_order(&mut self, order: Command) -> bool {
        let changed = self.order.set_if_neq(ActorOrder(order));
        let hp = self.vitals.hp;
        self.attack_target
            .set_if_neq(ActorAttackTarget::derive(order, hp));
        changed
    }

    pub fn attack_target(&self) -> Option<u32> {
        self.attack_target.target
    }

    pub fn lifecycle(&self) -> ActorLifecycle {
        *self.lifecycle
    }

    pub fn set_respawn(&mut self, respawn_tick: u64) -> bool {
        let alive = self.lifecycle.alive;
        self.lifecycle.set_if_neq(ActorLifecycle {
            alive,
            respawn_tick,
        })
    }

    pub fn lane_step(&self) -> Option<(Position, Option<u32>)> {
        self.navigation.lane_step.0
    }

    pub fn set_lane_step(&mut self, lane_step: Option<(Position, Option<u32>)>) -> bool {
        self.navigation
            .reborrow()
            .map_unchanged(|nav| &mut nav.lane_step)
            .set_if_neq(LaneStep(lane_step))
    }

    pub fn solo_side(&self) -> i8 {
        self.navigation.solo_side
    }

    pub fn set_solo_side(&mut self, solo_side: i8) -> bool {
        self.navigation
            .reborrow()
            .map_unchanged(|nav| &mut nav.solo_side)
            .set_if_neq(solo_side)
    }

    pub(crate) fn apply_growth(&mut self, levels: u8) {
        self.apply_growth_with_hp_override(levels, None);
    }

    /// Retail `0x0434` (`0xc56aa4`) keeps the filled share of both pools, so
    /// a wounded hero gains only that share of the new health and energy.
    pub(crate) fn apply_level_up(&mut self, levels: u8, hp_override: Option<f32>) {
        let growth = self.entity.stats.growth;
        let factor = f32::from(levels);
        let v = self.vitals();
        let hp = hp_override.unwrap_or_else(|| level_up_pool(v.hp, v.max_hp, growth.hp * factor));
        let energy = level_up_pool(v.energy, v.max_energy, growth.energy * factor);
        self.apply_growth_with_hp_override(levels, Some(hp));
        self.set_energy(energy);
    }

    pub(crate) fn apply_aral_starting_levels(&mut self) {
        let (hp, max_hp) = crate::maps::aral::starting_health(&self.entity.stats);
        self.apply_growth_with_hp_override(crate::maps::aral::START_LEVEL - 1, Some(hp));
        self.entity.stats.shield =
            crate::maps::aral::base_shield(&self.entity.stats, crate::maps::aral::START_LEVEL);
        self.set_vitals(ActorVitals {
            max_hp,
            ..self.vitals()
        });
    }

    /// In 04 #8580..8637 the 123 and 300 pulses on either side of 0434
    /// expose 216.814 and 240.019 missing HP. The level increment is
    /// scaled by the fraction still alive, including equipment health.
    pub(crate) fn apply_aral_level(&mut self, bonus: f32, rebooting: bool) {
        let stats = &self.entity.stats;
        let max_hp = crate::maps::aral::base_health(stats, self.level()) + bonus;
        let v = self.vitals();
        let hp = if rebooting || v.hp <= 0. || v.max_hp <= 0. {
            v.hp
        } else {
            stats.growth.hp.mul_add(v.hp / v.max_hp, v.hp).min(max_hp)
        };
        // 01 #15378..80 and #17722. Reim receives his last old-level
        // payment before scaling the whole pool, including his boots.
        let growth = stats.growth.energy;
        self.apply_growth_with_hp_override(1, Some(hp));
        self.set_max_hp(max_hp);
        if v.max_energy > 0. && v.energy < v.max_energy && growth != 0. {
            self.set_energy(growth.mul_add(v.energy / v.max_energy, v.energy));
        }
    }

    pub(crate) fn apply_growth_with_hp_override(&mut self, levels: u8, hp_override: Option<f32>) {
        let g = self.entity.stats.growth;
        let factor = f32::from(levels);
        let mut vitals = *self.vitals;
        vitals.max_hp += g.hp * factor;
        vitals.hp = hp_override.unwrap_or_else(|| (vitals.hp + g.hp * factor).min(vitals.max_hp));
        vitals.max_energy += g.energy * factor;
        vitals.energy += g.energy * factor;
        self.set_vitals(vitals);
        if g.weapon != 0.0 || g.armor != 0.0 || g.shield != 0.0 {
            let stats = &mut self.entity.stats;
            stats.weapon += g.weapon * factor;
            stats.armor += g.armor * factor;
            stats.shield += g.shield * factor;
        }
    }
}

/// Current value after a level raises `maximum` by `gained`. The client treats
/// an empty maximum as a full pool.
fn level_up_pool(current: f32, maximum: f32, gained: f32) -> f32 {
    let share = if maximum > 0. { current / maximum } else { 1. };
    gained.mul_add(share, current).min(maximum + gained)
}

impl serde::Serialize for Actors<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(serde::Serialize)]
        struct ActorSnapshot<'a> {
            id: u32,
            team: u8,
            kind: Kind,
            type_id: u16,
            position: Position,
            hp: f32,
            max_hp: f32,
            gold: u32,
            bot: bool,
            energy: f32,
            max_energy: f32,
            level: u8,
            xp: f32,
            skill_points: u8,
            inventory: &'a [crate::HeldItem],
            #[serde(skip_serializing_if = "Option::is_none")]
            aral_inventory: Option<&'a crate::AralInventory>,
            item_stats: crate::ItemStats,
            ability_ranks: [u8; 3],
        }
        serializer.collect_seq((0..self.len()).map(|i| {
            let e = &self[i];
            let v = self.vitals(i);
            let p = self.progression(i);
            ActorSnapshot {
                id: e.id,
                team: e.team,
                kind: e.kind,
                type_id: e.type_id,
                position: self.position(i),
                hp: v.hp,
                max_hp: v.max_hp,
                gold: p.gold,
                bot: e.bot,
                energy: v.energy,
                max_energy: v.max_energy,
                level: p.level,
                xp: p.xp,
                skill_points: p.skill_points,
                inventory: &e.inventory,
                aral_inventory: e.aral_inventory.as_deref(),
                item_stats: e.item_stats,
                ability_ranks: p.ability_ranks,
            }
        }))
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
    pub(crate) fn any_unordered<'w>(
        &'w self,
        mut predicate: impl FnMut((&'w Entity, &'w ActorTransform, &'w ActorVitals)) -> bool,
    ) -> bool {
        if let Some((seen, query)) = &self.meta.scan
            && *seen == self.ecs.archetypes().len()
        {
            query.iter_manual(&self.ecs).any(predicate)
        } else {
            self.meta.order.iter().any(|&h| {
                let e = self.ecs.get::<Entity>(h).expect("live actor handle");
                let tf = self
                    .ecs
                    .get::<ActorTransform>(h)
                    .expect("live actor transform");
                let v = self.ecs.get::<ActorVitals>(h).expect("live actor vitals");
                predicate((e, tf, v))
            })
        }
    }
    pub(crate) fn for_each_unordered<'w>(
        &'w self,
        mut visit: impl FnMut((&'w Entity, &'w ActorTransform, &'w ActorVitals)),
    ) {
        if let Some((seen, query)) = &self.meta.scan
            && *seen == self.ecs.archetypes().len()
        {
            query.iter_manual(&self.ecs).for_each(visit);
        } else {
            for &h in &self.meta.order {
                let e = self.ecs.get::<Entity>(h).expect("live actor handle");
                let tf = self
                    .ecs
                    .get::<ActorTransform>(h)
                    .expect("live actor transform");
                let v = self.ecs.get::<ActorVitals>(h).expect("live actor vitals");
                visit((e, tf, v));
            }
        }
    }
    pub fn iter(&self) -> ActorIter<'_> {
        ActorIter {
            ecs: &self.ecs,
            handles: self.meta.order.iter(),
        }
    }
    pub fn view(&self, i: usize) -> ActorView<'_> {
        self.get_view(i).expect("actor index out of bounds")
    }

    pub fn get_view(&self, i: usize) -> Option<ActorView<'_>> {
        (i < self.len()).then_some(ActorView {
            actors: self,
            index: i,
        })
    }

    pub fn iter_views(&self) -> impl DoubleEndedIterator<Item = ActorView<'_>> + ExactSizeIterator {
        (0..self.len()).map(|index| ActorView {
            actors: self,
            index,
        })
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
        let vitals = ActorVitals {
            hp: e.stats.hp,
            max_hp: e.stats.hp,
            energy: e.stats.energy,
            max_energy: e.stats.energy,
        };
        let progression = ActorProgression {
            gold: 0,
            level: 1,
            xp: 0.0,
            skill_points: u8::from(e.kind == Kind::Hero),
            ability_ranks: [0; 3],
        };
        self.spawn_actor(
            e,
            ActorTransform::default(),
            vitals,
            progression,
            ActorNavigation::default(),
            ActorVisibilityState::default(),
        );
    }

    pub(crate) fn spawn_actor(
        &mut self,
        e: Entity,
        transform: ActorTransform,
        vitals: ActorVitals,
        progression: ActorProgression,
        navigation: ActorNavigation,
        visibility: ActorVisibilityState,
    ) -> usize {
        let gameplay_id = e.id;
        let identity = ActorIdentity::from_entity(&e);
        let stats = ActorReplicatedStats::from_entity_level(&e, progression.level);
        let lifecycle = ActorLifecycle::from_vitals(vitals.hp, 0);
        let order = ActorOrder::default();
        let attack_target = ActorAttackTarget::derive(order.0, vitals.hp);
        let handle = self
            .ecs
            .spawn((
                e,
                navigation,
                ActorCombatClock::default(),
                ActorAbilityRuntime::default(),
                ActorBonusHp::default(),
                identity,
                transform,
                vitals,
                progression,
                (
                    order,
                    attack_target,
                    stats,
                    lifecycle,
                    visibility,
                    ActorShieldState::default(),
                    ActorModeScore::default(),
                ),
            ))
            .id();
        self.meta.gameplay_ids.push(gameplay_id);
        self.meta.order.push(handle);
        self.refresh_scan();
        self.meta.order.len() - 1
    }

    fn refresh_scan(&mut self) {
        let generation = self.ecs.archetypes().len();
        match &mut self.meta.scan {
            Some((seen, query)) if *seen != generation => {
                query.update_archetypes(&self.ecs);
                *seen = generation;
            }
            None => self.meta.scan = Some((generation, self.ecs.query::<ActorScanTuple>())),
            _ => {}
        }
    }
    pub fn gameplay_index(&self, id: u32) -> Option<usize> {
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
    actors: bevy_ecs::prelude::Query<(&Entity, &ActorVitals)>,
    mut meta: bevy_ecs::prelude::ResMut<ActorMetadata>,
    mut commands: bevy_ecs::prelude::Commands,
) {
    let survives = |(actor, vitals): (&Entity, &ActorVitals)| {
        !matches!(actor.kind, Kind::Minion | Kind::Neutral) || vitals.hp > 0.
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
        let pair = actors.get(id).expect("live actor handle");
        if survives(pair) {
            gameplay_ids.push(pair.0.id);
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
        actors.set_hp(0, 0.);
        let hero = actors[0].id;
        for (id, kind, hp) in [
            (hero + 1, crate::Kind::Minion, 0.),
            (hero + 2, crate::Kind::Neutral, -1.),
            (hero + 3, crate::Kind::Minion, 1.),
        ] {
            let mut unit = actors[0].clone();
            (unit.id, unit.kind) = (id, kind);
            actors.push(unit);
            actors.set_hp(actors.len() - 1, hp);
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
            actors.any_unordered(|(actor, _, vitals)| {
                actual.push((actor.id, vitals.hp.to_bits()));
                false
            });
            actual.sort_unstable_by_key(|a| a.0);
            let mut expected: Vec<_> = actors
                .iter()
                .enumerate()
                .map(|(i, actor)| (actor.id, actors.hp(i).to_bits()))
                .collect();
            expected.sort_unstable_by_key(|a| a.0);
            assert_eq!(actual, expected);
        }
        compare(&room.entities);
        room.entities.ecs.entity_mut(handle).insert(Marker);
        room.entities.set_hp(1, 37.);
        compare(&room.entities);
        let mut next = room.entities[1].clone();
        next.id = u32::MAX;
        room.entities.push(next);
        room.entities.set_hp(1, 0.);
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
                |mut q: Query<&mut ActorVitals, bevy_ecs::prelude::With<Marker>>| {
                    q.single_mut().unwrap().hp = 37.;
                },
            )
            .unwrap();
            Actors::scope(ecs, |mut actors| {
                assert_eq!(actors.hp(1), 37.);
                actors.set_hp(1, 38.);
                assert_eq!(actors.iter().map(|e| e.id).collect::<Vec<_>>(), ids);
                actors.retain(|e| e.id != ids[0]);
            });
        });
        assert_eq!(room.entities.hp(0), 38.);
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
        world.entities.set_position(1, visible_point);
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

        world.entities.set_position(1, base(1));
        assert!(!world.visible(0, &world.entities[1]));
        assert_eq!(world.decide(0), Command::MoveTo(visible_point));
        world.tick += 2 * TICK_HZ + 1;
        assert_ne!(world.decide(0), Command::MoveTo(visible_point));
        // Expiration only affects decisions. Checkpoints retain the last observation.
        assert_eq!(world.entities.last_seen(0), sighting);

        let hp = world.entities.hp(0);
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
    fn level_up_keeps_the_filled_share_of_both_pools() {
        let mut world = crate::World::new(2, 4);
        let growth = world.entities[0].stats.growth;
        let wounded = ActorVitals {
            hp: 250.,
            max_hp: 1000.,
            energy: 300.,
            max_energy: 400.,
        };
        world.entities.set_vitals(0, wounded);
        world.entities.mut_view(0).apply_level_up(2, None);
        let leveled = world.entities.vitals(0);
        assert_eq!(leveled.max_hp, 1000. + 2. * growth.hp);
        assert!((leveled.hp - (250. + 0.25 * 2. * growth.hp)).abs() < 0.01);
        assert!((leveled.energy - (300. + 0.75 * 2. * growth.energy)).abs() < 0.01);

        world
            .entities
            .set_vitals(0, ActorVitals { hp: 0., ..wounded });
        world.entities.mut_view(0).apply_level_up(1, None);
        assert_eq!(world.entities.hp(0), 0.);
    }

    #[test]
    fn automated_room_keeps_projectile_state_checkpoint() {
        let mut world = crate::World::new(0, 0);
        for _ in 0..8_000 {
            world.step();
        }
        assert!((0..world.entities.len()).any(|index| world.entities.last_seen(index).is_some()));
        assert_eq!(
            world.state_digest(),
            // Includes in-flight shot identities, ordered score totals,
            // control deadlines with their owners and future reveals.
            "0e04f1eb9c86c36468346c2b61b6828497dcc373648818b07070975e41a052b6"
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

        world.entities.set_order(0, Command::Attack(target_a));
        world.entities.combat_clock_mut(0).winding = Some((10, target_a));
        world.entities.remember_target(0, target_a, seen_pos, 1);

        world.entities.set_order(1, Command::Attack(target_b));
        world.entities.combat_clock_mut(1).winding = Some((10, target_b));
        world.entities.remember_target(1, target_b, seen_pos, 1);

        // `clear_last_seen = false` drops attack locks and winding while keeping sighting memory.
        world.entities.invalidate_target(target_a, false);
        assert_eq!(world.entities.order(0), Command::Stop);
        assert_eq!(world.entities.combat_clock(0).winding, None);
        assert_eq!(world.entities.last_seen(0), Some((target_a, seen_pos, 1)));
        assert_eq!(world.entities.order(1), Command::Attack(target_b));
        assert_eq!(world.entities.combat_clock(1).winding, Some((10, target_b)));

        // Re-arm attacker 0 and trigger `clear_last_seen = true` -> removes `LastSeenTarget` too.
        world.entities.set_order(0, Command::Attack(target_a));
        world.entities.combat_clock_mut(0).winding = Some((12, target_a));
        world.entities.invalidate_target(target_a, true);
        assert_eq!(world.entities.order(0), Command::Stop);
        assert_eq!(world.entities.combat_clock(0).winding, None);
        assert_eq!(world.entities.last_seen(0), None);
        let handle0 = world.entities.meta.order()[0];
        assert!(world.entities.ecs.get::<LastSeenTarget>(handle0).is_none());

        // Unrelated target locks remain untouched.
        assert_eq!(world.entities.order(1), Command::Attack(target_b));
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

        world.entities.set_position(0, Position { x: 20.0, y: 0.0 });
        world.entities.set_position(1, Position { x: 22.5, y: 0.0 });
        world.entities.set_skill_points(0, 3);
        world.entities.set_energy(0, 500.0);
        world.entities.set_max_energy(0, 500.0);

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
        assert_eq!(world.entities.order(1), Command::Attack(taka_id));

        // Taka casts Kaiten (A, 400ms / 8-tick windup) -> `set_untargetable` fires `TargetInvalidated`, clearing lock & windup.
        world
            .command(
                taka_id,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(2),
                },
            )
            .unwrap();
        for _ in 0..8 {
            world.step();
        }
        assert_eq!(world.entities.order(1), Command::Stop);
        assert_eq!(world.entities.combat_clock(1).winding, None);

        // Wait until Kaiten untargetable expires, re-lock, and cast Kaku (B) -> `set_stealth` clears lock.
        for _ in 0..20 {
            world.step();
        }
        world.entities.set_position(1, Position { x: 22.5, y: 0.0 });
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
        assert_eq!(world.entities.order(1), Command::Stop);
        assert_eq!(world.entities.combat_clock(1).winding, None);
    }

    #[test]
    fn actor_defeated_and_remove_observers_clean_own_state() {
        use crate::ecs::score::DamageSchool;
        use crate::{Command, ImpactEffect, Position, World};

        let mut world = World::new(3, 4);
        world.entities.truncate(2);
        let pos = Position { x: 10.0, y: 0.0 };
        world.entities.set_order(0, Command::Attack(2));
        world.entities.combat_clock_mut(0).winding = Some((10, 2));
        world.entities.status_mut(0).slow_from(2, 0.75, 99, 0);
        world.displace(0, 2, 0.25, Some(0.5));
        assert!(world.forced_motion_active(0));
        world.entities.remember_target(0, 2, pos, 1);

        // Keep an opposing attacker targeting actor 0; ActorDefeated must preserve lazy attacker timing.
        world.entities.set_order(1, Command::Attack(1));
        world.entities.combat_clock_mut(1).winding = Some((10, 1));
        world.entities.remember_target(1, 1, pos, 1);

        let hp = world.entities.hp(0);
        world.apply_damage(
            2,
            1,
            0,
            hp,
            (DamageSchool::Weapon, ImpactEffect::Standard),
            &mut Vec::new(),
        );
        assert_eq!(world.entities.order(0), Command::Stop);
        assert_eq!(world.entities.combat_clock(0).winding, None);
        assert_eq!(world.entities.status(0).generic_slow_until(), 0);
        assert!(!world.forced_motion_active(0));
        assert!(world.entities.status(0).displacement.is_none());
        assert_eq!(world.entities.last_seen(0), None);
        assert_eq!(world.entities.order(1), Command::Attack(1));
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
        assert_eq!(world.entities.order(1), Command::Stop);
        assert_eq!(world.entities.combat_clock(1).winding, None);
        assert_eq!(world.entities.last_seen(1), None);
    }
}
