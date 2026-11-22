use super::actors::{ActorHandleRegistry, ActorMetadata};
use super::fixed_tick::Frame;
use crate::{Entity, Kind, Position};
use bevy_ecs::change_detection::DetectChangesMut;
use bevy_ecs::entity::Entity as Handle;
use bevy_ecs::lifecycle::{HookContext, RemovedComponents};
use bevy_ecs::prelude::{Added, Changed, Component, Query, Res, ResMut};
use bevy_ecs::world::DeferredWorld;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU8;

/// Sparse hero kit runtime state attached only to actors with active kit mechanics or talents.
#[derive(Component, Debug, Clone, Serialize)]
#[component(storage = "SparseSet")]
pub(crate) struct HeroKitComponent(pub Box<crate::heroes::engine::HeroKitState>);

/// Sparse item runtime state attached only to actors holding stateful items or active debuffs.
#[derive(Component, Debug, Clone, Serialize)]
#[component(storage = "SparseSet")]
pub(crate) struct ItemRuntimeComponent(pub Box<crate::items::actives::ItemRuntimeState>);

/// Sparse Lyra Mobile Bulwark bonus duration state.
#[derive(Component, Debug, Clone, Copy, Serialize)]
#[component(storage = "SparseSet")]
pub(crate) struct MobileBulwarkComponent(pub f32);

/// Sparse Ringo Long Shot talent parameters.
#[derive(Component, Debug, Clone, Copy, Serialize)]
#[component(storage = "SparseSet")]
pub(crate) struct LongShotComponent(pub crate::combat::native_combat::LongShot);

/// Sparse Gwen Speed Loader talent level.
#[derive(Component, Debug, Clone, Copy, Serialize)]
#[component(storage = "SparseSet")]
pub(crate) struct SpeedLoaderComponent(pub NonZeroU8);

/// Sparse Alpha Reboot phase state.
#[derive(Component, Debug, Clone, Copy, Serialize)]
#[component(storage = "SparseSet")]
pub(crate) struct RebootComponent(pub crate::heroes::native::reboot::Phase);

/// Dense simulation-internal pathfinding and solo lane route progression state.
#[derive(Component, Debug, Clone, Default, Serialize)]
pub(crate) struct ActorNavigation {
    pub path: crate::nav::grid::Path,
    pub solo_route_index: u8,
}

/// Dense simulation-internal attack cadence and respawn timer state.
#[derive(Component, Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct ActorCombatClock {
    pub next_attack: u64,
    pub winding: Option<(u64, u32)>,
    pub respawn: u64,
}

/// Dense simulation-internal cast, ability cooldowns, and status effects.
#[derive(Component, Debug, Clone, Default, Serialize)]
pub(crate) struct ActorAbilityRuntime {
    pub cast: Option<crate::combat::Cast>,
    pub cooldown: [u64; 3],
    pub status: crate::combat::Status,
}

/// Dense simulation-internal bonus health acquired from items or talents.
#[derive(Component, Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct ActorBonusHp(pub f32);

/// Replicated identity component attached on every actor spawn.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[component(on_add = Self::on_add, on_remove = Self::on_remove)]
pub struct ActorIdentity {
    pub id: u32,
    pub team: u8,
    pub kind: Kind,
    pub type_id: u16,
    pub bot: bool,
}

impl ActorIdentity {
    pub(crate) fn from_entity(e: &Entity) -> Self {
        Self {
            id: e.id,
            team: e.team,
            kind: e.kind,
            type_id: e.type_id,
            bot: e.bot,
        }
    }

    fn on_add(mut world: DeferredWorld, ctx: HookContext) {
        let Some(identity) = world.get::<Self>(ctx.entity) else {
            return;
        };
        let id = identity.id;
        if let Some(mut registry) = world.get_resource_mut::<ActorHandleRegistry>() {
            registry.insert_live(ctx.entity, id);
        }
    }

    fn on_remove(mut world: DeferredWorld, ctx: HookContext) {
        let fallback_id = world.get::<Self>(ctx.entity).map(|identity| identity.id);
        if let Some(mut registry) = world.get_resource_mut::<ActorHandleRegistry>() {
            registry.move_to_removed(ctx.entity, fallback_id);
        }
    }
}

/// Replicated world position component synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ActorTransform {
    pub position: Position,
}

impl ActorTransform {
    pub(crate) fn from_entity(e: &Entity) -> Self {
        Self {
            position: e.position,
        }
    }
}

impl PartialEq for ActorTransform {
    fn eq(&self, other: &Self) -> bool {
        self.position.x.to_bits() == other.position.x.to_bits()
            && self.position.y.to_bits() == other.position.y.to_bits()
    }
}

impl Eq for ActorTransform {}

/// Replicated health and energy pools synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ActorVitals {
    pub hp: f32,
    pub max_hp: f32,
    pub energy: f32,
    pub max_energy: f32,
}

impl ActorVitals {
    pub(crate) fn from_entity(e: &Entity) -> Self {
        Self {
            hp: e.hp,
            max_hp: e.max_hp,
            energy: e.energy,
            max_energy: e.max_energy,
        }
    }
}

impl PartialEq for ActorVitals {
    fn eq(&self, other: &Self) -> bool {
        self.hp.to_bits() == other.hp.to_bits()
            && self.max_hp.to_bits() == other.max_hp.to_bits()
            && self.energy.to_bits() == other.energy.to_bits()
            && self.max_energy.to_bits() == other.max_energy.to_bits()
    }
}

impl Eq for ActorVitals {}

/// Replicated economy, leveling, and skill point progression synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ActorProgression {
    pub gold: u32,
    pub level: u8,
    pub xp: f32,
    pub skill_points: u8,
    pub ability_ranks: [u8; 3],
}

impl ActorProgression {
    pub(crate) fn from_entity(e: &Entity) -> Self {
        Self {
            gold: e.gold,
            level: e.level,
            xp: e.xp,
            skill_points: e.skill_points,
            ability_ranks: e.ability_ranks,
        }
    }
}

impl PartialEq for ActorProgression {
    fn eq(&self, other: &Self) -> bool {
        self.gold == other.gold
            && self.level == other.level
            && self.xp.to_bits() == other.xp.to_bits()
            && self.skill_points == other.skill_points
            && self.ability_ranks == other.ability_ranks
    }
}

impl Eq for ActorProgression {}

/// Replicated combat and mobility stats synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ActorReplicatedStats {
    pub weapon_power: f32,
    pub armor: f32,
    pub shield: f32,
    pub move_speed: f32,
    pub attack_speed: f32,
}

impl ActorReplicatedStats {
    pub(crate) fn from_entity(e: &Entity) -> Self {
        let base_attack_speed = e
            .stats
            .physiology
            .filter(|p| p.attack_speed > 0.)
            .map_or(1., |p| {
                p.attack_speed + f32::from(e.level.saturating_sub(1)) * p.attack_speed_growth
            });
        Self {
            weapon_power: e.stats.weapon,
            armor: e.stats.armor,
            shield: e.stats.shield,
            move_speed: (e.stats.speed + e.item_stats.boot_speed)
                * (1.0 + e.item_stats.move_speed_amp),
            attack_speed: base_attack_speed + e.item_stats.attack_speed,
        }
    }
}

impl PartialEq for ActorReplicatedStats {
    fn eq(&self, other: &Self) -> bool {
        self.weapon_power.to_bits() == other.weapon_power.to_bits()
            && self.armor.to_bits() == other.armor.to_bits()
            && self.shield.to_bits() == other.shield.to_bits()
            && self.move_speed.to_bits() == other.move_speed.to_bits()
            && self.attack_speed.to_bits() == other.attack_speed.to_bits()
    }
}

impl Eq for ActorReplicatedStats {}

/// Replicated alive/respawn lifecycle component attached on every actor spawn.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorLifecycle {
    pub alive: bool,
    pub respawn_tick: u64,
}

impl ActorLifecycle {
    pub(crate) fn from_entity(e: &Entity, respawn_tick: u64) -> Self {
        Self {
            alive: e.hp > 0.,
            respawn_tick,
        }
    }
}

/// Reactive per-tick gameplay entity ID deltas collected at the end of `FixedTick`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorDeltaBatch {
    pub added: Vec<u32>,
    pub removed: Vec<u32>,
    pub moved: Vec<u32>,
    pub vitals_changed: Vec<u32>,
    pub progression_changed: Vec<u32>,
    pub stats_changed: Vec<u32>,
    pub lifecycle_changed: Vec<u32>,
}

impl ActorDeltaBatch {
    /// Clears all delta lists while retaining allocated buffer capacity.
    pub(crate) fn clear(&mut self) {
        self.added.clear();
        self.removed.clear();
        self.moved.clear();
        self.vitals_changed.clear();
        self.progression_changed.clear();
        self.stats_changed.clear();
        self.lifecycle_changed.clear();
    }

    /// Returns `true` when no actor was added, removed, or changed in this tick.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.moved.is_empty()
            && self.vitals_changed.is_empty()
            && self.progression_changed.is_empty()
            && self.stats_changed.is_empty()
            && self.lifecycle_changed.is_empty()
    }
}

/// Syncs fine-grained replication components from live actor state via bit-exact `set_if_neq`.
#[allow(clippy::type_complexity)]
pub(crate) fn sync_actor_replication_components(
    mut registry: ResMut<ActorHandleRegistry>,
    mut query: Query<(
        Handle,
        &Entity,
        &ActorCombatClock,
        &mut ActorIdentity,
        &mut ActorTransform,
        &mut ActorVitals,
        &mut ActorProgression,
        &mut ActorReplicatedStats,
        &mut ActorLifecycle,
    )>,
) {
    for (handle, entity, clock, mut id, mut tf, mut vitals, mut prog, mut stats, mut life) in
        &mut query
    {
        if id.set_if_neq(ActorIdentity::from_entity(entity)) {
            registry.sync_live_id(handle, entity.id);
        }
        tf.set_if_neq(ActorTransform::from_entity(entity));
        vitals.set_if_neq(ActorVitals::from_entity(entity));
        prog.set_if_neq(ActorProgression::from_entity(entity));
        stats.set_if_neq(ActorReplicatedStats::from_entity(entity));
        life.set_if_neq(ActorLifecycle::from_entity(entity, clock.respawn));
    }
}

/// Collects deterministic `Added`, `Changed`, and `RemovedComponents` IDs into `RoomState::actor_deltas`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_actor_replication_deltas(
    mut frame: ResMut<Frame>,
    meta: Res<ActorMetadata>,
    mut registry: ResMut<ActorHandleRegistry>,
    added: Query<&ActorIdentity, Added<ActorIdentity>>,
    moved: Query<(), Changed<ActorTransform>>,
    vitals: Query<(), Changed<ActorVitals>>,
    progression: Query<(), Changed<ActorProgression>>,
    stats: Query<(), Changed<ActorReplicatedStats>>,
    lifecycle: Query<(), Changed<ActorLifecycle>>,
    identities: Query<&ActorIdentity>,
    mut removed: RemovedComponents<ActorIdentity>,
) {
    let batch = &mut frame.state.actor_deltas;
    batch.clear();
    for &handle in meta.order() {
        let Ok(identity) = identities.get(handle) else {
            continue;
        };
        let id = identity.id;
        if added.contains(handle) {
            batch.added.push(id);
        }
        if moved.contains(handle) {
            batch.moved.push(id);
        }
        if vitals.contains(handle) {
            batch.vitals_changed.push(id);
        }
        if progression.contains(handle) {
            batch.progression_changed.push(id);
        }
        if stats.contains(handle) {
            batch.stats_changed.push(id);
        }
        if lifecycle.contains(handle) {
            batch.lifecycle_changed.push(id);
        }
    }
    for handle in removed.read() {
        if let Some(id) = registry.take_removed(handle) {
            batch.removed.push(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::world::World;

    fn idle_two_hero_room() -> World {
        let mut world = World::new(11, 2);
        world.entities.retain(|actor| actor.id <= 2);
        world.first_wave = u64::MAX;
        // Park both human heroes away from bases and combat so HP/energy/position stay idle.
        world.entities[0].position = Position { x: 40.0, y: 0.0 };
        world.entities[1].position = Position { x: 100.0, y: 0.0 };
        world
    }

    #[test]
    fn added_fires_once_per_spawn_and_idle_ticks_are_silent() {
        let mut world = idle_two_hero_room();
        assert!(world.actor_deltas().is_empty());

        world.step();
        let tick1 = world.take_actor_deltas();
        assert_eq!(tick1.added, vec![1, 2]);
        assert!(world.actor_deltas().is_empty());

        world.step();
        let tick2 = world.take_actor_deltas();
        assert!(
            tick2.is_empty(),
            "idle tick 2 must emit zero deltas, got {tick2:?}"
        );

        let spawned_id = world.spawn(0, Kind::Tower, 2, Position { x: 10.0, y: 5.0 }, false);
        world.step();
        let tick3 = world.take_actor_deltas();
        assert_eq!(tick3.added, vec![spawned_id]);

        world.step();
        let tick4 = world.take_actor_deltas();
        assert!(tick4.added.is_empty());
        assert!(
            tick4.is_empty(),
            "idle tick 4 after runtime spawn must emit zero deltas, got {tick4:?}"
        );
    }

    #[test]
    fn changed_deltas_stay_isolated_per_component_category() {
        let mut world = idle_two_hero_room();
        world.step();
        let _ = world.take_actor_deltas();

        // 1. Transform-only mutation.
        world.entities[0].position.x += 0.5;
        world.step();
        let moved_only = world.take_actor_deltas();
        assert_eq!(
            moved_only,
            ActorDeltaBatch {
                moved: vec![1],
                ..ActorDeltaBatch::default()
            }
        );

        // 2. Vitals-only mutation (keep energy == max_energy so passive regen stays settled).
        world.entities[0].max_energy += 50.0;
        world.entities[0].energy = world.entities[0].max_energy;
        world.step();
        let vitals_only = world.take_actor_deltas();
        assert_eq!(
            vitals_only,
            ActorDeltaBatch {
                vitals_changed: vec![1],
                ..ActorDeltaBatch::default()
            }
        );

        // 3. Progression-only mutation.
        world.entities[0].gold += 250;
        world.step();
        let prog_only = world.take_actor_deltas();
        assert_eq!(
            prog_only,
            ActorDeltaBatch {
                progression_changed: vec![1],
                ..ActorDeltaBatch::default()
            }
        );

        // 4. Replicated stats-only mutation.
        world.entities[1].stats.weapon += 15.0;
        world.step();
        let stats_only = world.take_actor_deltas();
        assert_eq!(
            stats_only,
            ActorDeltaBatch {
                stats_changed: vec![2],
                ..ActorDeltaBatch::default()
            }
        );

        // 5. Lifecycle-only mutation.
        world.entities.combat_clock_mut(1).respawn = world.tick + 120;
        world.step();
        let life_only = world.take_actor_deltas();
        assert_eq!(
            life_only,
            ActorDeltaBatch {
                lifecycle_changed: vec![2],
                ..ActorDeltaBatch::default()
            }
        );

        // 6. Next untouched tick is silent again.
        world.step();
        assert!(world.take_actor_deltas().is_empty());
    }

    #[test]
    fn set_if_neq_uses_bit_exact_float_equality_and_negative_zero() {
        let pos_zero = ActorTransform {
            position: Position { x: 0.0, y: 0.0 },
        };
        let neg_zero = ActorTransform {
            position: Position { x: -0.0, y: 0.0 },
        };
        assert_ne!(pos_zero, neg_zero);

        let mut world = idle_two_hero_room();
        world.entities[0].position = Position { x: 0.0, y: 0.0 };
        world.step();
        let _ = world.take_actor_deltas();

        // Changing +0.0 to -0.0 must be detected despite IEEE PartialEq(+0.0 == -0.0).
        world.entities[0].position.x = -0.0;
        world.step();
        assert_eq!(world.take_actor_deltas().moved, vec![1]);

        world.step();
        assert!(world.take_actor_deltas().moved.is_empty());
    }

    #[test]
    fn removed_components_recovers_gameplay_ids_from_defeated_units_and_direct_despawns() {
        let mut world = idle_two_hero_room();
        let m1 = world.spawn(0, Kind::Minion, 4, Position { x: 20.0, y: 0.0 }, false);
        let m2 = world.spawn(1, Kind::Neutral, 4, Position { x: 110.0, y: 0.0 }, false);
        let m3 = world.spawn(0, Kind::Minion, 4, Position { x: 10.0, y: 0.0 }, false);
        world.step();
        assert_eq!(world.take_actor_deltas().added, vec![1, 2, m1, m2, m3]);

        // Kill m1 and m2 cleanly; Commands::despawn in remove_defeated_units must flush before collection.
        let i1 = world.entities.iter().position(|e| e.id == m1).unwrap();
        world.entities[i1].hp = 0.0;
        let i2 = world.entities.iter().position(|e| e.id == m2).unwrap();
        world.entities[i2].hp = 0.0;
        world.step();
        let batch_defeated = world.take_actor_deltas();
        assert_eq!(batch_defeated.removed, vec![m1, m2]);

        // Direct retain despawn also resolves exact gameplay ID on the next step.
        world.entities.retain(|e| e.id != m3);
        world.step();
        let batch_retained = world.take_actor_deltas();
        assert_eq!(batch_retained.removed, vec![m3]);

        world.step();
        assert!(world.take_actor_deltas().removed.is_empty());
    }

    #[test]
    fn direct_ecs_despawn_updates_handle_registry_hook_and_surfaces_removed_delta() {
        let mut world = idle_two_hero_room();
        let m1 = world.spawn(0, Kind::Minion, 4, Position { x: 20.0, y: 0.0 }, false);
        world.step();
        assert_eq!(world.take_actor_deltas().added, vec![1, 2, m1]);

        let handle = world.entities.meta.order()[2];
        assert_eq!(world.entities[2].id, m1);
        assert_eq!(
            world
                .entities
                .ecs
                .resource::<ActorHandleRegistry>()
                .live_id(handle),
            Some(m1)
        );

        // Despawn directly on the raw ECS world outside `Actors::retain`/`truncate`.
        assert!(world.entities.ecs.despawn(handle));
        assert_eq!(
            world
                .entities
                .ecs
                .resource::<ActorHandleRegistry>()
                .live_id(handle),
            None
        );

        world.step();
        let batch = world.take_actor_deltas();
        assert_eq!(batch.removed, vec![m1]);
        assert_eq!(world.entities.len(), 2);

        // In-place `Entity.id` updates sync through `ActorHandleRegistry::sync_live_id`.
        let m2 = world.spawn(0, Kind::Minion, 4, Position { x: 25.0, y: 0.0 }, false);
        world.step();
        let _ = world.take_actor_deltas();
        let handle2 = world.entities.meta.order()[2];
        assert_eq!(world.entities[2].id, m2);
        let reassigned_id = m2 + 50;
        world.entities[2].id = reassigned_id;
        world.step();
        let _ = world.take_actor_deltas();
        assert_eq!(
            world
                .entities
                .ecs
                .resource::<ActorHandleRegistry>()
                .live_id(handle2),
            Some(reassigned_id)
        );
        assert!(world.entities.ecs.despawn(handle2));
        world.step();
        assert_eq!(world.take_actor_deltas().removed, vec![reassigned_id]);

        world.step();
        assert!(world.take_actor_deltas().removed.is_empty());
    }

    #[test]
    fn sparse_components_are_absent_on_minions_and_towers_while_dense_and_replicated_attach_on_spawn()
     {
        let mut world = World::new(0, 0);
        for _ in 0..=world.first_wave {
            world.step();
        }
        assert!(world.entities.iter().any(|e| e.kind == Kind::Tower));
        assert!(world.entities.iter().any(|e| e.kind == Kind::Minion));

        for (i, entity) in world.entities.iter().enumerate() {
            assert!(world.entities.has_component::<ActorNavigation>(i));
            assert!(world.entities.has_component::<ActorCombatClock>(i));
            assert!(world.entities.has_component::<ActorAbilityRuntime>(i));
            assert!(world.entities.has_component::<ActorBonusHp>(i));
            assert!(world.entities.has_component::<ActorIdentity>(i));
            assert!(world.entities.has_component::<ActorTransform>(i));
            assert!(world.entities.has_component::<ActorVitals>(i));
            assert!(world.entities.has_component::<ActorProgression>(i));
            assert!(world.entities.has_component::<ActorReplicatedStats>(i));
            assert!(world.entities.has_component::<ActorLifecycle>(i));

            if matches!(entity.kind, Kind::Tower | Kind::Minion) {
                assert!(!world.entities.has_component::<HeroKitComponent>(i));
                assert!(!world.entities.has_component::<ItemRuntimeComponent>(i));
                assert!(!world.entities.has_component::<MobileBulwarkComponent>(i));
                assert!(!world.entities.has_component::<LongShotComponent>(i));
                assert!(!world.entities.has_component::<SpeedLoaderComponent>(i));
                assert!(!world.entities.has_component::<RebootComponent>(i));
            }
        }
    }

    #[test]
    fn split_sparse_components_reflect_in_state_digest_and_deltas_stay_deterministic() {
        let mut a = World::new(42, 0);
        let mut b = World::new(42, 0);
        for _ in 0..120 {
            a.step();
            b.step();
            assert_eq!(a.take_actor_deltas(), b.take_actor_deltas());
            assert_eq!(a.state_digest(), b.state_digest());
        }

        let baseline = a.state_digest();
        a.entities
            .set_speed_loader(0, Some(NonZeroU8::new(2).unwrap()));
        b.entities
            .set_speed_loader(0, Some(NonZeroU8::new(2).unwrap()));
        assert_ne!(a.state_digest(), baseline);
        assert_eq!(a.state_digest(), b.state_digest());

        a.entities.set_mobile_bulwark(0, Some(180.0));
        b.entities.set_mobile_bulwark(0, Some(180.0));
        assert_eq!(a.state_digest(), b.state_digest());

        a.entities.hero_kit_or_insert(0).fortified_health = 75.0;
        b.entities.hero_kit_or_insert(0).fortified_health = 75.0;
        assert_eq!(a.state_digest(), b.state_digest());

        a.entities.item_runtime_or_insert(0).atlas_ready = 999;
        b.entities.item_runtime_or_insert(0).atlas_ready = 999;
        assert_eq!(a.state_digest(), b.state_digest());

        let phase = crate::heroes::native::reboot::Phase::Recharging { until: 500 };
        a.entities.set_reboot(0, Some(phase));
        b.entities.set_reboot(0, Some(phase));
        assert_eq!(a.state_digest(), b.state_digest());
    }
}
