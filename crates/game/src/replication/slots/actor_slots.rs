use halcyon_protocol::{EntitySpawnBody, Message};
use halcyon_sim::{ActorView, Entity, Kind, World};

use crate::Pick;
use crate::replication::{compact, messages};

pub(crate) const FIRST_MINION_SLOT: u8 = 52;
pub(crate) const ACTOR_SLOTS: u8 = 200;
/// Minions and neutrals use 52..150. Presentation children take the rest of
/// the client's actor table, which ends at slot 199.
pub(crate) const FIRST_CHILD_SLOT: u8 = 150;
pub(crate) const LAST_CHILD_SLOT: u8 = ACTOR_SLOTS - 1;
pub(crate) const CHILD_SLOT_RANGE: std::ops::RangeInclusive<u8> =
    FIRST_CHILD_SLOT..=LAST_CHILD_SLOT;

const RIVER_LEFT_SLOT_KEY: u32 = u32::MAX - 1;
const RIVER_RIGHT_SLOT_KEY: u32 = u32::MAX;

pub(crate) struct ActorSlots {
    heroes: [Option<u8>; 10],
    minions: [Option<u32>; (FIRST_CHILD_SLOT - FIRST_MINION_SLOT) as usize],
    awaiting_destroy: [bool; (FIRST_CHILD_SLOT - FIRST_MINION_SLOT) as usize],
    reported_full: bool,
}

impl ActorSlots {
    pub fn from_roster(entities: &halcyon_sim::Actors<'_>) -> Self {
        let mut heroes = [None; 10];
        let mut next_slot = [14, 19];
        for hero in entities
            .iter_views()
            .filter(|entity| entity.kind == Kind::Hero)
        {
            let team = usize::from(hero.team);
            if (1..=10).contains(&hero.id) && team < 2 && next_slot[team] < [19, 24][team] {
                heroes[(hero.id - 1) as usize] = Some(next_slot[team]);
                next_slot[team] += 1;
            }
        }
        Self::with_heroes(heroes)
    }

    /// Solo ARAL keeps the Solo dynamic pool but slots 14 and 15 belong to towers.
    pub(super) fn from_aral_roster(entities: &halcyon_sim::Actors<'_>) -> Self {
        Self::from_mapped_roster(entities, super::point_move::aral_slot)
    }

    /// Fixed map slots belong to the roster. Dynamic slots belong to this observer.
    pub(super) fn from_mapped_roster(
        entities: &halcyon_sim::Actors<'_>,
        hero_slot: impl Fn(&Entity) -> Option<u8>,
    ) -> Self {
        let mut heroes = [None; 10];
        for actor in entities {
            if let Some(slot) = hero_slot(actor) {
                heroes[(actor.id - 1) as usize] = Some(slot);
            }
        }
        Self::with_heroes(heroes)
    }

    fn with_heroes(heroes: [Option<u8>; 10]) -> Self {
        Self {
            heroes,
            minions: [None; (FIRST_CHILD_SLOT - FIRST_MINION_SLOT) as usize],
            awaiting_destroy: [false; (FIRST_CHILD_SLOT - FIRST_MINION_SLOT) as usize],
            reported_full: false,
        }
    }

    pub(crate) fn fixed(&self, entity: &Entity) -> Option<u8> {
        match (entity.kind, entity.type_id, entity.team) {
            (Kind::Hero, _, _) if (1..=10).contains(&entity.id) => {
                self.heroes[(entity.id - 1) as usize]
            }
            _ => compact::structure_slot(entity),
        }
    }

    pub fn declaration(
        &mut self,
        world: &World,
        entity: ActorView<'_>,
        picks: &[Pick],
        data: Option<&halcyon_data::GameData>,
    ) -> Option<Message> {
        self.declaration_at(world, entity, picks, data, false)
    }

    pub fn declaration_at(
        &mut self,
        world: &World,
        entity: ActorView<'_>,
        picks: &[Pick],
        data: Option<&halcyon_data::GameData>,
        fresh: bool,
    ) -> Option<Message> {
        if !(1..=u32::from(u16::MAX) - 1500).contains(&entity.id) {
            return None;
        }
        if matches!(entity.kind, Kind::Minion | Kind::Neutral) {
            if let Some(slot) = self.minion(entity.id) {
                return Self::compact_dynamic_declaration(entity, slot, fresh).or_else(|| {
                    (entity.kind == Kind::Minion).then(|| {
                        let mut body = messages::hero_spawn_body(Some(world), entity, picks, data);
                        body.slot = slot;
                        body.encode()
                    })
                });
            }
            if !std::mem::replace(&mut self.reported_full, true) {
                tracing::warn!("native Solo actor slots exhausted; deferring minion declaration");
            }
            return None;
        }
        let slot = self.fixed(&entity)?;
        Some(compact::structure(world.tick, entity).unwrap_or_else(|| {
            let mut body = messages::hero_spawn_body(Some(world), entity, picks, data);
            if entity.kind == Kind::Tower {
                // Use the stationary tower skin and terrain height. Dynamic aim
                // and timer words from replay snapshots are not authoritative here.
                body.skin = EntitySpawnBody::STRUCTURE_SKIN;
                body.position[1] = f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS);
                body.forward[0] = if entity.team == 0 { 1. } else { -1. };
            }
            if entity.kind == Kind::Armory {
                let profile = halcyon_protocol::SoloStructure::at_slot(slot)
                    .expect("fixed Solo armory slot")
                    .spawn_body(u32::from(messages::wire_id(entity.id)));
                body.skin = profile.skin;
                body.position[1] = profile.position[1];
                body.forward = profile.forward;
            }
            if entity.kind == Kind::Hero {
                body.apply_solo_profile(entity.bot, entity.team, world.tick);
                messages::populate_hero_world_fields(Some(world), entity, &mut body);
            }
            body.slot = slot;
            body.encode()
        }))
    }

    /// Build the native dynamic declaration for an existing receiver slot.
    pub(crate) fn compact_dynamic_declaration(
        entity: ActorView<'_>,
        slot: u8,
        fresh: bool,
    ) -> Option<Message> {
        match entity.kind {
            Kind::Minion => {
                // Captured Blackclaw pushes mid as an unowned minion. Its live
                // declaration must match the compact snapshot, not HeroSpawn.
                let skin =
                    if entity.type_id == halcyon_data::EntityTemplate::BlackclawCaptured.as_raw() {
                        // The captured dragon keeps the jungle skin even though its
                        // new team and lane now make it a minion in the simulator.
                        Some(EntitySpawnBody::JUNGLE_MINION_SKIN)
                    } else {
                        crate::modes::scene::spawn_common::summon_skin_for_template(entity.type_id)
                            .or_else(|| {
                                entity
                                    .owner
                                    .is_some()
                                    .then_some(EntitySpawnBody::MINION_SKIN)
                            })
                    };
                if let Some(skin) = skin {
                    return crate::modes::scene::spawn_common::dynamic_entity_spawn(
                        slot,
                        entity,
                        skin,
                        FIRST_MINION_SLOT,
                        FIRST_CHILD_SLOT,
                        None,
                        None,
                    )
                    .map(|body| body.encode());
                }
                compact::minion(entity, slot, fresh)
            }
            Kind::Neutral => compact::camp_unit(entity, slot),
            _ => None,
        }
    }

    pub(crate) fn alloc_dynamic(&mut self, id: u32) -> Option<u8> {
        if !(1..=u32::from(u16::MAX) - 1500).contains(&id) {
            return None;
        }
        let slot = self.minion(id);
        if slot.is_none() && !std::mem::replace(&mut self.reported_full, true) {
            tracing::warn!("native Solo actor slots exhausted; deferring minion declaration");
        }
        slot
    }

    pub(crate) fn assigned_dynamic(&self, id: u32) -> Option<u8> {
        self.minions
            .iter()
            .position(|slot| *slot == Some(id))
            .map(|index| FIRST_MINION_SLOT + index as u8)
    }

    fn minion(&mut self, id: u32) -> Option<u8> {
        let index = self
            .minions
            .iter()
            .position(|slot| *slot == Some(id))
            .or_else(|| self.minions.iter().position(Option::is_none))?;
        self.minions[index] = Some(id);
        Some(FIRST_MINION_SLOT + index as u8)
    }

    pub fn river_shop_slot(&mut self, right: bool) -> Option<u8> {
        let key = if right {
            RIVER_RIGHT_SLOT_KEY
        } else {
            RIVER_LEFT_SLOT_KEY
        };
        self.minion(key)
    }

    pub fn defer_destroy(&mut self, id: u32) {
        if let Some(index) = self.minions.iter().position(|slot| *slot == Some(id)) {
            self.awaiting_destroy[index] = true;
        }
    }

    pub fn destroy_sent(&mut self, id: u32) {
        if let Some(index) = self.minions.iter().position(|slot| *slot == Some(id)) {
            self.minions[index] = None;
            self.awaiting_destroy[index] = false;
        }
    }

    pub fn released(&mut self, id: u32) {
        if let Some(index) = self.minions.iter().position(|slot| *slot == Some(id))
            && !self.awaiting_destroy[index]
        {
            self.minions[index] = None;
        }
    }

    /// A new scene gets a fresh client table. Preserve indices of living actors.
    pub fn retain_living(&mut self, entities: &halcyon_sim::Actors<'_>) {
        for (slot, awaiting) in self.minions.iter_mut().zip(&mut self.awaiting_destroy) {
            // River keepers outlive the connection but have no sim entity.
            if slot.is_some_and(|id| {
                !matches!(id, RIVER_LEFT_SLOT_KEY | RIVER_RIGHT_SLOT_KEY)
                    && !entities.iter_views().any(|e| e.id == id && e.hp() > 0.0)
            }) {
                *slot = None;
                *awaiting = false;
            }
        }
    }
}

#[cfg(test)]
#[path = "actor_slots_tests.rs"]
mod tests;
