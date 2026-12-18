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

use halcyon_protocol::{BuffDefinition as Def, EntitySpawnBody, Fields, ImpactBody, Opcode};

pub(crate) fn formation(batch: &[Message]) -> bool {
    if let Some(first) = batch.first().filter(|m| m.is(Opcode::EntitySpawn)) {
        return EntitySpawnBody::read_body(&first.body)
            .is_ok_and(|b| b.template == u32::from(Child::LyraBulwark.as_raw()));
    }
    matches!(batch,[reset,spawn,..] if reset.is(Opcode::ModifyCooldown)
        && spawn.is(Opcode::EntitySpawn)
        && EntitySpawnBody::read_body(&spawn.body).is_ok_and(|s|s.template==u32::from(Child::ArdanArena.as_raw())))
}

/// Resolve after ARAL has added both the impact and the control records.
/// Opening contacts in #43685..43708 and #97739..97759 put the whole
/// interruption before damage and creation. Later crossings are damage-first.
pub(crate) fn order_opening(batch: &mut [Message]) {
    if !batch.iter().any(|m| m.is(Opcode::CreateZoneOfControl)) {
        return;
    }
    for last in 0..batch.len() {
        if !batch[last].is(Opcode::ApplyBuffCompact) {
            continue;
        }
        let Ok(Fields::BuffApplication(mark)) = batch[last].fields() else {
            continue;
        };
        if mark.prefix.definition != Def::ArdanArenaImmunity.as_raw() {
            continue;
        }
        let source = mark.prefix.source;
        let target = mark.prefix.target;
        let belongs = |m: &Message, def: Def| {
            m.is(Opcode::ApplyBuffCompact)
                && matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.source==source && b.prefix.target==target && b.prefix.definition==def.as_raw())
        };
        let Some(start) = batch[..last].iter().rposition(|m| belongs(m, Def::Stunned)) else {
            continue;
        };
        let Some(hit) = batch[..start].iter().rposition(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body)
                    .is_ok_and(|h| h.source == source && h.target == target && h.operand < 0.)
        }) else {
            continue;
        };
        if !batch[..last].iter().any(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&m.body).is_ok_and(|s| {
                    s.template == u32::from(Child::ArdanArena.as_raw())
                        && s.owner_actor() == Some(source)
                })
        }) {
            continue;
        }
        // Move only this victim's stun, cancels and Gauntlet markers.
        let mut at = hit;
        for j in start..=last {
            let m = &batch[j];
            if j == start
                || j == last
                || belongs(m, Def::ArdanArenaStunned)
                || (matches!(
                    m.known_opcode(),
                    Some(Opcode::MoveToCorrection | Opcode::CancelAbility)
                ) && m.body.starts_with(&target.to_be_bytes()))
            {
                batch[at..=j].rotate_right(1);
                at += 1;
            }
        }
    }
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
        Some(
            Def::ArdanArenaStunned
            | Def::ArdanArenaImmunity
            | Def::LyraBulwarkSlow
            | Def::LyraBulwarkImmunity,
        ) => true,
        Some(Def::LyraPortalRecentlyUsed) => b.prefix.duration() <= super::bulwark::CONTACT_SECONDS,
        _ => false,
    }
}
