//! Solo Rise c65272bb. These short applications describe an observed hit.
//! They never authorize a declaration, change fog, or reveal a hidden source.

use super::{
    AbilityTickFrames, AbilityWireState, CombatEvent, EntityTemplate, Event, Kind, Message,
    TICK_HZ, TargetedDelivery, View, World, seconds_to_ticks, wire_id,
};
use crate::replication::SeatTickFrame;
use crate::replication::messages::VARYA_CHAIN_PRIMARY_PRESENTATION;
use halcyon_protocol::{
    BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, Fields, ImpactBody, Opcode,
};
use halcyon_sim::{DamageOrigin, ImpactEffect};

#[derive(Clone, Copy)]
pub(super) struct Active {
    source: u32,
    target: u32,
    prefix: BuffPrefix,
    expires: u64,
    visible: [bool; 2],
}

fn seen(world: &World, team: u8, index: usize) -> bool {
    world.entities.hp(index) > 0. && !world.is_stealthed(index) && world.visible_index(team, index)
}

impl Active {
    pub(super) fn snapshot(self, world: &World, view: &View, team: u8) -> Option<Message> {
        if self.visible.get(usize::from(team)) != Some(&true)
            || self.expires <= world.tick
            || ![self.source, self.target].into_iter().all(|id| {
                view.knows(id)
                    && world
                        .entities
                        .gameplay_index(id)
                        .is_some_and(|i| seen(world, team, i))
            })
        {
            return None;
        }
        let mut prefix = self.prefix;
        prefix.set_duration((self.expires - world.tick) as f32 / TICK_HZ as f32);
        BuffApplication {
            prefix,
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .ok()
    }
}

fn apply(
    state: &mut AbilityWireState,
    tick: Option<u64>,
    source: u32,
    target: u32,
    def: Def,
    duration: f32,
    visible: [bool; 2],
) -> Message {
    let mut prefix = BuffPrefix::timed_self(
        u32::from(wire_id(target)),
        state.alloc_buff(),
        def,
        duration,
    );
    prefix.source = u32::from(wire_id(source));
    let live = BuffApplication {
        prefix,
        extras: None,
        suffix: &[0; 6],
    }
    .to_message()
    .expect("compact Rise reveal");
    let Some(tick) = tick else {
        return live;
    };
    let expires = tick + seconds_to_ticks(duration);
    // At 50.042s the 9203 camp still has 9490, refreshed by 9526
    // and 9559. Its remaining duration is relative to the last hit.
    if def == Def::RevealToBestowersTeam
        && let Some(active) = state.rise_reveals.iter_mut().find(|a| {
            a.source == source && a.target == target && a.prefix.definition == def.as_raw()
        })
    {
        active.expires = expires;
        active.visible = visible;
    } else {
        state.rise_reveals.push(Active {
            source,
            target,
            prefix,
            expires,
            visible,
        });
    }
    live
}

fn matches_damage(msg: &Message, source: u32, target: u32) -> bool {
    msg.is(Opcode::HealthImpact)
        && ImpactBody::read_body(&msg.body)
            .is_ok_and(|hit| hit.source == source && hit.target == target && hit.operand < 0.)
}

pub(super) fn witnessed_lethal_impact(frame: &SeatTickFrame, source: u32, target: u32) -> bool {
    let from = u32::from(wire_id(source));
    let to = u32::from(wire_id(target));
    frame.visible_deaths.contains(&target)
        && frame
            .phase4_impacts_health
            .iter()
            .any(|m| matches_damage(m, from, to))
}

#[derive(Clone, Debug)]
pub(super) struct Hit {
    source: u32,
    target: u32,
    visible: [bool; 2],
    before: Vec<Message>,
    after: Option<Message>,
    marker: Option<Def>,
}

impl Hit {
    fn place(&self, frame: &mut SeatTickFrame) {
        let source = u32::from(wire_id(self.source));
        let target = u32::from(wire_id(self.target));
        let impacts = &mut frame.phase4_impacts_health;
        let matching_hit = |msg: &Message| matches_damage(msg, source, target);
        // At 107.874s a basic attack on the same actor precedes the chain
        // under one recording timestamp. Only its 1/crystal owns 963.
        let primary = self.marker == Some(Def::VaryaChainBeamPrimary);
        let index = impacts.iter().position(|msg| {
            matching_hit(msg)
                && (!primary
                    || ImpactBody::read_body(&msg.body).is_ok_and(|hit| {
                        hit.word == VARYA_CHAIN_PRIMARY_PRESENTATION
                            && hit.impact_type() == halcyon_protocol::HealthImpactType::Crystal
                    }))
        });
        let launch = &mut frame.phase3_cast_launch;
        let find_marker = |messages: &[Message], def: Def| {
            messages.iter().position(|m| {
                matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.source == source
                && b.prefix.target == target && b.prefix.definition == def.as_raw())
            })
        };
        let marker = self.marker.and_then(|def| find_marker(launch, def));
        if self.marker.is_some() && marker.is_none() {
            return;
        }
        if let Some(i) = index {
            // At 51.667s each hop's 964 immediately precedes its own hit
            // and each 63 follows it, before the next hop.
            if let Some(after) = &self.after {
                // The primary can have a second weapon impact on the
                // same actor before 63 (51.667s, target 8410).
                let companion = primary
                    && impacts.get(i + 1).is_some_and(|next| {
                        matching_hit(next)
                            && ImpactBody::read_body(&next.body).is_ok_and(|hit| {
                                hit.impact_type() == halcyon_protocol::HealthImpactType::Weapon
                            })
                    });
                impacts.insert(i + 1 + usize::from(companion), after.clone());
                if self.marker == Some(Def::VaryaBeamDamage)
                    && let Some(beam) = find_marker(&frame.phase5_cleanup_clock, Def::VaryaBeamFx)
                {
                    impacts.insert(i + 2, frame.phase5_cleanup_clock.remove(beam));
                }
            }
            impacts.splice(
                i..i,
                marker
                    .map(|j| launch.remove(j))
                    .into_iter()
                    .chain(self.before.iter().cloned()),
            );
        } else if primary
            && !frame.visible_deaths.contains(&self.target)
            && let Some(j) = marker
            && let Some(after) = &self.after
        {
            // Six 963 pulses (including 87.587s) have no health delta.
            launch.insert(j + 1, after.clone());
        }
    }
}

impl AbilityTickFrames {
    pub(crate) fn place_rise_reveals(
        &self,
        world: &World,
        views: &[View],
        frames: &mut [SeatTickFrame],
    ) {
        for hit in &self.rise_hits {
            for ((view, frame), viewer) in views.iter().zip(frames.iter_mut()).zip(&world.entities)
            {
                if hit.visible.get(usize::from(viewer.team)) == Some(&true)
                    && view.knows(hit.source)
                    && view.knows(hit.target)
                {
                    hit.place(frame);
                }
            }
        }
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    events: &[Event],
    deliveries: &[SeatTickFrame],
    frames: &mut AbilityTickFrames,
) {
    state.rise_reveals.retain(|active| {
        active.expires > world.tick
            && [active.source, active.target].into_iter().all(|id| {
                world
                    .entities
                    .gameplay_index(id)
                    .is_some_and(|i| world.entities.hp(i) > 0. && !world.is_stealthed(i))
            })
    });
    // All 101 true-sight applications follow an accepted Varya pulse:
    // 34 basic hits, 33 primary hops, 31 secondary and 3 spears.
    let beams = frames.observer_beams.iter().filter_map(|pulse| {
        let (source, target, marker) = pulse.hit()?;
        Some((
            source,
            target,
            Some(marker),
            marker == Def::VaryaSpearImpact,
        ))
    });
    let mut dance_targets = std::collections::BTreeSet::new();
    let damage = events.iter().filter_map(|event| match *event {
        Event::Combat(CombatEvent::Damage {
            source,
            target,
            amount,
            effect,
            presentation,
            ..
        }) if amount > 0. && presentation.is_none_or(|p| p.origin != DamageOrigin::ItemProc) => {
            // Dance of Leaves applies two schools to the same victim but
            // the reciprocal 62s precede the first impact only (35.020s).
            if effect == ImpactEffect::InaraDanceOfLeaves && !dance_targets.insert((source, target))
            {
                return None;
            }
            let spell = matches!(
                effect,
                ImpactEffect::BaronMortar | ImpactEffect::InaraDanceOfLeaves
            );
            Some((source, target, None, spell))
        }
        _ => None,
    });
    for (source, target, marker, spell) in beams.chain(damage) {
        let Some(a) = world.entities.gameplay_index(source) else {
            continue;
        };
        let attacker = &world.entities[a];
        let b = world.entities.gameplay_index(target);
        let victim = b.map(|index| &world.entities[index]);
        if source == target
            || victim.is_some_and(|v| attacker.team == v.team)
            || (victim.is_none() && marker.is_none())
            || [source, target]
                .into_iter()
                .any(|id| wire_id(id) == u16::MAX)
            || (marker.is_some() && attacker.type_id != EntityTemplate::Varya.as_raw())
        {
            continue;
        }
        let victim_kind = victim.map(|victim| victim.kind);
        let camp = match (attacker.kind, victim_kind, b) {
            (Kind::Hero, Some(Kind::Neutral), Some(b)) => Some((source, target, b)),
            (Kind::Neutral, Some(Kind::Hero), _) => Some((target, source, a)),
            _ => None,
        }
        .filter(|&(_, _, i)| {
            marker.is_none()
                && matches!(
                    EntityTemplate::from_raw(world.entities[i].type_id),
                    Some(
                        EntityTemplate::HealingTreant
                            | EntityTemplate::GoldTreant
                            | EntityTemplate::CrystalTreant
                            | EntityTemplate::BigBear
                            | EntityTemplate::SmallBear
                    )
                )
        });
        let skill_hit = spell
            && attacker.kind == Kind::Hero
            && matches!(victim_kind, Some(Kind::Hero | Kind::Tower));
        if marker.is_none() && !skill_hit && camp.is_none() {
            continue;
        }
        // At 45.403 s Varya's lethal 041E is still followed by 63 before
        // death. Only use that exception with a witnessed, delivered hit.
        let fallen = b.is_none_or(|index| world.entities.hp(index) <= 0.);
        let visible = [0, 1].map(|team| {
            if !seen(world, team, a) || b.is_some_and(|index| world.is_stealthed(index)) {
                return false;
            }
            if let Some(b) = b
                && !fallen
            {
                return world.visible_index(team, b);
            }
            // The 963 at 58.490 s still carries a 63 after the primary died.
            // No sight state from a fallen actor survives a reconnect.
            views
                .iter()
                .zip(&world.entities)
                .enumerate()
                .any(|(seat, (view, viewer))| {
                    viewer.team == team
                        && (deliveries
                            .get(seat)
                            .is_some_and(|frame| witnessed_lethal_impact(frame, source, target))
                            || (marker == Some(Def::VaryaChainBeamPrimary)
                                && view.knows(target)
                                && view.mirror.can_emit_respawn(target)))
                })
        });
        if !visible.contains(&true) {
            continue;
        }
        let tick = (!fallen).then_some(world.tick);
        let mut reveal = |from, to, duration| {
            apply(
                state,
                tick,
                from,
                to,
                Def::RevealToBestowersTeam,
                duration,
                visible,
            )
        };
        let mut before = Vec::new();
        if let Some((hero, neutral, _)) = camp {
            // 274 camp hits in either direction always use the hero as source.
            before.push(reveal(hero, neutral, 2.2));
        } else if skill_hit {
            // Eleven reciprocal pairs against heroes and four single tower hits.
            if victim_kind == Some(Kind::Hero) {
                before.push(reveal(target, source, 1.5));
            }
            before.push(reveal(source, target, 1.5));
        }
        let after = marker.map(|_| {
            apply(
                state,
                tick,
                source,
                target,
                Def::RevealToBestowersTeamTrueSight,
                1.0,
                visible,
            )
        });
        frames.impact_and_cleanup.push((
            TargetedDelivery::Observers {
                source,
                target: Some(target),
            },
            before.iter().chain(&after).cloned().collect(),
        ));
        frames.rise_hits.push(Hit {
            source,
            target,
            visible,
            before,
            after,
            marker,
        });
    }
}
