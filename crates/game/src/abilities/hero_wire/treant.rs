//! Solo c65272bb #26137..28477. Healing Treant point casts own a
//! neutral field. Its warning, hero root and corpse have separate clocks.

use super::{
    AbilityTickFrames, AbilityWireState, BuffDefinition as Def, EntityTemplate, Message, TICK_HZ,
    TargetedDelivery, View, World,
    child::{ChildPresentation, End},
    field, packets, unit_dir_or_default, wire_id,
};
use halcyon_protocol::{
    BuffApplication, BuffExtras, BuffPrefix, EntitySpawnBody, EntityStatMask, MASK_FULL,
    MASK_NORMAL, NeutralPointAbility, PlayPointAbilityBody,
};
use halcyon_sim::{Event, LifecycleEvent, map_5v5::TreantRoot};

const TEMPLATE: u32 = EntityTemplate::JungleMinionTreeEntRootField.as_raw() as u32;
const ROOT_SELECTOR: u8 = NeutralPointAbility::HealingTreantRoot as u8;
// c65272bb #26137, #38325 and #40772 cast on the zero plane. Only the
// resulting field uses terrain height.
const CAST_HEIGHT: f32 = 0.;
const BIRTH_VISIBILITY: [u8; 8] = [0x49, 0x41, 0xe1, 0xff, 0x55, 0x41, 0xe1, 0xff];

pub(super) struct Control {
    instance: u32,
    reveal: field::Timed,
}

impl Control {
    fn messages(&self, owner: u32, tick: u64, snapshot: bool) -> Vec<Message> {
        let actor = u32::from(wire_id(owner));
        let control = BuffApplication {
            prefix: BuffPrefix {
                target: actor,
                source: actor,
                instance: self.instance,
                duration_bits: BuffApplication::INFINITE_DURATION_BITS,
                definition: Def::TreeEntCancelRootOnDeath.as_raw(),
            },
            extras: snapshot.then_some(BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Healing Treant controller");
        let mut out = vec![control];
        out.extend(self.reveal.message(actor, tick));
        out
    }
}

/// #9989..9992 and #10005..10008. Healing and Gold Treants retain 224
/// across all 50 checkpoint declarations. Only Healing casts are observed.
pub(super) fn controls(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    frames: &mut AbilityTickFrames,
) {
    if !world.is_solo_rise() {
        return;
    }
    for event in events {
        match *event {
            Event::Lifecycle(LifecycleEvent::Death { id, .. }) => {
                state.treant_controls.remove(&id);
            }
            Event::Lifecycle(LifecycleEvent::Spawn { id })
                if !state.treant_controls.contains_key(&id)
                    && world.entities.gameplay_index(id).is_some_and(|i| {
                        matches!(
                            EntityTemplate::from_raw(world.entities[i].type_id),
                            Some(EntityTemplate::HealingTreant | EntityTemplate::GoldTreant)
                        ) && world.entities.hp(i) > 0.
                    }) =>
            {
                let control = Control {
                    instance: state.alloc_buff(),
                    reveal: field::Timed::new(
                        state,
                        Def::Revealed,
                        u32::from(wire_id(id)),
                        world.tick + super::seconds_to_ticks(field::REVEAL_SECONDS),
                    ),
                };
                frames.cast_and_launch.push((
                    TargetedDelivery::AllDeclared { actor: id },
                    control.messages(id, world.tick, false),
                ));
                state.treant_controls.insert(id, control);
            }
            _ => {}
        }
    }
}

pub(super) fn resume_controls(
    world: &World,
    state: &AbilityWireState,
    view: &View,
    out: &mut Vec<Message>,
) {
    for (&owner, control) in &state.treant_controls {
        if view.knows(owner) {
            out.extend(control.messages(owner, world.tick, true));
        }
    }
}

pub(super) struct Field {
    root: TreantRoot,
    body: EntitySpawnBody,
    marker: u32,
    destroy_at: Option<u64>,
}

fn birth(actor: u32, slot: u8, owner: u32, point: [f32; 3], facing: (f32, f32)) -> EntitySpawnBody {
    let mut body = EntitySpawnBody::new(
        TEMPLATE,
        EntitySpawnBody::JUNGLE_MINION_SKIN,
        actor,
        slot,
        0,
    );
    body.set_owner_actor(Some(owner));
    body.set_stat_mask(EntityStatMask::Pristine);
    body.position = point;
    body.forward = [facing.0, 0., facing.1];
    body.visibility_required = BIRTH_VISIBILITY;
    body.visibility_mask[0] = MASK_NORMAL;
    body
}

fn camp_actor(actor: u32) -> bool {
    (2122..40_000).contains(&actor)
}

pub(crate) fn recordable_cast(message: &Message) -> bool {
    PlayPointAbilityBody::read_with_padding(&message.body).is_ok_and(|(body, padding)| {
        camp_actor(body.actor)
            && body.selector == ROOT_SELECTOR
            && body.coordinates[1].to_bits() == CAST_HEIGHT.to_bits()
            && body.coordinates.into_iter().all(f32::is_finite)
            && padding.iter().all(|&v| v == 0)
    })
}

pub(crate) fn recordable(body: &EntitySpawnBody) -> bool {
    let Some(owner) = body.owner_actor().filter(|&id| camp_actor(id)) else {
        return false;
    };
    let [dx, _, dz] = body.forward;
    if !(40_000..u32::from(u16::MAX)).contains(&body.actor)
        || !crate::replication::slots::actor_slots::CHILD_SLOT_RANGE.contains(&body.slot)
        || !body
            .position
            .into_iter()
            .chain(body.forward)
            .all(f32::is_finite)
        || !ChildPresentation::TREANT_ROOT.allows_height(body.position[1])
        || (dx.hypot(dz) - 1.).abs() >= 1e-3
    {
        return false;
    }
    let mut expected = birth(body.actor, body.slot, owner, body.position, (dx, dz));
    if body.stat_mask() == EntityStatMask::Full {
        // A rejoining connection has exactly one target team row. The
        // observer may still be hidden on the field's declaration tick.
        if !matches!(
            body.visibility_mask,
            [0 | MASK_FULL, MASK_NORMAL, 0, 0, 0, 0, 0, 0]
                | [0 | MASK_FULL, 0, MASK_NORMAL, 0, 0, 0, 0, 0]
        ) {
            return false;
        }
        expected = ChildPresentation::TREANT_ROOT.snapshot(expected);
        expected.visibility_mask = body.visibility_mask;
    }
    body.bit_eq(&expected)
}

fn masks(root: TreantRoot, tick: u64) -> [u8; 8] {
    let mut rows = [0; 8];
    rows[usize::from(root.target_team + 1)] = MASK_NORMAL;
    if tick > root.birth() {
        rows[0] = MASK_FULL;
    }
    rows
}

impl Field {
    pub(super) fn slot(&self) -> u8 {
        self.body.slot
    }

    fn audience(&self) -> TargetedDelivery {
        TargetedDelivery::DeclaredChild {
            slot: self.body.slot,
            actor: self.body.actor,
        }
    }

    fn mark(&self, tick: Option<u64>) -> Message {
        let duration_bits = tick.map_or(BuffApplication::INFINITE_DURATION_BITS, |now| {
            BuffPrefix::truncated_duration_bits((self.root.impact() - now) as f32 / TICK_HZ as f32)
        });
        BuffApplication {
            prefix: BuffPrefix {
                target: self.body.actor,
                source: u32::from(wire_id(self.root.owner)),
                duration_bits,
                instance: self.marker,
                definition: Def::TreeEntRootField.as_raw(),
            },
            extras: tick.map(|_| BuffExtras {
                stacks: 1,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Healing Treant root marker")
    }
}

fn visible(world: &World, view: &View, team: Option<u8>, owner: u32) -> bool {
    view.knows(owner)
        && world.entities.gameplay_index(owner).is_some_and(|i| {
            world.entities.hp(i) > 0. && team.is_none_or(|team| world.visible_index(team, i))
        })
}

pub(super) fn resume(
    world: &World,
    state: &AbilityWireState,
    view: &View,
    team: Option<u8>,
    out: &mut Vec<Message>,
) {
    for field in &state.treant_fields {
        if field.destroy_at.is_none()
            && world.tick < field.root.impact()
            && visible(world, view, team, field.root.owner)
        {
            let mut body = ChildPresentation::TREANT_ROOT.snapshot(field.body.clone());
            body.visibility_mask = masks(field.root, world.tick);
            out.extend([body.encode(), field.mark(Some(world.tick))]);
        }
    }
}

pub(super) enum Cue {
    Cast,
    Birth,
    Root(u32),
}

pub(super) fn announce(
    world: &World,
    views: &[View],
    frames: &mut AbilityTickFrames,
    owner: u32,
    cue: Cue,
    batch: Vec<Message>,
) {
    let (target, deliveries) = match cue {
        Cue::Birth => (None, &mut frames.cast_and_launch),
        Cue::Cast => (None, &mut frames.impact_and_cleanup),
        Cue::Root(hero) => (Some(hero), &mut frames.impact_and_cleanup),
    };
    for (seat, (view, hero)) in views.iter().zip(&world.entities).enumerate() {
        if visible(world, view, Some(hero.team), owner) && target.is_none_or(|id| view.knows(id)) {
            let recipient = match cue {
                Cue::Birth => TargetedDelivery::PrivateSeat(seat),
                Cue::Cast | Cue::Root(_) => TargetedDelivery::PrivateImpact(seat),
            };
            deliveries.push((recipient, batch.clone()));
        }
    }
    deliveries.push((
        TargetedDelivery::Observers {
            source: owner,
            target,
        },
        batch,
    ));
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    frames: &mut AbilityTickFrames,
) {
    if !world.is_solo_rise() {
        return;
    }
    let tick = world.tick;
    let mut active = std::mem::take(&mut state.treant_fields);
    active.retain_mut(|field| {
        let root = field.root;
        let actor = field.body.actor;
        let mut batch = Vec::new();
        let keep = if let Some(due) = field.destroy_at {
            if tick < due {
                return true;
            }
            field::remove(actor, &mut batch);
            false
        } else if tick >= root.impact()
            || !world
                .treant_roots()
                .iter()
                .any(|r| r.owner == root.owner && r.cast_tick == root.cast_tick)
        {
            field::death(actor, state, &mut batch);
            let End::Corpse(delay) = ChildPresentation::TREANT_ROOT.end(true, false) else {
                unreachable!()
            };
            field.destroy_at = Some(tick + delay);
            true
        } else {
            if tick == root.birth() + 1 {
                field::show(
                    actor,
                    masks(root, tick),
                    Some(masks(root, root.birth())),
                    &mut batch,
                );
            }
            true
        };
        if !batch.is_empty() {
            frames.impact_and_cleanup.push((field.audience(), batch));
        }
        keep
    });
    state.treant_fields = active;
    for &root in world.treant_roots() {
        let owner = u32::from(wire_id(root.owner));
        if tick == root.cast_tick {
            let cast = Message::ability_point_used(
                owner,
                [root.point.x, CAST_HEIGHT, root.point.y],
                ROOT_SELECTOR,
            );
            let reveal = packets::grant_effect(
                owner,
                owner,
                state.alloc_buff(),
                Def::Revealed,
                field::REVEAL_SECONDS,
                None,
            );
            announce(
                world,
                views,
                frames,
                root.owner,
                Cue::Cast,
                vec![cast, reveal],
            );
        }
        if tick != root.birth()
            || state
                .treant_fields
                .iter()
                .any(|f| f.root.owner == root.owner && f.root.cast_tick == root.cast_tick)
        {
            continue;
        }
        let Some(slot) = state.alloc_child_slot() else {
            continue;
        };
        let actor = state.alloc_child_actor();
        let point = ChildPresentation::TREANT_ROOT.position(world, root.point);
        let facing =
            unit_dir_or_default(root.origin, root.point, root.target_team, state, root.owner);
        let field = Field {
            root,
            body: birth(actor, slot, owner, point, facing),
            marker: state.alloc_buff(),
            destroy_at: None,
        };
        let mut batch = vec![field.body.encode(), field.mark(None)];
        field::show(actor, masks(root, tick), None, &mut batch);
        announce(world, views, frames, root.owner, Cue::Birth, batch);
        state.treant_fields.push(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{Delivery, recording::is_recordable_message};
    use halcyon_data::BotDifficulty;
    use halcyon_protocol::{
        DeathBody, DestroyEntityBody, Fields, ImpactBody, Opcode, ResourceChange, VisibilityBody,
    };
    use halcyon_sim::{Command, Position, map_5v5::CAMP_SPAWN_TICK};

    fn application(
        message: &Message,
        target: u32,
        source: u32,
        definition: Def,
    ) -> Option<BuffPrefix> {
        let Fields::BuffApplication(app) = message.fields().ok()? else {
            return None;
        };
        let prefix = app.prefix;
        (prefix.target == target
            && prefix.source == source
            && prefix.definition == definition.as_raw())
        .then_some(prefix)
    }

    #[test]
    fn recorder_requires_neutral_owner_pristine_body_and_the_cast_plane() {
        let point = [1., f32::from_bits(EntitySpawnBody::GROUND_HEIGHT_BITS), 2.];
        let mut body = birth(40000, 150, 9208, point, (0., 1.));
        for (slot, accepted) in [(149, false), (200, false), (199, true), (150, true)] {
            body.slot = slot;
            assert_eq!(
                is_recordable_message(body.encode()),
                accepted,
                "slot {slot}"
            );
        }
        for owner in [None, Some(1500), Some(40_001)] {
            body.set_owner_actor(owner);
            assert!(!is_recordable_message(body.encode()));
        }
        body.set_owner_actor(Some(9208));
        body.team_index = 1;
        assert!(!is_recordable_message(body.encode()));
        body.team_index = 0;
        body.visibility_required[0] = 1;
        assert!(!is_recordable_message(body.encode()));
        assert!(!is_recordable_message(Message::ability_point_used(
            9208,
            point,
            ROOT_SELECTOR
        )));
        let point = [1., 0., 2.];
        assert!(is_recordable_message(Message::ability_point_used(
            9208,
            point,
            ROOT_SELECTOR
        )));
        assert!(!is_recordable_message(Message::ability_point_used(
            9208, point, 4
        )));
    }

    #[tokio::test]
    async fn c65272bb_treant_root_live_rejoin_impact_and_delayed_removal() {
        let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
            "5v5_bots_solo",
            Some(&["Tony"]),
            Some(BotDifficulty::VeryEasy),
            None,
        );
        let mut room = shared.lock().unwrap();
        room.world.tick = CAMP_SPAWN_TICK - 1;
        room.tick();
        let index = room
            .world
            .entities
            .iter()
            .position(|e| e.type_id == EntityTemplate::HealingTreant.as_raw())
            .unwrap();
        let owner = room.world.entities[index].id;
        let hero = room.world.entities[0].id;
        let camp = u32::from(wire_id(owner));
        let victim = u32::from(wire_id(hero));
        let origin = room.world.entities.position(index);
        let point = Position {
            x: origin.x + 1.35,
            ..origin
        };
        room.world.entities.set_position(0, point);
        room.world.command(hero, Command::Attack(owner)).unwrap();
        let mut records = || {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>()
        };
        let opening = records();
        let (control_index, control) = opening
            .iter()
            .enumerate()
            .find_map(|(i, m)| {
                Some((
                    i,
                    application(m, camp, camp, Def::TreeEntCancelRootOnDeath)?,
                ))
            })
            .expect("323 declares its 224 controller");
        assert_eq!(control.duration_bits, 0xbc00);
        assert_eq!(
            application(&opening[control_index + 1], camp, camp, Def::Revealed)
                .unwrap()
                .duration_bits,
            0x4066
        );
        let mut controls = Vec::new();
        resume_controls(
            &room.world,
            &room.ability_wire,
            &room.scene_views[0],
            &mut controls,
        );
        assert!(controls.iter().any(|m| {
            m.is(Opcode::ApplyBuffExtended)
                && application(m, camp, camp, Def::TreeEntCancelRootOnDeath)
                    .is_some_and(|p| p == control)
        }));
        assert_eq!(
            controls
                .iter()
                .filter(|m| m.is(Opcode::ApplyBuffExtended))
                .count(),
            6
        );
        for _ in 0..50 {
            room.tick();
            if !room.world.treant_roots().is_empty() {
                break;
            }
        }
        let root = room
            .world
            .treant_roots()
            .iter()
            .find(|r| r.owner == owner)
            .copied()
            .expect("opening contact casts a point root");
        let first = records();
        let cast = first
            .iter()
            .position(|m| {
                m.is(Opcode::PlayPointAbility)
                    && PlayPointAbilityBody::read_body(&m.body).is_ok_and(|p| {
                        p.actor == camp
                            && p.selector == 3
                            && p.coordinates == [root.point.x, 0., root.point.y]
                    })
            })
            .unwrap();
        assert!(is_recordable_message(first[cast].clone()));
        assert!(first[..cast].iter().any(|m| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body)
                    .is_ok_and(|i| i.source == victim && i.target == camp)
        }));
        assert_eq!(
            application(&first[cast + 1], camp, camp, Def::Revealed)
                .unwrap()
                .duration_bits,
            0x4066
        );
        room.world.command(hero, Command::Stop).unwrap();
        while room.world.tick < root.birth() {
            room.tick();
        }
        let born = records();
        let (at, body) = born
            .iter()
            .enumerate()
            .find_map(|(i, m)| {
                let spawn = EntitySpawnBody::read_body(&m.body).ok()?;
                (m.is(Opcode::EntitySpawn) && spawn.template == 307).then_some((i, spawn))
            })
            .expect("witness gets the neutral field");
        let actor = body.actor;
        assert_eq!(body.owner_actor(), Some(camp));
        assert_eq!(
            body.position.map(f32::to_bits),
            [root.point.x.to_bits(), 0x3d75_be29, root.point.y.to_bits()]
        );
        assert_eq!(body.team_index, 0);
        assert_eq!(body.visibility_mask, [1, 0, 0, 0, 0, 0, 0, 0]);
        assert!(is_recordable_message(born[at].clone()));
        let live = application(&born[at + 1], actor, camp, Def::TreeEntRootField).unwrap();
        assert_eq!(live.duration_bits, 0xbc00);
        for (i, m) in born[at + 2..at + 10].iter().enumerate() {
            let vis = VisibilityBody::read_body(&m.body).unwrap();
            assert_eq!(
                (vis.actor, vis.index, vis.state, vis.masks),
                (actor, i as u8, 1, [u8::from(i == 1), 0])
            );
        }
        room.tick();
        assert!(records().iter().any(|m| {
            m.is(Opcode::ModifyVisibility)
                && VisibilityBody::read_body(&m.body)
                    .is_ok_and(|v| v.actor == actor && v.index == 0 && v.masks == [15, 0])
        }));
        let reconnect = |room: &crate::Room, view: &View, team| {
            let mut out = Vec::new();
            resume(&room.world, &room.ability_wire, view, team, &mut out);
            out
        };
        let restored = reconnect(&room, &room.scene_views[0], Some(0));
        assert_eq!(restored.len(), 2);
        let seek = EntitySpawnBody::read_body(&restored[0].body).unwrap();
        assert_eq!(
            (seek.actor, seek.slot, seek.owner_actor()),
            (actor, body.slot, Some(camp))
        );
        assert_eq!(
            (seek.hp, seek.max_hp, seek.stat_level()),
            (150000., 150000., 1.)
        );
        assert_eq!(seek.visibility_mask, [15, 1, 0, 0, 0, 0, 0, 0]);
        assert!(is_recordable_message(restored[0].clone()));
        let mut damaged = seek.clone();
        damaged.hp -= 1.;
        assert!(!is_recordable_message(damaged.encode()));
        damaged = seek.clone();
        damaged.visibility_mask[2] = 1;
        assert!(!is_recordable_message(damaged.encode()));
        let marker = application(&restored[1], actor, camp, Def::TreeEntRootField).unwrap();
        assert!(restored[1].is(Opcode::ApplyBuffExtended));
        assert_eq!((marker.instance, marker.duration()), (live.instance, 1.75));
        assert!(reconnect(&room, &View::default(), None).is_empty());
        assert!(reconnect(&room, &room.scene_views[0], Some(1)).is_empty());
        while room.world.tick < root.impact() {
            room.tick();
        }
        let end = records();
        let impact = end
            .iter()
            .position(|m| {
                m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body).is_ok_and(|i| {
                        i.source == camp && i.target == victim && i.word == 10 && i.byte == 3
                    })
            })
            .expect("10/3 neutral impact");
        let immobilize = end
            .iter()
            .position(|m| {
                application(m, victim, camp, Def::TreeEntImmobilize)
                    .is_some_and(|p| p.duration() == 2.5)
            })
            .expect("2.5 second immobilize");
        let depleted = end
            .iter()
            .position(|m| {
                ResourceChange::read(m).is_some_and(|r| r.actor == actor && r.value == -10000.)
            })
            .unwrap();
        assert!(impact < immobilize && immobilize < depleted);
        assert!(end[depleted + 1].is(Opcode::ActorDeath));
        let death = DeathBody::read_body(&end[depleted + 1].body).unwrap();
        assert_eq!((death.victim, death.source), (actor, u32::MAX));
        assert!(application(&end[depleted + 2], actor, actor, Def::Revealed).is_some());
        assert!(reconnect(&room, &room.scene_views[0], None).is_empty());
        assert!(room.scene_views[0].mirror.knows_child(body.slot, actor));
        room.ability_wire.next_child_slot = body.slot;
        assert_ne!(room.ability_wire.alloc_child_slot(), Some(body.slot));
        for _ in 1..76 {
            room.tick();
        }
        assert!(room.scene_views[0].mirror.knows_child(body.slot, actor));
        records();
        room.tick();
        let gone = records();
        assert!(gone.iter().any(|m| m.is(Opcode::DestroyEntity)
            && DestroyEntityBody::read_exact_or_padded(&m.body).is_ok_and(|d| d.actor == actor)));
        assert!(!room.scene_views[0].mirror.knows_child(body.slot, actor));
    }
}
