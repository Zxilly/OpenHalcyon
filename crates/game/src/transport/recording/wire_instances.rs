//! One grant keeps one compact instance in the live stream, after a rejoin and
//! in the recording. No other grant ever receives it.

use super::*;
use crate::abilities::aral_input_tests::aral;
use crate::protocol_invariants_tests::confirm_solo_roster;
use crate::replication::messages::wire_id;
use halcyon_data::EntityTemplate;
use halcyon_protocol::{EntitySpawnBody, Fields};
use halcyon_sim::TICK_HZ;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::watch;

const COMPACT_LIMIT: u32 = 0x1_0000;
const FIRST_DYNAMIC_INSTANCE: u32 = 7_000;

fn instance(message: &Message) -> Option<u32> {
    let offset = match message.known_opcode()? {
        Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended => 10,
        Opcode::ModifyBuffDuration
        | Opcode::ModifyBuffStack
        | Opcode::CancelBuff
        | Opcode::TimeoutBuff
        | Opcode::DecrementBuffStack
        | Opcode::ModifyActorAttribute => 4,
        _ => return None,
    };
    let bytes = message.body[offset..offset + 4].try_into().unwrap();
    let id = u32::from_be_bytes(bytes);
    (!(message.is(Opcode::ModifyActorAttribute) && id == u32::MAX)).then_some(id)
}

fn application(message: &Message) -> Option<((u32, u16), u32)> {
    let Ok(Fields::BuffApplication(buff)) = message.fields() else {
        return None;
    };
    let prefix = buff.prefix;
    Some(((prefix.target, prefix.definition), prefix.instance))
}

#[derive(Default)]
struct Ledger {
    compact: BTreeMap<u32, BTreeSet<u32>>,
    /// The buff and internal instance that first used each wire ID.
    owners: BTreeMap<u32, ((u32, u16), u32)>,
    applied: BTreeMap<(u32, u16), BTreeSet<u32>>,
    actors: BTreeSet<u32>,
}

impl Ledger {
    fn observe(&mut self, internal: &[Message], wire: &[Message]) {
        assert_eq!(internal.len(), wire.len());
        for (from, to) in internal.iter().zip(wire) {
            if to.is(Opcode::EntitySpawn) {
                self.actors
                    .insert(EntitySpawnBody::read_body(&to.body).unwrap().actor);
            }
            let (Some(from), Some(sent)) = (instance(from), instance(to)) else {
                assert_eq!(from, to, "only instances change");
                continue;
            };
            let dynamic = (FIRST_DYNAMIC_INSTANCE..COMPACT_LIMIT).contains(&sent);
            assert!(
                dynamic || sent == from && from < FIRST_DYNAMIC_INSTANCE,
                "{from:#x} {to:?}"
            );
            self.compact.entry(from).or_default().insert(sent);
            if let Some((buff, instance)) = application(to) {
                let owner = *self.owners.entry(instance).or_insert((buff, from));
                assert_eq!(owner, (buff, from), "{instance} has two owners");
                self.applied.entry(buff).or_default().insert(instance);
            }
        }
    }

    /// Buffs restored by a snapshot carry an instance the live stream used.
    fn assert_restores(&self, messages: &[Message]) {
        let mut restored = 0;
        for message in messages {
            assert!(instance(message).is_none_or(|instance| instance < COMPACT_LIMIT));
            if let Some((buff, instance)) = application(message)
                && let Some(live) = self.applied.get(&buff)
            {
                assert!(live.contains(&instance), "{buff:?}: {instance} {live:?}");
                restored += 1;
            }
        }
        assert!(restored > 0);
    }
}

#[tokio::test]
async fn rejoin_checkpoint_covers_one_range_baseline_but_keeps_the_next_learn() {
    aral(EntityTemplate::Baron, |room, _| {
        room.world.tick = CHUNK_TICKS;
        assert!(room.world.entities.set_ability_ranks(0, [0, 0, 1]));
        let baseline = crate::abilities::range_snapshot(&room.world, 1).unwrap();
        let snapshot = keyframe::Snapshot::capture(room, 0, CHUNK_TICKS).render_observed(&[]);
        let mut opening = vec![baseline.clone(), baseline.clone()];
        keyframe::remove_restored_effects(&snapshot, &mut opening);
        assert_eq!(opening, [baseline]);
    });
}

#[tokio::test]
async fn checkpoint_declares_the_grant_cancelled_by_the_boundary_step() {
    use halcyon_protocol::{BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix};
    aral(EntityTemplate::Baptiste, |room, _| {
        let table = room.wire_buff_instances.clone();
        let (tx, mut samples) = mpsc::channel(1);
        let mut recorder = Recorder {
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: Arc::default(),
            last_chunk: Some(0),
            effects: keyframe::SharedEffects::default(),
            wire_buffs: table.clone(),
            blitz: None,
        };
        let id = 0x70_0001;
        let definition = BuffDefinition::WeaponInfusion;
        let grant = BuffApplication {
            prefix: BuffPrefix::timed_self(1500, id, definition, 150.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        let initial = std::slice::from_ref(&grant);
        let old = instance(&table.reserve(initial).rewritten(initial).unwrap()[0]).unwrap();
        recorder.effects.lock().observe(CHUNK_TICKS - 1, initial);
        room.world.tick = CHUNK_TICKS - 1;
        table.set_tick(CHUNK_TICKS);
        let snapshot = keyframe::Snapshot::capture(room, 0, CHUNK_TICKS);
        let cancel = BuffMutation {
            target: 1500,
            instance: id,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap();
        let delta = vec![cancel, grant];
        let reserved = table.reserve(&delta);
        recorder
            .record_scene_with_settlement(CHUNK_TICKS, delta, Some(reserved), Some(&snapshot), None)
            .unwrap();
        let sample = samples.try_recv().unwrap();
        let (_, checkpoint) = sample.checkpoint.unwrap();
        let restored = checkpoint
            .iter()
            .filter_map(application)
            .find(|(key, _)| *key == (1500, definition.as_raw()))
            .unwrap()
            .1;
        assert_eq!(restored, old);
        assert_eq!(instance(&sample.records[0]), Some(restored));
        assert_ne!(instance(&sample.records[1]), Some(restored));
    });
}

#[test]
fn recording_a_delayed_timeout_does_not_expire_the_next_live_application() {
    use halcyon_protocol::{BuffApplication, BuffChange, BuffDefinition, BuffMutation, BuffPrefix};

    let table = SharedWireBuffInstances::default();
    let (tx, mut samples) = mpsc::channel(1);
    let mut recorder = Recorder {
        solo_rise: false,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects: keyframe::SharedEffects::default(),
        wire_buffs: table.clone(),
        blitz: None,
    };
    let id = 0x70_0001;
    let grant = |instance| {
        BuffApplication {
            prefix: BuffPrefix::timed_self(1500, instance, BuffDefinition::WeaponInfusion, 150.),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let timeout = BuffMutation {
        target: 1500,
        instance: id,
        change: BuffChange::Timeout,
        padding: &[],
    }
    .to_message()
    .unwrap();
    let reserved = table.reserve(&[grant(id), timeout.clone()]);
    table.set_tick(1);
    table.reserve(&[grant(id)]);
    recorder
        .record_scene_with_settlement(1, vec![timeout], Some(reserved), None, None)
        .unwrap();
    assert_eq!(
        instance(&samples.try_recv().unwrap().records[0]),
        Some(FIRST_DYNAMIC_INSTANCE)
    );

    // The new infusion outlives thousands of later grants.
    table.set_tick(11 * TICK_HZ);
    for next in 1..=17_000 {
        table.reserve(&[grant(id + next)]);
    }
    let mut current = vec![grant(id)];
    table.rewrite(&mut current).unwrap();
    assert_eq!(instance(&current[0]), Some(FIRST_DYNAMIC_INSTANCE + 1));
}

fn check_match(
    room: &mut crate::Room,
    rx: &mut mpsc::Receiver<crate::transport::Delivery>,
    opening: Batch,
    solo_rise: bool,
) {
    let table = room.wire_buff_instances.clone();
    let (tx, mut samples) = mpsc::channel(QUEUE_DEPTH);
    let mut recorder = Recorder {
        solo_rise,
        tx,
        budget: Arc::default(),
        queued_bytes: Arc::default(),
        last_chunk: None,
        effects: keyframe::SharedEffects::default(),
        wire_buffs: table.clone(),
        blitz: None,
    };
    let mut ledger = Ledger::default();
    table.reserve(&opening);
    ledger.observe(&opening, &table.rewritten(&opening).unwrap());
    let snapshot = keyframe::Snapshot::capture(room, 0, 0);
    recorder.record_scene(0, opening, Some(&snapshot)).unwrap();
    let mut stored = Vec::new();
    while room.world.tick < 45 * TICK_HZ {
        let next = room.world.tick + 1;
        let checkpoint = next
            .is_multiple_of(CHUNK_TICKS)
            .then(|| keyframe::Snapshot::capture(room, 0, next));
        room.tick();
        let batch: Batch = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(crate::transport::Delivery::into_records)
            .collect();
        ledger.observe(&batch, &table.rewritten(&batch).unwrap());
        recorder
            .record_scene(next, batch, checkpoint.as_ref())
            .unwrap();
        while let Ok(sample) = samples.try_recv() {
            stored.extend(
                sample
                    .checkpoint
                    .into_iter()
                    .flat_map(|(_, records)| records),
            );
            stored.extend(sample.records);
        }
    }
    ledger.assert_restores(&stored);

    let player = room.players[0];
    let generation = room.seats[0].peers[0].as_ref().unwrap().generation;
    room.detach(0, 0, generation);
    let (tx, _rx) = mpsc::channel(4096);
    room.attach(player, tx, watch::channel(false).0).unwrap();
    let rejoin = super::rejoin::control_scene(room);
    table.reserve(&rejoin);
    // The scene also synthesizes fresh platform pulses and reveals. The
    // same target and definition can therefore name a different instance.
    // Require a real restoration, then check both directions for every ID.
    assert!(
        rejoin
            .iter()
            .filter_map(application)
            .any(|(_, id)| id >= COMPACT_LIMIT && ledger.compact.contains_key(&id))
    );
    ledger.observe(&rejoin, &table.rewritten(&rejoin).unwrap());

    let namespaced: Vec<_> = ledger
        .compact
        .iter()
        .filter(|&(&internal, _)| internal >= COMPACT_LIMIT)
        .collect();
    assert!(!namespaced.is_empty());
    let living = room.world.entities.iter_views();
    ledger
        .actors
        .extend(living.map(|e| u32::from(wire_id(e.id))));
    for (internal, compact) in namespaced {
        assert!(
            ledger.actors.is_disjoint(compact),
            "{internal:#x} {compact:?}"
        );
    }
}

#[tokio::test]
async fn aral_buff_instances_are_compact_and_stable() {
    aral(EntityTemplate::Baptiste, |room, rx| {
        let opening = aral::opening(room, 0, None);
        check_match(room, rx, opening, false);
    });
}

#[tokio::test]
async fn solo_rise_buff_instances_are_compact_and_stable() {
    let (_rooms, _id, shared, mut rx, opening) =
        confirm_solo_roster("5v5_bots_solo", None, None, None);
    check_match(&mut shared.lock().unwrap(), &mut rx, opening, true);
}
