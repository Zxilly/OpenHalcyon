use super::*;
use crate::transport::recording::{CHUNK_TICKS, Recorder};
use halcyon_protocol::BuffStack;

#[tokio::test]
async fn world_stack_counts_on_both_sides_of_a_vgr_boundary() {
    let mut d = Duel::new(CasualAral, "Hero009", 4.);
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.practice_spawn_wave();
        let w = &mut r.world;
        let i = w
            .entities
            .iter()
            .position(|u| u.kind == Kind::Minion && u.team != w.entities[0].team)
            .unwrap();
        w.entities.set_position(i, Position { x: 1., y: 0. });
        w.entities[i].bot = false;
    }
    d.seat.step(&[]);
    let boundary = 4 * CHUNK_TICKS;
    let (id, snapshot, targets) = {
        let r = d.seat.room.lock().unwrap();
        let ts = [Kind::Tower, Kind::Minion, Kind::Crystal].map(|kind| {
            r.world
                .entities
                .iter()
                .filter(|u| u.kind == kind)
                .map(|u| u32::from(wire_id(u.id)))
                .find(|a| d.seat.model.actors.contains_key(a))
                .unwrap()
        });
        (r.id, keyframe::Snapshot::capture(&r, 0, boundary), ts)
    };
    // Use the same internal handle for all three targets to catch any
    // accidental lookup by instance alone. The four-second Krul mark and
    // padded updates follow 1102a102 +877 #4316, #4372 and #4449.
    assert_eq!(targets, [2003, 2084, 2001]);
    let tmp = tempfile::tempdir().unwrap();
    d.seat.rooms.set_replay_directory(tmp.path()).unwrap();
    let wire = crate::replication::wire_buffs::SharedWireBuffInstances::default();
    let mut recorder = Recorder::start(tmp.path().to_owned(), id, 1, boundary - 31, Arc::default())
        .with_wire_buffs(wire.clone());
    let grant = |target| {
        BuffApplication {
            prefix: BuffPrefix {
                target,
                source: OWNER,
                instance: 11834,
                definition: Def::KrulSpectralSmiteDebuff.as_raw(),
                duration_bits: 0x4400,
            },
            extras: None,
            suffix: &[0; 6],
        }
        .to_message()
        .unwrap()
    };
    let stack = |target, count| {
        BuffStack {
            target,
            instance: 11834,
            count,
            suffix: &[0; 2],
        }
        .to_message()
        .unwrap()
    };
    for (tick, batch, checkpoint) in [
        (boundary - 31, targets.map(grant).to_vec(), None),
        (boundary - 15, targets.map(|t| stack(t, 2)).to_vec(), None),
        (
            boundary,
            targets.map(|t| stack(t, 3)).to_vec(),
            Some(&snapshot),
        ),
    ] {
        wire.set_tick(tick);
        let reserved = wire.reserve(&batch);
        recorder
            .record_scene_with_settlement(tick, batch, Some(reserved), checkpoint, None)
            .unwrap();
    }
    drop(recorder);
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            if d.seat
                .rooms
                .replay_manifest(id)
                .is_ok_and(|m| m.chunks.len() == 2)
                && d.seat
                    .rooms
                    .read_replay_header(id)
                    .is_ok_and(|h| h.is_some())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let chunk = |index| d.seat.rooms.read_replay_chunk(id, index).unwrap();
    let first = chunk(3);
    assert_eq!(first.len(), 6);
    let mut live = d.seat.model.clone();
    let handles = [(2003, 7000), (2084, 7001), (2001, 7002)];
    for (i, (target, instance)) in handles.into_iter().enumerate() {
        assert_eq!(first[i].time.to_bits(), 38.45f32.to_bits());
        assert_eq!(first[i + 3].time.to_bits(), 39.25f32.to_bits());
        let prefix = BuffPrefix {
            target,
            source: OWNER,
            instance,
            definition: 474,
            duration_bits: 0x4400,
        };
        assert_eq!(
            first[i].message,
            BuffApplication {
                prefix,
                extras: None,
                suffix: &[0; 6]
            }
            .to_message()
            .unwrap()
        );
        assert_eq!(
            first[i + 3].message,
            BuffStack {
                target,
                instance,
                count: 2,
                suffix: &[0; 2]
            }
            .to_message()
            .unwrap()
        );
    }
    let first: Batch = first.into_iter().map(|r| r.message).collect();
    live.ingest(&first[..3], boundary - 31);
    live.ingest(&first[3..], boundary - 15);
    let second: Batch = chunk(4)
        .into_iter()
        .map(|r| {
            assert_eq!(r.time.to_bits(), 40f32.to_bits());
            r.message
        })
        .collect();
    let (opening, deltas) = second.split_at(keyframe::prefix_len(&second).unwrap());
    let mut seek = WireClientModel::default();
    seek.ingest(opening, boundary);
    // Checkpoint order follows the target IDs. The live suffix retains input order.
    let mut restored = Vec::new();
    for (target, instance) in [handles[2], handles[0], handles[1]] {
        restored.push(
            BuffApplication {
                prefix: BuffPrefix {
                    target,
                    source: OWNER,
                    instance,
                    definition: 474,
                    duration_bits: 0x40e6,
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap(),
        );
        restored.push(
            BuffStack {
                target,
                instance,
                count: 2,
                suffix: &[],
            }
            .to_message()
            .unwrap(),
        );
    }
    let start = opening.iter().position(|m| m == &restored[0]).unwrap();
    assert_eq!(opening[start..start + 6], restored);
    assert_eq!(
        deltas,
        handles.map(|(target, instance)| BuffStack {
            target,
            instance,
            count: 3,
            suffix: &[0; 2]
        }
        .to_message()
        .unwrap())
    );
    for client in [&mut live, &mut seek] {
        for (target, instance) in handles {
            let mark = active(client, target, Def::KrulSpectralSmiteDebuff).unwrap();
            assert_eq!(
                (mark.wire_instance, mark.stacks, mark.expires),
                (instance, 2, Some(849))
            );
        }
        client.ingest(deltas, boundary);
        for (target, instance) in handles {
            let mark = active(client, target, Def::KrulSpectralSmiteDebuff).unwrap();
            assert_eq!(
                (mark.wire_instance, mark.stacks, mark.expires),
                (instance, 3, Some(849))
            );
        }
    }
}
