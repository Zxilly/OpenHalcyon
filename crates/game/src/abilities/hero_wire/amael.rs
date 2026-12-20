//! Amael lunge and power meter. Super Punch shares the displacement path.
use super::{AbilityWireState, BuffDefinition as Def, Message, World, packets, wire_id};

pub(in crate::abilities) fn lunge(
    state: &mut AbilityWireState,
    source: u32,
    origin: halcyon_sim::Position,
    movement: Message,
) -> Vec<Message> {
    // Both ordinary kicks in 8033dd36 (#18229 and #35271)
    // bracket the caster's movement with the same launch position.
    let actor = wire_id(source);
    let mut out = Vec::with_capacity(5);
    super::field::reveal_cast(source, origin, state, &mut out);
    out.push(packets::grant_effect(
        actor.into(),
        actor.into(),
        state.alloc_buff(),
        Def::GloballyVisible,
        super::field::REVEAL_SECONDS,
        None,
    ));
    out.push(movement);
    out.push(Message::position(actor, origin.x, origin.y));
    out
}

pub(super) fn power_delta(actor: u32, gained: bool) -> Message {
    use halcyon_data::ability_profiles::AMAEL_POWER_POSE_WEAPON as BONUS;
    packets::attribute_delta(
        actor,
        u32::MAX,
        halcyon_sim::NativeItemStat::WeaponPower,
        if gained { BONUS } else { -BONUS },
    )
}

/// ARAL 01 #18260..64, #35298..99. A new compact grant credits
/// one qualifying cast, independently of the persistent HUD counter.
pub(super) fn credit(world: &World, state: &mut AbilityWireState, source: u32) -> Message {
    state
        .amael_meters
        .insert(source, world.amael_empower_meter(source));
    let actor = u32::from(wire_id(source));
    packets::grant_effect(
        actor,
        actor,
        state.alloc_buff(),
        Def::AmaelEmpowerMeter,
        -1.,
        None,
    )
}

/// 01 #39767..68 clears the partial meter on respawn. 02 #11865
/// leaves an empty meter alone.
pub(super) fn respawn(state: &mut AbilityWireState, actor: u32) -> Option<Message> {
    state
        .amael_meters
        .remove(&actor)
        .filter(|&n| n > 0)
        .map(|_| crate::modes::scene::hero_passives::meter_update(actor, 0))
}
