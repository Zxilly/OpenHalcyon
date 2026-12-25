//! ARAL 04 #14059..14070. The recipient's speed and shield form one
//! group with its resource delta and all the slows before the first hit.

use super::{
    AbilityWireState, CombatEvent, Event, HeroAbilityEvent, Message, SimBuffKind, View, World,
    packets, sim_buff_to_wire, wire_id,
};
use crate::replication::messages::CRYSTAL_ABILITY_PRESENTATION;
use halcyon_protocol::{
    ActorResource, BuffDefinition, Fields, HealthImpactType, ImpactBody, Opcode, ResourceChange,
};
use halcyon_sim::TICK_HZ;

/// Each damage component owns a separate one-second indicator. Restoring
/// the marker must not apply the original Blood for Blood adjustment again.
pub(super) struct Hit {
    pub source: u32,
    pub instance: u32,
    pub until: u64,
}

pub(crate) fn indicator(source: u32, instance: u32, seconds: f32) -> Option<Message> {
    let actor = u32::from(wire_id(source));
    packets::apply_buff(
        actor,
        actor,
        instance.checked_add(u32::from(wire_id(0)))?,
        BuffDefinition::ArdanVanguardHit,
        seconds,
    )
}

impl Hit {
    pub(super) fn resume(&self, world: &World, view: &View, team: Option<u8>) -> Option<Message> {
        let index = world.entities.gameplay_index(self.source)?;
        if self.until <= world.tick
            || !view.knows(self.source)
            || world.entities.hp(index) <= 0.
            || team
                .is_some_and(|t| t != world.entities[index].team && !world.visible_index(t, index))
        {
            return None;
        }
        indicator(
            self.source,
            self.instance,
            (self.until - world.tick) as f32 / TICK_HZ as f32,
        )
    }
}

pub(super) fn effect(kind: SimBuffKind) -> bool {
    matches!(
        kind,
        SimBuffKind::ArdanVanguardSpeed
            | SimBuffKind::ArdanVanguard
            | SimBuffKind::ArdanVanguardSlow
    )
}

pub(crate) fn place(
    world: &World,
    state: &AbilityWireState,
    events: &[Event],
    out: &mut Vec<Message>,
    view: &View,
    team: Option<u8>,
    visible: impl Fn(u32) -> bool,
) {
    for (index, event) in events.iter().enumerate() {
        let Event::Combat(CombatEvent::BuffApplied { buff: guard, .. }) = event else {
            continue;
        };
        if guard.kind != SimBuffKind::ArdanVanguard || !visible(guard.source) {
            continue;
        }
        let source = u32::from(wire_id(guard.source));
        let recipient = u32::from(wire_id(guard.target));
        let mut group = Vec::new();
        let mut barrier_slot: Option<(usize, usize)> = None;
        let mut first = out.len();
        // #37363..37381. A self-cast can absorb damage on this very
        // tick. The 0428 / 521 reaction must follow the new barrier even
        // when a private impact flushes its adjustment before the grant.
        if guard.source == guard.target
            && let Some(pulse) = events[index + 1..].iter().find_map(|e| match e {
                Event::HeroAbility(HeroAbilityEvent::VanguardHit {
                    source, instance, ..
                }) if *source == guard.source => instance.checked_add(u32::from(wire_id(0))),
                _ => None,
            })
            && let Some(at) = out.windows(2).position(|pair| {
                pair[0].is(Opcode::ModifyCooldown)
                    && matches!(pair[1].fields(), Ok(Fields::BuffApplication(b))
                        if b.prefix.definition == BuffDefinition::ArdanVanguardHit.as_raw()
                            && b.prefix.source == source && b.prefix.instance == pulse)
            })
        {
            first = at;
        }
        for event in events {
            let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event else {
                continue;
            };
            if buff.source != guard.source || !effect(buff.kind) {
                continue;
            }
            let target = u32::from(wire_id(buff.target));
            let camera = state.knows_scout_device(buff.target, view, team);
            if !view.knows(buff.target) && !camera {
                continue;
            }
            // A previously declared minion can die from this hit. Keep
            // its 520, but do not disclose an unknown or concealed unit.
            let hit = out.iter().position(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body).is_ok_and(|h| {
                        h.source == source
                            && h.target == target
                            && h.operand < 0.
                            && h.word == CRYSTAL_ABILITY_PRESENTATION
                            && h.impact_type() == HealthImpactType::Crystal
                    })
            });
            if !visible(buff.target) && hit.is_none() && !camera {
                continue;
            }
            if let Some(at) = hit {
                first = first.min(at);
            }
            let Some(def) = sim_buff_to_wire(buff.kind) else {
                continue;
            };
            group.extend(packets::apply_buff(
                target,
                source,
                buff.instance,
                def,
                buff.remaining_seconds,
            ));
            if buff.kind == SimBuffKind::ArdanVanguard {
                if let Some(at) = out.iter().position(|m| {
                    ResourceChange::read(m).is_some_and(|r| {
                        r.actor == recipient
                            && r.resource() == ActorResource::Barrier
                            && r.value > 0.
                    })
                }) {
                    first = first.min(at);
                    barrier_slot = Some((group.len(), at));
                }
                crate::modes::aral::item_debuffs::append_capacitor(
                    world,
                    buff.source,
                    buff.target,
                    &mut group,
                );
            }
        }
        // The reciprocal 62 pair stays immediately next to its impact.
        while first > 0
            && matches!(out[first - 1].fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::RevealToBestowersTeam.as_raw()
                    && (b.prefix.target == source || b.prefix.source == source))
        {
            first -= 1;
        }
        if let Some((group_pos, barrier_at)) = barrier_slot
            && !super::dash_projectile::crosses_shield_dependency(
                &out[first..barrier_at],
                recipient,
                ActorResource::Barrier,
            )
        {
            group.insert(group_pos, out.remove(barrier_at));
        }
        out.splice(first..first, group);
    }
}
