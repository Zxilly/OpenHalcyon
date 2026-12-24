//! ARAL 02 #14283..14285, #14389..14393, #14718..14720.
//! 411 is a new permanent application per hit. The very first instance
//! remains the stack controller even across a clear, death and respawn.
use super::{
    AbilitySlot, AbilityTickFrames, AbilityWireState, BuffDefinition as Def, CombatEvent,
    EntityTemplate, Event, HeroAbilityEvent, Message, NativeItemStat, TargetedDelivery, View,
    World, packets, sim_slot_idx, wire_id,
};
use crate::replication::messages::modifier;
use halcyon_protocol::{Fields, ImpactBody, Opcode};

const CRIT_SECONDS: f32 = 0.1;

#[derive(Default)]
pub(super) struct Bloodsong {
    perk: u32,
    controller: Option<u32>,
    grants: Vec<u32>,
    rate: f32,
}

fn grant(actor: u32, instance: u32, def: Def) -> Message {
    packets::grant_effect(actor, actor, instance, def, -1., None)
}

fn attributes(actor: u32, delta: f32) -> [Message; 2] {
    [NativeItemStat::WeaponVamp, NativeItemStat::CrystalVamp]
        .map(|stat| modifier(actor, stat, delta))
}

fn clear(actor: u32, instance: u32) -> Message {
    packets::update_buff_stack(actor, instance, 0).expect("Bloodsong reset")
}

pub(super) fn aggregate_slots(state: &AbilityWireState) -> impl Iterator<Item = (u32, u32)> {
    state
        .bloodsong
        .iter()
        .filter(|(_, active)| !active.grants.is_empty())
        .map(|(&actor, _)| {
            (
                actor,
                halcyon_sim::sim_buff_instance(
                    actor,
                    halcyon_sim::SimBuffKind::GlaiveBloodsongStack,
                ),
            )
        })
}

pub(super) fn resume(state: &AbilityWireState, view: &View, out: &mut Vec<Message>) {
    for (&source, active) in &state.bloodsong {
        if !view.knows(source) {
            continue;
        }
        let actor = u32::from(wire_id(source));
        out.push(grant(
            actor,
            active.perk,
            Def::GlaiveAbilityPerkGrantBloodsong,
        ));
        if let Some(controller) = active.controller
            && active.grants.first() != Some(&controller)
        {
            out.push(grant(actor, controller, Def::GlaiveAbilityPerkBloodsong));
            out.push(clear(actor, controller));
        }
        for &instance in &active.grants {
            out.push(grant(actor, instance, Def::GlaiveAbilityPerkBloodsong));
        }
        if !active.grants.is_empty() {
            out.extend(attributes(actor, active.grants.len() as f32 * active.rate));
        }
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    out: &mut AbilityTickFrames,
) {
    for (index, hero) in world.entities.iter().enumerate() {
        if hero.type_id != EntityTemplate::Glaive.as_raw()
            || state.bloodsong.contains_key(&hero.id)
            || world.entities.ability_ranks(index)[sim_slot_idx(AbilitySlot::C)] == 0
        {
            continue;
        }
        let perk = state.alloc_buff();
        state.bloodsong.insert(
            hero.id,
            Bloodsong {
                perk,
                ..Default::default()
            },
        );
        out.cast_and_launch.push((
            TargetedDelivery::AllDeclared { actor: hero.id },
            vec![grant(
                wire_id(hero.id).into(),
                perk,
                Def::GlaiveAbilityPerkGrantBloodsong,
            )],
        ));
    }
    for event in events {
        match *event {
            Event::HeroAbility(HeroAbilityEvent::BloodsongStack {
                source,
                attack_source,
                attack_target,
                lifesteal,
                stacks,
            }) => {
                let instance = state.alloc_buff();
                let Some(active) = state.bloodsong.get_mut(&source) else {
                    continue;
                };
                active.controller.get_or_insert(instance);
                active.grants.push(instance);
                active.rate = lifesteal;
                let actor = wire_id(source).into();
                let mut batch = vec![grant(actor, instance, Def::GlaiveAbilityPerkBloodsong)];
                // ARAL 02 #16334, #17315 and #19195 preserve the
                // rounding residue of the previous total. Derive the delta
                // with one rounding (fused multiply-subtract).
                let previous = f32::from(stacks.saturating_sub(1)) * lifesteal;
                batch.extend(attributes(
                    actor,
                    lifesteal.mul_add(f32::from(stacks), -previous),
                ));
                out.impact_and_cleanup.push((
                    TargetedDelivery::AfterBasicHit {
                        actor: source,
                        source: attack_source,
                        target: attack_target,
                    },
                    batch,
                ));
            }
            Event::HeroAbility(HeroAbilityEvent::BloodsongSpent {
                source,
                stacks,
                lifesteal,
            }) => {
                let Some(active) = state.bloodsong.get_mut(&source) else {
                    continue;
                };
                let Some(first) = active.controller else {
                    continue;
                };
                active.grants.clear();
                let actor = wire_id(source).into();
                let mut batch = vec![clear(actor, first)];
                batch.extend(attributes(actor, -f32::from(stacks) * lifesteal));
                out.impact_and_cleanup
                    .push((TargetedDelivery::AllDeclared { actor: source }, batch));
            }
            Event::Combat(CombatEvent::Damage {
                source,
                target,
                effect,
                presentation: Some(hit),
                ..
            }) if world
                .entities
                .gameplay_index(source)
                .is_some_and(|i| world.entities[i].type_id == EntityTemplate::Glaive.as_raw()) =>
            {
                let actor = wire_id(source).into();
                let victim = wire_id(target).into();
                let mut batch = Vec::new();
                if hit.critical {
                    batch.push(packets::grant_effect(
                        victim,
                        actor,
                        state.alloc_buff(),
                        Def::GlaiveCritPfx,
                        CRIT_SECONDS,
                        None,
                    ));
                }
                let punt = effect == halcyon_sim::ImpactEffect::GlaiveAfterburn;
                if punt
                    && let Some(duration) = events.iter().find_map(|event| match *event {
                        Event::Combat(CombatEvent::ForcedMove {
                            actor,
                            source: caster,
                            kind: halcyon_sim::ForcedMoveKind::Knockback,
                            duration_seconds,
                            ..
                        }) if caster == source && actor == target => Some(duration_seconds),
                        _ => None,
                    })
                {
                    batch.push(packets::grant_effect(
                        victim,
                        actor,
                        state.alloc_buff(),
                        Def::DisplacementLock,
                        duration,
                        None,
                    ));
                }
                // #15127, #15389, #18503 and all three Bloodsong waves.
                // Only the first component of Twisted Stroke reveals.
                if world.is_aral_lane()
                    && world
                        .entities
                        .gameplay_index(target)
                        .is_some_and(|i| world.entities[i].kind == halcyon_sim::Kind::Hero)
                    && (punt
                        || effect == halcyon_sim::ImpactEffect::GlaiveTwistedStroke
                        || (effect == halcyon_sim::ImpactEffect::Standard
                            && hit.origin == halcyon_sim::DamageOrigin::Ability
                            && hit.school == halcyon_sim::DamageSchool::Crystal))
                {
                    const REVEAL_SECONDS: f32 = 1.5;
                    for (to, from) in [(actor, victim), (victim, actor)] {
                        batch.push(packets::grant_effect(
                            to,
                            from,
                            state.alloc_buff(),
                            Def::RevealToBestowersTeam,
                            REVEAL_SECONDS,
                            None,
                        ));
                    }
                }
                if !batch.is_empty() {
                    out.impact_and_cleanup.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: Some(target),
                        },
                        batch,
                    ));
                }
            }
            _ => {}
        }
    }
}

// A hit may be hidden from a client that still knows the actor. Always
// deliver the three stat frames together, without exposing that attacker.
pub(crate) fn place(
    world: &World,
    impacts: &mut Vec<Message>,
    route: TargetedDelivery,
    msgs: &[Message],
) -> bool {
    if let TargetedDelivery::AfterBasicHit { source, target, .. } = route {
        let at = impacts
            .iter()
            .position(|msg| {
                msg.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&msg.body).is_ok_and(|body| {
                        body.source == u32::from(wire_id(source))
                            && body.target == u32::from(wire_id(target))
                            && body.operand < 0.
                            && body.byte == 0
                    })
            })
            .map_or(impacts.len(), |i| i + 1);
        impacts.splice(at..at, msgs.iter().cloned());
        return true;
    }
    let TargetedDelivery::VisibleTo {
        source,
        target: Some(target),
    } = route
    else {
        return false;
    };
    let Some(m) = msgs.first().filter(|m| m.is(Opcode::ApplyBuffCompact)) else {
        return false;
    };
    let Ok(Fields::BuffApplication(buff)) = m.fields() else {
        return false;
    };
    let critical = match Def::from_raw(buff.prefix.definition) {
        Some(Def::GlaiveCritPfx) => true,
        Some(Def::DisplacementLock | Def::RevealToBestowersTeam)
            if world
                .entities
                .gameplay_index(source)
                .is_some_and(|i| world.entities[i].type_id == EntityTemplate::Glaive.as_raw()) =>
        {
            false
        }
        _ => return false,
    };
    let at = impacts
        .iter()
        .position(|hit| {
            hit.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&hit.body).is_ok_and(|body| {
                    body.source == u32::from(wire_id(source))
                        && body.target == u32::from(wire_id(target))
                        && body.operand < 0.
                        && (!critical || body.flag == 1)
                })
        })
        .unwrap_or(impacts.len());
    // ARAL 02 #16364..16366. A lethal basic with Book of Eulogies
    // shows the critical effect, the self heal, then the weapon hit.
    let at = if critical
        && at < impacts.len()
        && impacts[..at].last().is_some_and(|msg| {
            msg.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&msg.body).is_ok_and(|body| {
                    body.source == u32::from(wire_id(source))
                        && body.target == body.source
                        && body.operand > 0.
                })
        }) {
        at - 1
    } else {
        at
    };
    impacts.splice(at..at, msgs.iter().cloned());
    true
}
