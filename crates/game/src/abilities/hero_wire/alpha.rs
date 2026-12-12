//! Core Charge and the two Core Overload lifecycles from c65272bb, actor 1520.

use super::{AbilityWireState, packets, sim_buff_expiry_tick, wire_id};
use halcyon_protocol::{
    ActorResource, BuffApplication, BuffDefinition, BuffExtras, BuffPrefix, Fields,
    HealthImpactType, ImpactBody, Message, Opcode, ResourceChange,
};

pub(super) fn charge_start(state: &mut AbilityWireState, source: u32, cost: f32) -> Vec<Message> {
    let actor = u32::from(wire_id(source));
    // All five starts carry the thruster, even the three with no 0403.
    let mut batch = Vec::with_capacity(3);
    batch.extend(packets::apply_buff(
        actor,
        actor,
        state.alloc_buff(),
        BuffDefinition::Revealed,
        2.2,
    ));
    if cost > 0. {
        batch.push(
            ResourceChange {
                actor,
                value: -cost,
                index: ActorResource::Hp.raw(),
                set_mode: 0,
                flags: [1, 0],
            }
            .message(),
        );
    }
    batch.extend(packets::apply_buff(
        actor,
        actor,
        state.alloc_buff(),
        BuffDefinition::AlphaThrusterPfx,
        0.1,
    ));
    batch
}

pub(crate) fn is_overload(def: BuffDefinition) -> bool {
    matches!(
        def,
        BuffDefinition::AlphaCoreOverloadStacksBuff | BuffDefinition::AlphaCoreOverloadStacksDebuff
    )
}

/// The 50.042s keyframe declares the original instances (9188 and 9189)
/// with two stacks apiece, in one extended application per definition.
pub(crate) fn overload_snapshot(
    actor: u32,
    instance: u32,
    def: BuffDefinition,
    seconds: f32,
    stacks: u32,
) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(actor, instance, def, seconds),
        extras: Some(BuffExtras {
            stacks: stacks.max(1) as u16,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("Core Overload snapshot")
}

/// Default attacks and the weapon hit of Core Charge refresh the first
/// instance. A new stack has its own short application, never a 0443.
pub(super) fn refresh(
    state: &mut AbilityWireState,
    key: (u32, u32),
    tick: u64,
    seconds: Option<f32>,
    stacks: Option<u32>,
) -> Vec<Message> {
    let mut batch = Vec::new();
    let active = state.sim_buffs.get_mut(&key).expect("active Core Overload");
    if let Some(secs) = seconds {
        active.expires_tick = sim_buff_expiry_tick(tick, secs);
        active.last_sent_remaining = secs;
        active.last_sent_tick = tick;
        batch.extend(packets::update_buff_duration(
            active.target_wire,
            active.wire_instance,
            secs,
        ));
    }
    if let Some(count) = stacks
        && count > active.last_sent_stacks
    {
        active.last_sent_stacks = count;
        let actor = active.target_wire;
        let def = active.definition;
        let secs = active.initial_seconds;
        batch.extend(packets::apply_buff(
            actor,
            actor,
            state.alloc_buff(),
            def,
            secs,
        ));
    }
    batch
}

fn application(message: &Message) -> Option<(u32, BuffDefinition)> {
    if !message.is(Opcode::ApplyBuffCompact) {
        return None;
    }
    let Fields::BuffApplication(buff) = message.fields().ok()? else {
        return None;
    };
    let def = BuffDefinition::from_raw(buff.prefix.definition)?;
    is_overload(def).then_some((buff.prefix.target, def))
}

/// The combat projector has already emitted impacts when the ability
/// projector contributes the buffs. At 47.544s and 51.951s the two duration
/// updates precede the primary crystal hit and the new stacks follow it,
/// ahead of splash hits. An ordinary attack only has the duration updates.
pub(crate) fn place_overload(
    state: &AbilityWireState,
    impacts: &mut Vec<Message>,
    msg: &Message,
) -> bool {
    let (actor, applying) = if let Some((actor, _)) = application(msg) {
        (actor, true)
    } else if msg.is(Opcode::ModifyBuffDuration)
        && let Some(action) = msg.buff_mutation()
        && let Some(target) = action.target.checked_sub(u32::from(wire_id(0)))
        && state
            .sim_buffs
            .get(&(target, action.instance))
            .is_some_and(|b| is_overload(b.definition))
    {
        (action.target, false)
    } else {
        return false;
    };
    let crystal = impacts.iter().position(|m| {
        m.is(Opcode::HealthImpact)
            && ImpactBody::read_body(&m.body).is_ok_and(|impact| {
                impact.source == actor
                    && impact.operand < 0.
                    && impact.impact_type() == HealthImpactType::Crystal
            })
    });
    let mut index = crystal.unwrap_or(impacts.len());
    if applying && crystal.is_some() {
        index += 1;
        while impacts
            .get(index)
            .and_then(application)
            .is_some_and(|(target, _)| target == actor)
        {
            index += 1;
        }
    }
    impacts.insert(index, msg.clone());
    true
}
