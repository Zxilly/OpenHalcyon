use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffDefinition, BuffPrefix, EntityLifeState, EntitySpawnBody,
    EntityStatMask, Message,
};
use halcyon_sim::{ActorView, Kind, World};

use crate::Pick;
use crate::modes::fold_blitz;
use crate::modes::scene::spawn_common::{
    SceneryVariant, ThreeLaneStructureMode, three_lane_scenery_body, three_lane_structure_spawn,
};
use crate::replication::{messages, messages::wire_id, slots::point_move};

/// 42 opening frames across seven matches. The forward vector belongs
/// to the pad on that team, irrespective of its occupant's actor ID.
/// The east pad's Z component varied by one ULP (five vs two records).
pub(crate) fn pad_facing(team: u8, slot: usize) -> Option<[f32; 3]> {
    const DIRECTIONS: [[[u32; 3]; 3]; 2] = [
        [
            [0x3f7f_f357, 0, 0xbca1_02fb],
            [0x3f7f_e53e, 0, 0xbcea_1179],
            [0x3f7f_e278, 0x8000_0000, 0x3cf5_e62c],
        ],
        [
            [0xbf7f_ec19, 0, 0x3cc9_e015],
            [0xbf7f_68aa, 0, 0x3d8b_1965],
            [0xbf7f_ef3b, 0, 0xbcb9_4fa3],
        ],
    ];
    Some(
        DIRECTIONS
            .get(usize::from(team))?
            .get(slot)?
            .map(f32::from_bits),
    )
}

/// A running client needs all six roster slots even when no opponent
/// is in sight. Never seed the hidden actor at a private live position.
pub(crate) fn roster_hero(
    room: &crate::Room,
    actor: ActorView<'_>,
    hidden: bool,
) -> Option<halcyon_protocol::HeroSpawnBody> {
    if actor.kind != Kind::Hero || !sane(&room.world, actor) {
        return None;
    }
    let mut body =
        point_move::full_spawn_body(&room.world, actor, &room.picks, room.data.as_deref(), true);
    crate::room::populate_hero_spawn_body(room, actor, &mut body);
    if hidden {
        let pad = room.world.aral_hero_pad(actor.id)?;
        body.position = [pad.x, point_move::aral_pad_height(actor.team), pad.y];
        if actor.hp() > 0.0 {
            body.hp = body.max_hp;
            body.energy = body.max_energy;
        }
    }
    Some(body)
}

/// One actual ARAL tower or crystal, registered at its observed map slot.
pub(crate) fn structure(world: &World, entity: ActorView<'_>) -> Option<Message> {
    three_lane_structure_spawn(world, entity, ThreeLaneStructureMode::Aral)
}

/// Fixed map scenery. These actors have no simulation, vision, or economic effect.
pub(crate) fn scenery() -> impl Iterator<Item = Message> {
    [0, 2, 8, 10]
        .into_iter()
        .filter_map(scenery_body)
        .map(|body| body.encode())
}

fn scenery_body(slot: u8) -> Option<EntitySpawnBody> {
    three_lane_scenery_body(SceneryVariant::Aral, slot, fold_blitz::non_hero_skin)
}

const FIRST_WAVE_SLOT: usize = 22;
/// Presentation children own every slot from here up.
const WAVE_SLOT_END: u8 = crate::replication::slots::actor_slots::FIRST_CHILD_SLOT;
const WAVE_SLOTS: usize = WAVE_SLOT_END as usize - FIRST_WAVE_SLOT;

/// A running lane unit keeps ARAL's team-based lane index on both
/// scene re-entry and recording boundaries.
pub(crate) fn lane_snapshot(entity: ActorView<'_>, slot: u8) -> Option<EntitySpawnBody> {
    crate::modes::scene::spawn_common::dynamic_entity_spawn(
        slot,
        entity,
        EntitySpawnBody::MINION_SKIN,
        FIRST_WAVE_SLOT as u8,
        WAVE_SLOT_END,
        None,
        Some(entity.team),
    )
}

pub(crate) struct WaveSlots {
    slots: [Option<WaveActor>; WAVE_SLOTS],
    reported_full: bool,
}

#[derive(Clone, Copy)]
struct WaveActor {
    id: u32,
    exposed: u8,
}

impl Default for WaveSlots {
    fn default() -> Self {
        Self {
            slots: [None; WAVE_SLOTS],
            reported_full: false,
        }
    }
}

impl WaveSlots {
    pub fn declaration(
        &mut self,
        world: &World,
        entity: ActorView<'_>,
        picks: &[Pick],
        data: Option<&halcyon_data::GameData>,
        team: u8,
        fresh_wave: bool,
    ) -> Option<Message> {
        if !sane(world, entity) || entity.hp() <= 0.0 {
            return None;
        }
        if entity.kind == Kind::Hero {
            return Some(point_move::full_spawn(world, entity, picks, data, true));
        }
        if entity.kind != Kind::Minion {
            return structure(world, entity);
        }
        let slot = self.dynamic_slot(entity.id, team)?;
        let native_minion = EntityTemplate::from_raw(entity.type_id)
            .is_some_and(EntityTemplate::is_aral_lane_minion);
        if fresh_wave
            && native_minion
            && (2..=12).contains(&entity.level())
            && entity.hp() == entity.max_hp()
        {
            Some(pristine_minion(entity, slot))
        } else if native_minion {
            lane_snapshot(entity, slot).map(|body| body.encode())
        } else if let Some(skin) =
            crate::modes::scene::spawn_common::summon_skin_for_template(entity.type_id)
                .or_else(|| entity.owner.map(|_| EntitySpawnBody::MINION_SKIN))
        {
            crate::modes::scene::spawn_common::dynamic_entity_spawn(
                slot,
                entity,
                skin,
                FIRST_WAVE_SLOT as u8,
                WAVE_SLOT_END,
                None,
                None,
            )
            .map(|body| body.encode())
        } else {
            let mut body = messages::hero_spawn_body(Some(world), entity, picks, data);
            body.slot = slot;
            Some(body.encode())
        }
    }

    pub(crate) fn dynamic_slot(&mut self, id: u32, team: u8) -> Option<u8> {
        let existing = self
            .slots
            .iter()
            .position(|slot| slot.is_some_and(|old| old.id == id));
        let Some(index) = existing.or_else(|| self.slots.iter().position(Option::is_none)) else {
            if !std::mem::replace(&mut self.reported_full, true) {
                tracing::warn!("ARAL actor slots exhausted; deferring minion declaration");
            }
            return None;
        };
        let actor = self.slots[index].get_or_insert(WaveActor { id, exposed: 0 });
        actor.exposed |= 1 << team;
        Some((FIRST_WAVE_SLOT + index) as u8)
    }
    /// Reuse only after the delayed destroy for every team that saw the actor.
    pub fn destroy_sent(&mut self, id: u32, team: u8) {
        if let Some(slot) = self
            .slots
            .iter_mut()
            .find(|slot| slot.is_some_and(|actor| actor.id == id))
            && let Some(actor) = slot.as_mut()
        {
            actor.exposed &= !(1 << team);
            if actor.exposed == 0 {
                *slot = None;
            }
        }
    }
}

fn pristine_minion(entity: ActorView<'_>, slot: u8) -> Message {
    let mut body = base(entity, EntitySpawnBody::MINION_SKIN, slot);
    body.position = [entity.position().x, 0.0, entity.position().y];
    body.forward = [0.0, 0.0, 1.0];
    body.visibility_mask[1 + usize::from(entity.team)] = EntitySpawnBody::VISIBILITY_PRISTINE_MASK;
    body.set_stat_mask(EntityStatMask::Pristine);
    body.level = entity.level();
    body.lane_index = entity.team;
    body.encode()
}

/// Internal lane controller namespace. Destroying the minion releases its
/// compact instance for reuse after the wire grace period.
const MINION_STATS_INSTANCE_BASE: u32 = 0x50_0000;

/// Stat rows the controller raises by one on their multiplier layer.
const MINION_STATS_MULTIPLIER_INDICES: [u8; 2] = [21, 20];
const MINION_STATS_MULTIPLIER_LAYER: u8 = 2;

/// The rest of a lane minion's birth. All 328 recorded births (templates 287,
/// 288 and 289) follow their pristine 03F2 directly with this controller. A
/// full-state declaration already carries the resulting stats, so it gets none.
pub(crate) fn append_minion_birth(unit: ActorView<'_>, declaration: usize, out: &mut crate::Batch) {
    let Ok(spawn) = EntitySpawnBody::read_body(&out[declaration].body) else {
        return;
    };
    if spawn.stat_mask() != EntityStatMask::Pristine
        || !EntityTemplate::from_raw(unit.type_id).is_some_and(EntityTemplate::is_aral_lane_minion)
    {
        return;
    }
    let actor = spawn.actor;
    let instance = MINION_STATS_INSTANCE_BASE + unit.id;
    let modifier = |index, layer, value| {
        AttributeChange::buff_modifier(actor, instance, index, layer, value).message()
    };
    out.push(
        BuffApplication {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                instance,
                definition: BuffDefinition::AralMinionStats.as_raw(),
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .expect("ARAL lane controller"),
    );
    let [x, _, z] = spawn.position;
    out.push(Message::position(wire_id(unit.id), x, z));
    out.extend(
        MINION_STATS_MULTIPLIER_INDICES
            .map(|index| modifier(index, MINION_STATS_MULTIPLIER_LAYER, 1.0)),
    );
    out.push(modifier(
        AttributeChange::MOVE_SPEED_INDEX,
        AttributeChange::FLAT_LAYER,
        halcyon_sim::aral_lane_move_bonus(spawn.level),
    ));
}

/// Established visibility deltas for a newly declared, pristine ARAL wave actor.
/// The opposing index varies even for identical declarations.
#[derive(Clone, Copy)]
pub(crate) struct InitialVisibility {
    actor: u32,
    team: u8,
    changed: u8,
}

impl InitialVisibility {
    pub(crate) fn read(declaration: &Message) -> Option<Self> {
        if !declaration.is(crate::Opcode::EntitySpawn) {
            return None;
        }
        let spawn = EntitySpawnBody::read_body(&declaration.body).ok()?;
        if spawn.stat_mask() != EntityStatMask::Pristine || !is_recordable(&spawn) {
            return None;
        }
        let actor = spawn.actor;
        let team = spawn.team_index;
        let mut changed = 0;
        for index in 0..8u8 {
            if index == 3 - team {
                continue;
            }
            let i = usize::from(index);
            let mask = if index == team {
                EntitySpawnBody::VISIBILITY_ACTIVE_MASK
            } else {
                0
            };
            if [
                spawn.visibility_required[i],
                spawn.visibility_mask[i],
                spawn.visibility_aux[i],
            ] != [1, mask, 0]
            {
                changed |= 1 << index;
            }
        }
        (changed != 0).then_some(Self {
            actor,
            team,
            changed,
        })
    }
    pub(crate) fn rows(self) -> impl Iterator<Item = Message> {
        (0..8)
            .filter(move |&index| self.changed & (1 << index) != 0)
            .map(move |index| {
                let mask = if index == self.team {
                    EntitySpawnBody::VISIBILITY_ACTIVE_MASK
                } else {
                    0
                };
                Message::actor_visibility(self.actor, index, 1, [mask, 0])
            })
    }
}

pub(crate) fn recordable(body: &[u8]) -> bool {
    EntitySpawnBody::read_body(body)
        .ok()
        .is_some_and(|spawn| is_recordable(&spawn))
}

fn is_recordable(spawn: &EntitySpawnBody) -> bool {
    if spawn.word112 != u32::MAX {
        return false;
    }
    let Some(template) = u16::try_from(spawn.template)
        .ok()
        .and_then(EntityTemplate::from_raw)
    else {
        return false;
    };
    if matches!(
        template,
        EntityTemplate::VisionBeacon | EntityTemplate::NeutralJungleMinionStore
    ) {
        return scenery_body(spawn.slot).is_some_and(|scenery| spawn.bit_eq(&scenery));
    }
    let life = spawn.life_state();
    match (
        template,
        [
            spawn.slot,
            spawn.flag117,
            spawn.level,
            spawn.lane_index,
            spawn.team_index,
        ],
    ) {
        (EntityTemplate::VainCrystalHome3v3, [1, 0, 1, 255, 1])
        | (EntityTemplate::VainCrystalAway3v3, [9, 0, 1, 255, 2])
        | (EntityTemplate::Turret, [5..=7, 0, 1, 255, 1] | [13..=15, 0, 1, 255, 2])
        | (EntityTemplate::VainTurret, [3..=4, 0, 1, 255, 1] | [11..=12, 0, 1, 255, 2]) => {
            let destroyed = life == EntityLifeState::Dead
                && matches!(
                    template,
                    EntityTemplate::Turret | EntityTemplate::VainTurret
                )
                && spawn.hp == 0.0
                && spawn.max_hp.is_finite()
                && spawn.max_hp > 0.0;
            (life == EntityLifeState::Alive || destroyed)
                && spawn.skin == EntitySpawnBody::STRUCTURE_SKIN
                && spawn.actor == 2000 + u32::from(spawn.slot)
        }
        // ARAL uses lane = team - 1 on both pristine births and late
        // declarations. In particular, a running team-two unit still
        // occupies lane 1, outside the three-lane recorder's 3..=5.
        (kind, [22..=199, _, 2..=12, 0, 1] | [22..=199, _, 2..=12, 1, 2])
            if kind.is_aral_lane_minion() =>
        {
            life == EntityLifeState::Alive
                && spawn.skin == EntitySpawnBody::MINION_SKIN
                && spawn.reserved_44 == [0; 8]
                && spawn.reserved_56 == [0; 8]
                && spawn.reserved_68 == [0; 16]
                && match spawn.stat_mask() {
                    EntityStatMask::Pristine => [
                        spawn.hp,
                        spawn.max_hp,
                        spawn.move_speed(),
                        spawn.attack_speed(),
                        spawn.stat_level(),
                    ]
                    .iter()
                    .all(|v| v.to_bits() == 0),
                    EntityStatMask::Full => {
                        spawn.hp > 0.
                            && spawn.hp <= spawn.max_hp
                            && spawn.max_hp.is_finite()
                            && spawn.stat_level() == f32::from(spawn.level)
                            && spawn.move_speed().is_finite()
                            && spawn.move_speed() > 0.
                            && spawn.attack_speed().is_finite()
                            && spawn.attack_speed() > 0.
                    }
                    EntityStatMask::Unknown(_) => false,
                }
        }
        _ => false,
    }
}

fn sane(world: &World, entity: ActorView<'_>) -> bool {
    (1..=u32::from(u16::MAX) - 1500).contains(&entity.id)
        && entity.team < 2
        && entity.position().x.is_finite()
        && entity.position().y.is_finite()
        && entity.hp().is_finite()
        && entity.max_hp().is_finite()
        && entity.max_hp() > 0.0
        && entity.hp() >= 0.0
        // A high-rank Alpha can have a larger reboot body than her normal
        // health pool. Both the roster and a late AOI declaration need it.
        && (entity.hp() <= entity.max_hp()
            || (entity.kind == Kind::Hero
                && entity.type_id == EntityTemplate::Alpha.as_raw()
                && matches!(world.alpha_reboot_timer(entity.id),
                    Some(halcyon_sim::AlphaRebootTimer::Rebooting { .. }))
                && world.actor_alt_hp(entity.id).is_some_and(|(_, cap)| entity.hp() <= cap)))
}

fn base(entity: ActorView<'_>, skin: u32, slot: u8) -> EntitySpawnBody {
    EntitySpawnBody {
        template: u32::from(entity.type_id),
        skin,
        actor: u32::from(wire_id(entity.id)),
        word112: u32::MAX,
        slot,
        team_index: entity.team + 1,
        ..Default::default()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn fixed_scenery_encodes_only_the_observed_profiles() {
        let messages: Vec<_> = scenery().collect();
        assert_eq!(messages.len(), 4);
        for (message, (slot, template, position, hp)) in messages.into_iter().zip([
            (0, 314u32, [-88.5_f32, 0.89, 2.0], 868.0_f32),
            (2, 298, [-76.12, 0.0, 19.9], 9999.0),
            (8, 314, [88.565, 1.8, 0.51], 868.0),
            (10, 298, [76.12, 0.1, 19.9], 9999.0),
        ]) {
            let mut b = message.body;
            assert_eq!(message.opcode, crate::wire_opcode::EntitySpawn);
            assert!(recordable(&b));
            assert_eq!(b[..4], template.to_be_bytes());
            assert_eq!(b[8..12], (2000 + u32::from(slot)).to_be_bytes());
            assert_eq!(
                b[12..24],
                position
                    .into_iter()
                    .flat_map(f32::to_be_bytes)
                    .collect::<Vec<_>>()
            );
            assert_eq!(b[36..40], hp.to_be_bytes());
            assert_eq!(b[40..44], hp.to_be_bytes());
            assert_eq!(b[116..122], [slot, 0, 0, 1, 255, slot / 8 + 1]);
            b[11] ^= 1;
            assert!(!recordable(&b));
        }
    }

    /// The six consecutive messages of one official lane birth.
    pub(crate) fn assert_minion_birth(sequence: &[Message], level: u8) {
        let spawn = EntitySpawnBody::read_body(&sequence[0].body).unwrap();
        assert_eq!(spawn.stat_mask(), EntityStatMask::Pristine);
        assert_eq!((spawn.level, spawn.position[1]), (level, 0.0));
        let Ok(halcyon_protocol::Fields::BuffApplication(buff)) = sequence[1].fields() else {
            panic!("a lane birth continues with its controller");
        };
        assert_eq!(
            (
                buff.prefix.target,
                buff.prefix.source,
                buff.prefix.duration_bits,
                buff.prefix.definition,
            ),
            (spawn.actor, spawn.actor, 0xBC00, 124)
        );
        assert!(sequence[2].is(crate::Opcode::MoveToCorrection));
        assert_eq!(sequence[2].body[..4], sequence[0].body[8..12], "actor");
        assert_eq!(sequence[2].body[4..8], sequence[0].body[12..16], "x bits");
        assert_eq!(sequence[2].body[8..12], sequence[0].body[20..24], "z bits");
        assert_eq!(
            u32::from(wire_id(buff.prefix.instance - MINION_STATS_INSTANCE_BASE)),
            spawn.actor
        );
        for (message, (value, index, layer)) in
            sequence[3..6]
                .iter()
                .zip([(1.0, 21, 2), (1.0, 20, 2), (0.1 * f32::from(level), 18, 1)])
        {
            assert_eq!(
                AttributeChange::read(message).unwrap(),
                AttributeChange {
                    actor: spawn.actor,
                    source: buff.prefix.instance,
                    value,
                    index,
                    layer,
                    set_mode: 0,
                }
            );
        }
    }

    #[test]
    fn pristine_births_carry_the_lane_controller_once() {
        let mut world = World::new(1, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[]).unwrap();
        world.use_aral_lane().unwrap();
        let mut slots = WaveSlots::default();
        let mut born = std::collections::BTreeMap::new();
        while born.len() < 3 && world.tick < 30 * halcyon_sim::TICK_HZ {
            world.step();
            for index in 0..world.entities.len() {
                let unit = world.entities.view(index);
                if unit.kind != Kind::Minion || born.contains_key(&unit.type_id) {
                    continue;
                }
                for level in [2, 3] {
                    world.entities.set_level(index, level);
                    let unit = world.entities.view(index);
                    let declaration = slots.declaration(&world, unit, &[], None, 0, true).unwrap();
                    let mut out = vec![Message::position(1, 0., 0.)];
                    fold_blitz::append_unit_declaration(&world, unit, declaration, true, &mut out);
                    assert_eq!(out.len(), 7);
                    assert_minion_birth(&out[1..], level);
                }
                // A reconnecting seat gets the current state, speed included.
                let unit = world.entities.view(index);
                let snapshot = slots
                    .declaration(&world, unit, &[], None, 0, false)
                    .unwrap();
                let mut late = Vec::new();
                fold_blitz::append_unit_declaration(&world, unit, snapshot, false, &mut late);
                assert_eq!(late.len(), 1);
                born.insert(world.entities[index].type_id, ());
            }
        }
        assert!(born.keys().copied().eq([287, 288, 289]));
    }

    #[test]
    fn pristine_wave_uses_compact_and_damaged_snapshot_keeps_the_same_slot() {
        let mut world = World::new(1, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[]).unwrap();
        world.use_aral_lane().unwrap();
        for _ in 0..15 * halcyon_sim::TICK_HZ {
            world.step();
        }
        let mut wave = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Minion);
        let first_idx = wave.next().unwrap().0;
        let second_idx = wave.next().unwrap().0;
        let first = world.entities.view(first_idx);
        let second = world.entities.view(second_idx);
        assert_eq!(first.type_id, 289);
        assert_eq!(second.type_id, 289);
        let mut slots = WaveSlots::default();
        for entity in [first, second] {
            let fresh = slots
                .declaration(&world, entity, &[], None, 0, true)
                .unwrap();
            assert_eq!(fresh.opcode, crate::wire_opcode::EntitySpawn);
            assert!(recordable(&fresh.body));
            let team = fresh.body[121];
            let mut prefilled = fresh.clone();
            prefilled.body[88 + 6] = 1;
            let rows: Vec<_> = InitialVisibility::read(&prefilled)
                .unwrap()
                .rows()
                .collect();
            assert_eq!(rows.len(), 6);
            assert!(rows.iter().all(|m| m.body[4] != 6 && m.body[4] != 3 - team));
            assert!(rows.iter().any(|m| m.body[4..8] == [team, 1, 15, 0]));

            let mut wide_template = fresh.body.clone();
            wide_template[0] = 1;
            assert!(!recordable(&wide_template));
            let mut malformed = fresh.body.clone();
            malformed[120] ^= 1;
            assert!(!recordable(&malformed));
            assert_eq!(fresh.body[116], 22 + entity.team);
            assert_eq!(fresh.body[117], 1);
            assert_eq!(fresh.body[119], 2);
            assert_eq!(fresh.body[120], entity.team);
            assert_eq!(fresh.body[12..16], entity.position().x.to_be_bytes());
            assert_eq!(fresh.body[20..24], entity.position().y.to_be_bytes());

            let mut running = lane_snapshot(entity, 22 + entity.team).unwrap();
            assert_eq!(running.stat_mask(), EntityStatMask::Full);
            assert!(recordable(&running.encode().body));
            running.lane_index ^= 1;
            assert!(!recordable(&running.encode().body));
            running.lane_index ^= 1;
            running.hp = running.max_hp + 1.;
            assert!(!recordable(&running.encode().body));
        }
        let first_id = first.id;
        world
            .entities
            .set_hp(first_idx, world.entities.hp(first_idx) - 14.0);
        let damaged = world.entities.view(first_idx);
        let restored = slots
            .declaration(&world, damaged, &[], None, 1, false)
            .unwrap();
        assert_eq!(restored.opcode, crate::wire_opcode::EntitySpawn);
        assert!(InitialVisibility::read(&restored).is_none());
        let restored_body = EntitySpawnBody::read_body(&restored.body).unwrap();
        assert!(recordable(&restored.body));
        assert_eq!(restored_body.slot, 22);
        assert_eq!(restored_body.hp, damaged.hp());
        assert_eq!(restored_body.max_hp, damaged.max_hp());
        assert_eq!(restored_body.level, damaged.level());

        let type_id = world.entities[first_idx].type_id;
        world.entities[first_idx].type_id = u16::MAX;
        let custom = world.entities.view(first_idx);
        let custom_actor = slots
            .declaration(&world, custom, &[], None, 0, true)
            .unwrap();
        assert!(custom_actor.is(crate::Opcode::HeroSpawn));
        assert_eq!(&custom_actor.body[2..4], &custom.type_id.to_be_bytes());
        slots.destroy_sent(first_id, 0);
        world.entities[first_idx].type_id = type_id;
        world.entities[first_idx].id += 100;
        world
            .entities
            .set_hp(first_idx, world.entities.max_hp(first_idx));
        let before_other_team = slots
            .declaration(&world, world.entities.view(first_idx), &[], None, 0, true)
            .unwrap();
        assert_eq!(before_other_team.body[116], 24);
        slots.destroy_sent(first_id, 1);
        world.entities[first_idx].id += 1;
        let after_both_teams = slots
            .declaration(&world, world.entities.view(first_idx), &[], None, 0, true)
            .unwrap();
        assert_eq!(after_both_teams.body[116], 22);
    }

    #[test]
    fn exhausted_wave_slots_never_reach_the_child_slots() {
        use crate::replication::slots::actor_slots::CHILD_SLOT_RANGE;
        let mut slots = WaveSlots::default();
        let issued: Vec<_> = (0..u32::from(u8::MAX))
            .map_while(|id| slots.dynamic_slot(10_000 + id, 0))
            .collect();
        assert_eq!(issued.len(), WAVE_SLOTS);
        assert!(issued.iter().all(|slot| !CHILD_SLOT_RANGE.contains(slot)));
    }
}
