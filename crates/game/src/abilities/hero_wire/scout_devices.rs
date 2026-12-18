//! A deployed trap or camera owns its visibility, stealth and removal. The
//! deploying hero still owns the item instance and gets credit for damage.

use super::{
    AbilityTickFrames, AbilityWireState, BTreeSet, BuffDefinition, Event, Message, TICK_HZ,
    TargetedDelivery, View, World, packets, unit_dir_or_default, wire_id,
};
use crate::replication::messages::movement_point;
use halcyon_protocol::{
    ActorResource, DestroyEntityBody, EntitySpawnBody, EntityStatMask, HealthImpactType,
    MASK_BRUSH, MASK_FULL, MASK_HIDDEN, MASK_NORMAL, MASK_TRUE_SIGHT, MoveAndFaceBody,
    PlayPointAbilityBody, PlayTargetAbilityBody, ResourceChange, VISIBILITY_BIT_STEALTH,
};
use halcyon_sim::{ItemEvent, VisionDevice, VisionDeviceKind};

const VISION_TOTEM: u32 = halcyon_data::EntityTemplate::VisionTotem.as_raw() as u32;
const SCOUT_TRAP: u32 = halcyon_data::EntityTemplate::ScoutTrap.as_raw() as u32;
const TRAP_EXPLODE_SELECTOR: u8 = 0;
const TRAP_EXPLOSION_TAIL: u64 = TICK_HZ / 2;
const TRAP_WINDUP: u64 = TICK_HZ * 6 / 5;
const VISIBILITY_DELAY: u64 = TICK_HZ / 10;
const REVEAL_SECONDS: f32 = 2.2;
const CAM_HIT_WORD: u16 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sight {
    required: u8,
    auxiliary: u8,
    exposed: bool,
}

impl Sight {
    fn current(world: &World, device: &VisionDevice, concealed_since: Option<u64>) -> Self {
        let settled = device.age(world.tick) >= VISIBILITY_DELAY;
        let brush = settled && world.in_brush(device.point);
        let mut required = if brush { MASK_BRUSH } else { MASK_NORMAL };
        if concealed_since.is_some_and(|start| world.tick >= start + VISIBILITY_DELAY) {
            required |= VISIBILITY_BIT_STEALTH;
        }
        Self {
            required,
            auxiliary: if !settled || device.kind == VisionDeviceKind::ScoutTrap && !brush {
                MASK_HIDDEN
            } else if brush {
                MASK_TRUE_SIGHT
            } else {
                MASK_NORMAL
            },
            exposed: world.sees_scout_device(1 - device.team, device),
        }
    }

    fn rows(self, actor: u32, team: u8) -> impl Iterator<Item = Message> {
        (0..8).map(move |index| {
            let masks = if index == team + 1 {
                [MASK_FULL, self.auxiliary]
            } else if self.exposed && index == 2 - team {
                [self.required, self.auxiliary]
            } else {
                [MASK_HIDDEN; 2]
            };
            Message::actor_visibility(actor, index, self.required, masks)
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct ScoutDevice {
    pub(super) slot: u8,
    device: VisionDevice,
    facing: (f32, f32),
    aura: u32,
    stealth: Option<(u32, u64)>,
    trap_reveal: Option<(u32, u64)>,
    sight: Sight,
    last_second: u64,
    destroy_at: Option<u64>,
}

impl ScoutDevice {
    fn actor(&self) -> u32 {
        u32::from(wire_id(self.device.id))
    }

    fn owner(&self) -> u32 {
        u32::from(wire_id(self.device.owner))
    }

    fn declaration(&self, position: [f32; 3]) -> EntitySpawnBody {
        let (template, skin) = if self.is_trap() {
            (SCOUT_TRAP, EntitySpawnBody::SCOUT_TRAP_SKIN)
        } else {
            (VISION_TOTEM, EntitySpawnBody::STRUCTURE_SKIN)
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

    fn declare(&self, world: &World, consumed: Option<u32>, out: &mut Vec<Message>) {
        out.push(
            self.declaration(movement_point(world, self.device.point))
                .encode(),
        );
        if let Some((instance, start)) = self.trap_reveal {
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
        if !self.is_trap() {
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
        let sight = Sight::current(world, &self.device, self.stealth.map(|(_, tick)| tick));
        if self.sight != sight {
            self.sight = sight;
            out.extend(sight.rows(actor, self.device.team));
        }
        let seconds = self.device.age(world.tick) / TICK_HZ;
        if !self.is_trap() && seconds > self.last_second {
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
        for event in events {
            match *event {
                Event::Item(ItemEvent::ScoutTrapReveal {
                    device,
                    target,
                    duration_ticks,
                }) if device == self.device.id => {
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
                Event::Item(ItemEvent::ScoutCamHit {
                    device,
                    source,
                    killed,
                }) if device == self.device.id => {
                    let source = u32::from(wire_id(source));
                    out.push(Message::health_impact(
                        actor,
                        source,
                        -1.,
                        CAM_HIT_WORD,
                        HealthImpactType::True.raw(),
                        0,
                    ));
                    if killed {
                        out.push(Message::actor_death(actor, source));
                        let partial = self.device.age(world.tick) % TICK_HZ;
                        if partial != 0 {
                            out.push(self.drain(partial as f32 / TICK_HZ as f32));
                        }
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
                camera.snapshot(world, out);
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
                camera.snapshot(world, actors);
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
    for device in world.vision_devices().filter(|d| {
        matches!(
            d.kind,
            VisionDeviceKind::ScoutCam | VisionDeviceKind::ScoutTrap
        )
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
            world.entities.position(owner),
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
            stealth: None,
            trap_reveal: None,
            sight: Sight::current(world, device, None),
            last_second: device.age(world.tick) / TICK_HZ,
            destroy_at: None,
        };
        state.scouts.insert(device.id, camera);
        added.insert(device.id);
    }
    let mut scouts = std::mem::take(&mut state.scouts);
    scouts.retain(|id, cam| {
        let mut batch = Vec::new();
        let active = world.vision_devices().find(|device| device.id == *id);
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
            if !cam.is_trap() && cam.destroy_at.is_none() {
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
        let birth = added.contains(id);
        if birth {
            let consumed = events.iter().find_map(|event| match *event {
                Event::Item(ItemEvent::VisionDeployed {
                    device,
                    instance,
                    consumed: true,
                }) if device.id == *id => Some(instance),
                _ => None,
            });
            cam.declare(world, consumed, &mut snapshot);
        }
        // Keep the order within one child transaction. In particular, a
        // lethal impact precedes ActorDeath, the final drain, then reveal.
        for (i, view) in views.iter().enumerate() {
            let known = view.mirror.knows_child(cam.slot, cam.actor());
            let allowed = view.knows(cam.device.owner)
                && world.entities.get(i).is_some_and(|e| cam.visible(e.team));
            let delivery = TargetedDelivery::PrivateSeat(i);
            if known && !allowed {
                frames.cast_and_launch.push((delivery, vec![cam.destroy()]));
            } else if known && !batch.is_empty() {
                frames.cast_and_launch.push((delivery, batch.clone()));
            } else if allowed && !known && active.is_some() {
                // Only send the current state on reveal or rejoin. Sending
                // this tick's incremental drain again would double-charge HP.
                if snapshot.is_empty() {
                    cam.snapshot(world, &mut snapshot);
                }
                frames.cast_and_launch.push((delivery, snapshot.clone()));
            }
        }
        if birth {
            frames.cast_and_launch.push((cam.observers(), snapshot));
        } else if !batch.is_empty() {
            frames.cast_and_launch.push((cam.observers(), batch));
        }
        !destroyed
    });
    state.scouts = scouts;
}

pub(crate) fn recordable(spawn: &EntitySpawnBody) -> bool {
    matches!(
        (spawn.template, spawn.skin),
        (VISION_TOTEM, EntitySpawnBody::STRUCTURE_SKIN)
            | (SCOUT_TRAP, EntitySpawnBody::SCOUT_TRAP_SKIN)
    ) && spawn
        .owner_actor()
        .is_some_and(|owner| owner != spawn.actor && owner > 0)
        && spawn.actor > 0
        && spawn.stat_mask() == EntityStatMask::Pristine
        && (1..=2).contains(&spawn.team_index)
        && (1..=250).contains(&spawn.slot)
        && spawn
            .position
            .into_iter()
            .chain(spawn.forward)
            .all(f32::is_finite)
}

#[cfg(test)]
mod tests {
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
}
