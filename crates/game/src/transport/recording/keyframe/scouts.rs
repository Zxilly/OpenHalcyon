//! A live device supplies its own controllers and current HP. The recorder's
//! previous socket may still have the same grant or an earlier stealth state.
use super::{
    BTreeSet, Batch, BuffDefinition, BuffPrefix, EntitySpawnBody, HeroSpawnBody, Message, Opcode,
    Room,
};
use crate::abilities::hero_wire::scout_devices;

pub(super) fn append(room: &Room, team: u8, actors: &mut Batch, visible: &mut BTreeSet<u32>) {
    // A fallen or fogged ARAL owner still has a declared roster slot. This
    // does not make its private effects eligible for the main snapshot.
    let mut owners = actors
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .filter_map(|m| {
            HeroSpawnBody::read_summary_prefix(&m.body)
                .ok()
                .map(|h| h.actor)
        })
        .collect();
    let start = actors.len();
    room.ability_wire
        .append_scout_device_keyframe(&room.world, team, actors, &mut owners);
    for message in &actors[start..] {
        if message.is(Opcode::EntitySpawn)
            && let Ok(body) = EntitySpawnBody::read_body(&message.body)
        {
            visible.insert(body.actor);
        }
    }
}

pub(super) fn declared(batch: &[Message]) -> BTreeSet<u32> {
    batch
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .filter_map(|m| EntitySpawnBody::read_padded(&m.body).ok())
        .filter(|(body, _)| scout_devices::recordable(body))
        .map(|(body, _)| body.actor)
        .collect()
}

pub(super) fn controller(prefix: BuffPrefix) -> bool {
    matches!(
        BuffDefinition::from_raw(prefix.definition),
        Some(
            BuffDefinition::ItemVisionTotemAura
                | BuffDefinition::ItemScoutTrapAura
                | BuffDefinition::ItemFlareAura
                | BuffDefinition::Stealth
                | BuffDefinition::Revealed
                | BuffDefinition::GloballyVisible
        )
    )
}
