//! The Solo c65272bb beam packets carry the origin of each hop separately
//! from Varya. Their short, overlapping instances expire without a cancel.

use super::{
    AbilityTickFrames, AbilityWireState, ProjectileScope, TargetedDelivery, View, seconds_to_ticks,
    wire_id,
};
use crate::Message;
use halcyon_protocol::{BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix};
use halcyon_sim::{CombatEvent, Event, HeroAbilityEvent, SimBuffKind, TICK_HZ, World};

use crate::abilities::cooldowns::SHARED_ATTACK_KEY as CHAIN_COOLDOWN_KEY;

const STORM_COOLDOWN_KEY: u32 = halcyon_data::fnv1a_32_const("Ability__Varya__C");

pub(super) mod arc;

// ARAL 00 #21930, #63705, #92746 and ARAL 07 #18121. Each rank
// adds an independent permanent 960 and exactly ten attack speed points.
pub(super) fn passive(actor: u32, instance: u32) -> [Message; 2] {
    let wire = u32::from(wire_id(actor));
    [
        super::packets::grant_effect(
            wire,
            wire,
            instance,
            Def::VaryaPassiveAttackSpeed,
            -1.,
            None,
        ),
        super::packets::attribute_delta(
            wire,
            u32::MAX,
            halcyon_sim::NativeItemStat::AttackSpeed,
            0.1,
        ),
    ]
}

pub(in crate::abilities) fn learn(
    world: &World,
    state: &mut AbilityWireState,
    index: usize,
    slot: halcyon_sim::AbilitySlot,
    batch: &mut Vec<Message>,
) {
    if !world.is_aral_lane()
        || slot != halcyon_sim::AbilitySlot::C
        || world.entities[index].type_id != halcyon_data::EntityTemplate::Varya.as_raw()
    {
        return;
    }
    let source = world.entities[index].id;
    let instance = state.alloc_buff();
    state.varya_passives.push((source, instance));
    batch.extend(passive(source, instance));
}

#[derive(Clone, Copy, Debug)]
enum Effect {
    Damage,
    Beam,
    Primary,
    Secondary { previous: u32 },
    SpearBeam { previous: u32 },
    ArcBeam,
    Barrier { amount: f32 },
    Watch { quick: bool },
    Impact,
    StormCast { started: u64 },
    Storm,
    EnemyWarning,
    Windup,
    StrikeHit(Def),
    QuickSpear,
    Speed { cooldown: Option<f32> },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Pulse {
    source: u32,
    target: u32,
    effect: Effect,
    prefix: BuffPrefix,
    pub(super) expires: u64,
}

impl Pulse {
    fn start(
        state: &mut AbilityWireState,
        tick: u64,
        source: u32,
        target: u32,
        effect: Effect,
    ) -> Self {
        // Preserve the recorded binary16 values. In particular the spear
        // impact is 0x34cc, one unit below round-to-nearest 0.3.
        let (definition, duration_bits) = match effect {
            Effect::Damage => (Def::VaryaBeamDamage, 0x3266),
            Effect::Beam => (Def::VaryaBeamFx, 0x3666),
            Effect::Primary => (Def::VaryaChainBeamPrimary, 0x3666),
            Effect::Secondary { .. } => (Def::VaryaChainBeamSecondary, 0x3666),
            Effect::SpearBeam { .. } => (Def::VaryaSpearBeam, 0x3666),
            Effect::ArcBeam => (Def::VaryaBDamageBeam, 0x34cc),
            Effect::Barrier { .. } => (Def::VaryaBBarrier, 0x4000),
            Effect::Watch { quick } => (
                Def::VaryaSpearWatchForStun,
                if quick { 0x3800 } else { 0x3c66 },
            ),
            Effect::Impact => (Def::VaryaSpearImpact, 0x34cc),
            Effect::StormCast { .. } => (Def::VaryaStormCast, 0x40cc),
            Effect::Storm => (Def::VaryaStorm, 0x4900),
            Effect::EnemyWarning => (Def::VaryaStormWarning, 0x4633),
            Effect::Windup => (Def::VaryaStormWindup, 0x4000),
            Effect::StrikeHit(def) => (def, 0x4000),
            Effect::QuickSpear => (Def::VaryaQuickSpearAvailable, 0x4100),
            Effect::Speed { .. } => (Def::SpeedDecayingUsingBuffVar, 0x4066),
        };
        let prefix = BuffPrefix {
            target: u32::from(wire_id(target)),
            source: u32::from(wire_id(source)),
            duration_bits,
            instance: state.alloc_buff(),
            definition: definition.as_raw(),
        };
        let pulse = Self {
            source,
            target,
            effect,
            prefix,
            expires: tick + seconds_to_ticks(prefix.duration()),
        };
        // Live refreshes use fresh instances. Checkpoints at 60.015s
        // and 90.037s still name the first uninterrupted speed instance.
        // ARAL 01 cancels the original 968 even after a second dash refreshed it.
        if matches!(effect, Effect::Speed { .. } | Effect::QuickSpear)
            && let Some(active) = state.varya_pulses.iter_mut().find(|p| {
                p.source == source && p.expires > tick && p.prefix.definition == prefix.definition
            })
        {
            active.expires = pulse.expires;
        } else {
            state.varya_pulses.push(pulse);
        }
        pulse
    }

    pub(super) fn visible(&self, visible: impl Fn(u32) -> bool) -> bool {
        visible(self.source)
            && visible(self.target)
            && match self.effect {
                Effect::Secondary { previous } | Effect::SpearBeam { previous } => {
                    visible(previous)
                }
                _ => true,
            }
    }

    pub(super) fn hit(self) -> Option<(u32, u32, Def)> {
        let marker = match self.effect {
            Effect::Damage => Def::VaryaBeamDamage,
            Effect::Primary => Def::VaryaChainBeamPrimary,
            Effect::Secondary { .. } => Def::VaryaChainBeamSecondary,
            Effect::SpearBeam { .. } => Def::VaryaSpearBeam,
            Effect::ArcBeam => Def::VaryaBDamageBeam,
            Effect::Impact => Def::VaryaSpearImpact,
            Effect::StrikeHit(def) => def,
            Effect::StormCast { .. }
            | Effect::Storm
            | Effect::Windup
            | Effect::EnemyWarning
            | Effect::Watch { .. }
            | Effect::Beam
            | Effect::Barrier { .. }
            | Effect::QuickSpear
            | Effect::Speed { .. } => {
                return None;
            }
        };
        Some((self.source, self.target, marker))
    }

    fn encode(self, remaining: Option<f32>) -> Message {
        let mut prefix = self.prefix;
        if let Some(seconds) = remaining {
            prefix.set_duration(seconds.min(prefix.duration()));
        }
        let words = match self.effect {
            Effect::Beam | Effect::Primary => Some([0, 0, prefix.source, 1]),
            Effect::Secondary { previous } | Effect::SpearBeam { previous } => {
                Some([0, 0, u32::from(wire_id(previous)), 0])
            }
            Effect::ArcBeam => Some([0, 0, prefix.source, 0]),
            Effect::Speed { .. } => Some([1.1_f32.to_bits(), 0, 0, 0]),
            // ARAL 00 #34272, #64788, #84140 and ARAL 07 #18244,
            // #41058. The first word tracks time since StartSimulation.
            Effect::StormCast { started } => {
                Some([(started as f32 / TICK_HZ as f32).to_bits(), 0, 0, 0])
            }
            _ => remaining.map(|_| [0; 4]),
        };
        BuffApplication {
            prefix,
            extras: words.map(|words| BuffExtras { stacks: 1, words }),
            suffix: &[],
        }
        .to_message()
        .expect("Varya pulse")
    }

    pub(super) fn live(self) -> Message {
        self.encode(None)
    }

    pub(super) fn launch(self) -> impl Iterator<Item = Message> {
        let cooldown = match self.effect {
            Effect::Speed {
                cooldown: Some(seconds),
            } => Some(super::packets::modify_cooldown(
                self.prefix.source,
                CHAIN_COOLDOWN_KEY,
                seconds,
                halcyon_protocol::CooldownMode::Set,
            )),
            _ => None,
        };
        std::iter::once(self.live()).chain(cooldown)
    }

    pub(super) fn reconnect(self, tick: u64) -> Option<Message> {
        (self.expires > tick)
            .then(|| self.encode(Some((self.expires - tick) as f32 / TICK_HZ as f32)))
    }
}

// The quick window can expire between 0416 and the actual launch.
// Keep the child play's exact coordinates (including elevation) and form.
#[derive(Clone, Copy, Debug)]
pub(in crate::abilities) struct Spear {
    pub(super) coordinates: [f32; 3],
    pub(super) quick: bool,
}

pub(in crate::abilities) fn begin_spear(
    state: &mut AbilityWireState,
    source: u32,
    tick: u64,
    play: halcyon_protocol::PlayPointAbilityBody,
    batch: &mut Vec<Message>,
) {
    let quick = halcyon_data::lookup_hero_ability_slots_by_raw(
        halcyon_data::EntityTemplate::Varya.as_raw(),
    )
    .and_then(|slots| slots.index_of("Ability__Varya__A_Quick"))
        == Some(play.selector);
    state.spear_casts.insert(
        source,
        Spear {
            coordinates: play.coordinates,
            quick,
        },
    );
    // ff8a37e1 #27508..27509: quick cancels 968 and watches for 0.5s.
    // Normal uses the 1.1s watch.
    if quick && let Some(buff) = take_quick_spear(state, source) {
        batch.extend(super::packets::end_buff(buff.target, buff.instance, false));
    }
    batch.push(Pulse::start(state, tick, source, source, Effect::Watch { quick }).live());
}

pub(super) fn storm(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    cost: f32,
    frames: &mut AbilityTickFrames,
) {
    use halcyon_sim::AbilitySlot;
    let Some(index) = world.entities.iter().position(|e| e.id == source) else {
        return;
    };
    let actor = world.entities.view(index);
    let Some(selector) = super::catalog::primary_selector(actor.type_id, AbilitySlot::C) else {
        return;
    };
    state
        .cast_started
        .insert((source, super::data_slot(AbilitySlot::C)), selector);
    let started = world.tick;
    let mut out = Vec::new();
    if cost > 0. {
        out.push(crate::abilities::legacy::energy::payment(source, cost));
    }
    // ARAL 00 #34553..34555: a moving Varya stops between the energy debit and PlayTargetAbility.
    let origin = actor.position();
    if world
        .entities
        .movement_step(index, started.saturating_sub(1))
        .is_some()
    {
        out.push(crate::replication::slots::point_move::stop(
            world, source, origin,
        ));
    }
    out.push(Message::ability_target_used(
        wire_id(source).into(),
        u32::MAX,
        selector,
    ));
    super::field::reveal_cast(source, origin, state, &mut out);
    for effect in [Effect::StormCast { started }, Effect::Storm] {
        out.push(Pulse::start(state, started, source, source, effect).live());
    }
    frames.cast_and_launch.push((
        TargetedDelivery::VisibleTo {
            source,
            target: None,
        },
        out,
    ));
    // Warning reaches the enemy even when the caster is in the fog.
    let targets: Vec<_> = world
        .entities
        .iter_views()
        .filter(|e| e.kind == halcyon_sim::Kind::Hero && e.team != actor.team && e.hp() > 0.)
        .map(|e| e.id)
        .collect();
    for target in targets.into_iter().rev() {
        let pulse = Pulse::start(state, started, source, target, Effect::EnemyWarning);
        frames.cast_and_launch.push((
            TargetedDelivery::AllDeclared { actor: target },
            vec![pulse.live()],
        ));
    }
}

pub(super) fn advance_storm(
    world: &World,
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
) {
    let tick = world.tick;
    for i in 0..state.varya_pulses.len() {
        let pulse = state.varya_pulses[i];
        if matches!(pulse.effect, Effect::StormCast { started } if tick == started + TICK_HZ) {
            let source = pulse.source;
            let windup = Pulse::start(state, tick, source, source, Effect::Windup);
            frames.cast_and_launch.push((
                TargetedDelivery::VisibleTo {
                    source,
                    target: None,
                },
                vec![windup.live()],
            ));
        }
    }
}

/// ff8a37e1 #36651 and #66840. The simulation emits EffectCooldownStarted
/// only for a released storm, even if death already cleared its buff.
pub(super) fn finish_storm(
    world: &World,
    source: u32,
    seconds: f32,
    frames: &mut AbilityTickFrames,
) {
    if world.entities.gameplay_index(source).is_some_and(|idx| {
        world.entities[idx].type_id == halcyon_data::EntityTemplate::Varya.as_raw()
    }) {
        frames.impact_and_cleanup.push((
            TargetedDelivery::VisibleTo {
                source,
                target: None,
            },
            vec![super::packets::modify_cooldown(
                wire_id(source).into(),
                STORM_COOLDOWN_KEY,
                seconds,
                halcyon_protocol::CooldownMode::Set,
            )],
        ));
    }
}

pub(super) fn cancel_storm(
    state: &mut AbilityWireState,
    source: u32,
    frames: &mut AbilityTickFrames,
) {
    state.varya_pulses.retain(|p| {
        if p.source != source
            || !matches!(
                p.effect,
                Effect::StormCast { .. } | Effect::Storm | Effect::Windup | Effect::EnemyWarning
            )
        {
            return true;
        }
        if let Some(end) = super::packets::end_buff(p.prefix.target, p.prefix.instance, false) {
            frames
                .impact_and_cleanup
                .push((TargetedDelivery::AllDeclared { actor: p.target }, vec![end]));
        }
        false
    });
}

/// Barrier settlement still needs the pulse on its last tick.
pub(in crate::abilities) fn expire(state: &mut AbilityWireState, tick: u64) {
    state.varya_pulses.retain(|pulse| {
        pulse.expires > tick
            || pulse.expires == tick && matches!(pulse.effect, Effect::Barrier { .. })
    });
}

pub(super) fn spear_beam(
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    previous: u32,
    tick: u64,
) -> Message {
    Pulse::start(state, tick, source, target, Effect::SpearBeam { previous }).live()
}

fn strike_effect(template: halcyon_data::CombatChildTemplate) -> Option<Effect> {
    use halcyon_data::CombatChildTemplate as Child;
    let def = match template {
        Child::VaryaStrikeA => Def::VaryaStrikeHitA,
        Child::VaryaStrikeB => Def::VaryaStrikeHitB,
        Child::VaryaStrikeC => Def::VaryaStrikeHitC,
        Child::VaryaStrikeTalent => Def::VaryaStrikeHitTalent,
        _ => return None,
    };
    Some(Effect::StrikeHit(def))
}

pub(super) fn storm_impact(
    state: &mut AbilityWireState,
    tick: u64,
    source: u32,
    target: u32,
    template: halcyon_data::CombatChildTemplate,
) -> Option<Message> {
    Some(Pulse::start(state, tick, source, target, strike_effect(template)?).live())
}

pub(in crate::abilities) fn spear_impact(
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    tick: u64,
) -> Message {
    Pulse::start(state, tick, source, target, Effect::Impact).live()
}

pub(super) fn quick_spear(state: &mut AbilityWireState, source: u32, tick: u64) -> Message {
    Pulse::start(state, tick, source, source, Effect::QuickSpear).live()
}

pub(super) fn take_quick_spear(state: &mut AbilityWireState, source: u32) -> Option<BuffPrefix> {
    let pos = state
        .varya_pulses
        .iter()
        .position(|pulse| pulse.source == source && matches!(pulse.effect, Effect::QuickSpear))?;
    Some(state.varya_pulses.remove(pos).prefix)
}

/// Native Varya beam and impact definitions with f2c=1 survive ActorDeath on their target.
pub(super) fn clear_on_death(
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
    victim: u32,
) {
    let survives = |pulse: &Pulse| {
        pulse.target != victim
            || halcyon_protocol::NativeBuffFlags::from_raw(pulse.prefix.definition)
                .is_some_and(halcyon_protocol::NativeBuffFlags::survives_death)
    };
    state.varya_pulses.retain(survives);
    // Observers receive these launches after ActorDeath has already cleared the victim.
    frames.observer_beams.retain(survives);
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    scope: ProjectileScope,
    event: &Event,
    sent: &[crate::replication::SeatTickFrame],
    frames: &mut AbilityTickFrames,
) {
    let (source, target, effect) = match *event {
        Event::Combat(CombatEvent::Damage {
            source,
            target,
            effect: halcyon_sim::ImpactEffect::VaryaSpearHop { previous },
            ..
        }) if scope != ProjectileScope::Aral => (source, target, Effect::SpearBeam { previous }),
        Event::HeroAbility(HeroAbilityEvent::VaryaArcHit { source, target, .. }) => {
            (source, target, Effect::ArcBeam)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaBasicHit { source, target }) => {
            (source, target, Effect::Damage)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaBeamRefresh { source, target }) => {
            (source, target, Effect::Beam)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaFallenPrimary { source, target }) => {
            (source, target, Effect::Primary)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaStrikeHit {
            source,
            target,
            template,
        }) => {
            let Some(strike) = strike_effect(template) else {
                return;
            };
            (source, target, strike)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaSpearHit { source, target, .. }) => {
            (source, target, Effect::Impact)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaSpeed {
            source,
            chain_target,
            cooldown_seconds,
        }) => (
            source,
            chain_target.unwrap_or(source),
            Effect::Speed {
                cooldown: chain_target.map(|_| cooldown_seconds),
            },
        ),
        Event::Combat(CombatEvent::BuffApplied { buff, .. }) => {
            let effect = match buff.kind {
                SimBuffKind::VaryaChainBeamPrimary => Effect::Primary,
                SimBuffKind::VaryaChainBeamSecondary => {
                    // The simulation marks targets in bounce order. Never
                    // reconstruct a missing hop from a previous attack.
                    let Some(previous) = state.varya_pulses.iter().rev().find(|p| {
                        p.source == buff.source
                            && p.expires == world.tick + seconds_to_ticks(0.4)
                            && matches!(p.effect, Effect::Primary | Effect::Secondary { .. })
                    }) else {
                        return;
                    };
                    Effect::Secondary {
                        previous: previous.target,
                    }
                }
                _ => return,
            };
            (buff.source, buff.target, effect)
        }
        _ => return,
    };
    let arc_landing = state
        .arc_recursions
        .get(&source)
        .is_some_and(super::arc_recursion::Window::last_dash);
    let mut emit = |effect, target, after_damage: bool| {
        let pulse = Pulse::start(state, world.tick, source, target, effect);
        frames.observer_beams.push(pulse);
        let mut contact = pulse
            .hit()
            .filter(|_| world.is_aral_lane() || world.is_5v5_enabled())
            .map(|(_, _, marker)| {
                let trailing = matches!(effect, Effect::Damage).then(|| {
                    let beam = Pulse::start(state, world.tick, source, target, Effect::Beam);
                    frames.observer_beams.push(beam);
                    beam.live()
                });
                super::reveal::Pending {
                    source,
                    target,
                    marker,
                    message: pulse.live(),
                    trailing,
                    reward: arc::Reward::for_contact(event),
                    seats: Vec::new(),
                }
            });
        let deliveries = if after_damage {
            &mut frames.impact_and_cleanup
        } else {
            &mut frames.cast_and_launch
        };
        for (seat, view) in views.iter().enumerate() {
            let Some(viewer) = world.entities.get(seat) else {
                continue;
            };
            if pulse.visible(|id| {
                if !view.knows(id) {
                    return false;
                }
                if let Some(index) = world.entities.gameplay_index(id)
                    && (!world.is_aral_lane() || world.entities.hp(index) > 0.)
                {
                    return world.entities[index].team == viewer.team
                        || (scope == ProjectileScope::FullMap && !world.is_stealthed(index))
                        || world.visible_index(viewer.team, index);
                }
                // 8410 is removed by the simulation after the basic hit,
                // but its scene slot survives from 0430 until 040B. Only a
                // witness may draw the beam through that fallen primary.
                if !(world.is_5v5_enabled() || world.is_aral_lane()) || id == source {
                    return false;
                }
                if id == target
                    && sent.get(seat).is_some_and(|frame| {
                        super::reveal::witnessed_lethal_impact(
                            frame,
                            source,
                            target,
                            world.is_aral_lane(),
                        )
                    })
                {
                    return true;
                }
                view.mirror.can_emit_respawn(id)
                    && match effect {
                        Effect::Beam | Effect::Primary => id == target,
                        Effect::Damage if world.is_aral_lane() => id == target,
                        Effect::Secondary { previous } | Effect::SpearBeam { previous } => {
                            id == previous
                        }
                        _ => false,
                    }
            }) {
                if let Some(pending) = &mut contact {
                    pending.seats.push(seat);
                } else {
                    deliveries.push((
                        TargetedDelivery::PrivateSeat(seat),
                        pulse.launch().collect(),
                    ));
                }
            }
        }
        frames.pending_beams.extend(contact);
    };
    match effect {
        Effect::Damage => {
            emit(Effect::Damage, target, false);
            if !world.is_5v5_enabled() && !world.is_aral_lane() {
                emit(Effect::Beam, target, true);
            }
        }
        Effect::Speed { cooldown } => {
            // Both Rise and ARAL refresh the beam before the chain.
            if cooldown.is_some() && !world.is_5v5_enabled() && !world.is_aral_lane() {
                emit(Effect::Beam, target, false);
            }
            emit(effect, source, arc_landing && cooldown.is_none());
        }
        _ => emit(effect, target, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Opcode;

    #[test]
    fn varya_solo_hero_and_minion_beam_bodies_match_c65272bb() {
        // 38.733–40.875s: Varya (1518) vs Baron (1523).
        // 51.667s: the second hop connects minions 8444 and 8470.
        let bodies: &[(Effect, u32, u32, &[u8])] = &[
            (
                Effect::Watch { quick: false },
                19,
                8894,
                &[
                    0, 0, 0x05, 0xee, 0, 0, 0x05, 0xee, 0x3c, 0x66, 0, 0, 0x22, 0xbe, 0x03, 0xc5,
                ],
            ),
            (
                Effect::Impact,
                24,
                8957,
                &[
                    0, 0, 0x05, 0xf3, 0, 0, 0x05, 0xee, 0x34, 0xcc, 0, 0, 0x22, 0xfd, 0x03, 0xc6,
                ],
            ),
            (
                Effect::Damage,
                24,
                8974,
                &[
                    0, 0, 0x05, 0xf3, 0, 0, 0x05, 0xee, 0x32, 0x66, 0, 0, 0x23, 0x0e, 0x03, 0xc1,
                ],
            ),
            (
                Effect::Beam,
                24,
                8975,
                &[
                    0, 0, 0x05, 0xf3, 0, 0, 0x05, 0xee, 0x36, 0x66, 0, 0, 0x23, 0x0f, 0x03, 0xc2,
                    0, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x05, 0xee, 0, 0, 0, 0x01,
                ],
            ),
            (
                Effect::Speed {
                    cooldown: Some(1.1),
                },
                19,
                9003,
                &[
                    0, 0, 0x05, 0xee, 0, 0, 0x05, 0xee, 0x40, 0x66, 0, 0, 0x23, 0x2b, 0, 0x37, 0,
                    0x01, 0x3f, 0x8c, 0xcc, 0xcd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            ),
            (
                Effect::Primary,
                24,
                9004,
                &[
                    0, 0, 0x05, 0xf3, 0, 0, 0x05, 0xee, 0x36, 0x66, 0, 0, 0x23, 0x2c, 0x03, 0xc3,
                    0, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x05, 0xee, 0, 0, 0, 0x01,
                ],
            ),
            (
                Effect::Secondary { previous: 6945 },
                6971,
                9737,
                &[
                    0, 0, 0x21, 0x16, 0, 0, 0x05, 0xee, 0x36, 0x66, 0, 0, 0x26, 0x09, 0x03, 0xc4,
                    0, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x20, 0xfc, 0, 0, 0, 0,
                ],
            ),
        ];
        for &(effect, target, instance, expected) in bodies {
            let mut state = AbilityWireState {
                next_buff_instance: instance,
                ..Default::default()
            };
            let pulse = Pulse::start(&mut state, 0, 19, target, effect);
            let actual = pulse.live();
            assert!(actual.is(if expected.len() == 16 {
                Opcode::ApplyBuffCompact
            } else {
                Opcode::ApplyBuffExtended
            }));
            assert_eq!(&actual.body[..], expected);
        }
    }

    #[test]
    fn clear_on_death_matches_native_survives_death_for_all_pulse_effects() {
        let effects = [
            Effect::Damage,
            Effect::Beam,
            Effect::Primary,
            Effect::Secondary { previous: 2 },
            Effect::SpearBeam { previous: 2 },
            Effect::ArcBeam,
            Effect::Barrier { amount: 100.0 },
            Effect::Watch { quick: false },
            Effect::Impact,
            Effect::StormCast { started: 0 },
            Effect::Storm,
            Effect::EnemyWarning,
            Effect::Windup,
            Effect::StrikeHit(Def::VaryaStrikeHitA),
            Effect::StrikeHit(Def::VaryaStrikeHitB),
            Effect::StrikeHit(Def::VaryaStrikeHitC),
            Effect::StrikeHit(Def::VaryaStrikeHitTalent),
            Effect::QuickSpear,
            Effect::Speed { cooldown: None },
        ];
        let mut state = AbilityWireState::default();
        let mut frames = AbilityTickFrames::default();
        for effect in effects {
            let pulse = Pulse::start(&mut state, 0, 1, 2, effect);
            frames.observer_beams.push(pulse);
        }
        clear_on_death(&mut state, &mut frames, 2);

        let expected = vec![
            Def::VaryaBeamDamage.as_raw(),
            Def::VaryaBeamFx.as_raw(),
            Def::VaryaChainBeamPrimary.as_raw(),
            Def::VaryaChainBeamSecondary.as_raw(),
            Def::VaryaSpearBeam.as_raw(),
            Def::VaryaBDamageBeam.as_raw(),
            Def::VaryaSpearImpact.as_raw(),
        ];
        let actual_pulses: Vec<u16> = state
            .varya_pulses
            .iter()
            .map(|p| p.prefix.definition)
            .collect();
        let actual_beams: Vec<u16> = frames
            .observer_beams
            .iter()
            .map(|p| p.prefix.definition)
            .collect();
        assert_eq!(actual_pulses, expected);
        assert_eq!(actual_beams, expected);
    }
}
