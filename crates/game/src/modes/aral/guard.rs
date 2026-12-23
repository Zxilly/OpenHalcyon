use crate::replication::{Batch, slots::tower_aggro::View};
use crate::{Message, Opcode};
use halcyon_protocol::{BuffApplication, BuffDefinition, BuffExtras, BuffPrefix, Fields};
use halcyon_sim::{ARAL_FIRST_STATIC_ACTOR, ARAL_GUARDS, ARAL_SIDE_SLOTS, World};

// Applications in the original opening follow the guarded scene slots.
const FIRST_GUARD_INSTANCE: u32 = 2021;
const INSTANCE_STRIDE: u32 = 6;
const INSTANCE_SIDE_OFFSET: u32 = 35;

fn profile(slot: u8) -> Option<(&'static [u8], u32)> {
    let side = slot / ARAL_SIDE_SLOTS;
    let (index, &(_, guards)) = ARAL_GUARDS
        .iter()
        .enumerate()
        .find(|(_, x)| x.0 == slot % ARAL_SIDE_SLOTS && side < 2)?;
    let instance = FIRST_GUARD_INSTANCE
        + INSTANCE_STRIDE * index as u32
        + INSTANCE_SIDE_OFFSET * u32::from(side);
    Some((guards, instance))
}
fn sim_id(slot: u8) -> u32 {
    ARAL_FIRST_STATIC_ACTOR + u32::from(slot)
}
fn wire_id(slot: u8) -> u32 {
    2000 + u32::from(slot)
}

fn application(slot: u8, count: u16) -> Option<Message> {
    let (guards, instance) = profile(slot)?;
    if count == 0 || usize::from(count) > guards.len() {
        return None;
    }
    Some(
        BuffApplication {
            prefix: BuffPrefix {
                target: wire_id(slot),
                source: wire_id(slot),
                instance,
                definition: BuffDefinition::TurretInvulnerable.as_raw(),
                duration_bits: 0xbc00,
            },
            extras: Some(BuffExtras {
                stacks: count,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("fixed ARAL structure application"),
    )
}

pub(crate) fn opening(slot: u8) -> Option<Message> {
    application(slot, profile(slot)?.0.len() as u16)
}

/// Reconstruct counts only if the receiver may see every prerequisite used to compute them.
pub(crate) fn restore(world: &World, team: Option<u8>, slot: u8) -> Option<Message> {
    let (guards, _) = profile(slot)?;
    let mut count = 0;
    for &guard in guards {
        let id = sim_id(guard + ARAL_SIDE_SLOTS * (slot / ARAL_SIDE_SLOTS));
        let index = world.entities.binary_search_by_key(&id, |e| e.id).ok()?;
        let e = world.entities.view(index);
        if team.is_some_and(|side| !world.visible(side, &e)) {
            return None;
        }
        count += u16::from(e.hp() > 0.);
    }
    application(slot, count)
}

fn decrement(slot: u8) -> Message {
    let (_, instance) = profile(slot).unwrap();
    halcyon_protocol::DecrementBuffStackBody {
        target: wire_id(slot),
        instance,
        count: 1,
    }
    .encode()
}

pub(crate) fn recordable(m: &Message) -> bool {
    let slot_from_actor = |actor: u32| {
        actor
            .checked_sub(2000)
            .and_then(|n| u8::try_from(n).ok())
            .and_then(|slot| profile(slot).map(|prof| (slot, prof)))
    };
    if m.is(Opcode::DecrementBuffStack) {
        let Ok((body, tail)) = halcyon_protocol::DecrementBuffStackBody::read_with_padding(&m.body)
        else {
            return false;
        };
        let Some((_, (_, instance))) = slot_from_actor(body.target) else {
            return false;
        };
        return tail.iter().all(|&b| b == 0) && body.instance == instance && body.count == 1;
    }
    let Ok(Fields::BuffApplication(effect)) = m.fields() else {
        return false;
    };
    let Some((slot, (guards, instance))) = slot_from_actor(effect.prefix.target) else {
        return false;
    };
    m.is(Opcode::ApplyBuffExtended)
        && effect.prefix.source == wire_id(slot)
        && effect.prefix.instance == instance
        && effect.prefix.definition == BuffDefinition::TurretInvulnerable.as_raw()
        && effect.prefix.duration_bits == 0xbc00
        && matches!(effect.suffix, [] | [0, 0, 0, 0])
        && effect.extras.is_some_and(|e| {
            e.words == [0; 4] && (1..=guards.len()).contains(&usize::from(e.stacks))
        })
}

#[derive(Default)]
pub(crate) struct State {
    granted: u16,
    fallen: u16,
}

impl View {
    /// The death and the reward boundary are separate events. A late
    /// joiner or a team without 0430 cannot consume a guard decrement.
    pub(crate) fn witnessed_guard_death(&mut self, slot: u8, out: &mut Batch) {
        if out.iter().rev().any(|m| {
            m.is(Opcode::ActorDeath)
                && halcyon_protocol::DeathBody::read_body(&m.body)
                    .is_ok_and(|death| death.victim == wire_id(slot))
        }) {
            self.guard_death(slot, out);
        }
    }

    pub(crate) fn accept_guard_links(&mut self, batch: &[Message]) {
        for m in batch
            .iter()
            .filter(|m| m.is(Opcode::ApplyBuffExtended) && recordable(m))
        {
            let Ok(Fields::BuffApplication(effect)) = m.fields() else {
                continue;
            };
            let slot = (effect.prefix.target - 2000) as u8;
            if self.registered(sim_id(slot), slot) {
                self.guard_links.granted |= 1 << slot;
            }
        }
    }

    pub(crate) fn guard_death(&mut self, slot: u8, out: &mut Batch) {
        if slot >= 16
            || !self.registered(sim_id(slot), slot)
            || self.guard_links.fallen & (1 << slot) != 0
        {
            return;
        }
        self.guard_links.fallen |= 1 << slot;
        let side = slot / ARAL_SIDE_SLOTS;
        for (target, guards) in ARAL_GUARDS {
            let target = target + side * ARAL_SIDE_SLOTS;
            if guards.contains(&(slot % ARAL_SIDE_SLOTS))
                && self.guard_links.granted & (1 << target) != 0
                && self.registered(sim_id(target), target)
                && self.guard_links.fallen & (1 << target) == 0
            {
                out.push(decrement(target));
            }
        }
    }

    pub(crate) fn observer_guard_links(&mut self, world: &World, batch: &mut Batch) {
        let mut links = vec![];
        for slot in (0..16).rev() {
            if !self.registered(sim_id(slot), slot) {
                continue;
            }
            links.extend(restore(world, None, slot));
        }
        self.accept_guard_links(&links);
        batch.extend(links);
    }
}

#[cfg(test)]
mod tests {
    use halcyon_sim::LifecycleEvent;

    use super::*;
    use crate::host::manager::Rooms;
    use crate::replication::{messages, structure_effects};
    use crate::{Peer, transport};
    use halcyon_sim::{Command, Event};
    use halcyon_types::{MatchHost, Reservation};
    use tokio::sync::{mpsc, watch};
    use uuid::Uuid;

    #[test]
    fn a_reward_boundary_requires_its_own_death_in_the_current_batch() {
        let mut view = View::default();
        for slot in [6, 7, 14, 15] {
            let mut b = vec![0; 122];
            b[116] = slot;
            b[8..12].copy_from_slice(&wire_id(slot).to_be_bytes());
            view.declarations(&[Message::known(Opcode::EntitySpawn, b)]);
        }
        view.accept_guard_links(&[opening(6).unwrap(), opening(14).unwrap()]);
        let first = Message::actor_death(wire_id(7), 1505);
        let second = Message::actor_death(wire_id(15), 1500);
        let mut out = vec![first.clone()];
        view.witnessed_guard_death(15, &mut out);
        assert_eq!(out.len(), 1);
        view.witnessed_guard_death(7, &mut out);
        out.push(second.clone());
        view.witnessed_guard_death(15, &mut out);
        view.witnessed_guard_death(7, &mut out);
        assert_eq!(out, [first, decrement(6), second, decrement(14)]);
    }

    #[test]
    fn only_declared_instances_follow_same_side_tower_deaths_once() {
        let mut v = View::default();
        let mut out = Batch::new();
        for slot in 0..16 {
            let mut b = vec![0; 122];
            b[116] = slot;
            b[8..12].copy_from_slice(&wire_id(slot).to_be_bytes());
            v.declarations(&[Message::known(Opcode::EntitySpawn, b)]);
        }
        v.guard_death(7, &mut out);
        assert!(out.is_empty());
        let initial: Batch = (0..16).filter_map(opening).collect();
        assert_eq!(initial.len(), 10);
        assert!(initial.iter().all(recordable));
        v.accept_guard_links(&initial);
        for (slot, targets) in [
            (15, &[14][..]),
            (14, &[13]),
            (13, &[11, 12]),
            (11, &[9]),
            (12, &[9]),
            (5, &[3, 4]),
            (7, &[]),
            (1, &[]),
        ] {
            out.clear();
            v.guard_death(slot, &mut out);
            assert_eq!(
                out,
                targets.iter().copied().map(decrement).collect::<Vec<_>>()
            );
            assert!(out.iter().all(recordable));
            v.guard_death(slot, &mut out);
            assert_eq!(out.len(), targets.len());
        }
        let mut bad = decrement(9);
        bad.body[11] = 2;
        assert!(!recordable(&bad));
    }

    #[test]
    fn restored_crystal_count_is_scoped_to_the_receivers_authoritative_view() {
        let mut world = World::new(2, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        for (slot, count) in [(3, 1), (4, 0)] {
            let id = sim_id(slot);
            let i = world.entities.binary_search_by_key(&id, |e| e.id).unwrap();
            world.entities.set_hp(i, 0.);
            let expected = application(1, count);
            assert_eq!(restore(&world, Some(0), 1), expected);
            assert_eq!(restore(&world, None, 1), expected);
            assert!(restore(&world, Some(1), 1).is_none());
        }
    }

    #[test]
    fn dynamic_actor_ids_start_after_all_published_static_attachments() {
        let mut world = World::new(2, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let instances: std::collections::HashSet<_> = (0..16)
            .flat_map(|slot| {
                structure_effects::Opening::aral(slot)
                    .into_iter()
                    .flat_map(structure_effects::Opening::messages)
                    .chain(opening(slot))
            })
            .map(|m| {
                let Ok(Fields::BuffApplication(a)) = m.fields() else {
                    panic!("expected attachment")
                };
                a.prefix.instance
            })
            .collect();
        assert_eq!(instances.len(), 50);
        assert_eq!(instances.iter().max(), Some(&2083));
        for _ in 0..300 {
            world.step();
        }
        let first = world
            .entities
            .iter_views()
            .filter(|e| e.kind == halcyon_sim::Kind::Minion)
            .map(|e| u32::from(messages::wire_id(e.id)))
            .min()
            .unwrap();
        assert!(first > 2083);
    }

    #[tokio::test]
    async fn a_registered_native_seat_receives_decrement_after_authoritative_tower_kill() {
        let rooms = Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
        let id = Uuid::new_v4();
        rooms
            .reserve(Reservation {
                match_id: id,
                players: (0..6).map(|_| Uuid::new_v4()).collect(),
                teams: vec![],
                mode: "casual_aral".into(),
                talent_levels: vec![],
                difficulty: None,
            })
            .unwrap();
        let shared = rooms.room(id).unwrap();
        let mut room = shared.lock().unwrap();
        room.world.use_aral_lane().unwrap();
        let opening = super::super::opening(&mut room, 0, None);
        let view = &mut room.scene_views[0];
        view.declarations(&opening);
        view.accept_guard_links(&opening);
        let wire_buffs = room.wire_buff_instances.clone();
        let seat = &mut room.seats[0];
        let (tx, mut rx) = mpsc::channel(16);
        seat.peers[0] = Some(Peer {
            wire_buffs,
            generation: 1,
            tx,
            stalled: watch::channel(false).0,
        });
        seat.world_actor_written = true;
        seat.control_world = true;
        seat.preamble
            .observe(&Message::known(Opcode::RequestSceneSnapshot, [0; 6]), 1500);
        let mut owner = [0; 6];
        owner[..4].copy_from_slice(&1500u32.to_be_bytes());
        owner[4] = 1;
        seat.preamble
            .observe(&Message::known(Opcode::ConfirmSceneOwner, owner), 1500);
        seat.preamble
            .observe(&Message::known(Opcode::SceneReadyConfirm, [0; 6]), 1500);

        let tower = sim_id(15);
        let idx = room
            .world
            .entities
            .binary_search_by_key(&tower, |e| e.id)
            .unwrap();
        let position = room.world.entities.position(idx);
        room.world.entities.set_position(0, position);
        room.world.entities.set_hp(idx, 0.1);
        room.world.command(1, Command::Attack(tower)).unwrap();
        let events = (0..60)
            .find_map(|_| {
                let events = room.world.step();
                events
                    .iter()
                    .any(|e| matches!(e,Event::Lifecycle(LifecycleEvent::Death{id,..}) if *id==tower))
                    .then_some(events)
            })
            .expect("native outer tower killed by the attacking hero");
        room.visible[0].extend([1, tower]);
        room.replicate(&events);
        let mut all = Vec::new();
        while let Ok(delivery) = rx.try_recv() {
            all.extend(transport::Delivery::into_records(delivery));
        }
        let kill = all.iter().position(|m| m.is(Opcode::ActorDeath)).unwrap();
        let change = all.iter().position(|m| m == &decrement(14)).unwrap();
        assert!(kill < change);
        assert_eq!(
            all.iter()
                .filter(|m| m.is(Opcode::DecrementBuffStack))
                .count(),
            1
        );
    }
}
