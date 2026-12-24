//! The two recorded ARAL Lances attach their stance to the swing, and
//! their spear and shield effects to the victims that were actually hit.
use super::*;
use crate::replication::messages::{LANCE_SPEAR_SECONDARY, STANDARD_PRESENTATION};
use halcyon_protocol::{
    BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, ForcedMoveMode,
    HealthImpactType, ImpactBody,
};
use halcyon_sim::ImpactEffect;

const IMPACT_SECONDS: f32 = 0.1;
const STRAFE_SECONDS: f32 = 4.4;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug)]
pub(in crate::abilities::hero_wire) struct Strafe {
    pub(in crate::abilities::hero_wire) instance: u32,
    target: u32,
    pub(in crate::abilities::hero_wire) end: u64,
}

fn strafe(actor: u32, target: u32, instance: u32, seconds: f32) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            source: actor,
            target: actor,
            definition: Def::LanceCircleStrafing.as_raw(),
            instance,
            duration_bits: BuffPrefix::truncated_duration_bits(seconds),
        },
        extras: Some(BuffExtras {
            stacks: 1,
            words: [0, 0, target, 0],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("valid Lance strafing target")
}

fn refresh_stance(
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    instance: u32,
    end: u64,
) -> u32 {
    // Each release advertises a new instance, but all 82 observed
    // interruptions name the first instance of the uninterrupted stance.
    let entry = state.lance_strafing.entry(source).or_insert(Strafe {
        instance,
        target,
        end,
    });
    entry.target = target;
    entry.end = end;
    entry.instance
}

pub(in crate::abilities::hero_wire) fn resume_strafing(
    state: &AbilityWireState,
    tick: u64,
    visible: &impl Fn(u32) -> bool,
    out: &mut Vec<Message>,
) {
    for (&source, entry) in &state.lance_strafing {
        if entry.end > tick && visible(source) && visible(entry.target) {
            out.push(strafe(
                wire_id(source).into(),
                wire_id(entry.target).into(),
                entry.instance,
                (entry.end - tick) as f32 / TICK_HZ as f32,
            ));
        }
    }
}

fn end_stance(state: &mut AbilityWireState, source: u32, lost: bool) -> Option<Vec<Message>> {
    let entry = state.lance_strafing.remove(&source)?;
    let cancel = packets::end_buff(wire_id(source).into(), entry.instance, false)?;
    // A cast clears it once. Each of the 48 non-cast removals is an
    // adjacent identical pair (e.g. 00 #6865..6866, 02 #4482..4483).
    Some(vec![cancel; if lost { 2 } else { 1 }])
}

pub(in crate::abilities::hero_wire) fn strafing(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    views: &[View],
    deliveries: &[crate::replication::SeatTickFrame],
    frames: &mut AbilityTickFrames,
) {
    state
        .lance_strafing
        .retain(|_, entry| entry.end > world.tick);
    for event in events {
        match *event {
            Event::Combat(CombatEvent::Attack { source, target, .. })
                if world.entities.gameplay_index(source).is_some_and(|i| {
                    world.entities[i].type_id == EntityTemplate::Lance.as_raw()
                }) =>
            {
                let instance = state.alloc_buff();
                let end = world.tick + (STRAFE_SECONDS * TICK_HZ as f32).round() as u64;
                let original = refresh_stance(state, source, target, instance, end);
                let marker = |handle| {
                    strafe(
                        wire_id(source).into(),
                        wire_id(target).into(),
                        handle,
                        STRAFE_SECONDS,
                    )
                };
                // The target is also carried inside the extension words.
                // Reuse the actual release recipients, including fog filters.
                for (seat, delivery) in deliveries.iter().enumerate() {
                    if delivery.phase3_cast_launch.iter().any(|m| {
                        crate::replication::npc_attack::actors(m) == Some((source, target))
                    }) {
                        // Fog can hide the opening, including on reconnect.
                        // Only a viewer holding the original can refresh it.
                        let held = views
                            .get(seat)
                            .and_then(|view| view.mirror.get(source))
                            .and_then(|actor| actor.active_buffs.get(&original))
                            .is_some_and(|&end| end > world.tick);
                        let grant = marker(if held { instance } else { original });
                        frames
                            .cast_and_launch
                            .push((TargetedDelivery::PrivateSeat(seat), vec![grant]));
                    }
                }
                frames.cast_and_launch.push((
                    TargetedDelivery::DeclaredObservers { source, target },
                    vec![marker(instance)],
                ));
            }
            // ARAL 00 #5848..5851: the B play lowers the previous stance.
            Event::Combat(
                CombatEvent::CastStarted { source, .. } | CombatEvent::CastReleased { source, .. },
            )
            | Event::HeroAbility(HeroAbilityEvent::LanceStrafeLost { source }) => {
                let lost = matches!(
                    event,
                    Event::HeroAbility(HeroAbilityEvent::LanceStrafeLost { .. })
                );
                if let Some(cancel) = end_stance(state, source, lost) {
                    frames.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        cancel,
                    ));
                }
            }
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                state.lance_strafing.remove(&id);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct Contacts(Vec<Contact>);

struct Contact {
    source: u32,
    target: u32,
    placement: Placement,
    messages: Vec<Message>,
}

enum Placement {
    Wall {
        origin: Position,
        destination: Position,
        last: Def,
    },
    Strike,
    Guard {
        hit: usize,
    },
}

fn wall(
    actor: u32,
    target: u32,
    push: Option<f32>,
    blocked: bool,
    mut alloc: impl FnMut() -> u32,
) -> Vec<Message> {
    let mut grant = |def, time| packets::grant_effect(target, actor, alloc(), def, time, None);
    let mut out = vec![grant(Def::LanceBImpact, IMPACT_SECONDS)];
    if let Some(seconds) = push {
        out.push(grant(Def::DisplacementLock, seconds));
        if blocked {
            out.push(grant(Def::LanceBStunPending, seconds));
        }
    }
    out
}

/// The contact comes after both damage components and their own
/// reactions (00 #73769..77 and 02 #9320..24), even on a full block.
pub(in crate::abilities::hero_wire) fn wall_contact(
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    push: Option<f32>,
    blocked: bool,
) -> Vec<Message> {
    wall(
        wire_id(source).into(),
        wire_id(target).into(),
        push,
        blocked,
        || state.alloc_buff(),
    )
}

fn health(m: &Message, source: u32) -> Option<ImpactBody> {
    if !m.is(Opcode::HealthImpact) {
        return None;
    }
    let hit = ImpactBody::read_body(&m.body).ok()?;
    (hit.source == source && hit.operand < 0. && hit.impact_type() == HealthImpactType::Weapon)
        .then_some(hit)
}

impl Contacts {
    pub(crate) fn collect(state: &mut AbilityWireState, events: &[Event]) -> Self {
        let mut contacts: Vec<Contact> = Vec::new();
        let mut primary = Vec::new();
        for (index, event) in events.iter().enumerate() {
            match *event {
                Event::HeroAbility(HeroAbilityEvent::LanceGuardImpact {
                    source,
                    attacker,
                    angle,
                }) => {
                    let actor = wire_id(source).into();
                    let hit = contacts
                        .iter()
                        .filter(|contact| {
                            matches!(contact.placement, Placement::Guard { .. })
                                && contact.source == source
                                && contact.target == attacker
                        })
                        .count();
                    contacts.push(Contact {
                        source,
                        target: attacker,
                        placement: Placement::Guard { hit },
                        messages: vec![packets::grant_effect(
                            actor,
                            actor,
                            state.alloc_buff(),
                            Def::LanceGuardImpact,
                            IMPACT_SECONDS,
                            Some([angle, 0.]),
                        )],
                    });
                }
                Event::HeroAbility(HeroAbilityEvent::LanceWallContact {
                    source,
                    target,
                    push_seconds: Some(_),
                    wall: blocked,
                }) => {
                    let motion = events[..index].iter().rev().find_map(|event| match *event {
                        Event::Combat(CombatEvent::ForcedMove {
                            source: caster,
                            actor,
                            origin,
                            destination,
                            kind: halcyon_sim::ForcedMoveKind::Knockback,
                            ..
                        }) if source == caster && target == actor => Some((origin, destination)),
                        _ => None,
                    });
                    if let Some((origin, destination)) = motion {
                        let last = if blocked {
                            Def::LanceBStunPending
                        } else {
                            Def::DisplacementLock
                        };
                        contacts.push(Contact {
                            source,
                            target,
                            placement: Placement::Wall {
                                origin,
                                destination,
                                last,
                            },
                            messages: Vec::new(),
                        });
                    }
                }
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    effect:
                        ImpactEffect::LanceStrike {
                            secondary,
                            empowered,
                        },
                    ..
                }) => {
                    let effect = if empowered {
                        Def::LanceEmpoweredAutoAttackImpact
                    } else {
                        Def::LanceAutoAttackImpact
                    };
                    let contact = Contact {
                        source,
                        target,
                        placement: Placement::Strike,
                        messages: vec![packets::grant_effect(
                            wire_id(target).into(),
                            wire_id(source).into(),
                            state.alloc_buff(),
                            effect,
                            IMPACT_SECONDS,
                            None,
                        )],
                    };
                    if secondary {
                        contacts.push(contact);
                    } else {
                        primary.push(contact);
                    }
                }
                _ => {}
            }
        }
        // #42573..42581: primary damage, splash damage, splash effects,
        // primary effect, then one Combat Roll bonus per victim.
        contacts.extend(primary);
        Self(contacts)
    }

    pub(crate) fn place(
        &self,
        mut moves: Option<&mut Vec<Message>>,
        hits: &mut Vec<Message>,
        visible: impl Fn(u32) -> bool,
    ) {
        for contact in self.0.iter().rev() {
            if !visible(contact.source) || !visible(contact.target) {
                continue;
            }
            let source = u32::from(wire_id(contact.source));
            let target = u32::from(wire_id(contact.target));
            if let Placement::Guard { hit } = contact.placement {
                // ARAL 00 #5701..5708. Several damage components from
                // the same attacker each get their own preceding 743.
                let at = hits
                    .iter()
                    .enumerate()
                    .filter_map(|(n, m)| {
                        (m.is(Opcode::HealthImpact)
                            && ImpactBody::read_body(&m.body).is_ok_and(|h| {
                                h.target == source && h.source == target && h.operand < 0.
                            }))
                        .then_some(n)
                    })
                    .nth(hit)
                    .unwrap_or(hits.len());
                hits.splice(at..at, contact.messages.iter().cloned());
            } else if let Placement::Wall {
                origin,
                destination,
                last,
            } = contact.placement
            {
                // The observer stream has all phases in one buffer. Take
                // only a real movement admitted on this connection.
                let Some(last_at) = hits.iter().position(|m| {
                    m.is(Opcode::ApplyBuffCompact)
                        && matches!(m.fields(), Ok(Fields::BuffApplication(b))
                            if b.prefix.source == source && b.prefix.target == target
                                && b.prefix.definition == last.as_raw())
                }) else {
                    continue;
                };
                let observer = moves.is_none();
                let movement = moves.as_deref_mut().unwrap_or(hits);
                let Some(n) = movement.iter().position(|m| {
                    m.forced_move().is_some_and(|motion| {
                        motion.actor == target
                            && motion.mode == ForcedMoveMode::Knockback
                            && motion.destination[0] == destination.x
                            && motion.destination[2] == destination.y
                    })
                }) else {
                    continue;
                };
                let motion = movement.remove(n);
                let at = last_at + 1 - usize::from(observer && n < last_at);
                hits.splice(
                    at..at,
                    [
                        motion,
                        Message::position(wire_id(contact.target), origin.x, origin.y),
                    ],
                );
            } else {
                let last_splash = hits.iter().rposition(|m| {
                    health(m, source).is_some_and(|h| h.word == LANCE_SPEAR_SECONDARY)
                });
                let anchor = last_splash.or_else(|| {
                    hits.iter().position(|m| {
                        health(m, source).is_some_and(|h| h.word == STANDARD_PRESENTATION)
                    })
                });
                let at = anchor.map_or(hits.len(), |n| n + 1);
                hits.splice(at..at, contact.messages.iter().cloned());
            }
        }
    }
}
