//! Standalone VGR chunks start with the last witnessed generation. A cancel
//! on the first tick must still address it before a new grant reuses the slot.
use super::*;
use crate::replication::wire_buffs::SharedWireBuffInstances;
use crate::transport::recording::{CHUNK_TICKS, Recorder, RecordingMetadata};

async fn masked_infusion(q: KnownQueue) {
    let mut d = if q == SoloBots {
        interruptions::rise("Alpha")
    } else {
        Duel::new(q, "Alpha", 2.)
    };
    let target = u32::from(wire_id(d.victim));
    let declaration = d
        .seat
        .history
        .iter()
        .flat_map(|(_, b)| b)
        .find(|m| {
            m.is(Opcode::HeroSpawn)
                && HeroSpawnBody::read_summary_prefix(&m.body).unwrap().actor == target
        })
        .unwrap()
        .clone();
    hide(&mut d);
    let (id, last_position, last_hp) = {
        let mut r = d.seat.room.lock().unwrap();
        let sent = r.scene_views[0].mirror.get(d.victim).unwrap();
        let last_position = sent.last_known_pos;
        let last_hp = sent.last_known_hp;
        // Neither change has appeared in the observer's stream.
        r.world
            .entities
            .set_position(d.enemy, Position { x: 47., y: 13. });
        r.world.entities.set_hp(d.enemy, 123.);
        assert!(!r.world.visible_index(r.world.entities[0].team, d.enemy));
        (r.id, last_position, last_hp)
    };
    let boundary = 4 * CHUNK_TICKS;
    let tmp = tempfile::tempdir().unwrap();
    d.seat.rooms.set_replay_directory(tmp.path()).unwrap();
    let wire = SharedWireBuffInstances::default();
    let mut recorder = Recorder::start_with_metadata(
        tmp.path().to_owned(),
        id,
        1,
        boundary - TICK_HZ,
        Arc::default(),
        RecordingMetadata {
            queue: q.as_str().into(),
            ..Default::default()
        },
    )
    .with_wire_buffs(wire.clone());
    let grant = |instance| {
        BuffApplication {
            prefix: BuffPrefix {
                target,
                source: target,
                definition: 283,
                instance,
                duration_bits: 0x58b0,
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let cancel = |instance| {
        BuffMutation {
            target,
            instance,
            change: BuffChange::Cancel,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };
    const SLOT: u32 = 0x70_0001;
    let first = vec![declaration, grant(SLOT), cancel(SLOT), grant(SLOT)];
    wire.set_tick(boundary - TICK_HZ);
    let reserved = wire.reserve(&first);
    recorder
        .record_scene_with_settlement(boundary - TICK_HZ, first, Some(reserved), None, None)
        .unwrap();
    wire.set_tick(boundary);
    let snapshot = {
        let mut r = d.seat.room.lock().unwrap();
        r.wire_buff_instances = wire.clone();
        keyframe::Snapshot::capture(&r, 0, boundary)
    };
    let next = vec![cancel(SLOT), grant(SLOT)];
    let reserved = wire.reserve(&next);
    recorder
        .record_scene_with_settlement(boundary, next, Some(reserved), Some(&snapshot), None)
        .unwrap();
    drop(recorder);
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        while !d
            .seat
            .rooms
            .replay_manifest(id)
            .is_ok_and(|m| m.chunks.len() == 2)
            || !d
                .seat
                .rooms
                .read_replay_header(id)
                .is_ok_and(|h| h.is_some())
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let read = |index, time: f32| -> Batch {
        d.seat
            .rooms
            .read_replay_chunk(id, index)
            .unwrap()
            .into_iter()
            .map(|row| {
                assert_eq!(row.time.to_bits(), time.to_bits());
                row.message
            })
            .collect()
    };
    let first = read(3, 39.);
    let second = read(4, 40.);
    let (opening, delta) = second.split_at(keyframe::prefix_len(&second).unwrap());
    let padded = |mut m: Message| {
        if q == SoloBots {
            m.pad_transport_body();
        }
        m
    };
    assert_eq!(
        &first[1..],
        [
            padded(grant(7000)),
            padded(cancel(7000)),
            padded(grant(7001))
        ]
    );
    assert_eq!(delta, [padded(cancel(7001)), padded(grant(7002))]);
    let witnessed: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|g| g.target == target && g.definition == 283)
        .collect();
    assert_eq!(
        witnessed,
        [BuffPrefix {
            target,
            source: target,
            instance: 7001,
            definition: 283,
            duration_bits: 0x58a8
        }]
    );
    let mut restored = WireClientModel {
        solo_rise: q == SoloBots,
        ..Default::default()
    };
    restored.ingest(opening, boundary);
    let actor = &restored.actors[&target];
    assert_eq!(
        [actor.position[0], actor.position[2], actor.hp].map(f32::to_bits),
        [last_position.x, last_position.y, last_hp].map(f32::to_bits)
    );
    let mut live = WireClientModel {
        solo_rise: q == SoloBots,
        ..Default::default()
    };
    live.ingest(&first, boundary - TICK_HZ);
    for model in [&mut live, &mut restored] {
        let current = active(model, target, Def::WeaponInfusion).unwrap();
        assert_eq!(
            (current.wire_instance, current.expires),
            (7001, Some(boundary + 149 * TICK_HZ))
        );
        model.ingest(delta, boundary);
        let replacement = active(model, target, Def::WeaponInfusion).unwrap();
        assert_eq!(
            (replacement.wire_instance, replacement.expires),
            (7002, Some(boundary + 150 * TICK_HZ))
        );
    }
}

#[tokio::test]
async fn aral_hidden_infusion() {
    masked_infusion(CasualAral).await;
}
#[tokio::test]
async fn rise_hidden_infusion() {
    masked_infusion(SoloBots).await;
}
#[tokio::test]
async fn fold_hidden_infusion() {
    masked_infusion(SoloBotsFold).await;
}
#[tokio::test]
async fn blitz_hidden_infusion() {
    masked_infusion(BlitzBotsSolo).await;
}
