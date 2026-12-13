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

#[derive(Clone, Copy, Debug)]
enum Effect {
    Damage,
    Beam,
    Primary,
    Secondary { previous: u32 },
    Watch { quick: bool },
    Impact,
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
            Effect::Watch { quick } => (
                Def::VaryaSpearWatchForStun,
                if quick { 0x3800 } else { 0x3c66 },
            ),
            Effect::Impact => (Def::VaryaSpearImpact, 0x34cc),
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
                Effect::Secondary { previous } => visible(previous),
                _ => true,
            }
    }

    pub(super) fn hit(self) -> Option<(u32, u32, Def)> {
        let marker = match self.effect {
            Effect::Damage => Def::VaryaBeamDamage,
            Effect::Primary => Def::VaryaChainBeamPrimary,
            Effect::Secondary { .. } => Def::VaryaChainBeamSecondary,
            Effect::Impact => Def::VaryaSpearImpact,
            Effect::Watch { .. } | Effect::Beam | Effect::QuickSpear | Effect::Speed { .. } => {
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
            Effect::Secondary { previous } => Some([0, 0, u32::from(wire_id(previous)), 0]),
            Effect::Speed { .. } => Some([1.1_f32.to_bits(), 0, 0, 0]),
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

pub(super) fn spear_watch(state: &mut AbilityWireState, source: u32, tick: u64) -> Message {
    Pulse::start(state, tick, source, source, Effect::Watch { quick: false }).live()
}

pub(in crate::abilities) fn aral_spear(
    state: &mut AbilityWireState,
    source: u32,
    tick: u64,
    quick: bool,
    batch: &mut Vec<Message>,
) {
    if quick {
        batch.extend(consume_quick_spear(state, source));
    }
    batch.push(Pulse::start(state, tick, source, source, Effect::Watch { quick }).live());
}

pub(in crate::abilities) fn expire(state: &mut AbilityWireState, tick: u64) {
    state.varya_pulses.retain(|pulse| pulse.expires > tick);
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

pub(super) fn consume_quick_spear(state: &mut AbilityWireState, source: u32) -> Option<Message> {
    let pos = state
        .varya_pulses
        .iter()
        .position(|pulse| pulse.source == source && matches!(pulse.effect, Effect::QuickSpear))?;
    let buff = state.varya_pulses.remove(pos).prefix;
    super::packets::end_buff(buff.target, buff.instance, false)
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
        Event::HeroAbility(HeroAbilityEvent::VaryaBasicHit { source, target }) => {
            (source, target, Effect::Damage)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaBeamRefresh { source, target }) => {
            (source, target, Effect::Beam)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaFallenPrimary { source, target }) => {
            (source, target, Effect::Primary)
        }
        Event::HeroAbility(HeroAbilityEvent::VaryaSpearHit { source, target }) => {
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
        Event::Combat(CombatEvent::BuffApplied { buff }) => {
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
    let mut emit = |effect, target, after_damage: bool| {
        let pulse = Pulse::start(state, world.tick, source, target, effect);
        frames.observer_beams.push(pulse);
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
                if let Some(index) = world.entities.gameplay_index(id) {
                    return world.entities[index].team == viewer.team
                        || (scope == ProjectileScope::FullMap && !world.is_stealthed(index))
                        || world.visible_index(viewer.team, index);
                }
                // 8410 is removed by the simulation after the basic hit,
                // but its scene slot survives from 0430 until 040B. Only a
                // witness may draw the beam through that fallen primary.
                if !world.is_5v5_enabled() || id == source {
                    return false;
                }
                if id == target
                    && sent.get(seat).is_some_and(|frame| {
                        super::reveal::witnessed_lethal_impact(frame, source, target)
                    })
                {
                    return true;
                }
                view.mirror.can_emit_respawn(id)
                    && match effect {
                        Effect::Beam | Effect::Primary => id == target,
                        Effect::Secondary { previous } => id == previous,
                        _ => false,
                    }
            }) {
                deliveries.push((
                    TargetedDelivery::PrivateSeat(seat),
                    pulse.launch().collect(),
                ));
            }
        }
    };
    match effect {
        Effect::Damage => {
            emit(Effect::Damage, target, false);
            emit(Effect::Beam, target, true);
        }
        Effect::Speed { cooldown } => {
            // On Rise the second 962 already played before the chain.
            if cooldown.is_some() && !world.is_5v5_enabled() {
                emit(Effect::Beam, target, false);
            }
            emit(effect, source, false);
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
}
