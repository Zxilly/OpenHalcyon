//! ARAL 00/08: a throw, dash or leap grants the same range bonus.
//! Refreshing 825 while active omits the extra 041C (00 #26013).
use super::{
    AbilitySlot, AbilityTickFrames, AbilityWireState, BuffDefinition as Def, CombatEvent,
    CooldownMode, EntityTemplate, Event, Kind, Message, TICK_HZ, TargetedDelivery, World, packets,
    wire_id,
};
use crate::abilities::cooldowns::SHARED_ATTACK_KEY;
use crate::replication::messages::CHAKRAM_PRESENTATION;
use halcyon_data::ability_profiles::{IDRIS_POST_ABILITY_RANGE, IDRIS_POST_ABILITY_SECONDS};
use halcyon_protocol::{ImpactBody, Opcode};
use halcyon_sim::{ImpactEffect, NativeItemStat};

const REVEAL_SECONDS: f32 = 1.5;
const MARK_SECONDS: f32 = 1.;

pub(super) struct PostAbility {
    until: u64,
    instance: u32,
}

fn bonus(source: u32, instance: u32, duration: f32) -> Message {
    let actor = u32::from(wire_id(source));
    packets::grant_effect(
        actor,
        actor,
        instance,
        Def::IdrisPostAbilityBonuses,
        duration,
        None,
    )
}

fn range_change(source: u32, delta: f32) -> Message {
    packets::attribute_delta(
        u32::from(wire_id(source)),
        u32::MAX,
        NativeItemStat::AttackRange,
        delta,
    )
}

pub(super) fn resume(
    world: &World,
    state: &AbilityWireState,
    visible: &impl Fn(u32) -> bool,
    out: &mut Vec<Message>,
) {
    for (&source, active) in &state.idris_bonuses {
        if visible(source) && active.until > world.tick {
            let duration = (active.until - world.tick) as f32 / TICK_HZ as f32;
            out.push(bonus(source, active.instance, duration));
            out.push(range_change(source, IDRIS_POST_ABILITY_RANGE));
        }
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    out: &mut AbilityTickFrames,
) {
    for (i, hero) in world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == Kind::Hero && e.type_id == EntityTemplate::Idris.as_raw())
    {
        let source = hero.id;
        let route = TargetedDelivery::VisibleTo {
            source,
            target: None,
        };
        let Some((until, delay)) = world.idris_post_ability(i) else {
            if state.idris_bonuses.remove(&source).is_some() {
                out.impact_and_cleanup
                    .push((route, vec![range_change(source, -IDRIS_POST_ABILITY_RANGE)]));
            }
            continue;
        };
        if state
            .idris_bonuses
            .get(&source)
            .is_some_and(|active| active.until == until)
        {
            continue;
        }
        let instance = state.alloc_buff();
        let mut batch = vec![bonus(source, instance, IDRIS_POST_ABILITY_SECONDS)];
        if state
            .idris_bonuses
            .insert(source, PostAbility { until, instance })
            .is_none()
        {
            batch.push(range_change(source, IDRIS_POST_ABILITY_RANGE));
        }
        if events.iter().any(|e| {
            matches!(e, Event::Combat(CombatEvent::AbilityProjectile {
            source: caster, slot: AbilitySlot::B, ..
        }) if *caster == source)
        }) {
            batch.push(packets::modify_cooldown(
                u32::from(wire_id(source)),
                SHARED_ATTACK_KEY,
                delay,
                CooldownMode::Set,
            ));
        }
        out.cast_and_launch.push((route, batch));
    }

    for event in events {
        let Event::Combat(CombatEvent::Damage {
            source,
            target,
            effect: ImpactEffect::IdrisChakram,
            amount,
            ..
        }) = *event
        else {
            continue;
        };
        if amount <= 0. {
            continue;
        }
        let caster = u32::from(wire_id(source));
        let victim = u32::from(wire_id(target));
        let reveal = (!world.is_5v5_enabled()
            && world
                .entities
                .gameplay_index(target)
                .is_some_and(|i| world.entities[i].kind == Kind::Hero))
        .then(|| {
            [(caster, victim), (victim, caster)].map(|(to, from)| {
                packets::grant_effect(
                    to,
                    from,
                    state.alloc_buff(),
                    Def::RevealToBestowersTeam,
                    REVEAL_SECONDS,
                    None,
                )
            })
        });
        let mark = packets::grant_effect(
            victim,
            caster,
            state.alloc_buff(),
            Def::IdrisBChakramImpact,
            MARK_SECONDS,
            None,
        );
        let observer = reveal
            .iter()
            .flatten()
            .cloned()
            .chain([mark.clone()])
            .collect();
        out.impact_and_cleanup.push((
            TargetedDelivery::Observers {
                source,
                target: Some(target),
            },
            observer,
        ));
        out.chakram_hits.push(Contact {
            caster,
            victim,
            reveal,
            mark,
        });
    }
}

#[derive(Clone, Debug)]
pub(super) struct Contact {
    caster: u32,
    victim: u32,
    reveal: Option<[Message; 2]>,
    mark: Message,
}

fn impact(message: &Message) -> Option<ImpactBody> {
    message
        .is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&message.body).ok())
        .flatten()
}

impl AbilityTickFrames {
    // Match only delivered hits. A simultaneous 832 pulse (#99312) has
    // different presentation. Lifesteal, if present, precedes 830.
    pub(crate) fn place_chakram_hits(&self, frames: &mut [crate::replication::SeatTickFrame]) {
        if self.chakram_hits.is_empty() {
            return;
        }
        for frame in frames {
            let hits = &mut frame.phase4_impacts_health;
            let mut cursor = 0;
            for contact in &self.chakram_hits {
                let Some(index) = hits[cursor..].iter().position(|m| {
                    impact(m).is_some_and(|p| {
                        p.word == CHAKRAM_PRESENTATION
                            && p.source == contact.caster
                            && p.target == contact.victim
                            && p.operand < 0.
                    })
                }) else {
                    continue;
                };
                let at = cursor + index;
                let heal = hits.get(at + 1).and_then(impact).is_some_and(|p| {
                    p.target == contact.caster && p.source == u32::MAX && p.operand > 0.
                });
                let end = at + 1 + usize::from(heal);
                hits.insert(end, contact.mark.clone());
                cursor = end + 1;
                if let Some(reveal) = &contact.reveal {
                    hits.splice(at..at, reveal.iter().cloned());
                    cursor += reveal.len();
                }
            }
        }
    }
}
