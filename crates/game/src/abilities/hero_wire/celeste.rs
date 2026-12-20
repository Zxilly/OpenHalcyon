//! Heliogenesis places a star even on a detonating cast. The newly
//! placed actor disappears this frame. The existing one plays the nova.
use super::{
    AbilityTickFrames, AbilityWireState, Message, Position, TargetedDelivery, View, World,
    child_position, field, packets, seconds_to_ticks, wire_id,
};
use halcyon_data::CombatChildTemplate as Child;
use halcyon_protocol::BuffDefinition as Def;
use halcyon_sim::TICK_HZ;

const CAST_SIGHT: f32 = 1.5;
const STORM_SIGHT: f32 = 1.;

// #3487..3491: interrupt the active walk between the debit and the play.
// The stationary cast at #3681..3684 has no stop. Consume the path here
// so the ordinary movement pass cannot stop the same cast a second time.
pub(in crate::abilities) fn aral_cast(
    room: &mut crate::Room,
    index: usize,
    slot: halcyon_sim::AbilitySlot,
    play: Message,
    out: &mut Vec<Message>,
) {
    let source = room.world.entities[index].id;
    let origin = field::stop_for_cast(room, index, out);
    out.push(play);
    if slot == halcyon_sim::AbilitySlot::C {
        storm_cast(&mut room.ability_wire, source, origin, out);
    } else {
        field::reveal_cast(source, origin, &mut room.ability_wire, out);
    }
}

// ARAL 01 #17323..17327, #35386..35390. The 1.5 s global reveal
// includes the windup.
pub(super) fn storm_cast(
    state: &mut AbilityWireState,
    source: u32,
    origin: Position,
    out: &mut Vec<Message>,
) {
    let actor = wire_id(source);
    out.push(Message::position(actor, origin.x, origin.y));
    out.push(packets::grant_effect(
        actor.into(),
        actor.into(),
        state.alloc_buff(),
        Def::GloballyVisible,
        CAST_SIGHT,
        None,
    ));
}

pub(crate) fn storm_marker(source: u32, target: u32, reveal: u32) -> Message {
    packets::grant_effect(
        wire_id(target).into(),
        wire_id(source).into(),
        storm_instance(reveal),
        Def::GloballyVisibleTrueSight,
        STORM_SIGHT,
        None,
    )
}

fn storm_instance(reveal: u32) -> u32 {
    u32::from(wire_id(0)) + reveal + 2
}

#[derive(Clone, Debug)]
pub(super) struct Stop {
    projectile: u32,
    marker: u32,
}

pub(super) fn track_stop(
    frames: &mut AbilityTickFrames,
    events: &[halcyon_sim::Event],
    projectile: halcyon_sim::ProjectileId,
    wire: u32,
) {
    use halcyon_sim::{CombatEvent, Event, ImpactEffect};
    if let Some(marker) = events.iter().rev().find_map(|event| match *event {
        Event::Combat(CombatEvent::Damage {
            projectile: Some(id),
            effect: ImpactEffect::CelesteSolarStorm { reveal },
            ..
        }) if id == projectile => Some(storm_instance(reveal)),
        _ => None,
    }) {
        frames.solar_stops.push(Stop {
            projectile: wire,
            marker,
        });
    }
}

impl AbilityTickFrames {
    // #17516..17523: each comet ends immediately after its last impact.
    // Move only stops delivered to this exact connection by ProjectileAudience.
    pub(crate) fn place_solar_stops(&self, seats: &mut [crate::replication::SeatTickFrame]) {
        use halcyon_protocol::{Fields, Opcode, ProjectileAction};
        for stop in &self.solar_stops {
            for frame in &mut *seats {
                let out = &mut frame.phase4_impacts_health;
                let Some(end) = out.iter().position(|m| {
                    m.is(Opcode::DetonateProjectile)
                        && matches!(m.fields(), Ok(Fields::Projectile(ProjectileAction::Detonate { projectile, .. })) if projectile == stop.projectile)
                }) else { continue };
                if let Some(at) = out[..end].iter().rposition(|m| {
                    m.is(Opcode::ApplyBuffCompact)
                        && matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.definition == Def::GloballyVisibleTrueSight.as_raw() && b.prefix.instance == stop.marker)
                }) {
                    out[at + 1..=end].rotate_right(1);
                }
            }
        }
    }
}

pub(super) fn muzzle(lane: i8) -> u32 {
    const MUZZLES: [&str; 7] = ["C_R3", "C_R2", "C_R1", "C_Lead", "C_L1", "C_L2", "C_L3"];
    super::fnv1a_32_const(MUZZLES[(lane.clamp(-3, 3) + 3) as usize])
}

pub(super) fn flight_height(world: &World, origin: Position) -> f32 {
    const CENTER_BODY: f32 = 1.0125;
    crate::replication::messages::movement_point(world, origin)[1] + CENTER_BODY
}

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
