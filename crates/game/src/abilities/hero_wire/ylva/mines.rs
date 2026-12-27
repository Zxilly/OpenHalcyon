//! ARAL 01/07/08. Mine targeting follows the point and the arm time,
//! independent of its owner's visibility.

use super::super::{
    AbilityTickFrames, AbilityWireState, ActiveReconnectChild, BuffDefinition, Event,
    HeroAbilityEvent, Message, Seat, TICK_HZ, TargetedDelivery, View, World, field, packets, skye,
    wire_id,
};
use crate::replication::messages::movement_point;
use halcyon_protocol::{
    HealthImpactType, MASK_FULL, MASK_HIDDEN, MoveAndFaceBody, Opcode, PlayTargetAbilityBody,
    VISIBILITY_BIT_BRUSH, VISIBILITY_BIT_DEEP_STEALTH, VISIBILITY_BIT_NORMAL,
    VISIBILITY_BIT_STEALTH, VisibilityBody,
};

const HIT_WORD: u16 = 5;

pub(in super::super) fn visible(world: &World, child: &ActiveReconnectChild, team: u8) -> bool {
    // Fold's visual trap uses the caster's declaration, both at birth
    // and on reconnect. Only ARAL's attackable mine has its own sight.
    if child.mine.is_none() {
        return team == child.team
            || world
                .entities
                .gameplay_index(child.owner_id)
                .is_some_and(|i| world.entities.hp(i) > 0. && world.visible_index(team, i));
    }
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

fn update_masks(world: &World, child: &mut ActiveReconnectChild, delta: &mut Vec<Message>) {
    // 07 #37290 -> #37662 and 08 #8334 -> #8718 -> #8757 -> #8891.
    // Arming, the fuse and the aftermath change the sight requirement.
    // Keep `VISIBILITY_BIT_DEEP_STEALTH` (`state = 9`) throughout the live `YlvaTrapAftermath`
    // (`def = 1054`) window even after `detonations` clears `mine.impact_tick`, so `Revealed`
    // expiry transitions cleanly (`9/2/0 -> 9/0/0`, `1/9/3/0 -> 1/9/1/0`) instead of reverting
    // back to armed `state = 5` (`8033dd36` #8603..#8828).
    let Some(mine) = &mut child.mine else { return };
    let in_aftermath = child
        .timed
        .iter()
        .any(|b| b.definition == BuffDefinition::YlvaTrapAftermath && b.active(world.tick));
    let state = if in_aftermath || mine.impact_tick.is_some_and(|impact| world.tick >= impact) {
        VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_DEEP_STEALTH
    } else if mine.second_untargetable.is_none()
        && child.armed_at.is_some_and(|at| world.tick >= at)
    {
        VISIBILITY_BIT_NORMAL | VISIBILITY_BIT_STEALTH
    } else {
        VISIBILITY_BIT_NORMAL
    };
    let revealed = child
        .timed
        .iter()
        .any(|b| b.definition == BuffDefinition::Revealed && b.active(world.tick));
    let enemy = 1 - child.team;
    let enemy_idx = usize::from(enemy + 1);
    let mut rows = [if revealed {
        VISIBILITY_BIT_BRUSH
    } else {
        MASK_HIDDEN
    }; 8];
    rows[usize::from(child.team + 1)] = MASK_FULL;
    let mut aux = [MASK_HIDDEN; 8];
    let enemy_cam = world.has_scout_cam_sight(enemy, child.pos);
    let enemy_flare = world.sees_stealth(enemy, child.pos);
    let enemy_unit_normal = world.any_ally_within_sight(enemy, child.pos);
    if enemy_cam {
        let in_brush = world.in_brush(child.pos);
        aux[enemy_idx] = VisibilityBody::aux_mask_from_flags(true, in_brush);
        rows[enemy_idx] =
            VisibilityBody::mask_from_flags(enemy_unit_normal, revealed, !in_brush || enemy_flare);
    } else {
        let normal = enemy_unit_normal || enemy_flare || world.sees_position(enemy, child.pos);
        let brush = revealed || enemy_flare;
        rows[enemy_idx] = VisibilityBody::mask_from_flags(normal, brush, enemy_flare);
    }
    let masks = field::Visibility::new(state, rows).with_aux(aux);
    masks.show(child.actor_id, mine.visibility, delta);
    mine.visibility = Some(masks);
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
    update_masks(world, child, &mut delta);
    // ARAL 01 #6737..7299: the actor belongs to a seat until 040B.
    // Fold uses the same per-seat lifetime, without attackable mine
    // masks or drains. Losing sight must retire the old client slot
    // before a checkpoint can omit it.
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
                if child.mine.is_some() {
                    skye::mine_snapshot(locks, child.actor_id, view, world.tick, &mut snapshot);
                }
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
            let lost = world.ylva_mine_hit_ticks(child.owner_id);
            trap.health_until = trap.health_until.saturating_sub(lost);
            let hit = Message::health_impact(
                actor,
                attacker,
                -(lost as f32 / TICK_HZ as f32),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abilities::hero_wire::ylva::Mine;
    use halcyon_protocol::{MASK_NORMAL, MASK_NORMAL_STEALTH, MASK_TRUE_SIGHT};
    use halcyon_sim::{AralStarter, Command, Position};

    #[tokio::test]
    async fn fold_visual_mine_retires_once_in_fog_and_resumes_armed_without_recasting() {
        use crate::abilities::hero_wire::{ChildBirth, ChildPresentation, prepare_child};
        use halcyon_protocol::{Fields, ce::KnownQueue};
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_seeded_solo_room(
                KnownQueue::SoloBotsFold.as_str(),
                Some(["Caine", "Ylva", "Baptiste", "Leo", "Shin", "Malene"]),
                None,
                Some(17),
            );
        let mut room = shared.lock().unwrap();
        room.world.tick = 30 * TICK_HZ;
        let pos = room.world.entities.position(0);
        let owner = room.world.entities[1].id;
        let hidden = room.world.entities.position(1);
        assert!(!room.world.visible_index(0, 1));
        let mine = halcyon_sim::ActiveCombatChild {
            id: 10,
            owner,
            template: halcyon_data::CombatChildTemplate::YlvaTrap,
            armed_at: Some(room.world.tick - 1),
            portal_exit: None,
            cast_origin: None,
            motion_heading: None,
            position: pos,
            remaining_seconds: 30.,
            active_phase: false,
        };
        let mut state = AbilityWireState::for_queue(room.known_queue);
        let spec = ChildPresentation::from_world(mine, room.world.tick).unwrap();
        let birth = ChildBirth::from_world(1, mine, spec, room.world.tick);
        prepare_child(&room.world, &room.scene_views, &mut state, birth).unwrap();
        let child = &mut state.active_children[0];
        assert!(child.projects_mine(room.known_queue));
        assert!(child.mine.is_none());
        let actor = child.actor_id;
        let mut observe = |position| {
            room.world.entities.set_position(1, position);
            let mut frames = AbilityTickFrames::default();
            project(
                &room.world,
                child,
                &[],
                &room.scene_views[..1],
                &mut frames,
                Vec::new(),
                &state.skye,
            );
            let batch = frames
                .impact_and_cleanup
                .into_iter()
                .flat_map(|(delivery, batch)| {
                    assert_eq!(delivery, TargetedDelivery::PrivateSeat(0));
                    batch
                })
                .collect::<Vec<_>>();
            room.scene_views[0].mirror.observe_child_lifecycle(&batch);
            batch
        };
        assert!(observe(hidden).is_empty());
        let seen = observe(pos);
        assert_eq!(seen.len(), 3);
        assert!(seen[0].is(Opcode::EntitySpawn));
        for (row, def) in seen[1..]
            .iter()
            .zip([BuffDefinition::YlvaTrap, BuffDefinition::YlvaTrapArmed])
        {
            assert!(matches!(row.fields(), Ok(Fields::BuffApplication(app))
                if app.prefix.target == actor && app.prefix.definition == def.as_raw()));
        }
        assert!(observe(pos).is_empty());
        assert_eq!(observe(hidden), [packets::destroy_entity(actor)]);
        assert!(observe(hidden).is_empty());
        assert_eq!(observe(pos), seen);
    }

    #[test]
    fn ylva_mine_retains_state_9_through_aftermath_and_emits_scout_cam_aux_1() {
        let mut world = World::new(19, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.tick = 400;
        let mine_pos = Position { x: 4.6, y: 0.9 };
        let far_pos = Position { x: -50.0, y: 0.0 };
        for i in 0..6 {
            world.entities.set_position(i, far_pos);
        }

        let mut state = AbilityWireState::default();
        let owner_id = world.entities[1].id;
        let views: Vec<View> = (0..6).map(|_| View::default()).collect();
        let mut child = ActiveReconnectChild {
            mine: Some(Mine::new(900)),
            wait_target: None,
            ring: None,
            stage: field::Stage::Live,
            timed: vec![
                field::Timed::new(&mut state, BuffDefinition::Revealed, 4492, 444),
                field::Timed::new(&mut state, BuffDefinition::YlvaTrapAftermath, 4492, 500),
            ],
            simulation_id: None,
            armed_at: Some(300),
            template: halcyon_data::CombatChildTemplate::YlvaShatteredFangTrap,
            actor_id: 4492,
            owner_id,
            owner: packets::ChildOwner::declared(&views, owner_id),
            slot: 205,
            team: 1,
            pos: mine_pos,
            dir: (1.0, 0.0),
            primary_buff: None,
            secondary_buff: None,
            sigil_recast: None,
            visibility: None,
            expires_tick: 900,
        };
        let locks = std::collections::BTreeMap::new();

        // 1. After `detonations` clears `mine.impact_tick = None`, active `YlvaTrapAftermath`
        // keeps `state = 9` (NOT `5`) while `Revealed` is live (`8033dd36` #8603..#8605).
        let mut frames = AbilityTickFrames::default();
        project(&world, &mut child, &[], &views, &mut frames, vec![], &locks);
        let obs_rows: Vec<_> = frames
            .impact_and_cleanup
            .iter()
            .filter(|(d, _)| matches!(d, TargetedDelivery::Observers { .. }))
            .flat_map(|(_, msgs)| msgs.iter())
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .collect();
        assert!(obs_rows.iter().all(|r| r.state == 9));
        assert_eq!(obs_rows[0].masks, [VISIBILITY_BIT_BRUSH, MASK_HIDDEN]);
        assert_eq!(obs_rows[2].masks, [MASK_FULL, MASK_HIDDEN]);

        // 2. When `Revealed` expires during aftermath, state remains `9` and non-owner aux rows
        // drop cleanly `9/2/0 -> 9/0/0` (`8033dd36` #8827..#8828).
        world.tick = 450;
        let mut frames = AbilityTickFrames::default();
        project(&world, &mut child, &[], &views, &mut frames, vec![], &locks);
        let expired_rows: Vec<_> = frames
            .impact_and_cleanup
            .iter()
            .filter(|(d, _)| matches!(d, TargetedDelivery::Observers { .. }))
            .flat_map(|(_, msgs)| msgs.iter())
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .collect();
        assert!(expired_rows.iter().all(|r| r.state == 9));
        assert!(
            expired_rows
                .iter()
                .any(|r| r.index == 0 && r.masks == [MASK_HIDDEN, MASK_HIDDEN])
        );

        // 3. Enemy ScoutCam covering the mine emits dual-layer `masks[1] = 1` (`1/9/4/1` far,
        // `1/9/5/1` with enemy unit in normal sight, `1/9/7/1` with Revealed).
        world.entities.set_position(0, mine_pos);
        world
            .command(
                1,
                Command::DeployVisionTotem {
                    point: mine_pos,
                    instance: AralStarter::VisionTotem.grant().instance,
                },
            )
            .unwrap();
        world.entities.set_position(0, far_pos);
        let mut frames = AbilityTickFrames::default();
        project(&world, &mut child, &[], &views, &mut frames, vec![], &locks);
        let cam_far: Vec<_> = frames
            .impact_and_cleanup
            .iter()
            .filter(|(d, _)| matches!(d, TargetedDelivery::Observers { .. }))
            .flat_map(|(_, msgs)| msgs.iter())
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .collect();
        assert!(cam_far.iter().any(|r| r.index == 1
            && r.state == 9
            && r.masks == [VISIBILITY_BIT_STEALTH, MASK_NORMAL]));
        world.entities.set_position(0, mine_pos);
        let mut frames = AbilityTickFrames::default();
        project(&world, &mut child, &[], &views, &mut frames, vec![], &locks);
        let cam_near: Vec<_> = frames
            .impact_and_cleanup
            .iter()
            .filter(|(d, _)| matches!(d, TargetedDelivery::Observers { .. }))
            .flat_map(|(_, msgs)| msgs.iter())
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .collect();
        assert!(cam_near.iter().any(|r| r.index == 1
            && r.state == 9
            && r.masks == [MASK_NORMAL_STEALTH, MASK_NORMAL]));
        child.timed.push(field::Timed::new(
            &mut state,
            BuffDefinition::Revealed,
            4492,
            490,
        ));
        let mut frames = AbilityTickFrames::default();
        project(&world, &mut child, &[], &views, &mut frames, vec![], &locks);
        let cam_rev: Vec<_> = frames
            .impact_and_cleanup
            .iter()
            .filter(|(d, _)| matches!(d, TargetedDelivery::Observers { .. }))
            .flat_map(|(_, msgs)| msgs.iter())
            .filter_map(|m| VisibilityBody::read_body(&m.body).ok())
            .collect();
        assert!(
            cam_rev
                .iter()
                .any(|r| r.index == 1 && r.state == 9 && r.masks == [MASK_TRUE_SIGHT, MASK_NORMAL])
        );
    }
}
