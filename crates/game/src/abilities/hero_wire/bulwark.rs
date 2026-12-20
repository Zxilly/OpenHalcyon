//! ARAL 00 #6555..6560 and #8486..8502. An orbiting child follows the
//! caster on the client. No intermediate wall teleports are needed.
use super::{
    AbilityTickFrames, ActiveReconnectChild, Message, Seat, TargetedDelivery, View, World,
};
use halcyon_protocol::{OrbitAction, OrbitPosition};

const ORBIT_PARAMETER: u32 = 0x3e32_70a0;
const END_HEIGHT: u32 = 0x3f86_630b;

fn position(child: &ActiveReconnectChild, height: u32) -> OrbitPosition {
    OrbitPosition {
        x_bits: child.pos.x.to_bits(),
        y_bits: height,
        z_bits: child.pos.y.to_bits(),
    }
}

pub(super) fn start(child: &ActiveReconnectChild, world: &World, out: &mut Vec<Message>) {
    let height = super::child_position(world, child.template, child.pos)[1];
    out.push(
        OrbitAction::Start {
            actor: child.actor_id,
            unknown: [0, 0],
            center: child.owner.wire,
            parameter: ORBIT_PARAMETER,
            position: position(child, height.to_bits()),
            padding: None,
        }
        .to_message(),
    );
    out.push(Message::position(
        child.actor_id as u16,
        child.pos.x,
        child.pos.y,
    ));
}

pub(super) fn visible(world: &World, child: &ActiveReconnectChild, team: u8) -> bool {
    team == child.team
        || world
            .entities
            .gameplay_index(child.owner_id)
            .is_some_and(|index| world.visible_index(team, index))
}

pub(super) fn active(
    state: &super::AbilityWireState,
    source: u32,
) -> Option<&ActiveReconnectChild> {
    state.active_children.iter().find(|child| {
        child.owner_id == source && child.orbiting() && child.expires_tick > state.last_tick
    })
}

/// ARAL 00 #6555..60, #92240..45. Use the same owner skin, actor,
/// slot, masks and zone on initial contact and on subsequent joins.
pub(super) fn form(
    world: &World,
    state: &mut super::AbilityWireState,
    views: &[View],
    source: u32,
    field: u64,
) -> Option<([bool; 2], Vec<Message>)> {
    if state
        .active_children
        .iter()
        .any(|child| child.simulation_id == Some(field))
    {
        return None;
    }
    let child = world.active_combat_children().find(|c| {
        c.id == field
            && c.owner == source
            && c.active_phase
            && c.template == halcyon_data::CombatChildTemplate::LyraBulwark
    })?;
    let caster = world.entities.gameplay_index(source)?;
    let spec = super::ChildPresentation::from_world(child, world.tick)?;
    let birth = super::ChildBirth::from_world(caster, child, spec, world.tick);
    let (active, batch) = super::prepare_child(world, views, state, birth)?;
    Some(([0, 1].map(|team| visible(world, active, team)), batch))
}

/// Repeat the check while the field exists. A witness entering vision late
/// needs the complete six-record opening, with the original handles.
pub(super) fn project(
    world: &World,
    child: &ActiveReconnectChild,
    seats: &[Seat],
    views: &[View],
    frames: &mut AbilityTickFrames,
    initial: Option<Vec<Message>>,
) {
    let born = initial.is_some();
    let mut batch = initial;
    for (i, view) in views.iter().enumerate() {
        if seats.get(i).is_some_and(|s| !s.scene_events_ready())
            || !view.knows(child.owner_id)
            || view.mirror.knows_child(child.slot, child.actor_id)
            || !world
                .entities
                .get(i)
                .is_some_and(|viewer| visible(world, child, viewer.team))
        {
            continue;
        }
        let messages = batch.get_or_insert_with(|| {
            let mut out = Vec::new();
            child.declaration(world, &mut out);
            out
        });
        frames
            .cast_and_launch
            .push((TargetedDelivery::PrivateSeat(i), messages.clone()));
    }
    if born && let Some(messages) = batch {
        frames.cast_and_launch.push((
            TargetedDelivery::Observers {
                source: child.owner_id,
                target: None,
            },
            messages,
        ));
    }
}

/// Always tear down a declared child. Only reveal the cancellation point
/// to viewers who can still see the caster.
pub(super) fn cancel(
    world: &World,
    child: &ActiveReconnectChild,
    views: &[View],
    frames: &mut AbilityTickFrames,
) {
    let end = OrbitAction::Cancel {
        actor: child.actor_id,
        position: position(child, END_HEIGHT),
        padding: None,
    }
    .to_message();
    for (i, view) in views.iter().enumerate() {
        if view.knows(child.owner_id)
            && view.mirror.knows_child(child.slot, child.actor_id)
            && world
                .entities
                .get(i)
                .is_some_and(|viewer| visible(world, child, viewer.team))
        {
            frames
                .impact_and_cleanup
                .push((TargetedDelivery::PrivateSeat(i), vec![end.clone()]));
        }
    }
    frames.impact_and_cleanup.push((
        TargetedDelivery::Observers {
            source: child.owner_id,
            target: None,
        },
        vec![end],
    ));
}

pub(crate) fn recordable(m: &Message) -> bool {
    let finite = |p: OrbitPosition| {
        [p.x_bits, p.y_bits, p.z_bits]
            .into_iter()
            .all(|x| f32::from_bits(x).is_finite())
    };
    let child = |id| (40_000..u32::from(u16::MAX)).contains(&id);
    match m.orbit_action() {
        Some(OrbitAction::Start {
            actor,
            unknown: [0, 0],
            center: 1500..=1509,
            parameter: ORBIT_PARAMETER,
            position,
            padding: None,
        }) => child(actor) && finite(position),
        Some(OrbitAction::Cancel {
            actor,
            position,
            padding: None,
        }) => child(actor) && position.y_bits == END_HEIGHT && finite(position),
        _ => false,
    }
}

// Other modes still deliver field grants after the combat pass. ARAL
// schedules its long 710 and 711 at the originating simulation event,
// including cases with a shroud and no 041E (#53397..53402).
pub(crate) fn place_contact(impacts: &mut Vec<Message>, m: &Message) -> bool {
    use halcyon_protocol::{BuffDefinition as Def, Fields, ImpactBody, Opcode};
    if !m.is(Opcode::ApplyBuffCompact) {
        return false;
    }
    let Ok(Fields::BuffApplication(b)) = m.fields() else {
        return false;
    };
    let pulse = match Def::from_raw(b.prefix.definition) {
        Some(Def::LyraBulwarkSlow) if b.prefix.duration() > CONTACT_SECONDS => true,
        Some(Def::LyraBulwarkImmunity) => false,
        _ => return false,
    };
    let Some(at) = impacts.iter().position(|msg| {
        msg.is(Opcode::HealthImpact)
            && ImpactBody::read_body(&msg.body).is_ok_and(|hit| {
                hit.source == b.prefix.source
                    && hit.operand < 0.
                    && (pulse || hit.target == b.prefix.target)
            })
    }) else {
        return false;
    };
    // A turret can first receive 62 from the same caster (#14642).
    let start = if at > 0
        && impacts[at - 1].is(Opcode::ApplyBuffCompact)
        && matches!(impacts[at-1].fields(),Ok(Fields::BuffApplication(r))
            if r.prefix.source==b.prefix.source && r.prefix.definition==Def::RevealToBestowersTeam.as_raw()
            && (pulse || r.prefix.target==b.prefix.target))
    {
        at - 1
    } else {
        at
    };
    impacts.insert(start, m.clone());
    true
}

pub(super) const CONTACT_SECONDS: f32 = 0.2;
