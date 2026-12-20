//! ARAL 01/07/08. Mine targeting follows the point and the arm time,
//! independent of its owner's visibility.

use super::super::{
    AbilityTickFrames, AbilityWireState, ActiveReconnectChild, BuffDefinition, Event,
    HeroAbilityEvent, Message, Seat, TICK_HZ, TargetedDelivery, View, World, field, packets, skye,
    wire_id,
};
use crate::replication::messages::movement_point;
use halcyon_protocol::{
    HealthImpactType, MoveAndFaceBody, Opcode, PlayTargetAbilityBody, VISIBILITY_BIT_DEEP_STEALTH,
    VISIBILITY_BIT_NORMAL, VISIBILITY_BIT_STEALTH,
};

const HIT_HP: u64 = 20;
const HIT_WORD: u16 = 5;

pub(in super::super) fn visible(world: &World, child: &ActiveReconnectChild, team: u8) -> bool {
    world.sees_ylva_mine(
        team,
        child.team,
        child.pos,
        child.armed_at.unwrap_or(world.tick),
    ) || child
        .timed
        .iter()
        .any(|b| b.definition == BuffDefinition::Revealed && b.active(world.tick))
}

pub(in super::super) fn project(
    world: &World,
    child: &mut ActiveReconnectChild,
    seats: &[Seat],
    views: &[View],
    frames: &mut AbilityTickFrames,
    mut delta: Vec<Message>,
    locks: &std::collections::BTreeMap<u32, skye::Perk>,
) {
    // 07 #37290 -> #37662 and 08 #8334 -> #8718 -> #8757 -> #8891.
    // Arming, the fuse and the aftermath change the sight requirement.
    let Some(mine) = &mut child.mine else { return };
    let state = match mine.impact_tick {
        Some(impact) if world.tick >= impact => VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_DEEP_STEALTH,
        None if child.armed_at.is_some_and(|at| world.tick >= at) => {
            VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_STEALTH
        }
        _ => VISIBILITY_BIT_NORMAL,
    };
    let revealed = child
        .timed
        .iter()
        .any(|b| b.definition == BuffDefinition::Revealed && b.active(world.tick));
    let mut rows = field::visibility(world, child.team, child.pos, revealed);
    let enemy = 1 - child.team;
    if world.sees_stealth(enemy, child.pos) || world.has_scout_cam_sight(enemy, child.pos) {
        rows[usize::from(enemy + 1)] |= VISIBILITY_BIT_STEALTH;
    }
    let masks = field::Visibility::new(state, rows);
    masks.show(child.actor_id, mine.visibility, &mut delta);
    mine.visibility = Some(masks);
    // Apply the delta to existing views only. A new view gets current HP
    // and live buffs, including this tick's drain, with no placement cast.
    for (seat, view) in views.iter().enumerate() {
        if seats.get(seat).is_some_and(|s| !s.scene_events_ready()) {
            continue;
        }
        let Some(viewer) = world.entities.get(seat) else {
            continue;
        };
        let known = view.mirror.knows_child(child.slot, child.actor_id);
        let here = view.slot(child.owner_id).is_some() && visible(world, child, viewer.team);
        let messages = match (known, here) {
            (true, false) => vec![packets::destroy_entity(child.actor_id)],
            (false, true) => {
                let mut snapshot = Vec::new();
                child.declaration(world, &mut snapshot);
                skye::mine_snapshot(locks, child.actor_id, view, world.tick, &mut snapshot);
                snapshot.extend(
                    delta
                        .iter()
                        .filter(|m| m.is(Opcode::PlayTargetAbility))
                        .cloned(),
                );
                snapshot
            }
            (true, true) if !delta.is_empty() => delta.clone(),
            _ => continue,
        };
        frames
            .impact_and_cleanup
            .push((TargetedDelivery::PrivateSeat(seat), messages));
    }
    if !delta.is_empty() {
        frames.impact_and_cleanup.push((
            TargetedDelivery::Observers {
                source: child.owner_id,
                target: None,
            },
            delta,
        ));
    }
}

pub(in super::super) fn attacks(
    world: &World,
    events: &[Event],
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
) {
    for event in events {
        let Event::HeroAbility(event) = event else {
            continue;
        };
        let (source, mine) = match *event {
            HeroAbilityEvent::YlvaMineAttack { source, mine, .. }
            | HeroAbilityEvent::YlvaMineHit { source, mine, .. } => (source, mine),
            _ => continue,
        };
        let actor = u32::from(wire_id(mine));
        let attacker = u32::from(wire_id(source));
        let Some(child) = state
            .active_children
            .iter_mut()
            .find(|c| c.actor_id == actor)
        else {
            continue;
        };
        let delivery = child.delivery();
        let Some(trap) = &mut child.mine else {
            continue;
        };
        if let HeroAbilityEvent::YlvaMineHit { killed, .. } = *event {
            trap.last_attacker = Some(attacker);
            trap.killed = killed;
            trap.health_until = trap.health_until.saturating_sub(HIT_HP * TICK_HZ);
            let hit = Message::health_impact(
                actor,
                attacker,
                -(HIT_HP as f32),
                HIT_WORD,
                HealthImpactType::True.raw(),
                0,
            );
            frames.impact_and_cleanup.push((delivery, vec![hit]));
            continue;
        }
        let Some(i) = world.entities.gameplay_index(source) else {
            continue;
        };
        let Some(profile) =
            halcyon_data::hero_basic_attack_profile_by_raw(world.entities[i].type_id)
        else {
            continue;
        };
        let mut out = Vec::new();
        let point = world.entities.position(i);
        if matches!(event, HeroAbilityEvent::YlvaMineAttack { face: true, .. }) {
            out.push(
                MoveAndFaceBody {
                    actor: attacker,
                    reference: actor,
                    values: movement_point(world, point),
                }
                .encode_padded(),
            );
        }
        out.push(
            PlayTargetAbilityBody {
                actor: attacker,
                target: actor,
                selector: profile.default_selector,
            }
            .encode_padded(),
        );
        field::reveal_cast(source, point, state, &mut out);
        out.push(packets::grant_effect(
            attacker,
            attacker,
            state.alloc_buff(),
            BuffDefinition::GloballyVisible,
            field::REVEAL_SECONDS,
            None,
        ));
        frames.cast_and_launch.push((delivery, out));
    }
}
