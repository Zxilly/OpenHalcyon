use crate::AralStarter;
use crate::BasicItem;
use crate::Entity;
use crate::ItemEvent;
use crate::Kind;
use crate::Position;
use crate::Room;
use crate::TICK_HZ;
use crate::ecs::rules::Layout;
use crate::ecs::score::DamageSchool;
use bevy_ecs::prelude::{Commands, Component, Entity as Handle, In, Query};
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Rules {
    life: u64,
    stealth: u64,
    arm: u64,
    detonate: u64,
    reveal: u64,
    cooldown: u64,
    trigger: f32,
    blast: f32,
    sight: f32,
    reach: f32,
    charges: u8,
}
impl Default for Rules {
    fn default() -> Self {
        Self {
            life: 3000,
            stealth: 40,
            arm: 40,
            detonate: 26,
            reveal: 100,
            cooldown: 80,
            trigger: 1.9,
            blast: 3.2,
            sight: 6.,
            reach: 7.5,
            charges: 2,
        }
    }
}
impl Rules {
    pub(crate) fn load(catalog: Option<&halcyon_data::items::ItemCatalog>) -> Result<Self, String> {
        use halcyon_data::items::{ItemActiveParameter, ItemTuning as T};
        let mut r = Self::default();
        let Some(c) = catalog else { return Ok(r) };
        let bounded = |v: Option<f32>| v.filter(|v| v.is_finite() && *v > 0. && *v <= 86400.);
        let time = |v: Option<f32>| {
            bounded(v)
                .map(|v| (v * TICK_HZ as f32).round().max(1.) as u64)
                .ok_or("invalid vision device duration")
        };
        let radius = |v: Option<f32>| {
            bounded(v)
                .filter(|v| *v <= 256.)
                .ok_or("invalid vision device radius")
        };
        if let Some(cam) = c.item("Item_VisionTotem") {
            r.life = time(cam.passive_value(T::Lifespan.key()))?;
            r.stealth = time(cam.passive_value(T::InvisibleDelay.key()))?;
            r.reach = radius(cam.fixed_active(ItemActiveParameter::Range))?;
            r.charges = cam
                .fixed_active(ItemActiveParameter::Charges)
                .filter(|v| v.fract() == 0. && (1.0..=8.0).contains(v))
                .ok_or("invalid scout cam charges")? as u8;
        }
        if let Some(trap) = c.item("Item_ScoutTrap") {
            r.cooldown = time(trap.fixed_active_seconds(ItemActiveParameter::Cooldown.key()))?;
            r.arm = time(trap.passive_value(T::TrapArmTime.key()))?;
            r.detonate = time(trap.passive_value(T::DetonateDelay.key()))?;
            r.reveal = time(trap.passive_value(T::RevealDuration.key()))?;
            r.trigger = radius(trap.passive_value(T::TriggerRadius.key()))?;
            r.blast = radius(trap.passive_value(T::DetonateRadius.key()))?;
            r.sight = radius(trap.passive_value(T::VisionRadius.key()))?;
        }
        Ok(r)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VisionDeviceKind {
    ScoutCam,
    ScoutTrap,
    Flare,
}
fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct FlareLaunch {
    projectile: u32,
    origin: Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct FlareExposure {
    flare: u32,
    source: u32,
}

#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct VisionDevice {
    pub id: u32,
    pub owner: u32,
    pub team: u8,
    pub kind: VisionDeviceKind,
    pub point: Position,
    born: u64,
    hits: u8,
    detonate: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    extra_hits: u8,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    expires_at: u64,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub revealed: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    reveal_expires: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launch: Option<FlareLaunch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exposure: Option<FlareExposure>,
}
impl VisionDevice {
    /// A VisionTotem loses its starting HP over its configured lifespan.
    /// Each enemy attack takes a further point, even between drain pulses.
    pub const STARTING_CAM_HP: u8 = 5;

    pub fn cam_max_health(&self) -> f32 {
        f32::from(Self::STARTING_CAM_HP.saturating_add(self.extra_hits))
    }

    pub fn age(&self, tick: u64) -> u64 {
        tick.saturating_sub(self.born)
    }

    pub fn flare_active(&self, tick: u64) -> bool {
        self.kind == VisionDeviceKind::Flare && self.born <= tick && tick < self.expires_at
    }

    /// The launch position fixes the facing even if the caster moves in flight.
    pub fn flare_launch(&self) -> Option<(u32, Position)> {
        self.launch.map(|l| (l.projectile, l.origin))
    }

    /// The latest flare and its caster. A second landing applies a fresh
    /// GloballyVisible instance even when the first one is still active.
    pub fn flare_exposure(&self) -> Option<(u32, u32)> {
        self.exposure.map(|e| (e.flare, e.source))
    }

    pub(crate) fn with_flare_launch(mut self, projectile: u32, origin: Position) -> Self {
        self.launch = Some(FlareLaunch { projectile, origin });
        self
    }

    pub fn trap_detonation_tick(&self) -> Option<u64> {
        self.detonate
    }

    pub fn cam_drain_per_second(&self) -> f32 {
        self.cam_max_health() * TICK_HZ as f32 / self.cam_lifetime() as f32
    }

    fn cam_lifetime(&self) -> u64 {
        self.expires_at.saturating_sub(self.born).max(1)
    }

    pub fn cam_health(&self, tick: u64) -> f32 {
        let duration = self.cam_lifetime();
        let unspent = duration.saturating_sub(self.age(tick));
        // Multiply before division so that exact per-hit lifetime boundaries
        // (30, 60, 90, 120 seconds on a starter cam) reach exactly zero.
        (self.cam_max_health() * unspent as f32 / duration as f32 - f32::from(self.hits)).max(0.)
    }

    pub(crate) fn new(
        id: u32,
        owner: u32,
        team: u8,
        kind: VisionDeviceKind,
        point: Position,
        born: u64,
    ) -> Self {
        Self {
            id,
            owner,
            team,
            kind,
            point,
            born,
            hits: 0,
            detonate: None,
            extra_hits: 0,
            expires_at: 0,
            revealed: false,
            reveal_expires: 0,
            launch: None,
            exposure: None,
        }
    }
    pub(crate) fn with_extras(mut self, extra_hits: u8, expires_at: u64) -> Self {
        self.extra_hits = extra_hits;
        self.expires_at = expires_at;
        self
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Charges {
    spent: u8,
    next: u64,
    trap_ready: u64,
}
impl Charges {
    pub(crate) fn snapshot(mut self, max: u8, tick: u64, period: u64) -> (u8, u64) {
        self.recharge_with_period(tick, period);
        let available = max.saturating_sub(self.spent);
        let remaining_ticks = if self.spent > 0 {
            self.next.saturating_sub(tick)
        } else {
            0
        };
        (available, remaining_ticks)
    }

    fn recharge_with_period(&mut self, tick: u64, period: u64) {
        let step = period.max(TICK_HZ);
        while self.spent > 0 && self.next <= tick {
            self.spent -= 1;
            self.next += step;
        }
    }
}
impl Room<'_> {
    /// The native ARAL vector is aim input. The server resolves its range
    /// at activation, then the ordinary deployment checks still apply.
    pub fn native_item_point(&self, seat: usize, instance: u32, aim: Position) -> Position {
        let Some(hero) = self.entities.get(seat) else {
            return aim;
        };
        if !self.is_aral_lane() {
            return aim;
        }
        let range = if instance == AralStarter::VisionTotem.grant().instance {
            self.shop.vision.reach
        } else {
            let rules = &self.shop.effect_rules.active;
            match hero
                .inventory
                .iter()
                .find(|h| h.instance == instance)
                .map(|h| h.kind)
            {
                Some(BasicItem::Flaregun | BasicItem::Contraption) => rules.flaregun_range,
                Some(BasicItem::Flare) => rules.flare_range,
                _ => return aim,
            }
        };
        let origin = self.entities.position(seat);
        if !origin.dist(aim).is_finite() {
            return aim;
        }
        let point = origin.advance(aim, range);
        if origin.dist(point) <= range {
            return point;
        }
        // A rounded world-space endpoint can lie one float past the limit.
        // Bias only this case inward, keeping the strict range test intact.
        let epsilon = (origin.x.abs().max(origin.y.abs()) + range) * f32::EPSILON * 2.;
        origin.advance(aim, (range - epsilon).max(0.))
    }

    pub fn standard_totem_adjustment(&self) -> bool {
        matches!(
            self.layout,
            Layout::Aral { .. }
                | Layout::Blitz {
                    variant: crate::map_blitz::BlitzVariant::Standard,
                    ..
                }
        )
    }

    /// Maximum charges and ticks per charge, shared by casting and snapshots.
    pub fn cam_recharge_rules(&self, index: usize) -> Option<(u8, u64)> {
        let hero = self.entities.get(index)?;
        let active_rules = &self.state.shop.effect_rules.active;
        let bonus_charges = if hero.has_item(BasicItem::SuperScout2000) {
            active_rules.super_scout_bonus_charges
        } else if hero.has_item(BasicItem::ScoutPak) {
            active_rules.scout_pak_bonus_charges
        } else {
            0
        };
        let cd_reduction = if hero.has_item(BasicItem::SuperScout2000) {
            active_rules.super_scout_cd_reduction
        } else if hero.has_item(BasicItem::ScoutPak) {
            active_rules.scout_pak_cd_reduction
        } else {
            0
        };
        // 1062 Standard3v3ScoutCamAdjust follows the two grants. Android
        // 147219 shows a single use and 134s left six seconds after 044C.
        // The shortest same-owner interval among 48 ARAL activations is
        // 143s. Rise instead registers 2/150s in c65272bb at 10.04s.
        let (capacity, base) = if self.standard_totem_adjustment() {
            (1u8, 140)
        } else {
            (self.state.shop.vision.charges, 150)
        };
        let max_charges = capacity.saturating_add(bonus_charges);
        let period = (base * TICK_HZ).saturating_sub(cd_reduction).max(TICK_HZ);
        Some((max_charges, period))
    }

    pub(crate) fn cam_charge_snapshot(&self, index: usize) -> (u8, u64) {
        let Some((max_charges, period)) = self.cam_recharge_rules(index) else {
            return (0, 0);
        };
        let charges = self
            .state
            .vision_charges
            .get(index)
            .copied()
            .or_else(|| {
                self.entities
                    .item_runtime(index)
                    .map(|rt| rt.scout_cam_charges)
            })
            .unwrap_or_default();
        charges.snapshot(max_charges, self.state.tick, period)
    }

    pub fn scout_device_stealthed(&self, device: &VisionDevice) -> bool {
        let age = device.age(self.tick);
        !device.revealed
            && match device.kind {
                VisionDeviceKind::ScoutCam => age >= self.shop.vision.stealth,
                VisionDeviceKind::ScoutTrap => {
                    age >= self.shop.vision.arm && device.detonate.is_none()
                }
                VisionDeviceKind::Flare => false,
            }
    }

    pub fn sees_scout_device(&self, team: u8, device: &VisionDevice) -> bool {
        match device.kind {
            VisionDeviceKind::ScoutCam => self.sees_scout_cam(team, device),
            VisionDeviceKind::ScoutTrap => {
                team == device.team
                    || device.exposure.is_some()
                    || self.sees_stealth(team, device.point)
                    || !self.scout_device_stealthed(device)
                        && self.sees_position(team, device.point)
            }
            VisionDeviceKind::Flare => {
                device.flare_active(self.tick)
                    && (team == device.team || self.sees_position(team, device.point))
            }
        }
    }

    /// Opposing cameras reveal each other within their sight radius. Keep this
    /// separate from flare true sight, which also exposes stealthed heroes.
    pub fn sees_scout_cam(&self, team: u8, device: &VisionDevice) -> bool {
        device.kind == VisionDeviceKind::ScoutCam
            && (team == device.team
                || device.exposure.is_some()
                || self.sees_stealth(team, device.point)
                || if self.scout_device_stealthed(device) {
                    self.has_scout_cam_sight(team, device.point)
                } else {
                    self.sees_position(team, device.point)
                })
    }

    pub fn has_scout_cam_sight(&self, team: u8, point: Position) -> bool {
        self.vision_devices().any(|ally| {
            ally.kind == VisionDeviceKind::ScoutCam
                && ally.team == team
                && self.cam_sight(ally.point, point)
        })
    }

    fn cam_sight(&self, origin: Position, p: Position) -> bool {
        const SCOUT_CAM_SIGHT: f32 = 10.;
        origin.dist(p) <= SCOUT_CAM_SIGHT
            && (self.is_5v5_enabled() || self.layout.clear(origin, p))
            && self
                .native_navigation
                .as_ref()
                .is_none_or(|nav| nav.can_see(origin, p))
    }

    pub(crate) fn attackable_scout_cam(&self, i: usize, id: u32) -> Option<Position> {
        let actor = &self.entities[i];
        let device = self.vision_devices().find(|v| v.id == id)?;
        (actor.kind == Kind::Hero
            && actor.team != device.team
            && self.sees_scout_cam(actor.team, device))
        .then_some(device.point)
    }

    pub fn visible_enemy_cams(&self, actor: u32) -> Vec<u32> {
        let Some(i) = self.index(actor) else {
            return Vec::new();
        };
        let e = &self.entities[i];
        self.vision_devices()
            .filter(|v| v.team != e.team && self.sees_scout_cam(e.team, v))
            .map(|v| v.id)
            .collect()
    }
    /// True if an active allied Flare grants true sight over `p`.
    pub fn sees_stealth(&self, team: u8, p: Position) -> bool {
        let radius = self.shop.effect_rules.active.flare_sight_radius;
        self.vision_devices()
            .any(|v| v.flare_active(self.tick) && v.team == team && v.point.dist(p) <= radius)
    }
    pub(crate) fn reveal_in_flare(&mut self, team: u8, center: Position, radius: f32, until: u64) {
        let ids: Vec<Handle> = self.vision_device_ids.clone();
        for handle in ids {
            if let Some(mut v) = self.entities.ecs.get_mut::<VisionDevice>(handle)
                && v.team != team
                && v.point.dist(center) <= radius
                && matches!(
                    v.kind,
                    VisionDeviceKind::ScoutTrap | VisionDeviceKind::ScoutCam
                )
            {
                v.revealed = true;
                v.reveal_expires = v.reveal_expires.max(until);
            }
        }
        for idx in 0..self.entities.len() {
            let e = &self.entities[idx];
            if e.team != team
                && self.entities.hp(idx) > 0.
                && self.entities.position(idx).dist(center) <= radius
            {
                self.apply_true_sight_reveal(idx, until);
            }
        }
    }
    /// Live devices in deployment order. Gameplay and native IDs are independent of ECS handles.
    pub fn vision_devices(&self) -> impl ExactSizeIterator<Item = &VisionDevice> {
        self.vision_device_ids.iter().map(|id| {
            self.entities
                .ecs
                .get::<VisionDevice>(*id)
                .expect("live registered vision device")
        })
    }
    pub(crate) fn device_sight(&self, team: u8, p: Position) -> bool {
        let flare_radius = self.shop.effect_rules.active.flare_sight_radius;
        self.vision_devices().any(|v| {
            v.team == team
                && match v.kind {
                    VisionDeviceKind::Flare => {
                        v.flare_active(self.tick) && v.point.dist(p) <= flare_radius
                    }
                    VisionDeviceKind::ScoutCam => self.cam_sight(v.point, p),
                    VisionDeviceKind::ScoutTrap => {
                        v.point.dist(p) <= self.shop.vision.sight
                            && (self.is_5v5_enabled() || self.layout.clear(v.point, p))
                            && self
                                .native_navigation
                                .as_ref()
                                .is_none_or(|nav| nav.can_see(v.point, p))
                    }
                }
        })
    }
    pub(crate) fn deploy_device(
        &mut self,
        i: usize,
        instance: u32,
        point: Option<Position>,
    ) -> Result<(), &'static str> {
        if point.is_some_and(|p| !crate::is_valid_client_point(p)) {
            return Err("invalid vision point");
        }
        if self.vision_device_ids.len() >= 256
            || self.entities[i].kind != Kind::Hero
            || self.entities.hp(i) <= 0.
        {
            return Err("vision deployment unavailable");
        }
        if crate::items::actives::is_item_silenced(self.entities.item_runtime(i), self.state.tick) {
            return Err("items silenced");
        }
        let hero_pos = self.entities.position(i);
        let hero = &self.entities[i];
        let active_rules = self.shop.effect_rules.active;
        let (kind, point) = if let Some(p) = point {
            let has_three_lane_slots = self.standard_totem_adjustment() && i < 6;
            let is_5v5 =
                matches!(self.layout, Layout::SoloMid { .. }) && self.is_5v5_enabled() && i < 10;
            if !has_three_lane_slots && !is_5v5 {
                return Err("vision deployment unavailable");
            }
            let holds_scout_pak = hero
                .inventory
                .iter()
                .any(|s| s.instance == instance && s.kind == BasicItem::ScoutPak);
            if has_three_lane_slots {
                let holds_totem = hero.aral_inventory.as_ref().is_some_and(|slots| {
                    slots.slots().iter().flatten().any(|s| {
                        s.instance == instance
                            && s.template == AralStarter::VisionTotem.grant().template
                    })
                });
                if !holds_totem && !holds_scout_pak {
                    if hero.aral_inventory.is_none() {
                        return Err("ARAL inventory unavailable");
                    }
                    return Err("vision totem not held");
                }
            } else {
                let holds_5v5_vision = instance == AralStarter::VisionTotem.grant().instance
                    || hero.inventory.iter().any(|s| {
                        s.instance == instance
                            && matches!(
                                s.kind,
                                BasicItem::ScoutPak
                                    | BasicItem::ScoutTuff
                                    | BasicItem::SuperScout2000
                            )
                    });
                if !holds_5v5_vision {
                    return Err("vision totem not held");
                }
            }
            let walkable = if !p.x.is_finite() || !p.y.is_finite() {
                false
            } else if is_5v5 {
                crate::maps::sovereigns_5v5::in_5v5_bounds(p)
                    && self
                        .native_navigation
                        .as_ref()
                        .is_none_or(|nav| nav.can_project(p))
            } else {
                self.layout.walkable(p)
            };
            if !walkable
                || hero_pos.dist(p) > self.shop.vision.reach
                || self
                    .native_navigation
                    .as_ref()
                    .is_some_and(|nav| !nav.can_see(hero_pos, p))
            {
                return Err("outside placement range");
            }
            (VisionDeviceKind::ScoutCam, p)
        } else {
            (VisionDeviceKind::ScoutTrap, hero_pos)
        };
        let extra_hits = if hero.has_item(BasicItem::SuperScout2000) {
            active_rules.super_scout_bonus_hits
        } else if hero.has_item(BasicItem::ScoutTuff) {
            active_rules.scout_tuff_bonus_hits
        } else {
            0
        };
        let bonus_lifespan = if hero.has_item(BasicItem::SuperScout2000) {
            active_rules.super_scout_bonus_lifespan
        } else if hero.has_item(BasicItem::ScoutTuff) {
            active_rules.scout_tuff_bonus_lifespan
        } else {
            0
        };
        let id = self.next_actor_id();
        let next = id.checked_add(1).ok_or("entity id exhausted")?;
        let tick = self.state.tick;
        let vision_rules = self.shop.vision;
        let mut device_expires = 0;
        match kind {
            VisionDeviceKind::ScoutCam => {
                let (max_charges, period) =
                    self.cam_recharge_rules(i).ok_or("unknown cam owner")?;
                let c = if let Some(c) = self.state.vision_charges.get_mut(i) {
                    c
                } else {
                    &mut self.entities.item_runtime_or_insert(i).scout_cam_charges
                };
                c.recharge_with_period(tick, period);
                if c.spent >= max_charges {
                    return Err("no scout cam charge");
                }
                if c.spent == 0 {
                    c.next = tick + period;
                }
                c.spent += 1;
                if let Some(score) = self.state.scores.get_mut(i) {
                    score.scout_cam_uses += 1;
                }
                device_expires = tick + vision_rules.life + bonus_lifespan;
            }
            VisionDeviceKind::ScoutTrap => {
                let on_cd = if let Some(c) = self.state.vision_charges.get(i) {
                    c.trap_ready > tick
                } else {
                    self.entities
                        .item_runtime(i)
                        .is_some_and(|rt| rt.trap_ready > tick)
                };
                if on_cd {
                    return Err("trap cooldown");
                }
                let hero = &mut self.entities[i];
                let index = hero
                    .inventory
                    .iter()
                    .position(|item| item.instance == instance && item.kind == BasicItem::ScoutTrap)
                    .ok_or("scout trap not held")?;
                hero.consume_inventory_unit(index)?;
                if let Some(c) = self.state.vision_charges.get_mut(i) {
                    c.trap_ready = tick + vision_rules.cooldown;
                } else {
                    self.entities.item_runtime_or_insert(i).trap_ready =
                        tick + vision_rules.cooldown;
                }
            }
            VisionDeviceKind::Flare => unreachable!(),
        }
        let hero = &self.entities[i];
        self.state.next_id = next;
        let device = VisionDevice::new(id, hero.id, hero.team, kind, point, tick).with_extras(
            if kind == VisionDeviceKind::ScoutCam {
                extra_hits
            } else {
                0
            },
            device_expires,
        );
        let handle = self.entities.ecs.spawn(device).id();
        self.vision_device_ids.push(handle);
        self.pending_item_events.push(
            ItemEvent::VisionDeployed {
                device,
                instance,
                consumed: kind == VisionDeviceKind::ScoutTrap,
            }
            .into(),
        );
        Ok(())
    }
    pub(crate) fn advance_scout_attack(
        &mut self,
        i: usize,
        id: u32,
        events: &mut Vec<crate::Event>,
    ) {
        let Some(point) = self.attackable_scout_cam(i, id) else {
            self.entities.combat_clock_mut(i).winding = None;
            self.entities.set_order(i, crate::Command::Stop);
            return;
        };
        let clock = self.entities.combat_clock(i);
        if self.entities.position(i).dist(point) > self.entity_attack_range(i) {
            self.entities.combat_clock_mut(i).winding = None;
            self.walk(i, point, events);
            return;
        }
        if self.tick < clock.next_attack || self.entities.status(i).stun.active(self.tick) {
            return;
        }
        let source = self.entities[i].id;
        const WINDUP_TICKS: u64 = TICK_HZ / 5;
        if let Some((release, target)) = clock.winding {
            if target != id {
                self.entities.combat_clock_mut(i).winding = None;
                return;
            }
            if self.tick < release {
                return;
            }
            self.entities.combat_clock_mut(i).winding = None;
            if let Ok(hit) = self.resolve_cam_hit(i, id, release.saturating_sub(WINDUP_TICKS)) {
                events.extend(hit);
            }
        } else {
            // 0415 precedes 041E by one short basic-attack windup.
            let face = clock.next_attack < self.tick;
            let release = self.tick + WINDUP_TICKS;
            self.entities.combat_clock_mut(i).winding = Some((release, id));
            events.push(
                ItemEvent::ScoutCamAttack {
                    source,
                    device: id,
                    face,
                }
                .into(),
            );
        }
    }

    pub(crate) fn hit_device(&mut self, i: usize, id: u32) -> Result<(), &'static str> {
        let hit = self.resolve_cam_hit(i, id, self.tick)?;
        self.pending_item_events.extend(hit);
        Ok(())
    }

    fn resolve_cam_hit(
        &mut self,
        i: usize,
        id: u32,
        started: u64,
    ) -> Result<impl Iterator<Item = crate::Event> + use<>, &'static str> {
        let e = &self.entities[i];
        let e_pos = self.entities.position(i);
        let Some((j, v)) = self
            .vision_devices()
            .copied()
            .enumerate()
            .find(|(_, v)| v.id == id)
        else {
            return Err("unknown device");
        };
        let source = e.id;
        let clock = self.entities.combat_clock(i);
        if e.kind != Kind::Hero
            || v.team == e.team
            || !self.sees_scout_cam(e.team, &v)
            || e_pos.dist(v.point) > self.entity_attack_range(i)
            || self.entities.status(i).stun.active(self.tick)
            || clock.winding.is_some()
            || clock.next_attack > self.tick
        {
            return Err("cannot hit scout cam");
        }
        let interval = self.basic_attack_interval(i, 0.);
        // The windup belongs to the attack period, including on a device.
        self.entities.combat_clock_mut(i).next_attack = (started + interval).max(self.tick + 1);
        let handle = self.vision_device_ids[j];
        let killed = v.cam_health(self.tick) <= 1.;
        if killed {
            self.entities.ecs.despawn(handle);
            self.vision_device_ids.remove(j);
        } else {
            self.entities
                .ecs
                .get_mut::<VisionDevice>(handle)
                .expect("registered scout cam")
                .hits += 1;
        }
        let charge = self.alternating_current(i, id).map(|change| {
            crate::Event::from(ItemEvent::AttackItem {
                change,
                camera: Some(id),
            })
        });
        let hit = ItemEvent::ScoutCamHit {
            source,
            device: id,
            killed,
        };
        let reward = if killed {
            self.scout_cam_reward(i, id)
        } else {
            None
        };
        Ok(charge
            .into_iter()
            .chain(std::iter::once(hit.into()))
            .chain(reward.map(crate::Event::from)))
    }
    pub(crate) fn advance_devices(&mut self) {
        if self.vision_device_ids.is_empty() {
            return;
        }
        self.land_flares();
        let detonations = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let input = (self.tick, self.shop.vision, detonations.clone());
        self.entities
            .ecs
            .run_system_cached_with(step_devices, input)
            .expect("vision device system");
        let ecs = &self.entities.ecs;
        self.state
            .vision_device_ids
            .retain(|id| ecs.get::<VisionDevice>(*id).is_some());
        let detonated = std::mem::take(&mut *detonations.lock().unwrap());
        if !detonated.is_empty() {
            let tick = self.tick;
            for j in 0..self.entities.len() {
                self.entities.sync_visibility_flags(j, tick);
            }
        }
        let blast = self.shop.vision.blast;
        let rules = self.shop.effect_rules.active;
        let mut trap_events = Vec::new();
        for trap in detonated {
            let level = self
                .index(trap.owner)
                .map_or(1, |idx| self.entities.level(idx));
            let raw = rules.trap_damage_base
                + rules.trap_damage_per_level * f32::from(level.saturating_sub(1));
            for j in 0..self.entities.len() {
                let target = &self.entities[j];
                if target.kind != Kind::Hero
                    || self.entities.hp(j) <= 0.
                    || target.team == trap.team
                    || self.entities.position(j).dist(trap.point) > blast
                {
                    continue;
                }
                if !self.entities.status(j).blocks_debuffs(self.tick) {
                    trap_events.push(
                        ItemEvent::ScoutTrapReveal {
                            device: trap.id,
                            target: target.id,
                            duration_ticks: self.shop.vision.reveal,
                        }
                        .into(),
                    );
                }
                let dmg = crate::items::shop::mitigated(raw, target.stats.shield, 0.);
                self.hurt_item_with_effect(
                    trap.owner,
                    trap.team,
                    j,
                    dmg,
                    (DamageSchool::Crystal, crate::ImpactEffect::ScoutTrap),
                    &mut trap_events,
                );
            }
        }
        self.state.pending_item_events.append(&mut trap_events);
    }

    fn land_flares(&mut self) {
        let tick = self.tick;
        let radius = self.shop.effect_rules.active.flare_sight_radius;
        let landings: Vec<_> = self
            .vision_devices()
            .filter(|v| v.launch.is_some() && v.born == tick)
            .copied()
            .collect();
        for flare in landings {
            for &handle in &self.state.vision_device_ids {
                let Some(mut target) = self.entities.ecs.get_mut::<VisionDevice>(handle) else {
                    continue;
                };
                if target.team == flare.team || target.point.dist(flare.point) > radius {
                    continue;
                }
                // 01 #3741 exposes a newly placed cam, which still casts its
                // first stealth at #4007. #4846 cancels that existing stealth.
                let conceal_after = match target.kind {
                    VisionDeviceKind::ScoutCam => self.state.shop.vision.stealth,
                    VisionDeviceKind::ScoutTrap => self.state.shop.vision.arm,
                    VisionDeviceKind::Flare => continue,
                };
                if target.age(tick) >= conceal_after {
                    target.revealed = true;
                    target.reveal_expires = 0;
                }
                target.exposure = Some(FlareExposure {
                    flare: flare.id,
                    source: flare.owner,
                });
            }
        }
    }
}

#[derive(Clone, Copy)]
struct DetonatedTrap {
    id: u32,
    owner: u32,
    team: u8,
    point: Position,
}

type DetonationLog = std::sync::Arc<std::sync::Mutex<Vec<DetonatedTrap>>>;

fn step_devices(
    In((tick, rules, detonations)): In<(u64, Rules, DetonationLog)>,
    mut devices: Query<(Handle, &mut VisionDevice)>,
    mut actors: Query<(
        &Entity,
        &crate::ecs::components::ActorTransform,
        &crate::ecs::components::ActorVitals,
        &mut crate::ecs::components::ActorAbilityRuntime,
    )>,
    mut commands: Commands,
) {
    for (handle, mut device) in &mut devices {
        if device.revealed && device.exposure.is_none() && tick >= device.reveal_expires {
            device.revealed = false;
            device.reveal_expires = 0;
        }
        match device.kind {
            VisionDeviceKind::ScoutCam => {
                if device.cam_health(tick) <= 0. {
                    commands.entity(handle).despawn();
                }
            }
            VisionDeviceKind::Flare => {
                if tick >= device.expires_at {
                    commands.entity(handle).despawn();
                }
            }
            VisionDeviceKind::ScoutTrap => {
                let in_range = |actor: &Entity,
                                tf: &crate::ecs::components::ActorTransform,
                                vitals: &crate::ecs::components::ActorVitals,
                                radius| {
                    actor.kind == Kind::Hero
                        && vitals.hp > 0.
                        && actor.team != device.team
                        && tf.position.dist(device.point) <= radius
                };
                if let Some(due) = device.detonate {
                    if tick >= due {
                        for (actor, tf, vitals, mut rt) in &mut actors {
                            if in_range(actor, tf, vitals, rules.blast)
                                && !rt.status.blocks_debuffs(tick)
                            {
                                rt.status.reveal_until =
                                    rt.status.reveal_until.max(tick + rules.reveal);
                            }
                        }
                        detonations.lock().unwrap().push(DetonatedTrap {
                            id: device.id,
                            owner: device.owner,
                            team: device.team,
                            point: device.point,
                        });
                        commands.entity(handle).despawn();
                    }
                } else if tick >= device.born + rules.arm
                    && actors
                        .iter()
                        .any(|(actor, tf, vitals, _)| in_range(actor, tf, vitals, rules.trigger))
                {
                    device.detonate = Some(tick + rules.detonate);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Command;
    use crate::World;
    fn aral() -> World {
        let mut w = World::new(19, 6);
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w
    }

    #[test]
    fn flare_reserves_both_ids_before_charging_the_item() {
        use crate::ItemTarget;
        for kind in [BasicItem::Flare, BasicItem::Flaregun] {
            let mut w = aral();
            w.entities.set_gold(0, 50_000);
            let held = w.purchase(1, kind).unwrap().granted;
            let cast = Command::ActivateItem {
                instance: held.instance,
                target: ItemTarget::Point(w.entities.position(0)),
            };
            let next = w.next_id;
            w.next_id = u32::MAX - 1;
            assert_eq!(w.command(1, cast), Err("entity id exhausted"));
            assert_eq!(w.vision_devices().len(), 0);
            assert!(
                w.entities[0]
                    .inventory
                    .iter()
                    .any(|it| it.instance == held.instance)
            );
            w.next_id = next;
            w.command(1, cast).unwrap();
            assert_eq!(w.next_id, next + 2);
        }
    }

    #[test]
    fn flare_true_sight_begins_at_landing_and_follows_the_area() {
        use crate::ItemTarget;
        for kind in [
            BasicItem::Flare,
            BasicItem::Flaregun,
            BasicItem::Contraption,
        ] {
            let mut w = aral();
            w.entities.set_gold(0, 50_000);
            let held = w.purchase(1, kind).unwrap().granted;
            let point = Position { x: 0., y: 10. };
            let origin = Position { x: -12., ..point };
            let inside = Position { x: 7.3, ..point };
            let outside = Position { x: 10.7, ..point };
            w.entities.set_position(0, origin);
            w.entities.set_position(1, inside);
            let cast = Command::ActivateItem {
                instance: held.instance,
                target: ItemTarget::Point(point),
            };
            w.command(1, cast).unwrap();
            let flare = *w.vision_devices().next().unwrap();
            let (projectile, start) = flare.flare_launch().unwrap();
            assert_eq!(start, origin);
            assert_ne!(flare.id, projectile);
            assert!(!w.sees_stealth(0, inside));
            assert!(!w.sees_scout_device(0, &flare));
            assert!(w.command(1, cast).is_err());
            w.entities.set_position(0, outside);
            for _ in 1..TICK_HZ / 2 {
                w.step();
                assert!(!w.sees_stealth(0, inside));
                assert!(!w.device_sight(0, inside));
            }
            w.step();
            assert_eq!(w.tick, TICK_HZ / 2);
            assert!(w.sees_scout_device(0, &flare));
            assert!(w.sees_stealth(0, inside));
            assert!(!w.sees_stealth(1, inside));
            assert!(w.device_sight(0, inside));
            assert!(!w.device_sight(0, outside));
            assert_ne!(w.compute_true_sight_mask(1) & 1, 0);
            w.entities.set_position(1, outside);
            assert_eq!(w.compute_true_sight_mask(1) & 1, 0);
            assert_eq!(w.entities.status(1).reveal_until, 0);
            w.tick += 5 * TICK_HZ - 1;
            assert!(w.sees_stealth(0, inside));
            w.step();
            assert!(!w.sees_stealth(0, inside));
            assert_eq!(w.vision_devices().len(), 0);
        }
    }

    #[test]
    fn flare_persists_on_an_enemy_camera_after_the_area_expires() {
        use crate::ItemTarget;
        let mut w = aral();
        w.entities.set_gold(0, 50_000);
        let held = w.purchase(1, BasicItem::Flaregun).unwrap().granted;
        let point = Position { x: 0., y: 10. };
        w.entities.set_position(0, point);
        w.entities.set_position(1, point);
        w.command(
            2,
            Command::DeployVisionTotem {
                point,
                instance: AralStarter::VisionTotem.grant().instance,
            },
        )
        .unwrap();
        let camera = *w.vision_devices().next().unwrap();
        let cast = Command::ActivateItem {
            instance: held.instance,
            target: ItemTarget::Point(point),
        };
        w.command(1, cast).unwrap();
        w.tick = TICK_HZ / 2;
        w.advance_devices();
        let first = w.vision_devices().next().unwrap().flare_exposure().unwrap();
        assert_eq!(first.1, 1);
        w.tick = 6 * TICK_HZ;
        w.advance_devices();
        let cam = *w.vision_devices().next().unwrap();
        assert!(w.scout_device_stealthed(&cam));
        assert!(w.sees_scout_cam(0, &cam));
        w.command(1, cast).unwrap();
        w.tick += TICK_HZ / 2;
        w.advance_devices();
        w.tick += 100 * TICK_HZ;
        w.advance_devices();
        let cam = *w.vision_devices().next().unwrap();
        assert_eq!(cam.id, camera.id);
        assert!(!w.scout_device_stealthed(&cam));
        assert_ne!(cam.flare_exposure().unwrap().0, first.0);
        assert_eq!(w.visible_enemy_cams(1), [camera.id]);
        assert!(!w.sees_stealth(0, point));
    }
    #[test]
    fn totem_owns_charges_and_lifetime_and_grants_only_team_vision() {
        let mut w = aral();
        let p = Position { x: 0., y: 10. };
        w.entities.set_position(0, p);
        let deploy = Command::DeployVisionTotem {
            instance: 2001,
            point: p,
        };
        assert!(
            w.command(
                1,
                Command::DeployVisionTotem {
                    instance: 2000,
                    point: p
                }
            )
            .is_err()
        );
        assert!(
            w.command(
                1,
                Command::DeployVisionTotem {
                    instance: 2001,
                    point: Position { x: f32::NAN, y: 0. }
                }
            )
            .is_err()
        );
        assert_eq!(w.cam_charge_snapshot(0), (1, 0));
        w.command(1, deploy).unwrap();
        assert_eq!(w.cam_charge_snapshot(0), (0, 140 * TICK_HZ));
        assert!(w.command(1, deploy).is_err());
        let first_id = w.vision_devices().next().unwrap().id;
        w.tick = 140 * TICK_HZ - 1;
        assert!(w.command(1, deploy).is_err());
        w.tick += 1;
        assert_eq!(w.cam_charge_snapshot(0), (1, 0));
        w.entities.set_position(0, Position { x: -88., y: 10. });
        assert!(w.device_sight(0, p));
        assert!(!w.device_sight(1, p));
        w.tick = 150 * TICK_HZ;
        w.advance_devices();
        assert!(!w.device_sight(0, p));
        w.entities.set_position(0, p);
        w.command(1, deploy).unwrap();
        assert_ne!(w.vision_devices().next().unwrap().id, first_id);
        assert!(w.command(1, deploy).is_err());
        assert!(w.command(1, deploy).is_err());
    }
    #[test]
    fn aral_war_treads_marks_only_the_nearby_allied_camera() {
        let mut w = aral();
        w.entities.set_gold(0, 50_000);
        let boots = w.purchase(1, crate::BasicItem::WarTreads).unwrap().granted;
        let point = w.entities.position(0);
        let team = w.entities[0].team;
        for i in 0..6 {
            if i != 0 && i != 1 {
                w.entities.set_position(
                    i,
                    Position {
                        x: point.x + 30.,
                        y: point.y,
                    },
                );
            } else {
                w.entities.set_position(i, point);
            }
            w.command(
                i as u32 + 1,
                Command::DeployVisionTotem {
                    instance: 2001,
                    point: w.entities.position(i),
                },
            )
            .unwrap();
        }
        let mut expected: Vec<_> = w
            .vision_devices()
            .filter(|v| v.team == team && v.point == point)
            .map(|v| v.id)
            .collect();
        assert!(!expected.is_empty());
        w.command(
            1,
            Command::ActivateItem {
                instance: boots.instance,
                target: crate::ItemTarget::SelfCast,
            },
        )
        .unwrap();
        let mut actual: Vec<_> = w
            .step()
            .into_iter()
            .filter_map(|e| match e {
                crate::Event::Item(ItemEvent::WarTreadsCamera {
                    source: 1,
                    device,
                    duration_ticks: 60,
                    ..
                }) => Some(device),
                _ => None,
            })
            .collect();
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn aral_current_on_scout_camera_consumes_the_hero_payload_but_costs_one_cam_hit() {
        let mut w = aral();
        w.entities.set_gold(1, 50_000);
        w.purchase(2, crate::BasicItem::AlternatingCurrent).unwrap();
        let point = w.entities.position(0);
        w.command(
            1,
            Command::DeployVisionTotem {
                instance: 2001,
                point,
            },
        )
        .unwrap();
        let device = w.vision_devices().next().unwrap().id;
        w.basic_hit(2, 1, 0, 10., crate::DamageSchool::Weapon, &mut vec![]);
        let armed = w.aral_attack_items(2).next().unwrap();
        assert!(w.command(2, Command::HitScoutCam { device }).is_err());
        assert_eq!(w.aral_attack_items(2).next(), Some(armed));
        w.entities.set_position(1, point);
        w.command(2, Command::HitScoutCam { device }).unwrap();
        assert_eq!(w.vision_devices().next().unwrap().hits, 1);
        assert!(w.aral_attack_items(2).next().is_none());
        assert!(w.step().windows(2).any(|pair| matches!(pair,[
            crate::Event::Item(ItemEvent::AttackItem { change: crate::AttackItemChange {
                instance,state:crate::AttackItemState::Spent{target,hit_effect:Some(_)},..
            },camera:Some(c)}),
            crate::Event::Item(ItemEvent::ScoutCamHit{source:2,killed:false,..})
        ] if *instance==armed.instance && *target==device && *c==device)));
    }

    #[test]
    fn visible_camera_takes_five_enemy_hits_and_rejects_hits_after_stealth() {
        let mut w = aral();
        let point = w.entities.position(0);
        let deploy = Command::DeployVisionTotem {
            instance: 2001,
            point,
        };
        w.command(1, deploy).unwrap();
        let device = w.vision_devices().next().unwrap().id;
        assert!(w.command(1, Command::HitScoutCam { device }).is_err());
        let enemies: Vec<_> = w
            .entities
            .iter()
            .filter(|e| e.team == 1 && e.kind == Kind::Hero)
            .map(|e| e.id)
            .collect();
        for &enemy in &enemies {
            let i = w.index(enemy).unwrap();
            w.entities.set_position(i, point);
            w.command(enemy, Command::HitScoutCam { device }).unwrap();
            assert!(w.command(enemy, Command::HitScoutCam { device }).is_err());
        }
        w.tick = 20;
        for &enemy in &enemies[..2] {
            w.command(enemy, Command::HitScoutCam { device }).unwrap();
        }
        assert!(w.vision_devices().len() == 0);
        for &enemy in &enemies {
            let seat = w.index(enemy).unwrap();
            let income = w.player_score(enemy).unwrap().gold_income;
            let expected = if enemy == enemies[1] { 2005 } else { 2000 };
            assert_eq!(w.entities.gold(seat), expected);
            assert_eq!(income.cumulative_coins(false), u64::from(expected));
        }
        assert!(
            w.command(enemies[2], Command::HitScoutCam { device })
                .is_err()
        );
        assert_eq!(
            w.pending_item_events.last(),
            Some(
                &crate::ProgressionEvent::GoldAward {
                    id: enemies[1],
                    amount: 5,
                    reward: crate::RewardSource::ScoutCam { device },
                }
                .into()
            )
        );
        w.tick = 140 * TICK_HZ;
        w.command(1, deploy).unwrap();
        let second = w.vision_devices().next().unwrap().id;
        w.tick += 60;
        assert!(
            w.command(enemies[0], Command::HitScoutCam { device: second })
                .is_err()
        );
    }
    #[test]
    fn opposing_cameras_reveal_each_other_and_damage_shortens_life() {
        let mut w = aral();
        let p = Position { x: 0., y: 10. };
        let other = Position { x: 8.68, ..p };
        w.entities.set_position(0, p);
        w.entities.set_position(1, other);
        let deploy = |point| Command::DeployVisionTotem {
            instance: AralStarter::VisionTotem.grant().instance,
            point,
        };
        w.command(1, deploy(p)).unwrap();
        let camera = *w.vision_devices().next().unwrap();
        w.tick = 79 * TICK_HZ;
        assert!(w.command(2, Command::Attack(camera.id)).is_err());
        w.command(2, deploy(other)).unwrap();
        assert_eq!(w.visible_enemy_cams(2), [camera.id]);
        assert!(
            !w.sees_stealth(1, p),
            "cam detection must not reveal heroes"
        );
        assert!((camera.cam_health(w.tick) - 71. / 30.).abs() < 1e-5);
        w.entities.set_position(1, p);
        w.command(2, Command::HitScoutCam { device: camera.id })
            .unwrap();
        w.tick = 119 * TICK_HZ;
        w.advance_devices();
        assert_eq!(w.vision_devices().len(), 2);
        w.tick = 120 * TICK_HZ;
        w.advance_devices();
        assert_eq!(w.vision_devices().len(), 1);
        assert!(w.visible_enemy_cams(2).is_empty());
        assert!(!w.device_sight(0, p));
    }

    #[test]
    fn native_attack_order_winds_up_repeats_and_stops_when_the_cam_is_gone() {
        let mut world = aral();
        let point = Position { x: 0., y: 10. };
        for i in [0, 1] {
            world.entities.set_position(i, point);
            world
                .command(
                    world.entities[i].id,
                    Command::DeployVisionTotem {
                        instance: AralStarter::VisionTotem.grant().instance,
                        point,
                    },
                )
                .unwrap();
        }
        let device = world.vision_devices().next().unwrap().id;
        world.tick = 79 * TICK_HZ;
        world.command(2, Command::Attack(device)).unwrap();
        let mut plays = 0;
        let mut hits = Vec::new();
        for _ in 0..8 * TICK_HZ {
            for event in world.step() {
                match event {
                    crate::Event::Item(ItemEvent::ScoutCamAttack { source: 2, .. }) => plays += 1,
                    crate::Event::Item(ItemEvent::ScoutCamHit {
                        source: 2, killed, ..
                    }) => hits.push(killed),
                    _ => {}
                }
            }
            if world.entities.order(1) == Command::Stop {
                break;
            }
        }
        assert_eq!(plays, 3);
        assert_eq!(hits, [false, false, true]);
        let score = world.player_score(2).unwrap();
        assert_eq!(score.gold_income.last_hit_bounties, 5);
        assert_eq!(score.combat_counters.creep_score, 0);
        assert_eq!(score.lane_last_hits, 0);
        assert!(world.visible_enemy_cams(2).is_empty());
        assert_eq!(world.entities.order(1), Command::Stop);
        assert!(world.entities.combat_clock(1).winding.is_none());
    }

    #[test]
    fn trap_consumes_owned_instance_then_reveals_only_enemies_in_blast() {
        let mut w = aral();
        let trap = w.purchase(1, BasicItem::ScoutTrap).unwrap().granted;
        let deploy = Command::DeployScoutTrap {
            instance: trap.instance,
        };
        assert!(w.command(2, deploy).is_err());
        w.command(1, deploy).unwrap();
        assert!(w.command(1, deploy).is_err());
        assert!(w.entities[0].inventory.is_empty());
        let p = w.entities.position(0);
        let enemy = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        w.entities.set_position(enemy, p);
        w.tick = 39;
        w.advance_devices();
        assert_eq!(w.vision_devices().next().unwrap().detonate, None);
        w.tick = 40;
        w.advance_devices();
        assert_eq!(w.vision_devices().next().unwrap().detonate, Some(66));
        w.tick = 66;
        w.advance_devices();
        assert!(w.vision_devices().len() == 0);
        assert_eq!(w.entities.status(enemy).reveal_until, 166);
        assert_eq!(w.entities.status(0).reveal_until, 0);
    }

    #[test]
    fn rise_totem_skips_keeper_ids_only_after_successful_deployment() {
        let mut w = World::new(31, 10);
        w.use_sovereigns_rise_5v5(None).unwrap();
        let point = Position { x: 2., y: 20. };
        w.entities.set_position(0, point);
        let deploy = |point| Command::DeployVisionTotem {
            instance: AralStarter::VisionTotem.grant().instance,
            point,
        };
        w.next_id = 6531 - 1499;
        assert!(w.command(1, deploy(Position { x: 80., y: 0. })).is_err());
        assert_eq!(w.next_id + 1499, 6531);
        w.command(1, deploy(point)).unwrap();
        assert_eq!(w.vision_devices().next().unwrap().id + 1499, 6534);
        assert_eq!(w.next_id + 1499, 6535);
    }

    #[test]
    fn rise_totem_recovers_each_charge_after_150_seconds() {
        let mut w = World::new(31, 10);
        w.use_sovereigns_rise_5v5(None).unwrap();
        let point = Position { x: 2., y: 20. };
        w.entities.set_position(0, point);
        w.command(
            1,
            Command::DeployVisionTotem {
                instance: AralStarter::VisionTotem.grant().instance,
                point,
            },
        )
        .unwrap();
        assert_eq!(w.cam_charge_snapshot(0), (1, 150 * TICK_HZ));
        w.tick += 150 * TICK_HZ - 1;
        assert_eq!(w.cam_charge_snapshot(0), (1, 1));
        w.tick += 1;
        assert_eq!(w.cam_charge_snapshot(0), (2, 0));
    }

    #[test]
    fn five_v_five_scout_cam_deploys_across_all_10_seats_with_modifiers() {
        let mut w = World::new(31, 10);
        w.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
        w.use_sovereigns_rise_5v5(None).unwrap();
        w.use_catalog_store(halcyon_data::items::StoreSettings::Five);
        for seat in 0..10 {
            w.entities.set_gold(seat, 10_000);
        }

        // Seat 8 (index 8 >= 6) deploys native VisionTotem (2001) at pit/river within reach.
        let p8 = Position { x: 2.0, y: 20.0 };
        w.entities.set_position(8, p8);
        let deploy_p8 = Position { x: 6.0, y: 20.0 };
        w.command(
            w.entities[8].id,
            Command::DeployVisionTotem {
                instance: AralStarter::VisionTotem.grant().instance,
                point: deploy_p8,
            },
        )
        .unwrap();
        w.command(
            w.entities[8].id,
            Command::DeployVisionTotem {
                instance: AralStarter::VisionTotem.grant().instance,
                point: deploy_p8,
            },
        )
        .unwrap();
        // Base 2 charges exhausted for seat 8 until ScoutPak or recharge.
        assert!(
            w.command(
                w.entities[8].id,
                Command::DeployVisionTotem {
                    instance: AralStarter::VisionTotem.grant().instance,
                    point: deploy_p8,
                }
            )
            .is_err()
        );
        assert!(w.device_sight(1, deploy_p8));
        assert!(!w.device_sight(0, deploy_p8));

        // Reach limit still enforced on 5v5.
        assert!(
            w.command(
                w.entities[0].id,
                Command::DeployVisionTotem {
                    instance: AralStarter::VisionTotem.grant().instance,
                    point: Position { x: 0.0, y: 0.0 },
                }
            )
            .is_err()
        );

        // Seat 9 buys ScoutPak at base, granting +1 max charge and activating ScoutCam directly.
        let id9 = w.entities[9].id;
        let pak = w.purchase(id9, BasicItem::ScoutPak).unwrap().granted;
        w.entities.set_position(9, Position { x: -10.0, y: 20.0 });
        for offset in [1.0, 2.0, 3.0] {
            let pt = Position {
                x: -10.0 + offset,
                y: 20.0,
            };
            w.command(
                id9,
                Command::ActivateItem {
                    instance: pak.instance,
                    target: crate::ItemTarget::Point(pt),
                },
            )
            .unwrap();
        }
        assert!(
            w.command(
                id9,
                Command::ActivateItem {
                    instance: pak.instance,
                    target: crate::ItemTarget::Point(Position { x: -6.0, y: 20.0 }),
                }
            )
            .is_err()
        );
    }
}
