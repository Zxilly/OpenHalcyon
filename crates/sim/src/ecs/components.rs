use super::actors::{ActorHandleRegistry, ActorMetadata};
use super::fixed_tick::Frame;
use crate::{CastTarget, Command, Entity, ItemTarget, Kind, Position};
use bevy_ecs::change_detection::DetectChangesMut;
use bevy_ecs::entity::Entity as Handle;
use bevy_ecs::lifecycle::{HookContext, RemovedComponents};
use bevy_ecs::prelude::{Added, Changed, Component, Or, Query, Res, ResMut};
use bevy_ecs::world::DeferredWorld;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU8;

#[inline]
pub(crate) fn pos_bit_eq(a: Position, b: Position) -> bool {
    a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits()
}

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

/// Dense simulation-internal pathfinding, lane step, and solo side-lane progression state.
#[derive(Component, Debug, Clone, Default, Serialize)]
pub(crate) struct ActorNavigation {
    pub path: crate::nav::grid::Path,
    pub solo_route_index: u8,
    pub lane_step: LaneStep,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_turn: Option<Position>,
    pub solo_side: i8,
    #[serde(skip)]
    pub route_goal: Option<Position>,
    #[serde(skip)]
    pub walked: Option<WalkStep>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct WalkStep {
    pub tick: u64,
    pub route: LaneStep,
    pub goal: Position,
    pub origin: Position,
    pub position: Position,
}

impl WalkStep {
    /// A sub-millimeter steering step still gives a valid heading. The dot
    /// product comparison also rejects a zero-length step without dividing.
    pub(crate) fn turns_back(self, from: Position, to: Position, cosine: f32) -> bool {
        let vx = self.position.x - self.origin.x;
        let vy = self.position.y - self.origin.y;
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        vx * dx + vy * dy < cosine * vx.hypot(vy) * dx.hypot(dy)
    }
}

impl PartialEq for WalkStep {
    fn eq(&self, other: &Self) -> bool {
        self.tick == other.tick
            && self.route == other.route
            && pos_bit_eq(self.goal, other.goal)
            && pos_bit_eq(self.origin, other.origin)
            && pos_bit_eq(self.position, other.position)
    }
}

/// Last waypoint stepped toward, with the pursued actor retained for fog filtering.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(transparent)]
pub(crate) struct LaneStep(pub Option<(Position, Option<u32>)>);

impl PartialEq for LaneStep {
    fn eq(&self, other: &Self) -> bool {
        match (self.0, other.0) {
            (None, None) => true,
            (Some((a, a_target)), Some((b, b_target))) => pos_bit_eq(a, b) && a_target == b_target,
            _ => false,
        }
    }
}

impl Eq for LaneStep {}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct LaneAssist {
    pub(crate) requested: u64,
    pub(crate) until: u64,
    pub(crate) attacker: u32,
    pub(crate) victim: u32,
}

/// Contact interrupted by the first allied hero damage report during recovery.
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct InterruptedTankContact {
    pub(crate) peer: u32,
    pub(crate) entered_reach: Option<u64>,
}

/// The tank currently being engaged and the start of a replacement approach, if any.
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct TankPeer {
    pub(crate) id: u32,
    pub(crate) approach_started: Option<u64>,
}

/// Most recent Standard Blitz tank swing against a hero.
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct TankHeroSwing {
    pub target: u32,
    pub tick: u64,
    pub position: Position,
}

/// Dense simulation-internal basic attack cadence and windup timer state.
#[derive(Component, Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct ActorCombatClock {
    /// Anchor for the first target scans while marching from a Standard Blitz spawn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lane_march_start: Option<u64>,
    /// First ranged contact becomes actionable on the next lane movement sample.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) opening_contact: Option<(u64, u32)>,
    /// Second path sample of the first march-to-combat transition.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) opening_path_refresh: Option<(u64, u32)>,
    /// Movement sample phase for an opening exchange between Standard Blitz tanks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) opening_tank_phase: Option<u64>,
    /// Minion pursuit and controlled knockbacks resume only after landing.
    #[serde(skip)]
    pub(crate) displaced_until: u64,
    /// Landing tick of the actor's own dash. Zero once any other motion owns it.
    #[serde(skip)]
    pub(crate) dashing_until: u64,
    /// Passive energy restored since the last one-second resource update.
    #[serde(skip)]
    pub(crate) pending_energy_regen: f32,
    /// Passive health restored since the last one-second resource update.
    #[serde(skip)]
    pub(crate) pending_hp_regen: f32,
    /// Tick on which 5v5 passive HP regen was already applied.
    #[serde(skip)]
    pub(crate) passive_regen_tick: u64,
    /// Tick on which 5v5 passive energy regen was already applied.
    #[serde(skip)]
    pub(crate) passive_energy_regen_tick: u64,
    pub next_attack: u64,
    /// The actor owns one interruptible action. Flights own themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) attempt: Option<crate::combat::Attempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tank_hero_swing: Option<TankHeroSwing>,
    pub(crate) lane_assist: Option<LaneAssist>,
    /// Hero ids in first damage order for this lane unit's lifetime.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lane_contributors: Option<[u8; 5]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) interrupted_contact: Option<InterruptedTankContact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tank_peer: Option<TankPeer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lane_peer_challenger: Option<(u32, u32, u64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) baron_followup_target: Option<u32>,
    /// Whether this actor has already published its first basic attack in the
    /// current life. The opening phase is explicit instead of inferring it
    /// from the recovery deadline.
    #[serde(default)]
    pub(crate) opening_consumed: bool,
    pub winding: Option<(u64, u32)>,
    pub visibility_grace: Option<u64>,
    /// Consecutive hero shots fired by this turret (`0..=2` -> `1.00x / 1.625x / 2.250x`).
    #[serde(skip)]
    pub(crate) turret_hero_ramp_stacks: u8,
    /// Tick of the most recent hero shot fired by this turret (resets after 5s out of combat).
    #[serde(skip)]
    pub(crate) turret_last_hero_shot_tick: u64,
    /// Enemy hero currently holding call-for-help aggro on this turret (all non-Validation modes).
    #[serde(skip)]
    pub(crate) turret_hero_aggro: Option<u32>,
}

impl ActorCombatClock {
    pub(crate) fn is_opening(&self) -> bool {
        !self.opening_consumed
    }

    pub(crate) fn record_release(&mut self, next_attack: u64) {
        self.next_attack = next_attack;
        self.opening_consumed = true;
        self.winding = None;
    }

    /// Make a previously active attack ready without creating a new opening.
    /// Ability effects and test fixtures use this when they shorten recovery.
    pub(crate) fn force_ready(&mut self, tick: u64) {
        self.next_attack = tick;
        self.attempt = None;
    }

    /// Gains that were never reported do not outlive the hero that earned them.
    pub(crate) fn clear_pending_regen(&mut self) {
        self.pending_hp_regen = 0.;
        self.pending_energy_regen = 0.;
        self.passive_regen_tick = 0;
        self.passive_energy_regen_tick = 0;
    }

    pub(crate) fn reset_for_spawn(&mut self) {
        self.clear_pending_regen();
        self.next_attack = 0;
        self.opening_consumed = false;
        self.opening_contact = None;
        self.opening_path_refresh = None;
        self.opening_tank_phase = None;
        self.tank_hero_swing = None;
        self.winding = None;
        self.attempt = None;
        self.interrupted_contact = None;
        self.visibility_grace = None;
        self.baron_followup_target = None;
    }

    pub(crate) fn reset_attack(&mut self, tick: u64) {
        self.next_attack = tick;
        self.attempt = None;
    }

    pub(crate) fn turret_stacks_at(&self, launch: u64) -> u8 {
        if self.turret_last_hero_shot_tick > 0
            && launch.saturating_sub(self.turret_last_hero_shot_tick) <= 5 * crate::TICK_HZ
        {
            self.turret_hero_ramp_stacks.min(2)
        } else {
            0
        }
    }

    pub(crate) fn record_turret_shot(&mut self, target: Kind, launch: u64) {
        if target == Kind::Hero {
            self.turret_hero_ramp_stacks = (self.turret_stacks_at(launch) + 1).min(2);
            self.turret_last_hero_shot_tick = launch;
        } else {
            self.turret_hero_ramp_stacks = 0;
            self.turret_last_hero_shot_tick = 0;
        }
    }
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

/// Authoritative world position component synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ActorTransform {
    pub position: Position,
}

impl PartialEq for ActorTransform {
    fn eq(&self, other: &Self) -> bool {
        pos_bit_eq(self.position, other.position)
    }
}

impl Eq for ActorTransform {}

/// Authoritative health and energy pools synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ActorVitals {
    pub hp: f32,
    pub max_hp: f32,
    pub energy: f32,
    pub max_energy: f32,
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

/// Authoritative economy, leveling, and skill point progression synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ActorProgression {
    pub gold: u32,
    pub level: u8,
    pub xp: f32,
    pub skill_points: u8,
    pub ability_ranks: [u8; 3],
}

impl Default for ActorProgression {
    fn default() -> Self {
        Self {
            gold: 0,
            level: 1,
            xp: 0.0,
            skill_points: 0,
            ability_ranks: [0; 3],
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

/// Authoritative per-actor command component synced with bit-exact equality.
#[derive(Component, Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ActorOrder(pub Command);

impl Default for ActorOrder {
    fn default() -> Self {
        Self(Command::Stop)
    }
}

impl PartialEq for ActorOrder {
    fn eq(&self, other: &Self) -> bool {
        match (self.0, other.0) {
            (Command::MoveTo(a), Command::MoveTo(b)) => pos_bit_eq(a, b),
            (
                Command::DeployVisionTotem {
                    instance: ia,
                    point: pa,
                },
                Command::DeployVisionTotem {
                    instance: ib,
                    point: pb,
                },
            ) => ia == ib && pos_bit_eq(pa, pb),
            (
                Command::Cast {
                    slot: sa,
                    target: CastTarget::Point(pa),
                },
                Command::Cast {
                    slot: sb,
                    target: CastTarget::Point(pb),
                },
            ) => sa == sb && pos_bit_eq(pa, pb),
            (
                Command::ActivateItem {
                    instance: ia,
                    target: ItemTarget::Point(pa),
                },
                Command::ActivateItem {
                    instance: ib,
                    target: ItemTarget::Point(pb),
                },
            ) => ia == ib && pos_bit_eq(pa, pb),
            (a, b) => a == b,
        }
    }
}

impl Eq for ActorOrder {}

/// Derived active basic-attack target synced with `ActorOrder` and `ActorVitals`.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorAttackTarget {
    pub target: Option<u32>,
}

impl ActorAttackTarget {
    pub(crate) fn derive(order: Command, hp: f32) -> Self {
        let target = match order {
            Command::Attack(target) if hp > 0.0 => Some(target),
            _ => None,
        };
        Self { target }
    }
}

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
    pub(crate) fn from_entity_level(e: &Entity, level: u8) -> Self {
        let base_attack_speed = e.base_attack_speed(level).unwrap_or(1.0);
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

/// Authoritative alive/respawn lifecycle component attached on every actor spawn.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorLifecycle {
    pub alive: bool,
    pub respawn_tick: u64,
}

impl ActorLifecycle {
    pub(crate) fn from_vitals(hp: f32, respawn_tick: u64) -> Self {
        Self {
            alive: hp > 0.,
            respawn_tick,
        }
    }
}

/// Authoritative brush, stealth, untargetable, attack-reveal, and true-sight state.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorVisibilityState {
    pub in_brush: bool,
    pub stealthed: bool,
    pub untargetable: bool,
    pub attack_revealed_mask: u8,
    pub true_sight_mask: u8,
}

/// Authoritative shield barrier and fortified health state synced with bit-exact float equality.
#[derive(Component, Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct ActorShieldState {
    pub barrier: f32,
    pub fortified_health: f32,
}

impl PartialEq for ActorShieldState {
    fn eq(&self, other: &Self) -> bool {
        self.barrier.to_bits() == other.barrier.to_bits()
            && self.fortified_health.to_bits() == other.fortified_health.to_bits()
    }
}

impl Eq for ActorShieldState {}

/// Authoritative mode/player point score attached on spawn and updated on scoring events.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorModeScore {
    pub points: u32,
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
    #[serde(default)]
    pub attack_target_changed: Vec<u32>,
    #[serde(default)]
    pub visibility_changed: Vec<u32>,
    #[serde(default)]
    pub shield_changed: Vec<u32>,
    #[serde(default)]
    pub mode_score_changed: Vec<u32>,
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
        self.attack_target_changed.clear();
        self.visibility_changed.clear();
        self.shield_changed.clear();
        self.mode_score_changed.clear();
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
            && self.attack_target_changed.is_empty()
            && self.visibility_changed.is_empty()
            && self.shield_changed.is_empty()
            && self.mode_score_changed.is_empty()
    }
}

pub(crate) fn expire_timed_visibility(
    frame: Res<Frame>,
    mut actors: Query<(
        &mut ActorVisibilityState,
        &ActorAbilityRuntime,
        Option<&HeroKitComponent>,
    )>,
) {
    let tick = frame.state.tick;
    for (mut visibility, ability, kit) in &mut actors {
        let mut state = *visibility;
        if let Some(kit) = kit {
            state.stealthed &= kit.0.stealth_until == 0 || tick < kit.0.stealth_until;
            let until = kit.0.effective_untargetable_until();
            state.untargetable &= until == 0 || tick < until;
        }
        for (team, until) in ability.status.attack_reveal_until.into_iter().enumerate() {
            if until != 0 && tick >= until {
                state.attack_revealed_mask &= !(1 << team);
            }
        }
        visibility.set_if_neq(state);
    }
}

/// Updates derived `ActorReplicatedStats` (and `ActorIdentity` / `ActorHandleRegistry` on `Entity`
/// edits) only for actors whose `Entity` or `ActorProgression` mutated this tick.
#[allow(clippy::type_complexity)]
pub(crate) fn sync_derived_replicated_stats(
    mut registry: ResMut<ActorHandleRegistry>,
    mut query: Query<
        (
            Handle,
            &Entity,
            &ActorProgression,
            &mut ActorIdentity,
            &mut ActorReplicatedStats,
        ),
        Or<(Changed<Entity>, Changed<ActorProgression>)>,
    >,
) {
    for (handle, entity, prog, mut id, mut stats) in &mut query {
        if id.set_if_neq(ActorIdentity::from_entity(entity)) {
            registry.sync_live_id(handle, entity.id);
        }
        stats.set_if_neq(ActorReplicatedStats::from_entity_level(entity, prog.level));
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
    attack_target: Query<(), Changed<ActorAttackTarget>>,
    visibility: Query<(), Changed<ActorVisibilityState>>,
    shield: Query<(), Changed<ActorShieldState>>,
    mode_score: Query<(), Changed<ActorModeScore>>,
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
        if attack_target.contains(handle) {
            batch.attack_target_changed.push(id);
        }
        if visibility.contains(handle) {
            batch.visibility_changed.push(id);
        }
        if shield.contains(handle) {
            batch.shield_changed.push(id);
        }
        if mode_score.contains(handle) {
            batch.mode_score_changed.push(id);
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

    #[test]
    fn combat_clock_phase_transitions_are_independent_of_ready_tick() {
        let mut clock = ActorCombatClock::default();
        assert!(clock.is_opening());

        clock.force_ready(40);
        assert!(clock.is_opening());
        clock.record_release(57);
        assert!(!clock.is_opening());
        assert_eq!(clock.next_attack, 57);

        clock.force_ready(60);
        assert!(!clock.is_opening());
        clock.reset_for_spawn();
        assert!(clock.is_opening());
        assert_eq!(clock.next_attack, 0);
    }

    fn idle_two_hero_room() -> World {
        let mut world = World::new(11, 2);
        world.entities.retain(|actor| actor.id <= 2);
        world.first_wave = u64::MAX;
        // Park both human heroes away from bases and combat so HP/energy/position stay idle.
        world.entities.set_position(0, Position { x: 40.0, y: 0.0 });
        world
            .entities
            .set_position(1, Position { x: 100.0, y: 0.0 });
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
        let mut position = world.entities.position(0);
        position.x += 0.5;
        world.entities.set_position(0, position);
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
        let mut vitals = world.entities.vitals(0);
        vitals.max_energy += 50.0;
        vitals.energy = vitals.max_energy;
        world.entities.set_vitals(0, vitals);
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
        world.entities.set_gold(0, world.entities.gold(0) + 250);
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
        world.entities.set_respawn(1, world.tick + 120);
        world.step();
        let life_only = world.take_actor_deltas();
        assert_eq!(
            life_only,
            ActorDeltaBatch {
                lifecycle_changed: vec![2],
                ..ActorDeltaBatch::default()
            }
        );

        // Suppress combat actions so assigning a target does not also move the hero.
        let until = world.tick + 10;
        world.entities.status_mut(0).stun.set_unattributed(until);
        assert!(world.entities.set_order(0, Command::Attack(2)));
        assert!(!world.entities.set_order(0, Command::Attack(2)));
        world.step();
        assert_eq!(
            world.take_actor_deltas(),
            ActorDeltaBatch {
                attack_target_changed: vec![1],
                ..ActorDeltaBatch::default()
            }
        );

        let visibility = ActorVisibilityState {
            in_brush: true,
            ..ActorVisibilityState::default()
        };
        assert!(world.entities.set_visibility_state(1, visibility));
        assert!(!world.entities.set_visibility_state(1, visibility));
        world.step();
        assert_eq!(
            world.take_actor_deltas(),
            ActorDeltaBatch {
                visibility_changed: vec![2],
                ..ActorDeltaBatch::default()
            }
        );

        let shield = ActorShieldState {
            barrier: -0.0,
            fortified_health: 0.0,
        };
        assert!(world.entities.set_shield_state(0, shield));
        assert!(!world.entities.set_shield_state(0, shield));
        world.step();
        assert_eq!(
            world.take_actor_deltas(),
            ActorDeltaBatch {
                shield_changed: vec![1],
                ..ActorDeltaBatch::default()
            }
        );

        assert!(world.entities.set_mode_score(1, 3));
        assert!(!world.entities.set_mode_score(1, 3));
        world.step();
        assert_eq!(
            world.take_actor_deltas(),
            ActorDeltaBatch {
                mode_score_changed: vec![2],
                ..ActorDeltaBatch::default()
            }
        );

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
        world.entities.set_position(0, Position { x: 0.0, y: 0.0 });
        world.step();
        let _ = world.take_actor_deltas();

        // Changing +0.0 to -0.0 must be detected despite IEEE PartialEq(+0.0 == -0.0).
        assert!(world.entities.set_position(0, neg_zero.position));
        assert!(!world.entities.set_position(0, neg_zero.position));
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
        world.entities.set_hp(i1, 0.0);
        let i2 = world.entities.iter().position(|e| e.id == m2).unwrap();
        world.entities.set_hp(i2, 0.0);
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

        let phase = crate::heroes::native::reboot::Phase::Recharging {
            started: 0,
            until: 500,
            reason: crate::heroes::native::reboot::Recharge::Recovered(43),
        };
        a.entities.set_reboot(0, Some(phase));
        b.entities.set_reboot(0, Some(phase));
        assert_eq!(a.state_digest(), b.state_digest());
    }
}
