//! ARAL 06. Each pulse marks new contacts before it slows them. Bolts
//! start at the previous victim, after the hit that caused the bounce.
use super::{
    AbilityTickFrames, AbilityWireState, TargetedDelivery, field, packets, seconds_to_ticks,
    wire_id,
};
use crate::{Message, Opcode};
use halcyon_protocol::{
    BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, EntitySpawnBody, Fields,
    PlayPointAbilityBody,
};
use halcyon_sim::{
    AbilitySlot, CombatEvent, Event, HeroAbilityEvent, Position, ProjectileDefinition as Shot,
    TICK_HZ, VoxResonanceTrigger as Trigger,
};

pub(in crate::abilities) fn cast(
    state: &mut AbilityWireState,
    source: u32,
    slot: AbilitySlot,
    origin: Position,
    out: &mut Vec<Message>,
) {
    if let Some(play) = out.last().filter(|p| p.is(Opcode::PlayPointAbility))
        && let Ok(play) = PlayPointAbilityBody::read_body(&play.body)
    {
        state.primary_aim.insert(source, play.coordinates);
    }
    if slot == AbilitySlot::A {
        field::reveal(source, state, out);
    } else if slot == AbilitySlot::C {
        field::reveal_cast(source, origin, state, out);
        let actor = u32::from(wire_id(source));
        out.push(packets::grant_effect(
            actor,
            actor,
            state.alloc_buff(),
            Def::GloballyVisible,
            0.75,
            None,
        ));
    }
}

pub(super) fn dash(
    events: &[Event],
    state: &mut AbilityWireState,
    source: u32,
    out: &mut Vec<Message>,
) {
    if let Some(start) = events.iter().find_map(|e| match *e {
        Event::Combat(CombatEvent::ForcedMove { actor, origin, .. }) if actor == source => {
            Some(origin)
        }
        _ => None,
    }) {
        field::reveal_cast(source, start, state, out);
        out.push(Message::position(wire_id(source), start.x, start.y));
    }
}

pub(super) fn first_shot(events: &[Event], source: u32) -> bool {
    events.iter().any(|e|matches!(*e,Event::HeroAbility(HeroAbilityEvent::VoxDash{source:actor,has_target:true,..}) if actor==source))
}

pub(super) fn order_dash(batch: &mut [Message], actor: u32, dash: usize, play: usize) -> bool {
    // #5196..5200: the correction and 61 stay next to the secondary
    // play. A second position correction belongs to the forced move.
    if batch
        .get(play + 1)
        .is_some_and(|m| m.is(Opcode::MoveToCorrection))
        && batch.get(play + 2).is_some_and(|m| {
            matches!(m.fields(),Ok(Fields::BuffApplication(b))
            if b.prefix.target==actor && b.prefix.definition==Def::Revealed.as_raw())
        })
    {
        batch[dash..play + 3].rotate_right(3);
        if batch
            .get(play + 3)
            .is_some_and(|m| m.is(Opcode::MoveToCorrection))
        {
            batch[dash + 4..play + 4].rotate_right(1);
        }
        return true;
    }
    false
}

pub(super) fn client_finishes(operand: u16) -> bool {
    [
        Shot::VoxSonicZoom,
        Shot::VoxResonance,
        Shot::VoxResonanceSilent,
        Shot::VoxInitialWave,
        Shot::VoxShockwave,
    ]
    .into_iter()
    .any(|shot| shot as u16 == operand)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Active {
    source: u32,
    target: u32,
    expires: u64,
    prefix: BuffPrefix,
    extras: Option<BuffExtras>,
}

impl Active {
    fn message(self, remaining: Option<f32>) -> Message {
        let mut prefix = self.prefix;
        if let Some(seconds) = remaining {
            prefix.duration_bits = BuffPrefix::truncated_duration_bits(seconds);
        }
        BuffApplication {
            prefix,
            extras: self.extras,
            suffix: &[],
        }
        .to_message()
        .expect("Vox effect")
    }

    pub(super) fn resume(self, tick: u64, visible: impl Fn(u32) -> bool) -> Option<Message> {
        (self.expires > tick && visible(self.source) && visible(self.target))
            .then(|| self.message(Some((self.expires - tick) as f32 / TICK_HZ as f32)))
    }
}

fn effect(
    state: &mut AbilityWireState,
    tick: u64,
    source: u32,
    target: u32,
    definition: Def,
    seconds: f32,
    extras: Option<BuffExtras>,
) -> Message {
    let active = Active {
        source,
        target,
        expires: tick + seconds_to_ticks(seconds),
        prefix: BuffPrefix {
            source: wire_id(source).into(),
            target: wire_id(target).into(),
            instance: state.alloc_buff(),
            definition: definition.as_raw(),
            duration_bits: BuffPrefix::truncated_duration_bits(seconds),
        },
        extras,
    };
    if matches!(definition, Def::VoxResonance | Def::VoxHitBySoundwave) {
        state.vox_effects.retain(|e| {
            (e.source, e.target, e.prefix.definition) != (source, target, active.prefix.definition)
        });
        state.vox_effects.push(active);
    }
    active.message(None)
}

pub(super) fn collect(
    state: &mut AbilityWireState,
    tick: u64,
    event: &HeroAbilityEvent,
    frames: &mut AbilityTickFrames,
) {
    let visible = |source, target| TargetedDelivery::VisibleTo {
        source,
        target: Some(target),
    };
    match *event {
        HeroAbilityEvent::VoxPulse {
            source,
            ref contacts,
            ref slowed,
            slow,
            duration,
            remaining,
        } => {
            for &(target, movement_instance) in slowed {
                let contact = field::record_slow(
                    state,
                    tick,
                    source,
                    target,
                    movement_instance,
                    duration,
                    field::Slow::Soundwave { fraction: slow },
                );
                if let Some(message) = contact.message(tick) {
                    frames
                        .impact_and_cleanup
                        .push((visible(source, target), vec![message]));
                }
            }
            for &target in contacts {
                let contact = effect(
                    state,
                    tick,
                    source,
                    target,
                    Def::VoxHitBySoundwave,
                    remaining,
                    None,
                );
                frames
                    .impact_and_cleanup
                    .push((visible(source, target), vec![contact]));
            }
        }
        HeroAbilityEvent::VoxResonance {
            source,
            target,
            trigger: Trigger::Pulse,
        } => {
            let out = resonance(state, tick, source, target, Trigger::Pulse);
            frames
                .impact_and_cleanup
                .push((visible(source, target), out));
        }
        _ => {}
    }
}

/// All non-pulse applications are ordered at the event itself. The first
/// wave marks before damage. Echo marks after recovery and before launch.
pub(super) fn resonance(
    state: &mut AbilityWireState,
    tick: u64,
    source: u32,
    target: u32,
    trigger: Trigger,
) -> Vec<Message> {
    let mut out = Vec::new();
    let mut buff =
        |def, seconds, extras| out.push(effect(state, tick, source, target, def, seconds, extras));
    if matches!(trigger, Trigger::Attack | Trigger::Zoom) {
        buff(Def::VoxResonanceProc, 0.1, None);
    }
    buff(Def::VoxResonance, 3., None);
    if trigger == Trigger::Echo {
        // #4651..4655. Echo Chamber grants a second, zero-stack
        // application even when no eligible secondary target exists.
        buff(Def::VoxEchoChamberBounce, 0.1, None);
        buff(
            Def::VoxResonance,
            3.,
            Some(BuffExtras {
                stacks: 0,
                words: [0; 4],
            }),
        );
    }
    out
}

pub(super) fn expire(state: &mut AbilityWireState, tick: u64) {
    state.vox_effects.retain(|e| e.expires > tick);
}

// #17797 / #17798. Preserve the exact target point, not the end of the
// extended simulation ray. The shockwave and a resumed view share it.
pub(super) fn wait_target(
    state: &mut AbilityWireState,
    source: u32,
    visual: Option<halcyon_sim::ActiveCombatChild>,
) -> Option<Position> {
    let visual = visual?;
    if visual.template != halcyon_data::CombatChildTemplate::GenericLocator || !visual.active_phase
    {
        return None;
    }
    state
        .primary_aim
        .remove(&source)
        .map(|[x, _, y]| Position { x, y })
        .or(visual.cast_origin)
}

pub(super) fn wait_locator(body: &mut EntitySpawnBody) {
    body.position[1] += 1.;
    body.forward[1] = 0.;
    body.visibility_required = EntitySpawnBody::VOX_WAIT_VISIBILITY_REQUIRED;
}

pub(super) fn locator_buff(actor: u32, owner: u32, instance: u32, point: Position) -> Message {
    packets::grant_effect(
        actor,
        owner,
        instance,
        Def::VoxCWaitForIt,
        -1.,
        Some([point.x, point.y]),
    )
}

pub(super) fn shockwave(
    state: &AbilityWireState,
    source: u32,
) -> Option<super::PendingProjectilePayload> {
    state.active_children.iter().find_map(|child| {
        if child.owner_id != source || child.stage != field::Stage::Live {
            return None;
        }
        Some(super::PendingProjectilePayload::VoxShockwave {
            actor: child.actor_id,
            slot: child.slot,
            destination: child.wait_target?,
        })
    })
}
