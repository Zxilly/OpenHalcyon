//! Standard Blitz declares the six heroes once and continues to address
//! their counters while they are in fog. A seeker needs the same handles.
use super::{ActiveBuff, Batch, BlitzInventory, Room, messages};
use crate::replication::hero_progress::ATTRIBUTE_MAX_ALT_HP;
use halcyon_protocol::{
    ActorResource, AttributeChange, BuffApplication, BuffDefinition, DestroyEntityBody,
    GrantAbilityBody, HeroDeathState, HeroSpawnBody, ItemStacks, LevelUpBody, Message,
    ModifyAbilityChargesBody, Opcode, ResourceChange,
};
use halcyon_sim::NativeItemStat;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const MAX_HERO_LEVEL: f32 = 12.0;
/// `StatBlock.stat[29]` (`0x1d`) unspent ability upgrade points (`0xc02fa4` / `0xc56aa4`).
const ATTRIBUTE_SKILL_POINTS: u8 = 29;

fn hero_pool_growth(template: u32) -> (f32, f32) {
    static TABLE: OnceLock<BTreeMap<u32, (f32, f32)>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let data = halcyon_data::GameData::builtin();
        data.manifest
            .iter()
            .filter_map(|entry| {
                data.unit(entry.name.trim_matches('*')).map(|unit| {
                    (
                        u32::from(entry.entity_type_id),
                        (unit.hp_per_level, unit.energy_per_level),
                    )
                })
            })
            .collect()
    });
    table.get(&template).copied().unwrap_or((0.0, 0.0))
}

fn apply_pool_attribute(body: &mut HeroSpawnBody, change: AttributeChange) {
    let slot = if change.index == NativeItemStat::Health.wire_index() {
        match change.layer {
            0 => &mut body.max_hp,
            1 => &mut body.max_hp_bonus,
            2 => &mut body.max_hp_pct,
            _ => return,
        }
    } else if change.index == NativeItemStat::Energy.wire_index() {
        match change.layer {
            0 => &mut body.max_energy,
            1 => &mut body.max_energy_bonus,
            2 => &mut body.max_energy_pct,
            _ => return,
        }
    } else if change.index == ATTRIBUTE_MAX_ALT_HP {
        match change.layer {
            0 => &mut body.max_alt_hp,
            1 => &mut body.max_alt_hp_bonus,
            2 => &mut body.max_alt_hp_pct,
            _ => return,
        }
    } else if change.index == AttributeChange::MAX_ALT_ENERGY_INDEX {
        match change.layer {
            0 => &mut body.max_alt_energy,
            1 => &mut body.max_alt_energy_bonus,
            2 => &mut body.max_alt_energy_pct,
            _ => return,
        }
    } else if change.index == ATTRIBUTE_SKILL_POINTS {
        body.skill_points = if change.set_mode != 0 {
            change.value.max(0.0)
        } else {
            (body.skill_points + change.value).max(0.0)
        };
        return;
    } else {
        return;
    };
    if change.set_mode != 0 {
        *slot = change.value;
    } else {
        *slot += change.value;
    }
}

fn apply_pool_resource(body: &mut HeroSpawnBody, change: ResourceChange) {
    let (slot, cap) = match change.resource() {
        ActorResource::AlternateHp => (
            &mut body.alt_hp,
            ((body.max_alt_hp + body.max_alt_hp_bonus) * (1.0 + body.max_alt_hp_pct)).max(0.0),
        ),
        ActorResource::SecondaryResource => (
            &mut body.alt_energy,
            ((body.max_alt_energy + body.max_alt_energy_bonus) * (1.0 + body.max_alt_energy_pct))
                .max(0.0),
        ),
        _ => return,
    };
    *slot = if change.set_mode != 0 {
        change.value.max(0.0)
    } else {
        (*slot + change.value).max(0.0)
    };
    if cap > 0.0 {
        *slot = slot.min(cap);
    }
}

fn ability_index(body: &HeroSpawnBody, selector: u32) -> Option<usize> {
    let count = (body.ability_count as usize).min(body.ability_slots.len());
    body.ability_slots[..count]
        .iter()
        .position(|&slot| slot == selector)
}

/// Mirror `0x043A GrantAbility` (`0xc02fa4` -> `0xc5134c`) on an observed Blitz hero declaration.
fn apply_grant_ability(body: &mut HeroSpawnBody, operand: u32) {
    if body.skill_points <= 0.0 {
        return;
    }
    let Some(slot_index) = ability_index(body, operand) else {
        return;
    };
    let next_rank = body.ability_levels[slot_index] + 1;
    let is_ultimate = slot_index == 2
        && body.template != u32::from(halcyon_data::EntityTemplate::Malene.as_raw());
    let required = if is_ultimate {
        match next_rank {
            1 => Some(6),
            2 => Some(9),
            3 => Some(12),
            _ => None,
        }
    } else {
        match next_rank {
            1 => Some(1),
            2 => Some(2),
            3 => Some(4),
            4 => Some(6),
            5 => Some(8),
            _ => None,
        }
    };
    if required.is_some_and(|level| body.level >= level as f32) {
        body.ability_levels[slot_index] = next_rank;
        body.skill_points = (body.skill_points - 1.0).max(0.0);
    }
}

/// Keep full declarations only for this recorder. Unlike the per-chunk
/// inventory, these originate in a real scene, never in a seek prefix.
#[derive(Default)]
pub(crate) struct Recording {
    pub(crate) inventory: BlitzInventory,
    declarations: BTreeMap<u32, HeroSpawnBody>,
}

impl Recording {
    pub(crate) fn begin_scene(&mut self, batch: &[Message]) {
        self.declarations.clear();
        self.observe(batch);
    }

    pub(crate) fn observe(&mut self, batch: &[Message]) {
        for row in batch {
            match row.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    if let Ok(body) = HeroSpawnBody::read_unpadded_or_padded(&row.body) {
                        self.declarations.retain(|_, old| old.slot != body.slot);
                        self.declarations.insert(body.actor, body);
                    }
                }
                Some(Opcode::DestroyEntity) => {
                    if let Ok(body) = DestroyEntityBody::read_exact_or_padded(&row.body) {
                        self.declarations.remove(&body.actor);
                    }
                }
                Some(Opcode::ModifyActorAttribute) => {
                    if let Some(change) = AttributeChange::read(row)
                        && let Some(body) = self.declarations.get_mut(&change.actor)
                    {
                        apply_pool_attribute(body, change);
                    }
                }
                Some(Opcode::ModifyActorResource) => {
                    if let Some(change) = ResourceChange::read(row)
                        && let Some(body) = self.declarations.get_mut(&change.actor)
                    {
                        apply_pool_resource(body, change);
                    }
                }
                Some(Opcode::LevelUp) => {
                    if let Ok(level) = LevelUpBody::read_exact_or_padded(&row.body)
                        && level.operand > 0
                        && let Some(body) = self.declarations.get_mut(&level.actor)
                    {
                        let gained = (level.operand as f32)
                            .min(MAX_HERO_LEVEL - body.level)
                            .max(0.0);
                        body.level += gained;
                        body.skill_points += gained;
                        let (hp_per_level, energy_per_level) = hero_pool_growth(body.template);
                        body.max_hp += hp_per_level * gained;
                        body.max_energy += energy_per_level * gained;
                    }
                }
                Some(Opcode::GrantAbility) => {
                    if let Ok(grant) = GrantAbilityBody::read_exact_or_padded(&row.body)
                        && let Some(body) = self.declarations.get_mut(&grant.actor)
                    {
                        apply_grant_ability(body, grant.operand);
                    }
                }
                Some(Opcode::ModifyAbilityCharges) => {
                    // 0xc53bfc indexes the native selector, not the 03F3 array.
                    // Only carry counts this seat actually received into fog.
                    if let Ok(change) = ModifyAbilityChargesBody::read_exact_or_padded(&row.body)
                        && let Some(body) = self.declarations.get_mut(&change.owner)
                        && let Some(index) = ability_index(body, change.ability_slot)
                    {
                        let count = &mut body.ability_cooldown_flags[index];
                        let next = if change.mode == 0 {
                            u32::from(*count).saturating_add_signed(change.operand as i32)
                        } else {
                            change.operand
                        };
                        *count = u8::try_from(next).unwrap_or(u8::MAX);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn append(
        &self,
        masked: &[Masked],
        deltas: &[Message],
        out: &mut Batch,
    ) -> BTreeSet<u32> {
        let mut declared = BTreeSet::new();
        for last in masked {
            let Some(spawn) = self.declarations.get(&last.actor) else {
                continue;
            };
            if (spawn.slot, spawn.team, spawn.template, spawn.skin)
                != (last.slot, last.team, last.template, last.skin)
                || deltas.iter().any(|m| {
                    m.is(Opcode::HeroSpawn)
                        && HeroSpawnBody::read_unpadded_or_padded(&m.body)
                            .is_ok_and(|new| new.actor == last.actor || new.slot == last.slot)
                })
            {
                continue;
            }
            out.push(last.restore(spawn).encode());
            out.extend_from_slice(&last.ammo);
            declared.insert(last.actor);
        }
        declared
    }
}

/// A boundary is captured before the next tick and may be rendered much
/// later. Retain only fields witnessed by the same seat at that boundary.
pub(super) struct Masked {
    actor: u32,
    slot: u8,
    team: u32,
    template: u32,
    skin: u32,
    position: [f32; 3],
    hp: f32,
    death: HeroDeathState,
    respawn_seconds: f32,
    barrier: f32,
    fortified_health: f32,
    speed: [f32; 3],
    inventory: ItemStacks,
    ammo: Batch,
}

impl Masked {
    pub(super) fn capture(room: &Room, seat: usize, index: usize, slot: u8) -> Option<Self> {
        let entity = room.world.entities.view(index);
        let view = &room.scene_views[seat];
        let sent = view.mirror.get(entity.id)?;
        let hero = sent.hero.as_ref()?;
        if !view.registered(entity.id, slot)
            || sent.slot != slot
            || room.hero_slot(&entity) != Some(slot)
            || hero.template != u32::from(entity.type_id)
            || hero.team != u32::from(entity.team) + 1
        {
            return None;
        }
        let mut ammo = Batch::new();
        if entity.type_id == halcyon_data::EntityTemplate::Caine.as_raw()
            && let Some(i) = crate::replication::slots::tower_aggro::hero_index(entity.id)
        {
            // Use the same observed clip as a masked ARAL seek. The other
            // snapshot records contain current, potentially private data.
            messages::append_hero_snapshot_for(
                &mut ammo,
                &room.world,
                entity,
                messages::HeroSnapshot::MaskedAralRecording(view.caine_ammo[i]),
            );
            ammo.retain(|m| {
                matches!(m.fields(), Ok(halcyon_protocol::Fields::BuffApplication(b))
                if matches!(BuffDefinition::from_raw(b.prefix.definition),
                    Some(BuffDefinition::CaineAmmoPerk | BuffDefinition::CaineAmmoPerkTalent)))
            });
        }
        Some(Self {
            ammo,
            actor: u32::from(messages::wire_id(entity.id)),
            slot,
            team: hero.team,
            template: hero.template,
            skin: hero.skin,
            position: hero.position,
            hp: sent.last_known_hp,
            death: hero.death,
            respawn_seconds: if hero.death == HeroDeathState::Alive {
                -1.0
            } else {
                room.world.respawn_seconds(entity.id).unwrap_or(0.0)
            },
            barrier: sent.shields.barrier,
            fortified_health: sent.shields.fortified_health,
            speed: [
                sent.move_speed_base,
                sent.move_speed_flat,
                sent.move_speed_pct,
            ],
            inventory: sent.inventory_instances.clone(),
        })
    }

    fn restore(&self, declaration: &HeroSpawnBody) -> HeroSpawnBody {
        let mut body = declaration.clone();
        body.set_team_visibility();
        body.position = self.position;
        body.death_state = self.death;
        body.respawn_seconds = self.respawn_seconds;
        if self.death != HeroDeathState::Alive {
            body.hp = 0.;
        } else if self.hp > 0. {
            body.hp = self.hp;
        }
        body.barrier = self.barrier;
        body.max_barrier = self.barrier;
        body.fortified_health = self.fortified_health;
        [body.move_speed, body.move_speed_bonus, body.move_speed_pct] = self.speed;
        body.item_ids.fill(0);
        body.item_handles.fill(0);
        body.item_stacks.fill(0);
        body.item_charges.fill(0);
        body.item_cooldowns.fill(0.);
        let count = self.inventory.len().min(body.item_ids.len());
        body.item_count = count as u32;
        for (i, (&handle, item)) in self.inventory.iter().take(count).enumerate() {
            body.item_ids[i] = item.template;
            body.item_handles[i] = handle;
            body.item_stacks[i] = item.count;
        }
        body
    }
}

/// The declaration permits restoring self counters, never visibility,
/// live cooldowns, paths, or effects from another actor.
pub(super) fn observed_controller(buff: &ActiveBuff) -> bool {
    buff.prefix.target == buff.prefix.source
        && buff.prefix.duration_bits == BuffApplication::INFINITE_DURATION_BITS
        && buff.end.is_none()
        && matches!(
            BuffDefinition::from_raw(buff.prefix.definition),
            Some(
                BuffDefinition::FlatSpeedBoost
                    | BuffDefinition::BaptistePerkSoulStacks
                    | BuffDefinition::AmaelEmpowerMeter
                    | BuffDefinition::ViolaHarmonyNotes
                    | BuffDefinition::ViolaDiscordNotes
                    | BuffDefinition::GlaiveAbilityPerkBloodsong
            )
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::fixtures::bytes;
    use crate::protocol_invariants_tests::confirm_seeded_solo_room;
    use crate::transport::recording::keyframe::{Effects, Snapshot};
    use halcyon_protocol::{Fields, ItemStack};
    use halcyon_sim::TICK_HZ;

    fn hero(batch: &[Message], actor: u32) -> Option<HeroSpawnBody> {
        batch.iter().find_map(|m| {
            m.is(Opcode::HeroSpawn)
                .then(|| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
                .filter(|body| body.actor == actor)
        })
    }

    #[tokio::test]
    async fn hidden_blitz_walks_advance_on_sent_corners_but_ignore_an_unpublished_teleport() {
        use halcyon_protocol::MoveToBody;
        use halcyon_sim::Position;
        let (_rooms, _, shared, mut rx, opening) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Lyra", "Sayoc", "Silvernail", "Magnus", "Kinetic", "Lance"]),
            None,
            Some(20261124),
        );
        let mut room = shared.lock().unwrap();
        room.world.entities[0].bot = true;
        let mut recording = Recording::default();
        recording.begin_scene(&opening);
        let mut sent = BTreeMap::new();
        // The first march starts at 15 seconds. At the 20s boundary
        // these heroes have left their pads and remain under fog.
        for _ in 1..20 * TICK_HZ {
            room.tick();
            while let Ok(delivery) = rx.try_recv() {
                let batch = delivery.into_records();
                recording.observe(&batch);
                for row in batch.iter().filter(|m| m.is(Opcode::MoveTo)) {
                    let route = MoveToBody::read_body(&row.body).unwrap();
                    sent.insert(route.selector, (route.x, route.y));
                }
            }
        }
        let (index, actor, walked) = (0..6)
            .find_map(|index| {
                let wire = u32::from(messages::wire_id(room.world.entities[index].id));
                let slot = recording.declarations[&wire].slot;
                let (point, _) = room.world.entities.movement_step(index, room.world.tick)?;
                let walked = room
                    .world
                    .entities
                    .walked_position(index, room.world.tick)?;
                (!room.world.visible_index(0, index)
                    && sent.get(&slot) == Some(&(point.x, point.y)))
                .then_some((index, wire, walked))
            })
            .expect("published hidden movement");
        let restore = |room: &Room| {
            let snapshot = Snapshot::capture(room, 0, 20 * TICK_HZ);
            let out = snapshot.render_recorded(&Effects::default(), &[], Some(&recording));
            hero(&out, actor).unwrap()
        };
        let hidden = restore(&room);
        assert_eq!(hidden.visibility_mask[1], 0);
        assert_ne!(hidden.position, recording.declarations[&actor].position);
        assert_eq!(
            [hidden.position[0], hidden.position[2]],
            [walked.x, walked.y]
        );
        room.world
            .entities
            .set_position(index, Position { x: 90., y: 1. });
        assert_eq!(restore(&room).position, hidden.position);
    }

    #[tokio::test]
    async fn seek_restores_only_the_registered_seats_last_declaration_and_observed_counters() {
        let (_rooms, _, shared, _rx, opening) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Adagio", "Leo", "Caine", "Baptiste", "Shin", "Ardan"]),
            None,
            Some(20261131),
        );
        let mut room = shared.lock().unwrap();
        let mut recording = Recording::default();
        recording.begin_scene(&opening);
        let enemy = hero(&opening, 1505).unwrap();
        assert!(!room.world.visible_index(0, 5));
        let mut private = room.world.entities.position(5);
        private.x -= 2.;
        room.world.entities.set_position(5, private);
        room.world.entities.set_hp(5, 23.);
        room.world.entities.set_energy(5, 12.);
        let sent = room.scene_views[0].mirror.get_mut(6).unwrap();
        sent.inventory_instances
            .insert(3210, ItemStack::single(493));
        sent.last_known_hp = 111.;
        let snapshot = Snapshot::capture(&room, 0, 80 * TICK_HZ);
        room.scene_views[0].mirror.get_mut(6).unwrap().last_known_hp = 42.;
        assert!(!snapshot.visible.contains(&1505));
        assert!(!snapshot.visible.contains(&1503));
        // 54fefffe 79.5 -> 80.5 and f6feeff5 opening -> 159.65.
        let travel = Message::known(
            Opcode::ApplyBuffCompact,
            bytes("000005e1000005e1bc00004006020015"),
        );
        let meter = Message::known(
            Opcode::ApplyBuffExtended,
            bytes("000005df000005dfbc00003043a703a7000100000000000000000000000000000000"),
        );
        let mut effects = Effects::default();
        effects.observe(
            snapshot.tick - 10,
            &[
                travel.clone(),
                meter.clone(),
                Message::known(
                    Opcode::ApplyBuffCompact,
                    bytes("000005e1000005e14000004006030015"),
                ),
                Message::known(
                    Opcode::ApplyBuffCompact,
                    bytes("000005e1000005dcbc00004006040015"),
                ),
            ],
        );
        let seek = |recording: &Recording, deltas: &[Message]| {
            snapshot.render_recorded(&effects, deltas, Some(recording))
        };
        let restored = seek(&recording, &[]);
        let masked = hero(&restored, 1505).unwrap();
        assert_eq!(masked.position, enemy.position);
        assert_eq!((masked.hp, masked.energy), (111., enemy.energy));
        assert_eq!(masked.visibility_mask[1], 0);
        assert_eq!(
            masked.inventory_stacks().unwrap()[&3210],
            ItemStack::single(493)
        );
        let counters = restored
            .iter()
            .filter(|m| {
                matches!(m.fields(), Ok(Fields::BuffApplication(app))
                if matches!(app.prefix.target, 1503 | 1505))
            })
            .collect::<Vec<_>>();
        assert_eq!(counters, [&meter, &travel]);
        let absent = |batch: Batch| {
            assert!(hero(&batch, 1505).is_none());
            assert!(!batch.contains(&travel));
        };
        absent(seek(&Recording::default(), &[]));
        absent(seek(&recording, &[enemy.encode()]));
        let mut replacement = enemy.clone();
        replacement.template += 1;
        recording.observe(&[replacement.encode()]);
        absent(seek(&recording, &[]));
        replacement.actor += 1;
        recording.begin_scene(&opening);
        recording.observe(&[replacement.encode()]);
        absent(seek(&recording, &[]));
        recording.begin_scene(&opening);
        recording.observe(&[DestroyEntityBody { actor: 1505 }.encode()]);
        absent(seek(&recording, &[]));
        recording.begin_scene(&opening);
        recording.begin_scene(&[]);
        absent(seek(&recording, &[]));
    }

    #[tokio::test]
    async fn masked_blitz_seek_preserves_observed_pool_attributes_and_level_ups() {
        let (_rooms, _, shared, _rx, opening) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Baron", "Churnwalker", "Grace", "Malene", "Reim", "Varya"]),
            None,
            Some(20_261_125),
        );
        let mut room = shared.lock().unwrap();
        let mut recording = Recording::default();
        recording.begin_scene(&opening);
        let actor = 1501;
        let initial = hero(&opening, actor).unwrap();
        assert!(!room.world.visible_index(0, 1));
        let (hp_per_level, energy_per_level) = hero_pool_growth(initial.template);
        assert!(hp_per_level > 0.0);

        // Observe an item HP bonus (+400 flat), an energy bonus (+150 flat), and a level-up
        // delivered on the live stream while the hero stays masked at the checkpoint.
        recording.observe(&[
            AttributeChange {
                actor,
                source: u32::MAX,
                value: 400.0,
                index: NativeItemStat::Health.wire_index(),
                layer: 1,
                set_mode: 0,
            }
            .message(),
            AttributeChange {
                actor,
                source: u32::MAX,
                value: 150.0,
                index: NativeItemStat::Energy.wire_index(),
                layer: 1,
                set_mode: 0,
            }
            .message(),
            LevelUpBody { actor, operand: 1 }.encode_padded(),
        ]);

        // Unobserved private world edits must still not leak into the masked snapshot.
        room.world.entities.set_max_hp(1, 9999.0);
        room.scene_views[0].mirror.get_mut(2).unwrap().last_known_hp =
            initial.max_hp + hp_per_level + 350.0;
        let snapshot = Snapshot::capture(&room, 0, 90 * TICK_HZ);
        assert!(!snapshot.visible.contains(&actor));
        let out = snapshot.render_recorded(&Effects::default(), &[], Some(&recording));
        let masked = hero(&out, actor).unwrap();
        assert_eq!(masked.level, initial.level + 1.0);
        assert!((masked.max_hp - (initial.max_hp + hp_per_level)).abs() < 1e-3);
        assert!((masked.max_hp_bonus - (initial.max_hp_bonus + 400.0)).abs() < 1e-3);
        assert!((masked.max_energy - (initial.max_energy + energy_per_level)).abs() < 1e-3);
        assert!((masked.max_energy_bonus - (initial.max_energy_bonus + 150.0)).abs() < 1e-3);
        assert!(
            ((masked.max_hp + masked.max_hp_bonus) * (1.0 + masked.max_hp_pct)) >= masked.hp,
            "restored masked max_hp must cover observed HP so subsequent 0x041E heals are not clamped"
        );
    }

    #[tokio::test]
    async fn masked_blitz_seek_uses_only_witnessed_mortar_counts() {
        let (_, _, shared, _rx, opening) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Churnwalker", "Baron", "Grace", "Malene", "Reim", "Varya"]),
            None,
            Some(0x5eed_0003),
        );
        let mut room = shared.lock().unwrap();
        let mut recording = Recording::default();
        recording.begin_scene(&opening);
        let actor = 1501;
        assert_eq!(hero(&opening, actor).unwrap().ability_slots, [1, 2, 3]);
        room.world.entities.set_ability_ranks(1, [1, 0, 0]);
        let snapshot = Snapshot::capture(&room, 0, room.world.tick);
        assert!(!snapshot.visible.contains(&actor));
        let counts = |recording: &Recording| {
            let out = snapshot.render_recorded(&Effects::default(), &[], Some(recording));
            hero(&out, actor).unwrap().ability_cooldown_flags
        };
        assert_eq!(counts(&recording), [0; 3]);
        for (mode, operand, expected) in [(1, 2, 2), (0, u32::MAX, 1), (1, 0, 0)] {
            recording.observe(&[ModifyAbilityChargesBody {
                owner: actor,
                ability_slot: 1,
                operand,
                mode,
            }
            .encode_padded()]);
            assert_eq!(counts(&recording), [expected, 0, 0]);
        }
    }

    #[tokio::test]
    async fn masked_blitz_seek_preserves_observed_ability_grants_and_dead_respawn_timer() {
        let (_rooms, _, shared, _rx, opening) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Baron", "Churnwalker", "Grace", "Malene", "Reim", "Varya"]),
            None,
            Some(20_261_126),
        );
        let mut room = shared.lock().unwrap();
        let mut recording = Recording::default();
        recording.begin_scene(&opening);
        let actor = 1501;
        let initial = hero(&opening, actor).unwrap();
        assert!(!room.world.visible_index(0, 1));
        assert_eq!(initial.ability_levels, [0, 0, 0]);
        assert!(initial.skill_points >= 3.0);

        let slot_a = initial.ability_slots[0];
        let slot_c = initial.ability_slots[2];
        recording.observe(&[
            GrantAbilityBody {
                actor,
                operand: slot_a,
            }
            .encode_padded(),
            GrantAbilityBody {
                actor,
                operand: slot_a,
            }
            .encode_padded(),
            GrantAbilityBody {
                actor,
                operand: slot_c,
            }
            .encode_padded(),
        ]);

        // Unobserved world edits must not leak into an alive masked hero.
        let respawn_tick = room.world.tick + 12 * TICK_HZ;
        room.world.entities.set_ability_ranks(1, [5, 5, 3]);
        room.world.entities.set_hp(1, 0.0);
        room.world.entities.set_respawn(1, respawn_tick);
        let alive_snap = Snapshot::capture(&room, 0, 90 * TICK_HZ);
        assert!(!alive_snap.visible.contains(&actor));
        let alive_out = alive_snap.render_recorded(&Effects::default(), &[], Some(&recording));
        let alive_masked = hero(&alive_out, actor).unwrap();
        assert_eq!(alive_masked.ability_levels, [2, 0, 1]);
        assert_eq!(alive_masked.skill_points, initial.skill_points - 3.0);
        assert_eq!(alive_masked.death_state, HeroDeathState::Alive);
        assert_eq!(alive_masked.respawn_seconds, -1.0);

        // Once this seat observes death (0x0430 + public 0x0433), the dead masked keyframe
        // preserves both observed ability ranks and the remaining respawn countdown.
        let sent = room.scene_views[0].mirror.get_mut(2).unwrap();
        sent.hero.as_mut().unwrap().death = HeroDeathState::Dead;
        let dead_snap = Snapshot::capture(&room, 0, 90 * TICK_HZ);
        assert!(!dead_snap.visible.contains(&actor));
        let dead_out = dead_snap.render_recorded(&Effects::default(), &[], Some(&recording));
        let dead_masked = hero(&dead_out, actor).unwrap();
        assert_eq!(dead_masked.ability_levels, [2, 0, 1]);
        assert_eq!(dead_masked.death_state, HeroDeathState::Dead);
        assert_eq!(dead_masked.hp, 0.0);
        assert!((dead_masked.respawn_seconds - 12.0).abs() < 1e-3);
    }

    #[tokio::test]
    async fn masked_blitz_seek_preserves_observed_alpha_reboot_pool_and_secondary_energy_growth() {
        let (_rooms, _, shared, _rx, opening) = confirm_seeded_solo_room(
            "blitz_bots_solo",
            Some(["Ozo", "Alpha", "Karas", "Blackfeather", "Viola", "Vox"]),
            None,
            Some(20_261_163),
        );
        let mut room = shared.lock().unwrap();
        let mut recording = Recording::default();
        recording.begin_scene(&opening);
        let alpha_actor = 1501;
        let bf_actor = 1503;
        let alpha_initial = hero(&opening, alpha_actor).unwrap();
        let bf_initial = hero(&opening, bf_actor).unwrap();
        assert!(!room.world.visible_index(0, 1));
        assert!(!room.world.visible_index(0, 3));
        assert!(alpha_initial.max_alt_hp > 2000.0);

        let reboot_growth = 181.818_18_f32;
        let new_reboot_cap = alpha_initial.max_alt_hp + reboot_growth * 3.0;
        recording.observe(&[
            LevelUpBody {
                actor: alpha_actor,
                operand: 3,
            }
            .encode_padded(),
            AttributeChange {
                actor: alpha_actor,
                source: u32::MAX,
                value: reboot_growth,
                index: ATTRIBUTE_MAX_ALT_HP,
                layer: 0,
                set_mode: 0,
            }
            .message(),
            AttributeChange {
                actor: alpha_actor,
                source: u32::MAX,
                value: reboot_growth,
                index: ATTRIBUTE_MAX_ALT_HP,
                layer: 0,
                set_mode: 0,
            }
            .message(),
            AttributeChange {
                actor: alpha_actor,
                source: u32::MAX,
                value: reboot_growth,
                index: ATTRIBUTE_MAX_ALT_HP,
                layer: 0,
                set_mode: 0,
            }
            .message(),
            ResourceChange {
                actor: alpha_actor,
                value: new_reboot_cap,
                index: ActorResource::AlternateHp.raw(),
                set_mode: 1,
                flags: [1, 0],
            }
            .message(),
            AttributeChange {
                actor: bf_actor,
                source: u32::MAX,
                value: 25.0,
                index: AttributeChange::MAX_ALT_ENERGY_INDEX,
                layer: 1,
                set_mode: 0,
            }
            .message(),
            ResourceChange {
                actor: bf_actor,
                value: 75.0,
                index: ActorResource::SecondaryResource.raw(),
                set_mode: 1,
                flags: [1, 0],
            }
            .message(),
        ]);

        // Unobserved world edits must not leak into masked seek snapshots.
        room.world.entities.set_max_hp(1, 9999.0);
        let snapshot = Snapshot::capture(&room, 0, 90 * TICK_HZ);
        assert!(!snapshot.visible.contains(&alpha_actor));
        assert!(!snapshot.visible.contains(&bf_actor));
        let out = snapshot.render_recorded(&Effects::default(), &[], Some(&recording));

        let alpha_masked = hero(&out, alpha_actor).unwrap();
        assert!((alpha_masked.max_alt_hp - new_reboot_cap).abs() < 1e-2);
        assert!((alpha_masked.alt_hp - new_reboot_cap).abs() < 1e-2);

        let bf_masked = hero(&out, bf_actor).unwrap();
        assert!(
            (bf_masked.max_alt_energy_bonus - (bf_initial.max_alt_energy_bonus + 25.0)).abs()
                < 1e-3
        );
        assert!((bf_masked.alt_energy - 75.0).abs() < 1e-3);
    }
}
