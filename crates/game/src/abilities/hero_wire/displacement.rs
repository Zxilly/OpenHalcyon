//! The simulated launch owns its control group. Route it once through
//! the movement mirror before any connection can play those effects.
use super::{CombatEvent, EntityTemplate, Event, Message, World, packets, wire_id};
use crate::abilities::cooldowns::SHARED_ATTACK_KEY;
use halcyon_protocol::{
    BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, CooldownMode,
};
use halcyon_sim::{AbilitySlot, CastTarget, DisplacementLock, ForcedMoveKind};

/// The release owns the effects up to the next release. A target recast
/// of Banishing Kick leaps forward and has no sweep or backstep.
#[derive(Clone, Copy)]
pub(super) enum Release {
    Dash(u32),
    Sweep(u32),
}

impl Release {
    pub(super) fn new(
        world: &World,
        source: u32,
        slot: AbilitySlot,
        target: CastTarget,
    ) -> Option<Self> {
        use AbilitySlot::{A, B};
        let index = world.entities.gameplay_index(source)?;
        match (
            EntityTemplate::from_raw(world.entities[index].type_id)?,
            slot,
            target,
        ) {
            (EntityTemplate::Ardan, A | B, _) | (EntityTemplate::Ylva, B, _) => {
                Some(Self::Dash(source))
            }
            (EntityTemplate::Inara, B, CastTarget::Point(_)) => Some(Self::Sweep(source)),
            _ => None,
        }
    }
}

/// Attach the launch presentation only to the motion that actually caused
/// it. Both native seats and observers consume this one prepared change.
pub(super) fn launch(
    world: &World,
    event: &Event,
    release: Option<Release>,
    thruster: Option<Message>,
) -> Option<crate::replication::motion::Change> {
    let Event::Combat(CombatEvent::ForcedMove {
        actor,
        source,
        kind,
        origin,
        height,
        duration_seconds,
        lock,
        ..
    }) = *event
    else {
        return None;
    };
    let mut motion = crate::replication::motion::Change::launch(world, event)?;
    if let Some(lock) = lock {
        // ARAL 04 #3533..35, 02 #6574..78 and #27464..80. Both
        // the launch and its optional bounce carry an origin anchor.
        let victim = wire_id(actor);
        let anchor = Message::position(victim, origin.x, origin.y);
        let mut effects = vec![anchor.clone()];
        if height > 0. {
            effects.push(Message::actor_bounce(
                victim.into(),
                height,
                height * duration_seconds,
            ));
            effects.push(anchor.clone());
        }
        statuses(actor, source, lock, duration_seconds, &mut effects);
        if lock.stun.is_some() {
            effects.push(anchor);
        }
        motion.at_event(source, effects);
    } else if kind == ForcedMoveKind::Dash {
        // ARAL 00 #27957..59, 04 #3513..16, #7101..05 and 08 #8229..34.
        if thruster.is_some() {
            motion.anchor(thruster);
        } else {
            match release {
                Some(Release::Dash(caster)) if caster == actor => motion.anchor(None),
                Some(Release::Sweep(caster)) if caster == actor && actor == source => {
                    motion.anchor(None);
                    motion.at_event(source, Vec::new());
                }
                _ => {}
            }
        }
    }
    Some(motion)
}

/// A rejoin needs the same two identities and durations, without the
/// launch or its origin. Only the flight counts down before landing.
pub(crate) fn statuses(
    target: u32,
    source: u32,
    lock: DisplacementLock,
    seconds: f32,
    out: &mut Vec<Message>,
) {
    let target = u32::from(wire_id(target));
    let source = u32::from(wire_id(source));
    out.push(packets::grant_effect(
        target,
        source,
        lock.instance,
        Def::DisplacementLock,
        seconds,
        None,
    ));
    if let Some(stun) = lock.stun {
        out.push(
            BuffApplication {
                prefix: BuffPrefix {
                    target,
                    source,
                    instance: stun.instance,
                    definition: Def::DelayedStun.as_raw(),
                    duration_bits: BuffPrefix::truncated_duration_bits(seconds),
                },
                extras: Some(BuffExtras {
                    stacks: 1,
                    words: [stun.hold_seconds.to_bits(), 0, 0, 0],
                }),
                suffix: &[],
            }
            .to_message()
            .expect("extended delayed stun"),
        );
    }
}

pub(super) fn recovery(source: u32, seconds: f32) -> Message {
    packets::modify_cooldown(
        wire_id(source).into(),
        SHARED_ATTACK_KEY,
        seconds,
        CooldownMode::Set,
    )
}
