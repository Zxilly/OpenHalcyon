//! A deployed trap, camera or flare owns its visibility and removal. The
//! deploying hero still owns the item instance and gets credit for damage.

use super::{
    AbilityTickFrames, AbilityWireState, BTreeSet, BuffDefinition, Event, Message, TICK_HZ,
    TargetedDelivery, View, World, packets, unit_dir_or_default, wire_id,
};
use crate::replication::messages::movement_point;
use halcyon_protocol::{
    ActorResource, AttributeChange, DestroyEntityBody, EntitySpawnBody, EntityStatMask,
    HealthImpactType, MASK_BRUSH, MASK_FULL, MASK_HIDDEN, MASK_NORMAL, MASK_TRUE_SIGHT,
    MoveAndFaceBody, PlayPointAbilityBody, PlayTargetAbilityBody, ResourceChange,
    VISIBILITY_BIT_BRUSH, VISIBILITY_BIT_STEALTH, VisibilityBody,
};
use halcyon_sim::{ItemEvent, Position, VisionDevice, VisionDeviceKind};

const VISION_TOTEM: u32 = halcyon_data::EntityTemplate::VisionTotem.as_raw() as u32;
const SCOUT_TRAP: u32 = halcyon_data::EntityTemplate::ScoutTrap.as_raw() as u32;
const FLARE_GUN: u32 = halcyon_data::EntityTemplate::FlareGun.as_raw() as u32;
const FLARE_HEIGHT: f32 = 0.04;
const TRAP_EXPLODE_SELECTOR: u8 = 0;
const TRAP_EXPLOSION_TAIL: u64 = TICK_HZ / 2;
const TRAP_WINDUP: u64 = TICK_HZ * 6 / 5;
const VISIBILITY_DELAY: u64 = TICK_HZ / 10;
const REVEAL_SECONDS: f32 = 2.2;
const CAM_HIT_WORD: u16 = 5;
/// Maximum distance at which a living enemy unit standing inside the same brush perceives a
/// concealed vision device in that brush without true sight (`masks[0] = MASK_BRUSH`).
const BRUSH_UNIT_SIGHT_RADIUS: f32 = 13.0;
/// Maximum vision radius of an opposing Scout Cam (`VisionTotem 392`) across a brush boundary.
const CROSS_BRUSH_CAM_SIGHT_RADIUS: f32 = 10.0;
/// Maximum vision radius of an opposing Scout Trap (`ScoutTrap 388`) across a brush boundary.
const CROSS_BRUSH_TRAP_SIGHT_RADIUS: f32 = 6.0;

fn enemy_cross_brush_device_sight(world: &World, team: u8, pos: Position) -> bool {
    world.vision_devices().any(|ally| {
        if ally.team != team {
            return false;
        }
        let radius = match ally.kind {
            VisionDeviceKind::ScoutCam => CROSS_BRUSH_CAM_SIGHT_RADIUS,
            VisionDeviceKind::ScoutTrap => CROSS_BRUSH_TRAP_SIGHT_RADIUS,
            VisionDeviceKind::Flare => return false,
        };
        (ally.point.x - pos.x).hypot(ally.point.y - pos.y) <= radius
    })
}

fn enemy_unit_in_same_brush(world: &World, team: u8, pos: Position) -> bool {
    world.entities.iter_views().any(|ally| {
        if ally.team != team || ally.hp() <= 0.0 {
            return false;
        }
        let ally_pos = ally.position();
        if !world.in_brush(ally_pos)
            || (ally_pos.x - pos.x).hypot(ally_pos.y - pos.y) > BRUSH_UNIT_SIGHT_RADIUS
        {
            return false;
        }
        let mid = Position {
            x: (ally_pos.x + pos.x) * 0.5,
            y: (ally_pos.y + pos.y) * 0.5,
        };
        world.in_brush(mid)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sight {
    required: u8,
    auxiliary: u8,
    exposed: bool,
    opponent_mask: u8,
    opponent_aux: u8,
    aux_viewer_mask: u8,
    flare_opponent: Option<[u8; 2]>,
}

impl Sight {
    fn current(world: &World, device: &VisionDevice, concealed_since: Option<u64>) -> Self {
        let settled = device.age(world.tick) >= VISIBILITY_DELAY;
        let enemy = 1 - device.team;
        let exposed = world.sees_scout_device(enemy, device);
        if device.kind == VisionDeviceKind::Flare {
            // First update ~100 ms after landing. Brush is resolved on the
            // next update (01 #8656..8663, #8672..8679).
            let brush =
                device.age(world.tick) >= 2 * VISIBILITY_DELAY && world.in_brush(device.point);
            let opponent = if world.has_scout_cam_sight(enemy, device.point) {
                [VISIBILITY_BIT_BRUSH, MASK_NORMAL]
            } else if exposed && (brush || !world.in_brush(device.point)) {
                [MASK_BRUSH, MASK_HIDDEN]
            } else {
                [VISIBILITY_BIT_BRUSH, MASK_HIDDEN]
            };
            return Self {
                required: if !settled {
                    MASK_HIDDEN
                } else if brush {
                    MASK_BRUSH
                } else {
                    MASK_NORMAL
                },
                auxiliary: if brush { MASK_TRUE_SIGHT } else { MASK_HIDDEN },
                exposed,
                opponent_mask: MASK_HIDDEN,
                opponent_aux: MASK_HIDDEN,
                aux_viewer_mask: MASK_HIDDEN,
                flare_opponent: Some(opponent),
            };
        }
        let brush = settled && world.in_brush(device.point);
        let mut required = if brush { MASK_BRUSH } else { MASK_NORMAL };
        if concealed_since.is_some_and(|start| world.tick >= start + VISIBILITY_DELAY) {
            required |= VISIBILITY_BIT_STEALTH;
        }
        let flare_exposed = device.flare_exposure().is_some();
        let enemy_true_sight = flare_exposed || world.sees_stealth(enemy, device.point);
        // Official ARAL captures (`ff8a37e1` #4795..4975/#11198/#18970..19808/#91374,
        // `8033dd36` #3369..4065/#5212/#5722, `b98d3255`) encode opposing Scout Cam vision in
        // `masks[1]` (`MASK_TRUE_SIGHT = 7` in brush, `MASK_NORMAL = 1` on open ground) while
        // `masks[0]` tracks unit normal/brush sight (`0/1/3` in brush, `4/5` on open ground with
        // cam stealth sight, or `7` under flare/true-sight reveal).
        let enemy_cam_sight = settled && world.has_scout_cam_sight(enemy, device.point);
        let enemy_cross_brush_device = settled
            && brush
            && !enemy_cam_sight
            && enemy_cross_brush_device_sight(world, enemy, device.point);
        let opponent_aux = if enemy_cam_sight {
            VisibilityBody::aux_mask_from_flags(true, brush)
        } else if enemy_cross_brush_device {
            MASK_NORMAL
        } else {
            MASK_HIDDEN
        };
        let enemy_unit_normal = world.any_ally_within_sight(enemy, device.point);
        let enemy_unit_brush =
            brush && enemy_unit_normal && enemy_unit_in_same_brush(world, enemy, device.point);
        let opponent_mask = if !settled {
            if !world.in_brush(device.point) && enemy_unit_normal {
                MASK_NORMAL
            } else {
                MASK_HIDDEN
            }
        } else if enemy_true_sight {
            MASK_TRUE_SIGHT
        } else if brush {
            let base = VisibilityBody::mask_from_flags(enemy_unit_normal, enemy_unit_brush, false);
            if exposed && !VisibilityBody::is_visible_with_masks(required, [base, opponent_aux]) {
                required
            } else {
                base
            }
        } else if enemy_cam_sight {
            VisibilityBody::mask_from_flags(enemy_unit_normal, false, true)
        } else if exposed && (required & VISIBILITY_BIT_STEALTH != 0) {
            required
        } else {
            u8::from(enemy_unit_normal || exposed) * MASK_NORMAL
        };
        Self {
            required,
            auxiliary: if brush { MASK_TRUE_SIGHT } else { MASK_HIDDEN },
            exposed,
            opponent_mask,
            opponent_aux,
            aux_viewer_mask: if flare_exposed {
                MASK_BRUSH
            } else {
                MASK_HIDDEN
            },
            flare_opponent: None,
        }
    }

    fn rows(self, actor: u32, team: u8) -> impl Iterator<Item = Message> {
        let count = if self.required == MASK_HIDDEN { 0 } else { 8 };
        (0..count).map(move |index| {
            let masks = if index == team + 1 {
                [MASK_FULL, self.auxiliary]
            } else if let Some(opponent) = self.flare_opponent {
                if index == 2 - team {
                    opponent
                } else {
                    [VISIBILITY_BIT_BRUSH, MASK_HIDDEN]
                }
            } else if index == 2 - team {
                [self.opponent_mask, self.opponent_aux]
            } else {
                [self.aux_viewer_mask, MASK_HIDDEN]
            };
            Message::actor_visibility(actor, index, self.required, masks)
        })
    }
}

// 2f7085e8 #36774..76 through #37441. The child is outside the
// ordinary actor table. Each 265 has its own expiry, but every 041C
// refers to the first application, even when the last hit kills it.
#[derive(Debug, Clone, Default)]
struct ArmorShred {
    anchor: Option<u32>,
    layers: Vec<Layer>,
}

#[derive(Debug, Clone)]
struct Layer {
    instance: u32,
    source: u32,
    expires: u64,
    amount: f32,
}

impl Layer {
    fn grant(&self, actor: u32, tick: u64) -> Message {
        packets::grant_effect(
            actor,
            wire_id(self.source).into(),
            self.instance,
            BuffDefinition::ItemBonesawArmorShred,
            self.expires.saturating_sub(tick) as f32 / TICK_HZ as f32,
            None,
        )
    }
}

impl ArmorShred {
    fn delta(&self, actor: u32, value: f32) -> Message {
        AttributeChange {
            actor,
            source: self.anchor.expect("active armor layer"),
            value,
            index: halcyon_sim::NativeItemStat::Armor.wire_index(),
            layer: 2,
            set_mode: 0,
        }
        .message()
    }

    fn expire(&mut self, actor: u32, tick: u64, out: &mut Vec<Message>) {
        let mut restore = 0.;
        self.layers.retain(|layer| {
            if layer.expires <= tick {
                restore += layer.amount;
                false
            } else {
                true
            }
        });
        if restore > 0. {
            out.push(self.delta(actor, restore));
        }
        if self.layers.is_empty() {
            self.anchor = None;
        }
    }

    fn hit(
        &mut self,
        actor: u32,
        world: &World,
        state: &mut AbilityWireState,
        item: &ItemEvent,
        out: &mut Vec<Message>,
    ) {
        let Some(effect) = item.scout_cam_shred(world) else {
            return;
        };
        let layer = Layer {
            instance: state.alloc_buff(),
            source: effect.source,
            expires: effect.expires,
            amount: effect.per_stack,
        };
        self.anchor.get_or_insert(layer.instance);
        out.push(layer.grant(actor, world.tick));
        if self.layers.len() == effect.capacity {
            self.layers.remove(0);
        } else {
            out.push(self.delta(actor, -layer.amount));
        }
        self.layers.push(layer);
    }
}

#[derive(Debug, Clone)]
pub(super) struct ScoutDevice {
    pub(super) slot: u8,
    device: VisionDevice,
    facing: (f32, f32),
    aura: u32,
    flare_reveal: Option<u32>,
    exposure: Option<Exposure>,
    stealth: Option<(u32, u64)>,
    trap_reveal: Option<(u32, u64)>,
    sight: Sight,
    last_second: u64,
    shred: ArmorShred,
    destroy_at: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct Exposure {
    flare: u32,
    source: u32,
    instance: u32,
}

impl Exposure {
    fn message(self, actor: u32) -> Message {
        packets::apply_buff(
            actor,
            u32::from(wire_id(self.source)),
            self.instance,
            BuffDefinition::GloballyVisible,
            -1.,
        )
        .expect("known flare exposure")
    }
}

impl ScoutDevice {
    fn actor(&self) -> u32 {
        u32::from(wire_id(self.device.id))
    }

    fn owner(&self) -> u32 {
        u32::from(wire_id(self.device.owner))
    }

    fn declaration(&self, position: [f32; 3]) -> EntitySpawnBody {
        let (template, skin) = match self.device.kind {
            VisionDeviceKind::ScoutTrap => (SCOUT_TRAP, EntitySpawnBody::SCOUT_TRAP_SKIN),
            VisionDeviceKind::ScoutCam => (VISION_TOTEM, EntitySpawnBody::STRUCTURE_SKIN),
            VisionDeviceKind::Flare => (FLARE_GUN, EntitySpawnBody::FLARE_GUN_SKIN),
        };
        let mut spawn = EntitySpawnBody::new(
            template,
            skin,
            self.actor(),
            self.slot,
            self.device.team + 1,
        );
        spawn.set_stat_mask(EntityStatMask::Pristine);
        spawn.set_owner_actor(Some(self.owner()));
        spawn.position = position;
        if self.device.kind == VisionDeviceKind::Flare {
            spawn.position[1] = FLARE_HEIGHT;
        }
        spawn.forward = [self.facing.0, 0., self.facing.1];
        // The two words at +88/+92 vary by session. The immediately following
        // ModifyVisibility packets have deterministic requirements.
        spawn.set_team_visibility(MASK_HIDDEN, EntitySpawnBody::VISIBILITY_PRISTINE_MASK);
        spawn
    }

    fn is_trap(&self) -> bool {
        self.device.kind == VisionDeviceKind::ScoutTrap
    }

    fn buff(&self, instance: u32, definition: BuffDefinition) -> Message {
        // The trap bestows its own stealth. The camera's stealth, like
        // both item auras, is bestowed by the deploying hero.
        let source = if self.is_trap() && definition == BuffDefinition::Stealth {
            self.actor()
        } else {
            self.owner()
        };
        packets::apply_buff(self.actor(), source, instance, definition, -1.)
            .expect("known scout device controller")
    }

    fn snapshot(&self, world: &World, out: &mut Vec<Message>) {
        self.declare(world, None, out);
    }

    fn snapshot_for(&self, world: &World, knows: impl Fn(u32) -> bool, out: &mut Vec<Message>) {
        if self.exposure.is_some_and(|e| !knows(e.source)) {
            let mut visible = self.clone();
            visible.exposure = None;
            visible.snapshot(world, out);
        } else {
            self.snapshot(world, out);
        }
    }

    fn for_view(&self, view: &View, batch: &[Message]) -> Vec<Message> {
        let mut out = batch.to_vec();
        if let Some(exposure) = self.exposure
            && !view.knows(exposure.source)
        {
            let hidden = exposure.message(self.actor());
            out.retain(|message| *message != hidden);
        }
        out
    }

    fn declare(&self, world: &World, consumed: Option<u32>, out: &mut Vec<Message>) {
        out.push(
            self.declaration(movement_point(world, self.device.point))
                .encode(),
        );
        if let Some(reveal) = self.flare_reveal {
            out.push(self.buff(self.aura, BuffDefinition::ItemFlareAura));
            out.push(self.buff(reveal, BuffDefinition::Revealed));
        } else if let Some((instance, start)) = self.trap_reveal {
            let remaining =
                REVEAL_SECONDS - world.tick.saturating_sub(start) as f32 / TICK_HZ as f32;
            if remaining > 0. {
                out.extend(packets::apply_buff(
                    self.actor(),
                    self.actor(),
                    instance,
                    BuffDefinition::Revealed,
                    remaining,
                ));
            }
        } else {
            let aura = if self.is_trap() {
                BuffDefinition::ItemScoutTrapAura
            } else {
                BuffDefinition::ItemVisionTotemAura
            };
            out.push(self.buff(self.aura, aura));
            if let Some(instance) = consumed {
                out.push(crate::modes::aral::item_actions::consume_item(
                    self.device.owner,
                    instance,
                ));
            }
        }
        if let Some((instance, _)) = self.stealth {
            out.push(self.buff(instance, BuffDefinition::Stealth));
        }
        if let Some(exposure) = self.exposure {
            out.push(exposure.message(self.actor()));
        }
        if self.device.kind == VisionDeviceKind::ScoutCam {
            for layer in self.shred.layers.iter().filter(|l| l.expires > world.tick) {
                out.push(layer.grant(self.actor(), world.tick));
                out.push(self.shred.delta(self.actor(), -layer.amount));
            }
            let health = self
                .device
                .cam_health(world.tick - self.device.age(world.tick) % TICK_HZ);
            if health != f32::from(VisionDevice::STARTING_CAM_HP) {
                out.push(packets::resource_set(
                    self.actor(),
                    ActorResource::Hp,
                    health,
                ));
            }
        }
        out.extend(self.sight.rows(self.actor(), self.device.team));
    }

    fn drain(&self, seconds: f32) -> Message {
        ResourceChange {
            actor: self.actor(),
            value: -self.device.cam_drain_per_second() * seconds,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message()
    }

    fn destroy(&self) -> Message {
        DestroyEntityBody {
            actor: self.actor(),
        }
        .encode_padded()
    }

    fn visible(&self, team: u8) -> bool {
        team == self.device.team || self.sight.exposed
    }

    fn observers(&self) -> TargetedDelivery {
        TargetedDelivery::Observers {
            source: self.device.owner,
            target: None,
        }
    }

    fn update(&mut self, world: &World, state: &mut AbilityWireState, out: &mut Vec<Message>) {
        let actor = self.actor();
        // The two observed trap plays precede destruction by 1.70s.
        // The successful one applies both reveals 1.20s after 0416.
        let winding = self
            .device
            .trap_detonation_tick()
            .is_some_and(|due| world.tick + TRAP_WINDUP >= due);
        if winding && self.trap_reveal.is_none() {
            out.extend(packets::end_buff(actor, self.aura, false));
            out.push(
                PlayPointAbilityBody {
                    actor,
                    coordinates: movement_point(world, self.device.point),
                    selector: TRAP_EXPLODE_SELECTOR,
                }
                .encode_padded(),
            );
            let reveal = state.alloc_buff();
            out.extend(packets::apply_buff(
                actor,
                actor,
                reveal,
                BuffDefinition::Revealed,
                REVEAL_SECONDS,
            ));
            self.trap_reveal = Some((reveal, world.tick));
        }
        let concealed = if self.device.trap_detonation_tick().is_some() {
            self.stealth.is_some() && !winding
        } else {
            world.scout_device_stealthed(&self.device)
        };
        match (self.stealth, concealed) {
            (None, true) => {
                let instance = state.alloc_buff();
                self.stealth = Some((instance, world.tick));
                out.push(self.buff(instance, BuffDefinition::Stealth));
            }
            (Some((instance, _)), false) => {
                self.stealth = None;
                out.extend(packets::end_buff(actor, instance, false));
            }
            _ => {}
        }
        if let Some((flare, source)) = self.device.flare_exposure()
            && self.exposure.is_none_or(|e| e.flare != flare)
        {
            let exposure = Exposure {
                flare,
                source,
                instance: state.alloc_buff(),
            };
            self.exposure = Some(exposure);
            out.push(exposure.message(actor));
        }
        let sight = Sight::current(world, &self.device, self.stealth.map(|(_, tick)| tick));
        if self.sight != sight {
            self.sight = sight;
            out.extend(sight.rows(actor, self.device.team));
        }
        let seconds = self.device.age(world.tick) / TICK_HZ;
        if self.device.kind == VisionDeviceKind::ScoutCam && seconds > self.last_second {
            out.push(self.drain((seconds - self.last_second) as f32));
            self.last_second = seconds;
        }
    }

    fn combat(
        &mut self,
        world: &World,
        state: &mut AbilityWireState,
        events: &[Event],
        out: &mut Vec<Message>,
    ) {
        let actor = self.actor();
        self.shred.expire(actor, world.tick, out);
        for event in events {
            match *event {
                Event::Item(ItemEvent::ScoutTrapReveal {
                    device,
                    target,
                    duration_ticks,
                }) if device == self.device.id => {
                    state.record_global_true_sight(target, world.tick + duration_ticks);
                    for definition in [
                        BuffDefinition::GloballyVisibleTrueSight,
                        BuffDefinition::ShowGloballyVisible,
                    ] {
                        out.extend(packets::apply_buff(
                            u32::from(wire_id(target)),
                            actor,
                            state.alloc_buff(),
                            definition,
                            duration_ticks as f32 / TICK_HZ as f32,
                        ));
                    }
                }
                Event::Item(ItemEvent::ScoutCamAttack {
                    device,
                    source,
                    face,
                }) if device == self.device.id => {
                    let Some(i) = world.entities.gameplay_index(source) else {
                        continue;
                    };
                    let Some(profile) =
                        halcyon_data::hero_basic_attack_profile_by_raw(world.entities[i].type_id)
                    else {
                        continue;
                    };
                    let source = u32::from(wire_id(source));
                    if face {
                        out.push(
                            MoveAndFaceBody {
                                actor: source,
                                reference: actor,
                                values: movement_point(world, world.entities.position(i)),
                            }
                            .encode_padded(),
                        );
                    }
                    out.push(
                        PlayTargetAbilityBody {
                            actor: source,
                            target: actor,
                            selector: profile.default_selector,
                        }
                        .encode_padded(),
                    );
                }
                Event::Item(
                    ref hit @ ItemEvent::ScoutCamHit {
                        device,
                        source,
                        killed,
                    },
                ) if device == self.device.id => {
                    let source = u32::from(wire_id(source));
                    out.push(Message::health_impact(
                        actor,
                        source,
                        -1.,
                        CAM_HIT_WORD,
                        HealthImpactType::True.raw(),
                        0,
                    ));
                    self.shred.hit(actor, world, state, hit, out);
                    if killed {
                        out.push(Message::actor_death(actor, source));
                        let partial = self.device.age(world.tick) % TICK_HZ;
                        if partial != 0 {
                            out.push(self.drain(partial as f32 / TICK_HZ as f32));
                        }
                        self.shred.expire(actor, u64::MAX, out);
                        out.extend(packets::apply_buff(
                            actor,
                            actor,
                            state.alloc_buff(),
                            BuffDefinition::Revealed,
                            REVEAL_SECONDS,
                        ));
                        self.destroy_at = Some(world.tick + VISIBILITY_DELAY);
                    }
                }
                _ => {}
            }
        }
    }
}

impl AbilityWireState {
    pub(super) fn knows_scout_device(&self, id: u32, view: &View, team: Option<u8>) -> bool {
        self.scouts.get(&id).is_some_and(|cam| {
            cam.destroy_at.is_none()
                && view.knows(cam.device.owner)
                && view.mirror.knows_child(cam.slot, cam.actor())
                && team.is_none_or(|t| cam.visible(t))
        })
    }

    pub(crate) fn append_scout_devices(
        &self,
        world: &World,
        view: &View,
        team: Option<u8>,
        out: &mut Vec<Message>,
    ) {
        for camera in self.scouts.values() {
            if camera.destroy_at.is_none()
                && view.knows(camera.device.owner)
                && team.is_none_or(|t| camera.visible(t))
            {
                camera.snapshot_for(world, |id| view.knows(id), out);
            }
        }
    }

    pub(crate) fn append_scout_device_keyframe(
        &self,
        world: &World,
        team: u8,
        actors: &mut Vec<Message>,
        visible: &mut BTreeSet<u32>,
    ) {
        for camera in self.scouts.values() {
            if camera.destroy_at.is_none()
                && camera.visible(team)
                && visible.contains(&camera.owner())
            {
                camera.snapshot_for(
                    world,
                    |id| visible.contains(&u32::from(wire_id(id))),
                    actors,
                );
                visible.insert(camera.actor());
            }
        }
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    events: &[Event],
    frames: &mut AbilityTickFrames,
) {
    if state.scouts.is_empty() && world.vision_devices().len() == 0 {
        return;
    }
    let mut added = BTreeSet::new();
    let mut landings = Vec::new();
    for device in world.vision_devices().filter(|d| {
        d.kind != VisionDeviceKind::Flare
            || d.flare_launch().is_some() && d.flare_active(world.tick)
    }) {
        if state.scouts.contains_key(&device.id) {
            continue;
        }
        let Some(slot) = state.alloc_child_slot() else {
            break;
        };
        let Some(owner) = world.entities.gameplay_index(device.owner) else {
            continue;
        };
        let facing = unit_dir_or_default(
            device
                .flare_launch()
                .map_or_else(|| world.entities.position(owner), |(_, p)| p),
            device.point,
            device.team,
            state,
            device.owner,
        );
        let camera = ScoutDevice {
            slot,
            device: *device,
            facing,
            aura: state.alloc_buff(),
            flare_reveal: device.flare_launch().map(|_| state.alloc_buff()),
            exposure: None,
            stealth: None,
            trap_reveal: None,
            sight: Sight::current(world, device, None),
            shred: ArmorShred::default(),
            last_second: device.age(world.tick) / TICK_HZ,
            destroy_at: None,
        };
        state.scouts.insert(device.id, camera);
        if device.kind == VisionDeviceKind::Flare {
            landings.push(device.id);
        }
        added.insert(device.id);
    }
    let mut scouts = std::mem::take(&mut state.scouts);
    // A camera may have a much lower actor ID. The landing declaration and
    // both controllers must precede cancellation of that camera's stealth.
    let first = landings
        .into_iter()
        .filter_map(|id| scouts.remove_entry(&id))
        .collect::<Vec<_>>();
    for (id, mut cam) in first.into_iter().chain(scouts) {
        let mut batch = Vec::new();
        let active = world.vision_devices().find(|device| device.id == id);
        if let Some(device) = active {
            cam.device = *device;
            cam.update(world, state, &mut batch);
        }
        if active.is_none()
            && cam.is_trap()
            && cam.destroy_at.is_none()
            && let Some(due) = cam.device.trap_detonation_tick()
        {
            cam.destroy_at = Some(due + TRAP_EXPLOSION_TAIL);
        }
        cam.combat(world, state, events, &mut batch);
        let destroyed = cam
            .destroy_at
            .map_or(active.is_none(), |tick| world.tick >= tick);
        if destroyed {
            // Natural expiry has no ActorDeath or dead-state timer. A kill
            // gets ActorDeath followed by a short final reveal, never 0431.
            if cam.device.kind == VisionDeviceKind::ScoutCam && cam.destroy_at.is_none() {
                let elapsed = cam
                    .device
                    .age(world.tick)
                    .saturating_sub(cam.last_second * TICK_HZ);
                if elapsed > 0 {
                    batch.push(cam.drain(elapsed as f32 / TICK_HZ as f32));
                }
            }
            batch.push(cam.destroy());
        }
        let mut snapshot = Vec::new();
        let birth = added.contains(&id);
        if birth {
            let consumed = events.iter().find_map(|event| match *event {
                Event::Item(ItemEvent::VisionDeployed {
                    device,
                    instance,
                    consumed: true,
                }) if device.id == id => Some(instance),
                _ => None,
            });
            cam.declare(world, consumed, &mut snapshot);
        }
        // Keep the order within one child transaction. In particular, a
        // lethal impact precedes ActorDeath, the final drain, then reveal.
        let has_updates = !batch.is_empty() || events.iter().any(|e|
            matches!(e, Event::Item(ItemEvent::WarTreadsCamera{device,..}) if *device == cam.device.id));
        for (i, view) in views.iter().enumerate() {
            let known = view.mirror.knows_child(cam.slot, cam.actor());
            let allowed = view.knows(cam.device.owner)
                && world.entities.get(i).is_some_and(|e| cam.visible(e.team));
            let delivery = TargetedDelivery::PrivateSeat(i);
            if known && !allowed {
                frames.cast_and_launch.push((delivery, vec![cam.destroy()]));
            } else if known && has_updates {
                let mut delivery_batch = cam.for_view(view, &batch);
                crate::modes::aral::attack_items::camera_effects(
                    cam.device.id,
                    events,
                    |source| {
                        view.knows(source)
                            && world.entities.gameplay_index(source).is_some_and(|idx| {
                                world.visible(world.entities[i].team, &world.entities.view(idx))
                            })
                    },
                    &mut delivery_batch,
                );
                if !delivery_batch.is_empty() {
                    frames.cast_and_launch.push((delivery, delivery_batch));
                }
            } else if allowed && !known && active.is_some() {
                // Only send the current state on reveal or rejoin. Sending
                // this tick's incremental drain again would double-charge HP.
                if snapshot.is_empty() {
                    cam.snapshot(world, &mut snapshot);
                }
                frames
                    .cast_and_launch
                    .push((delivery, cam.for_view(view, &snapshot)));
            }
        }
        if birth {
            frames.cast_and_launch.push((cam.observers(), snapshot));
        } else if has_updates {
            crate::modes::aral::attack_items::camera_effects(
                cam.device.id,
                events,
                |_| true,
                &mut batch,
            );
            frames.cast_and_launch.push((cam.observers(), batch));
        }
        if !destroyed {
            state.scouts.insert(id, cam);
        }
    }
}

pub(crate) fn recordable(spawn: &EntitySpawnBody) -> bool {
    matches!(
        (spawn.template, spawn.skin),
        (VISION_TOTEM, EntitySpawnBody::STRUCTURE_SKIN)
            | (SCOUT_TRAP, EntitySpawnBody::SCOUT_TRAP_SKIN)
            | (FLARE_GUN, EntitySpawnBody::FLARE_GUN_SKIN)
    ) && spawn
        .owner_actor()
        .is_some_and(|owner| owner != spawn.actor && owner > 0)
        && spawn.actor > 0
        && spawn.stat_mask() == EntityStatMask::Pristine
        && (1..=2).contains(&spawn.team_index)
        && (1..crate::replication::slots::actor_slots::ACTOR_SLOTS).contains(&spawn.slot)
        && spawn
            .position
            .into_iter()
            .chain(spawn.forward)
            .all(f32::is_finite)
}

#[cfg(test)]
mod tests {
    mod flare;

    use super::*;
    use crate::modes::aral::fixtures;
    use crate::transport::recording::is_recordable_message;
    use halcyon_protocol::{Fields, Opcode};
    use halcyon_sim::{AralStarter, Command, Position};

    fn world_with_cam() -> World {
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let point = Position { x: 0., y: 10. };
        world.entities.set_position(0, point);
        world
            .command(
                1,
                Command::DeployVisionTotem {
                    point,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        world
    }

    fn declared() -> View {
        let mut view = View::default();
        view.declarations(&[EntitySpawnBody::new(242, 0, u32::from(wire_id(1)), 1, 1).encode()]);
        view
    }

    fn tick(
        world: &World,
        state: &mut AbilityWireState,
        views: &mut [View],
        events: &[Event],
    ) -> Vec<Vec<Message>> {
        let mut frames = AbilityTickFrames::default();
        collect(world, state, views, events, &mut frames);
        let mut batches = vec![vec![]; views.len() + 1];
        for (delivery, messages) in frames.cast_and_launch {
            let seat = match delivery {
                TargetedDelivery::PrivateSeat(i) => i,
                TargetedDelivery::Observers { .. } => views.len(),
                _ => panic!("camera bypassed visibility gate"),
            };
            batches[seat].extend(messages);
        }
        for (view, batch) in views.iter_mut().zip(&batches) {
            view.mirror.observe_flush(batch, world.tick);
        }
        batches
    }

    #[test]
    fn camera_shred_rejoin_preserves_remaining_times_and_staggered_decay() {
        let mut world = world_with_cam();
        world.enable_independent_bonesaw_stacks();
        world.entities.set_gold(1, 50_000);
        world.purchase(2, halcyon_sim::BasicItem::Bonesaw).unwrap();
        let mut state = AbilityWireState::default();
        tick(&world, &mut state, &mut [], &[]);
        let (device, mut cam) = state.scouts.pop_first().unwrap();
        for _ in 0..2 {
            cam.combat(
                &world,
                &mut state,
                &[ItemEvent::ScoutCamHit {
                    source: 2,
                    device,
                    killed: false,
                }
                .into()],
                &mut Vec::new(),
            );
            world.tick += TICK_HZ;
        }
        let mut snapshot = Vec::new();
        cam.snapshot(&world, &mut snapshot);
        let grants: Vec<_> = snapshot
            .iter()
            .filter_map(|m| match m.fields() {
                Ok(Fields::BuffApplication(g)) if g.prefix.definition == 265 => {
                    Some((g.prefix.instance, g.prefix.duration()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(grants.len(), 2);
        assert_eq!((grants[0].1, grants[1].1), (1., 2.));
        for remaining in [1, 0] {
            world.tick += TICK_HZ;
            let mut out = Vec::new();
            cam.combat(&world, &mut state, &[], &mut out);
            assert_eq!(out.len(), 1);
            let change = AttributeChange::read(&out[0]).unwrap();
            assert_eq!((change.source, change.value), (grants[0].0, 0.1));
            assert_eq!(cam.shred.layers.len(), remaining);
        }
        assert_eq!(cam.shred.anchor, None);
    }

    #[test]
    fn bonesaw_camera_hits_stack_on_the_first_handle_and_restore_after_death() {
        let mut world = world_with_cam();
        world.enable_independent_bonesaw_stacks();
        world.entities.set_gold(1, 50_000);
        world.purchase(2, halcyon_sim::BasicItem::Bonesaw).unwrap();
        let mut state = AbilityWireState::default();
        tick(&world, &mut state, &mut [], &[]);
        let (device, mut camera) = state.scouts.pop_first().unwrap();
        let actor = camera.actor();
        let mut instances = BTreeSet::new();
        let mut anchor = None;
        for count in 1..=5 {
            world.tick += TICK_HZ / 2;
            let mut batch = Vec::new();
            camera.combat(
                &world,
                &mut state,
                &[ItemEvent::ScoutCamHit {
                    source: 2,
                    device,
                    killed: count == 5,
                }
                .into()],
                &mut batch,
            );
            assert!(batch[0].is(Opcode::HealthImpact));
            let Ok(Fields::BuffApplication(grant)) = batch[1].fields() else {
                panic!("missing shred")
            };
            assert_eq!(
                (
                    grant.prefix.target,
                    grant.prefix.source,
                    grant.prefix.definition
                ),
                (actor, u32::from(wire_id(2)), 265)
            );
            assert_eq!(grant.prefix.duration(), 3.);
            assert!(instances.insert(grant.prefix.instance));
            let first = *anchor.get_or_insert(grant.prefix.instance);
            let change = AttributeChange::read(&batch[2]).unwrap();
            assert_eq!(
                (
                    change.actor,
                    change.source,
                    change.index,
                    change.layer,
                    change.value
                ),
                (actor, first, 7, 2, -0.1)
            );
            if count == 5 {
                assert!(batch[3].is(Opcode::ActorDeath));
                let restore = batch
                    .iter()
                    .skip(4)
                    .find_map(AttributeChange::read)
                    .unwrap();
                assert_eq!((restore.source, restore.value), (first, 0.5));
                assert!(camera.shred.layers.is_empty());
            } else {
                assert_eq!(batch.len(), 3);
            }
        }
    }

    #[test]
    fn camera_4701_matches_native_bodies_and_has_no_dead_timer() {
        let sample =
            fixtures::packets(include_str!("../../modes/aral/fixtures/aral_scout_cam.tsv"));
        let check = |mut actual: Message, i: usize| {
            actual.pad_transport_body();
            assert_eq!(actual.opcode, sample[i].opcode);
            assert_eq!(actual.body, sample[i].body);
            assert!(is_recordable_message(actual), "record sample {i}");
        };
        let mut world = world_with_cam();
        let mut camera = {
            let mut state = AbilityWireState::default();
            tick(&world, &mut state, &mut [], &[]);
            state.scouts.pop_first().unwrap().1
        };
        camera.device.id = 4701 - u32::from(wire_id(0));
        camera.device.owner = 5;
        camera.device.team = 1;
        camera.slot = 30;
        camera.facing = (f32::from_bits(0xbf6b92f2), f32::from_bits(0xbec86892));
        let Fields::Live(halcyon_protocol::LiveFields::Item(
            halcyon_protocol::ItemAction::Activation {
                coordinate_bits, ..
            },
        )) = sample[0].fields().unwrap()
        else {
            panic!()
        };
        let position = [
            f32::from_bits(coordinate_bits[0]),
            f32::from_bits(0x3d192e1f),
            f32::from_bits(coordinate_bits[1]),
        ];
        let mut spawn = camera.declaration(position);
        assert!(recordable(&spawn));
        let original = EntitySpawnBody::read_padded(&sample[1].body).unwrap().0;
        spawn.visibility_required = original.visibility_required;
        check(spawn.encode(), 1);
        check(camera.buff(4702, BuffDefinition::ItemVisionTotemAura), 2);
        for (index, required, auxiliary) in [
            (3, MASK_NORMAL, 0),
            (4, MASK_BRUSH, MASK_TRUE_SIGHT),
            (7, MASK_TRUE_SIGHT, MASK_TRUE_SIGHT),
        ] {
            let sight = Sight {
                required,
                auxiliary,
                exposed: false,
                opponent_mask: MASK_HIDDEN,
                opponent_aux: MASK_HIDDEN,
                aux_viewer_mask: MASK_HIDDEN,
                flare_opponent: None,
            };
            check(sight.rows(camera.actor(), 1).nth(2).unwrap(), index);
        }
        check(camera.drain(1.), 5);
        check(camera.buff(4703, BuffDefinition::Stealth), 6);
        let mut state = AbilityWireState {
            next_buff_instance: 6470,
            ..Default::default()
        };
        let mut hits = Vec::new();
        for (second, killed) in [(79, false), (80, false), (81, true)] {
            world.tick = second * TICK_HZ + 7;
            camera.combat(
                &world,
                &mut state,
                &[ItemEvent::ScoutCamHit {
                    device: camera.device.id,
                    source: 2,
                    killed,
                }
                .into()],
                &mut hits,
            );
        }
        for (i, hit) in hits.into_iter().enumerate() {
            if i == 4 {
                // Captured 0.353 s partial drain, quantized to seven simulation ticks.
                let drain = ResourceChange::read(&hit).unwrap();
                let recorded = ResourceChange::read(&sample[12]).unwrap();
                assert!((drain.value - recorded.value).abs() < 0.0002);
                assert_eq!(drain.actor, recorded.actor);
            } else {
                check(hit, 8 + i);
            }
        }
        check(camera.destroy(), 14);
    }

    #[test]
    fn trap_6163_uses_owner_aura_then_self_stealth_and_two_target_reveals() {
        use halcyon_sim::{BasicItem, ItemTarget};
        let sample = fixtures::packets(include_str!(
            "../../modes/aral/fixtures/aral_scout_trap.tsv"
        ));
        let observed = EntitySpawnBody::read_padded(&sample[2].body).unwrap().0;
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(0, 50_000);
        let trap = world.purchase(1, BasicItem::ScoutTrap).unwrap().granted;
        let contraption = world.purchase(1, BasicItem::Contraption).unwrap().granted;
        world
            .command(
                1,
                Command::DeployScoutTrap {
                    instance: trap.instance,
                },
            )
            .unwrap();
        let events = world.step();
        let mut state = AbilityWireState::default();
        let mut views = [declared(), declared()];
        let first = tick(&world, &mut state, &mut views, &events);
        let spawn = EntitySpawnBody::read_body(&first[0][0].body).unwrap();
        assert_eq!(
            (spawn.template, spawn.skin),
            (observed.template, observed.skin)
        );
        assert!(recordable(&spawn));
        assert!(first[0][1].is(Opcode::ApplyBuffCompact));
        assert!(first[0][2].is(Opcode::ConsumeItem));
        assert_eq!(
            first[0]
                .iter()
                .filter(|m| m.is(Opcode::ConsumeItem))
                .count(),
            1
        );
        assert!(first[1].is_empty());
        assert_eq!(first[0], first[2]);
        assert!(
            state
                .reconnect_frames(&world, &declared(), 0)
                .iter()
                .all(|m| !m.is(Opcode::ConsumeItem))
        );
        let mut traced = state.scouts.values().next().unwrap().clone();
        traced.device.id = 6163 - u32::from(wire_id(0));
        traced.device.owner = 5;
        traced.device.team = 0;
        traced.slot = 40;
        traced.facing = (f32::from_bits(0x3eae4500), f32::from_bits(0xbf70b6f2));
        let mut body = traced.declaration(observed.position);
        body.visibility_required = observed.visibility_required;
        let check = |mut record: Message, row: usize| {
            record.pad_transport_body();
            assert_eq!(record, sample[row], "trap sample {row}");
            assert!(is_recordable_message(record));
        };
        check(body.encode(), 2);
        check(traced.buff(6164, BuffDefinition::ItemScoutTrapAura), 3);
        check(crate::modes::aral::item_actions::consume_item(5, 2005), 4);
        check(traced.buff(6212, BuffDefinition::Stealth), 6);
        check(traced.destroy(), 16);

        let point = world.entities.position(0);
        let mut timeline = Vec::new();
        let mut damage = Vec::new();
        for _ in 0..6 * TICK_HZ {
            if world.tick == 3 * TICK_HZ {
                world.entities.set_position(1, point);
            }
            let events = world.step();
            let frames = tick(&world, &mut state, &mut views, &events);
            for event in &events {
                if matches!(
                    event,
                    Event::Combat(halcyon_sim::CombatEvent::Damage {
                        effect: halcyon_sim::ImpactEffect::ScoutTrap,
                        ..
                    })
                ) {
                    crate::replication::messages::append_combat(&mut damage, &world, event, |_| {
                        true
                    });
                }
            }
            timeline.extend(
                frames[0]
                    .iter()
                    .filter(|m| !m.is(Opcode::ModifyVisibility))
                    .map(|m| (world.tick, m.clone())),
            );
        }
        let sequence = timeline.iter().map(|(_, m)| m.opcode).collect::<Vec<_>>();
        assert_eq!(
            sequence,
            [6, 8, 9, 10, 11, 13, 14, 16].map(|i| sample[i].opcode)
        );
        let play = timeline[2].0;
        assert_eq!(timeline[5].0 - play, 24);
        assert_eq!(timeline[7].0 - play, 34);
        for (at, observed) in [(0, 6), (3, 10), (5, 13), (6, 14)] {
            let Fields::BuffApplication(actual) = timeline[at].1.fields().unwrap() else {
                panic!()
            };
            let Fields::BuffApplication(expected) = sample[observed].fields().unwrap() else {
                panic!()
            };
            assert_eq!(actual.prefix.source, spawn.actor);
            assert_eq!(
                actual.prefix.target,
                if at <= 3 { spawn.actor } else { 1501 }
            );
            assert_eq!(actual.prefix.definition, expected.prefix.definition);
            assert_eq!(actual.prefix.duration_bits, expected.prefix.duration_bits);
        }
        let impact = |frames: &[Message]| {
            let message = frames.iter().find(|m| m.is(Opcode::HealthImpact)).unwrap();
            let hit = halcyon_protocol::ImpactBody::read_body(&message.body).unwrap();
            (hit.word, hit.byte, hit.flag)
        };
        assert_eq!(impact(&damage), impact(&sample[15..16]));
        assert!(state.scouts.is_empty());
        world
            .command(
                1,
                Command::ActivateItem {
                    instance: contraption.instance,
                    target: ItemTarget::SelfCast,
                },
            )
            .unwrap();
        let events = world.step();
        let placed = tick(&world, &mut state, &mut views, &events);
        assert!(placed[0].iter().any(|m| m.is(Opcode::EntitySpawn)));
        assert!(placed[0].iter().all(|m| !m.is(Opcode::ConsumeItem)));
        assert!(
            world.entities[0]
                .inventory
                .iter()
                .any(|held| held.instance == contraption.instance)
        );
    }

    #[test]
    fn cam_rejoin_is_current_and_hidden_seats_get_no_further_drains() {
        let mut world = world_with_cam();
        let point = world.vision_devices().next().unwrap().point;
        world.entities.set_position(1, point);
        let mut state = AbilityWireState::default();
        let mut views = [declared(), declared(), View::default()];
        let birth = tick(&world, &mut state, &mut views, &[]);
        assert_eq!(birth[0], birth[1]);
        assert_eq!(birth[0], birth[3]);
        assert!(birth[2].is_empty());
        assert!(birth[0][0].is(Opcode::EntitySpawn));
        let cam = state.scouts.values().next().unwrap();
        let wire = cam.actor();
        let slot = cam.slot;
        assert!(views[1].mirror.knows_child(slot, wire));
        world.tick = 2 * TICK_HZ;
        let concealed = tick(&world, &mut state, &mut views, &[]);
        assert_eq!(
            concealed[1],
            [DestroyEntityBody { actor: wire }.encode_padded()]
        );
        assert!(!views[1].mirror.knows_child(slot, wire));
        assert!(state.reconnect_frames(&world, &views[1], 1).is_empty());
        world.tick = 60 * TICK_HZ;
        let drains = tick(&world, &mut state, &mut views, &[]);
        assert!(!drains[0].is_empty() && drains[1].is_empty());
        views[0] = declared();
        let snapshot = state.reconnect_frames(&world, &views[0], 0);
        let hp = snapshot.iter().find_map(ResourceChange::read).unwrap();
        assert_eq!((hp.actor, hp.set_mode, hp.value), (wire, 1, 3.));
        assert_eq!(
            snapshot
                .iter()
                .filter(|m| m.is(Opcode::ApplyBuffCompact))
                .count(),
            2
        );
        views[0].mirror.observe_batch(&snapshot, world.tick);
        assert!(tick(&world, &mut state, &mut views, &[])[0].is_empty());
        let mut keyframe = vec![];
        let mut visible = BTreeSet::from([u32::from(wire_id(1))]);
        state.append_scout_device_keyframe(&world, 0, &mut keyframe, &mut visible);
        assert_eq!(keyframe, snapshot);
        assert!(visible.contains(&wire));
        world.tick = 150 * TICK_HZ;
        let events = world.step();
        let expiry = tick(&world, &mut state, &mut views, &events);
        assert!(expiry[0].last().unwrap().is(Opcode::DestroyEntity));
        assert!(!expiry[0].iter().any(|m| m.is(Opcode::ActorDeath)));
        assert!(expiry[1].is_empty());
        assert!(state.scouts.is_empty());
    }

    #[test]
    fn recorder_accepts_devices_only_inside_the_client_actor_table() {
        let mut spawn =
            EntitySpawnBody::new(FLARE_GUN, EntitySpawnBody::FLARE_GUN_SKIN, 40_000, 150, 1);
        spawn.set_stat_mask(EntityStatMask::Pristine);
        spawn.set_owner_actor(Some(1500));
        for (slot, accepted) in [(150, true), (199, true), (200, false), (250, false)] {
            spawn.slot = slot;
            assert_eq!(recordable(&spawn), accepted, "slot {slot}");
        }
    }

    #[test]
    fn open_ground_scout_cam_keeps_mask_b_zero_and_exposes_normal_sight_when_stealthed() {
        let mut world = world_with_cam();
        let cam = *world.vision_devices().next().unwrap();
        assert!(!world.in_brush(cam.point));

        // After settling on open ground, owner and enemy rows must both have `masks[1] == 0`
        // (never `1`, matching 8033dd36 #3542..3544 & #3871..3873).
        world.tick = VISIBILITY_DELAY;
        let open_sight = Sight::current(&world, &cam, None);
        assert_eq!(open_sight.required, MASK_NORMAL);
        assert_eq!(open_sight.auxiliary, MASK_HIDDEN);
        let rows: Vec<_> = open_sight
            .rows(4379, cam.team)
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .collect();
        assert!(
            rows.iter().all(|r| r.masks[1] == MASK_HIDDEN),
            "open-ground VisionTotem must never set masks[1] != 0: {rows:?}"
        );
        assert_eq!(rows[usize::from(cam.team + 1)].masks, [MASK_FULL, 0]);

        // Once stealthed on open ground (`state = 5`, after the 2.0s stealth delay) with an enemy
        // hero within normal sight radius (no true-sight exposure), opponent gets `[1, 0]`
        // (`2/5/1/0` in 8033dd36 #3873).
        world.entities.set_position(1, cam.point);
        let stealth_start = 2 * TICK_HZ - VISIBILITY_DELAY;
        world.tick = 2 * TICK_HZ;
        let stealthed = Sight::current(&world, &cam, Some(stealth_start));
        assert_eq!(stealthed.required, MASK_NORMAL | VISIBILITY_BIT_STEALTH);
        assert_eq!(stealthed.auxiliary, MASK_HIDDEN);
        assert!(!stealthed.exposed);
        assert_eq!(stealthed.opponent_mask, MASK_NORMAL);
        let stealth_rows: Vec<_> = stealthed
            .rows(4379, cam.team)
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .collect();
        assert!(stealth_rows.iter().all(|r| r.masks[1] == MASK_HIDDEN));
        assert_eq!(
            stealth_rows[usize::from(2 - cam.team)].masks,
            [MASK_NORMAL, MASK_HIDDEN]
        );
    }

    #[test]
    fn brush_vision_totem_emits_retail_state_7_and_dual_layer_mask_b_7() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(29, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world
            .install_native_navigation(data.native_maps().unwrap())
            .unwrap();

        let brush_pos = Position { x: 0.4, y: -3.3 };
        let outside_near = Position { x: 0.4, y: 2.0 };
        let far_pos = Position { x: -45.0, y: 0.0 };
        assert!(world.in_brush(brush_pos));
        assert!(!world.in_brush(outside_near));

        // Park all heroes away from the brush first, then deploy team-0 VisionTotem inside brush.
        for i in 0..6 {
            world.entities.set_position(i, far_pos);
        }
        world.entities.set_position(0, brush_pos);
        world
            .command(
                1,
                Command::DeployVisionTotem {
                    point: brush_pos,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        let cam = *world.vision_devices().next().unwrap();
        assert_eq!(cam.team, 0);

        // 1. Birth (`tick < VISIBILITY_DELAY`): state=1, owner=[15,0], enemy=[0,0].
        let birth = Sight::current(&world, &cam, None);
        assert_eq!(birth.required, MASK_NORMAL);
        let birth_rows: Vec<_> = birth
            .rows(4701, cam.team)
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .collect();
        assert_eq!(birth_rows[1].masks, [MASK_FULL, MASK_HIDDEN]);
        assert_eq!(birth_rows[2].masks, [MASK_HIDDEN, MASK_HIDDEN]);

        // 2. Settled in brush (`state=3`), stealthed in brush (`state=7`): owner=[15,7].
        let enemy_idx = (0..6).find(|&i| world.entities[i].team == 1).unwrap();
        let stealth_start = 2 * TICK_HZ - VISIBILITY_DELAY;
        world.tick = 2 * TICK_HZ;
        let hidden = Sight::current(&world, &cam, Some(stealth_start));
        assert_eq!(hidden.required, MASK_TRUE_SIGHT);
        let hidden_rows: Vec<_> = hidden
            .rows(4701, cam.team)
            .map(|m| halcyon_protocol::ModifyVisibilityBody::read_body(&m.body).unwrap())
            .collect();
        assert_eq!(hidden_rows[1].masks, [MASK_FULL, MASK_TRUE_SIGHT]);
        assert_eq!(hidden_rows[2].masks, [MASK_HIDDEN, MASK_HIDDEN]);

        // 3. Enemy hero within normal sight outside brush -> [1, 0]; inside same brush -> [3, 0].
        world.entities.set_position(enemy_idx, outside_near);
        let outside = Sight::current(&world, &cam, Some(stealth_start));
        assert_eq!(
            (outside.opponent_mask, outside.opponent_aux),
            (MASK_NORMAL, 0)
        );
        world.entities.set_position(enemy_idx, brush_pos);
        let same_brush = Sight::current(&world, &cam, Some(stealth_start));
        assert_eq!(
            (same_brush.opponent_mask, same_brush.opponent_aux),
            (MASK_BRUSH, 0)
        );
        assert!(!VisibilityBody::is_visible_with_masks(
            same_brush.required,
            [same_brush.opponent_mask, same_brush.opponent_aux]
        ));

        // 4. Opposing VisionTotem placed in the same brush reveals cam via `masks[1] = 7`
        // (`[0,7]` far, `[1,7]` outside unit, `[3,7]` same-brush unit; ff8a37e1 #18987..#19808).
        world
            .command(
                world.entities[enemy_idx].id,
                Command::DeployVisionTotem {
                    point: brush_pos,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        let exposed_same_brush = Sight::current(&world, &cam, Some(stealth_start));
        assert!(exposed_same_brush.exposed);
        assert_eq!(
            (
                exposed_same_brush.opponent_mask,
                exposed_same_brush.opponent_aux
            ),
            (MASK_BRUSH, MASK_TRUE_SIGHT)
        );
        world.entities.set_position(enemy_idx, outside_near);
        let exposed_outside = Sight::current(&world, &cam, Some(stealth_start));
        assert_eq!(
            (exposed_outside.opponent_mask, exposed_outside.opponent_aux),
            (MASK_NORMAL, MASK_TRUE_SIGHT)
        );
        world.entities.set_position(enemy_idx, far_pos);
        let exposed_far = Sight::current(&world, &cam, Some(stealth_start));
        assert_eq!(
            (exposed_far.opponent_mask, exposed_far.opponent_aux),
            (MASK_HIDDEN, MASK_TRUE_SIGHT)
        );
        assert!(VisibilityBody::is_visible_with_masks(
            exposed_far.required,
            [exposed_far.opponent_mask, exposed_far.opponent_aux]
        ));
    }

    #[test]
    fn brush_vision_totem_with_cross_brush_enemy_device_emits_aux_normal_1() {
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world
            .install_native_navigation(halcyon_data::GameData::builtin().native_maps().unwrap())
            .unwrap();
        world.tick = 300;

        let brush_pos = Position { x: 0.6, y: -3.6 };
        let open_trap_pos = Position { x: -4.5, y: -3.0 };
        assert!(world.in_brush(brush_pos));
        assert!(!world.in_brush(open_trap_pos));
        assert!((brush_pos.x - open_trap_pos.x).hypot(brush_pos.y - open_trap_pos.y) <= 6.0);

        let enemy_idx = (0..6)
            .find(|&i| world.entities[i].team == 1)
            .expect("ARAL has enemy team-1 hero");
        let enemy_id = world.entities[enemy_idx].id;
        world.entities.set_gold(enemy_idx, 50_000);
        let trap_grant = world
            .purchase(enemy_id, halcyon_sim::BasicItem::ScoutTrap)
            .unwrap()
            .granted;

        world.entities.set_position(0, brush_pos);
        world
            .command(
                1,
                Command::DeployVisionTotem {
                    point: brush_pos,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        world.entities.set_position(enemy_idx, open_trap_pos);
        world
            .command(
                enemy_id,
                Command::DeployScoutTrap {
                    instance: trap_grant.instance,
                },
            )
            .unwrap();
        let cam = *world
            .vision_devices()
            .find(|d| d.kind == VisionDeviceKind::ScoutCam)
            .unwrap();
        world.tick += VISIBILITY_DELAY;
        assert!(!world.has_scout_cam_sight(1, brush_pos));
        let sight = Sight::current(&world, &cam, None);
        assert_eq!(sight.required, MASK_BRUSH);
        assert_eq!(sight.opponent_aux, MASK_NORMAL);
    }
}
