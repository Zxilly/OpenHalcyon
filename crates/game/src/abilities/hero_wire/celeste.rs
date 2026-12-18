//! Heliogenesis places a star even on a detonating cast. The newly
//! placed actor disappears this frame. The existing one plays the nova.
use super::{
    AbilityTickFrames, AbilityWireState, Position, TargetedDelivery, View, World, child_position,
    field, packets, seconds_to_ticks,
};
use halcyon_data::CombatChildTemplate as Child;
use halcyon_protocol::BuffDefinition as Def;
use halcyon_sim::TICK_HZ;

const FORMING: f32 = 0.6;
const NOVA: f32 = 0.4;
const LIFE: f32 = 10.;
const COLLAPSE: f32 = 1.;
pub(super) const AFTER_IMPACT: u64 = TICK_HZ / 10;

pub(super) fn effects(
    state: &mut AbilityWireState,
    tick: u64,
    template: Child,
    owner: u32,
    actor: u32,
    duration: f32,
    armed_at: Option<u64>,
) -> Vec<field::Timed> {
    let end = |seconds| tick + seconds_to_ticks(seconds);
    match template {
        Child::CelesteStar => vec![
            field::Timed::new(state, Def::CelesteStar, owner, end(duration)),
            field::Timed::new(
                state,
                Def::CelesteStarForming,
                owner,
                armed_at.unwrap_or_else(|| end(FORMING)),
            ),
            field::Timed::new(state, Def::Revealed, actor, end(field::REVEAL_SECONDS)),
        ],
        Child::CelesteCore => vec![field::Timed::new(
            state,
            Def::DelayedKill,
            owner,
            end(COLLAPSE),
        )],
        _ => Vec::new(),
    }
}

// ARAL 01 #5736..5741, #5771. Nine presses have the short-lived
// second actor and no 530 on it. Only consumed stars receive 531.
pub(super) fn detonate(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    source: u32,
    point: Position,
    frames: &mut AbilityTickFrames,
) {
    let Some(index) = world.entities.gameplay_index(source) else {
        return;
    };
    let owner = packets::ChildOwner::declared(views, source);
    let tick = world.tick;
    let transient = state.alloc_child_slot().map(|slot| {
        let actor = state.alloc_child_actor();
        let spawn = packets::spawn_child_entity(
            Child::CelesteStar,
            actor,
            owner,
            slot,
            world.entities[index].team,
            child_position(world, Child::CelesteStar, point),
            (0., 1.),
        );
        let mut out = vec![spawn];
        for (def, seconds) in [(Def::CelesteStarSpawn, -1.), (Def::CelesteStar, LIFE)] {
            out.extend(packets::apply_buff(
                actor,
                owner.wire,
                state.alloc_buff(),
                def,
                seconds,
            ));
        }
        frames
            .cast_and_launch
            .push((TargetedDelivery::AllDeclared { actor: source }, out));
        (actor, TargetedDelivery::DeclaredChild { slot, actor })
    });
    for i in 0..state.active_children.len() {
        let active = &state.active_children[i];
        if active.template != Child::CelesteStar
            || active.owner_id != source
            || !active
                .simulation_id
                .is_some_and(|id| !world.active_combat_children().any(|c| c.id == id))
        {
            continue;
        }
        let markers = [
            field::Timed::new(
                state,
                Def::CelesteSupernova,
                owner.wire,
                tick + seconds_to_ticks(NOVA),
            ),
            field::Timed::new(
                state,
                Def::DelayedKill,
                owner.wire,
                tick + seconds_to_ticks(FORMING),
            ),
        ];
        let active = &mut state.active_children[i];
        active.stage = field::Stage::Supernova;
        active.simulation_id = None;
        active.expires_tick = tick + seconds_to_ticks(NOVA) + AFTER_IMPACT;
        let out = markers
            .iter()
            .filter_map(|m| m.message(active.actor_id, tick))
            .collect();
        active.timed.extend(markers);
        frames.cast_and_launch.push((active.delivery(), out));
    }
    if let Some((actor, delivery)) = transient {
        let reveal = packets::grant_effect(
            actor,
            actor,
            state.alloc_buff(),
            Def::Revealed,
            field::REVEAL_SECONDS,
            None,
        );
        frames.cast_and_launch.push((delivery, vec![reveal]));
        frames
            .impact_and_cleanup
            .push((delivery, vec![packets::destroy_entity(actor)]));
    }
}
