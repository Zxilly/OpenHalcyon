//! ARAL 04 #22712 and ARAL 00 #6560. The circle is a property of
//! the declared child. Movement and teardown follow the same anchor.
use super::{
    AbilityWireState, ActiveReconnectChild, CombatChildTemplate as Child,
    DataAbilitySlot as AbilitySlot, EntityTemplate, Message, TICK_HZ, field, heading_from_dir,
    hero_wire_profile, packets,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct Ring {
    pub id: u32,
    radius: f32,
    pub until: u64,
    pub collapsed: bool,
    pub orbiting: bool,
}
impl Ring {
    pub(super) fn for_child(
        template: Child,
        state: &mut AbilityWireState,
        until: u64,
        orbiting: bool,
    ) -> Option<Self> {
        let (hero, slot) = match template {
            Child::ArdanArena => (EntityTemplate::Ardan, AbilitySlot::C),
            Child::LyraBulwark => (EntityTemplate::Lyra, AbilitySlot::B),
            _ => return None,
        };
        let spec = hero_wire_profile(hero.as_raw())?.slot(slot, 0).zone?;
        Some(Self {
            id: state.alloc_zone(),
            radius: spec.radius,
            until,
            collapsed: false,
            orbiting,
        })
    }

    pub(super) fn create(self, child: &ActiveReconnectChild) -> Option<Message> {
        packets::zone_create(
            self.id,
            child.owner.wire,
            child.actor_id,
            self.radius,
            heading_from_dir(child.dir),
        )
    }
}

pub(super) fn expire(
    state: &mut AbilityWireState,
    c: &mut ActiveReconnectChild,
    tick: u64,
    out: &mut Vec<Message>,
) -> bool {
    if let Some(ring) = c.ring.take() {
        if ring.collapsed {
            // Ardan stepped outside, #23154..23160.
            if let Some((_, id)) = c.primary_buff.take() {
                out.extend(packets::end_buff(c.actor_id, id, false));
            }
            out.extend(packets::zone_destroy(ring.id));
        } else {
            // #44645..44661. 0423 follows the death and precedes reveal.
            field::death(c.actor_id, state, out);
            if let Some(close) = packets::zone_destroy(ring.id) {
                out.insert(out.len() - 1, close);
            }
            c.stage = field::Stage::Dead;
            c.simulation_id = None;
            c.expires_tick = tick + TICK_HZ / 10;
            return true;
        }
    }
    out.push(packets::destroy_entity(c.actor_id));
    false
}

// #22520..22522. The 378 and its 522 marker precede 0403. Keep
// unrelated spawns and the eight visibility rows in their original order.
pub(super) fn warning(batch: &mut [Message], caster: u32, dash: usize) -> bool {
    use halcyon_protocol::{BuffDefinition, EntitySpawnBody, Fields, Opcode};
    let Some(offset) = batch[dash+1..].windows(2).position(|pair| {
        pair[0].is(Opcode::EntitySpawn)
        && EntitySpawnBody::read_body(&pair[0].body).is_ok_and(|spawn|
            spawn.template==u32::from(Child::ArdanArenaWarningIndicator.as_raw())
            && spawn.owner_actor()==Some(caster)
            && matches!(pair[1].fields(),Ok(Fields::BuffApplication(b))
                if b.prefix.target==spawn.actor && b.prefix.definition==BuffDefinition::ArdanArenaWarning.as_raw()))
    }) else {return false;};
    batch[dash..dash + offset + 3].rotate_right(2);
    true
}

use halcyon_protocol::{BuffDefinition as Def, EntitySpawnBody, Fields, Opcode};

pub(crate) fn formation(batch: &[Message]) -> bool {
    if let Some(first) = batch.first().filter(|m| m.is(Opcode::EntitySpawn)) {
        return EntitySpawnBody::read_body(&first.body)
            .is_ok_and(|b| b.template == u32::from(Child::LyraBulwark.as_raw()));
    }
    matches!(batch,[reset,spawn,..] if reset.is(Opcode::ModifyCooldown)
        && spawn.is(Opcode::EntitySpawn)
        && EntitySpawnBody::read_body(&spawn.body).is_ok_and(|s|s.template==u32::from(Child::ArdanArena.as_raw())))
}

/// Knowing either victim during a movement visibility hold is not sight.
pub(crate) fn wall_marker(batch: &[Message]) -> bool {
    let [message] = batch else { return false };
    if !message.is(Opcode::ApplyBuffCompact) {
        return false;
    }
    let Ok(Fields::BuffApplication(b)) = message.fields() else {
        return false;
    };
    match Def::from_raw(b.prefix.definition) {
        Some(Def::LyraBulwarkSlow | Def::LyraBulwarkImmunity) => true,
        Some(Def::LyraPortalRecentlyUsed) => b.prefix.duration() <= super::bulwark::CONTACT_SECONDS,
        _ => false,
    }
}
