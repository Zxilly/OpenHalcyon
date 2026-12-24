use super::*;
use crate::abilities::hero_wire::seconds_to_ticks;
use halcyon_protocol::{BuffChange, BuffDefinition as Def, BuffPrefix};
use halcyon_sim::{CombatEvent, SimBuffKind};

const ENEMY: usize = 1;

fn shift(room: &mut Room) {
    let id = room.world.entities[ENEMY].id;
    room.world.entities.set_ability_ranks(ENEMY, [1; 3]);
    room.world.practice_reset_cooldowns(id).unwrap();
    room.world
        .command(
            id,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    for _ in 0..TICK_HZ {
        room.tick();
    }
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let mut sent = Vec::new();
    while let Ok(delivery) = rx.try_recv() {
        let batch = delivery.messages();
        if let Some(reservation) = delivery.reservation() {
            sent.extend_from_slice(&reservation.rewritten(batch).unwrap());
        } else {
            sent.extend_from_slice(batch);
        }
    }
    sent
}

fn grants(batch: &[Message], def: Def) -> Vec<BuffPrefix> {
    batch
        .iter()
        .filter_map(grant)
        .map(|b| b.prefix)
        .filter(|p| p.definition == def.as_raw())
        .collect()
}

fn cancels(batch: &[Message], instance: u32) -> usize {
    batch
        .iter()
        .filter_map(Message::buff_mutation)
        .filter(|m| m.instance == instance && m.change == BuffChange::Cancel)
        .count()
}

#[tokio::test]
async fn hidden_consume_and_shift_cancel_each_viewers_original_attack() {
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Malene),
        |room, viewer| {
            let id = room.world.entities[ENEMY].id;
            let lane = room.world.entities.position(ENEMY);
            let (_, mut owner) = take_scene(room, ENEMY);
            shift(room);
            let old = grants(&drain(&mut owner), Def::MaleneDarkEmpAttack)[0].instance;
            assert_eq!(
                grants(&drain(viewer), Def::MaleneDarkEmpAttack)[0].instance,
                old
            );
            let attack = |room: &Room| {
                room.world
                    .active_actor_buffs(id)
                    .into_iter()
                    .find(|b| b.kind == SimBuffKind::EmpowerAttacks)
                    .unwrap()
            };
            let slot = attack(room).instance;
            let pad = room.world.aral_hero_pad(id).unwrap();
            room.world.entities.set_position(ENEMY, pad);
            room.tick();
            assert!(!room.visible[0].contains(&id));
            // Project the consumption and new application on the same simulation
            // slot without an attack launch revealing the caster.
            let consume = CombatEvent::BuffRemoved {
                target: id,
                instance: slot,
                timed_out: false,
            };
            room.replicate(&[consume.clone().into()]);
            assert_eq!(cancels(&drain(&mut owner), old), 1);
            shift(room);
            let buff = attack(room);
            assert_eq!(buff.instance, slot);
            room.replicate(&[CombatEvent::BuffApplied {
                projectile: None,
                buff,
            }
            .into()]);
            let new = grants(&drain(&mut owner), Def::MaleneLightEmpAttack)[0].instance;
            assert_ne!(new, old);
            let hidden = drain(viewer);
            assert_eq!(cancels(&hidden, old), 0);
            assert!(grants(&hidden, Def::MaleneLightEmpAttack).is_empty());
            room.world.entities.set_position(ENEMY, lane);
            room.tick();
            let reveal = drain(viewer);
            assert_eq!(cancels(&reveal, old), 1);
            assert_eq!(cancels(&reveal, new), 0);
            assert_eq!(grants(&reveal, Def::MaleneLightEmpAttack)[0].instance, new);
            assert_eq!(cancels(&drain(&mut owner), new), 0);
            room.replicate(&[consume.into()]);
            for peer in [viewer, &mut owner] {
                assert_eq!(cancels(&drain(peer), new), 1);
            }
        },
    );
}

#[tokio::test]
async fn hidden_recast_refreshes_the_unexpired_attack_on_reveal() {
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Malene),
        |room, viewer| {
            let id = room.world.entities[ENEMY].id;
            let lane = room.world.entities.position(ENEMY);
            shift(room);
            let old = grants(&drain(viewer), Def::MaleneDarkEmpAttack)[0];
            let sent = room.scene_views[0].mirror.get(id).unwrap();
            let instance = sent.malene_attack.unwrap().0;
            let deadline = sent.active_buffs[&instance];
            let pad = room.world.aral_hero_pad(id).unwrap();
            room.world.entities.set_position(ENEMY, pad);
            room.tick();
            assert!(!room.visible[0].contains(&id));
            shift(room);
            assert_eq!(
                room.scene_views[0].mirror.get(id).unwrap().active_buffs[&instance],
                deadline
            );
            drain(viewer);
            room.world.entities.set_position(ENEMY, lane);
            room.tick();
            assert!(room.world.tick < deadline);
            let reveal = drain(viewer);
            let remaining = room
                .world
                .active_actor_buffs(id)
                .into_iter()
                .find(|b| b.kind == SimBuffKind::EmpowerAttacks)
                .unwrap()
                .remaining_seconds;
            assert!(room.world.tick + seconds_to_ticks(remaining) > deadline);
            let updates = reveal
                .iter()
                .filter_map(Message::buff_mutation)
                .filter(|m| m.instance == old.instance)
                .map(|m| m.change)
                .collect::<Vec<_>>();
            assert_eq!(updates, [BuffChange::Duration(remaining)]);
            assert!(grants(&reveal, Def::MaleneDarkEmpAttack).is_empty());
            assert_eq!(
                room.scene_views[0].mirror.get(id).unwrap().active_buffs[&instance],
                room.world.tick + seconds_to_ticks(remaining)
            );
        },
    );
}

#[tokio::test]
async fn rejoin_during_hold_restores_form_and_attack_on_first_actual_sight() {
    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Malene),
        |room, viewer| {
            let id = room.world.entities[ENEMY].id;
            let lane = room.world.entities.position(ENEMY);
            shift(room);
            let live = drain(viewer);
            // Stay within the open-ground hold radius but beyond the
            // viewer's sight and away from other allied vision sources.
            let pad = room.world.aral_hero_pad(id).unwrap();
            let viewer_pos = room.world.entities.position(0);
            room.world.entities.set_position(ENEMY, pad);
            room.world.entities.set_position(
                0,
                Position {
                    x: pad.x - 22.,
                    y: pad.y,
                },
            );
            room.tick();
            assert!(!room.world.visible_index(0, ENEMY));
            let hold_until = room.visibility_hold_until[0][&id];
            let (opening, mut joined) = take_scene(room, 2);
            room.tick();
            assert!(room.visible[0].contains(&id));
            let held = drain(&mut joined);
            drain(viewer);
            room.world.entities.set_position(0, viewer_pos);
            room.world.entities.set_position(ENEMY, lane);
            room.tick();
            assert!(room.world.tick < hold_until && room.world.visible_index(0, ENEMY));
            let reveal = drain(&mut joined);
            let continuous = drain(viewer);
            let unmasked = |message: &Message| {
                message.is(Opcode::ModifyVisibility)
                    && halcyon_protocol::VisibilityBody::read_body(&message.body).is_ok_and(|row| {
                        row.actor == u32::from(wire_id(id)) && row.index == 1 && row.masks[0] != 0
                    })
            };
            assert!(!held.iter().any(unmasked));
            assert!(reveal.iter().any(unmasked));
            for def in [Def::MaleneDarkForm, Def::MaleneDarkEmpAttack] {
                assert!(grants(&opening, def).is_empty() && grants(&held, def).is_empty());
                assert!(grants(&continuous, def).is_empty());
                let restored = grants(&reveal, def);
                assert_eq!(restored.len(), 1, "{def:?}");
                assert_eq!(restored[0].instance, grants(&live, def)[0].instance);
            }
            let overrides = reveal
                .iter()
                .filter_map(|message| match message.fields().ok()? {
                    Fields::AbilityOverride {
                        actor,
                        key,
                        replacement: Some(value),
                        ..
                    } if actor == u32::from(wire_id(id)) => Some((key, value)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                overrides,
                [(15, 7), (16, 7), (17, 7), (0, 1), (2, 3), (4, 5)]
            );
        },
    );
}
