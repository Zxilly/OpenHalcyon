use super::{HERO_COUNT, TICK_HZ, require};
use halcyon_protocol::{
    ConsumeItemBody, DestroyEntityBody, HeroSpawnBody, ItemGrantBody, Opcode, ReplayManifest,
    ReplayReader, ReplayRecord, ReplayWriter, StatisticsWireBody, WorldClockBody,
};
use std::{collections::BTreeMap, fs, io, path::Path};

type Inventory = BTreeMap<u32, BTreeMap<u32, u32>>;

pub(super) fn project(source: &Path, output: &Path, segment_name: &str) -> io::Result<()> {
    let mut manifest: ReplayManifest =
        serde_json::from_slice(&fs::read(source.join("replay_manifest.json"))?)?;
    let source = source.join(segment_name);
    let destination = output.join(segment_name);
    fs::create_dir_all(&destination)?;
    fs::copy(source.join("header.vgr"), destination.join("header.vgr"))?;
    let mut continuous = Inventory::new();
    for chunk in &mut manifest.chunks {
        let bytes = fs::read(source.join(&chunk.file_name))?;
        let mut reader = ReplayReader::new(bytes.as_slice());
        let mut original = Vec::new();
        while let Some(record) = reader.next_record()? {
            original.push(record);
        }
        let projected = project_chunk(original, &mut continuous)?;
        require(
            projected
                .first()
                .is_some_and(|record| (record.time * TICK_HZ).round() as u64 == chunk.first_tick)
                && projected.last().is_some_and(|record| {
                    (record.time * TICK_HZ).round() as u64 == chunk.last_tick
                }),
            "inventory projection changed the replay chunk boundaries",
        )?;
        let mut writer = ReplayWriter::new(Vec::new());
        for record in &projected {
            writer.write_record(record.time, &record.message)?;
        }
        let data = writer.into_inner();
        chunk.record_count = projected.len() as u64;
        chunk.bytes = data.len() as u64;
        fs::write(destination.join(&chunk.file_name), data)?;
    }
    manifest.total_bytes = manifest.chunks.iter().map(|chunk| chunk.bytes).sum();
    let metadata = serde_json::to_vec_pretty(&manifest)?;
    fs::write(output.join("replay_manifest.json"), &metadata)?;
    fs::write(destination.join("replay_manifest.json"), metadata)?;
    Ok(())
}

fn project_chunk(
    original: Vec<ReplayRecord>,
    continuous: &mut Inventory,
) -> io::Result<Vec<ReplayRecord>> {
    let checkpoint = opening_checkpoint(&original)?;
    let mut local = Inventory::new();
    let mut projected = Vec::new();
    for (index, record) in original.into_iter().enumerate() {
        if apply(&record, &mut local, continuous, &mut projected)? {
            let time = record.time;
            projected.push(record);
            if let Some((actor, items)) = checkpoint
                .as_ref()
                .and_then(|snapshot| snapshot.get(&index))
            {
                continuous
                    .entry(*actor)
                    .or_default()
                    .retain(|instance, item| {
                        let keep = items.get(instance) == Some(item);
                        if !keep {
                            projected.push(remove(time, *actor, *instance));
                        }
                        keep
                    });
            }
        }
    }
    Ok(projected)
}

// Recorder snapshots include full inventory only for heroes declared in the
// roster/settings/clock prefix. A hero hidden at the checkpoint has no declaration.
type OpeningCheckpoint = BTreeMap<usize, (u32, BTreeMap<u32, u32>)>;

fn opening_checkpoint(records: &[ReplayRecord]) -> io::Result<Option<OpeningCheckpoint>> {
    let roster = records
        .iter()
        .take_while(|record| record.message.is(Opcode::PlayerInfo))
        .count();
    if roster != HERO_COUNT {
        return Ok(None);
    }
    let opening = [
        Opcode::MatchSettings,
        Opcode::SceneSettings,
        Opcode::SyncWorldClock,
    ];
    if !opening.iter().enumerate().all(|(offset, &opcode)| {
        records
            .get(roster + offset)
            .is_some_and(|record| record.message.is(opcode))
    }) {
        return Ok(None);
    }
    let time = records[0].time;
    let Some(end) = records
        .iter()
        .take_while(|record| record.time == time)
        .position(|record| record.message.is(Opcode::SceneLoadedDismiss))
    else {
        return Ok(None);
    };
    if end < roster + opening.len() {
        return Ok(None);
    }
    let clock = &records[roster + opening.len() - 1].message;
    let (clock, _) = WorldClockBody::read_with_padding(&clock.body)?;
    if clock.seconds != time {
        return Ok(None);
    }
    let mut slots = BTreeMap::new();
    let mut checkpoint = OpeningCheckpoint::new();
    for (index, record) in records[..end].iter().enumerate() {
        let message = &record.message;
        if message.is(Opcode::HeroSpawn) {
            let body = HeroSpawnBody::read_unpadded_or_padded(&message.body)?;
            require(
                slots.insert(body.actor, index).is_none(),
                "duplicate checkpoint hero",
            )?;
            checkpoint.insert(index, (body.actor, BTreeMap::new()));
        } else if message.is(Opcode::ItemGrant) {
            let (body, _) = ItemGrantBody::read_with_padding(&message.body)?;
            if let Some((_, items)) = slots
                .get(&body.actor)
                .and_then(|slot| checkpoint.get_mut(slot))
            {
                require(
                    items.insert(body.instance, body.item).is_none(),
                    "duplicate checkpoint item instance",
                )?;
            }
        }
    }
    Ok(Some(checkpoint))
}

fn apply(
    record: &ReplayRecord,
    local: &mut Inventory,
    continuous: &mut Inventory,
    projected: &mut Vec<ReplayRecord>,
) -> io::Result<bool> {
    let message = &record.message;
    match message.known_opcode() {
        Some(Opcode::HeroSpawn) => {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body)?;
            local.entry(spawn.actor).or_default();
            continuous.entry(spawn.actor).or_default();
        }
        Some(Opcode::DestroyEntity) => {
            let (body, _) = DestroyEntityBody::read_with_padding(&message.body)?;
            local.remove(&body.actor);
            continuous.remove(&body.actor);
        }
        Some(Opcode::ItemGrant) => {
            let (body, _) = ItemGrantBody::read_with_padding(&message.body)?;
            if let Some(items) = local.get_mut(&body.actor) {
                items.insert(body.instance, body.item);
            }
            if let Some(items) = continuous.get_mut(&body.actor) {
                if items.get(&body.instance) == Some(&body.item) {
                    return Ok(false);
                }
                if items.insert(body.instance, body.item).is_some() {
                    projected.push(remove(record.time, body.actor, body.instance));
                }
            }
        }
        Some(Opcode::ConsumeItem) => {
            let (body, _) = ConsumeItemBody::read_with_padding(&message.body)?;
            if let Some(items) = local.get_mut(&body.actor) {
                items.remove(&body.instance);
            }
            if let Some(items) = continuous.get_mut(&body.actor) {
                return Ok(items.remove(&body.instance).is_some());
            }
        }
        Some(Opcode::PostMatchStats) => {
            let report = StatisticsWireBody::read_exact(&message.body)?;
            for slot in 0..HERO_COUNT {
                let actor = report
                    .slot(slot)
                    .ok_or_else(|| io::Error::other("missing statistics slot"))?;
                let terminal = local
                    .get(&actor.player)
                    .ok_or_else(|| io::Error::other("missing hero inventory in terminal chunk"))?;
                let live = continuous
                    .get_mut(&actor.player)
                    .ok_or_else(|| io::Error::other("missing hero inventory in replay"))?;
                for (&instance, &item) in live.iter() {
                    if terminal.get(&instance) != Some(&item) {
                        projected.push(remove(record.time, actor.player, instance));
                    }
                }
                for (&instance, &item) in terminal {
                    if live.get(&instance) != Some(&item) {
                        projected.push(ReplayRecord {
                            time: record.time,
                            message: ItemGrantBody {
                                actor: actor.player,
                                item,
                                instance,
                            }
                            .encode(),
                        });
                    }
                }
                live.clone_from(terminal);
            }
        }
        _ => {}
    }
    Ok(true)
}

fn remove(time: f32, actor: u32, instance: u32) -> ReplayRecord {
    ReplayRecord {
        time,
        message: ConsumeItemBody {
            actor,
            instance,
            flags: 0,
        }
        .encode(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::Message;

    #[test]
    fn complete_checkpoint_discards_only_declared_stale_inventory_before_grants() {
        let time = 120.0;
        let visible = 1501;
        let empty = 1503;
        let hidden = 1505;
        let frame = |message| ReplayRecord { time, message };
        let marker = |opcode| frame(Message::known(opcode, []));
        let mut original = Vec::new();
        original.extend((0..HERO_COUNT).map(|_| marker(Opcode::PlayerInfo)));
        original.push(marker(Opcode::MatchSettings));
        original.push(marker(Opcode::SceneSettings));
        original.push(frame(WorldClockBody { seconds: time }.encode()));
        original.push(frame(
            HeroSpawnBody::new(925, 0x4260_123e, visible, 2, 0).encode(),
        ));
        for (instance, item) in [(40002, 464), (40008, 489), (40028, 507)] {
            original.push(frame(
                ItemGrantBody {
                    actor: visible,
                    instance,
                    item,
                }
                .encode(),
            ));
        }
        original.push(frame(
            HeroSpawnBody::new(925, 0x4260_123e, empty, 2, 1).encode(),
        ));
        original.push(marker(Opcode::SceneLoadedDismiss));
        // A same-tick grant after the delimiter is a live event, not snapshot inventory.
        original.push(frame(
            ItemGrantBody {
                actor: empty,
                instance: 40029,
                item: 489,
            }
            .encode(),
        ));

        let before = Inventory::from([
            (
                visible,
                BTreeMap::from([(40002, 464), (40008, 489), (40014, 505), (40020, 460)]),
            ),
            (empty, BTreeMap::from([(40029, 489)])),
            (hidden, BTreeMap::from([(40030, 489)])),
        ]);
        let mut continuous = before.clone();
        let projected = project_chunk(
            original
                .iter()
                .map(|record| ReplayRecord {
                    time: record.time,
                    message: record.message.clone(),
                })
                .collect(),
            &mut continuous,
        )
        .unwrap();
        assert_eq!(
            continuous[&visible],
            BTreeMap::from([(40002, 464), (40008, 489), (40028, 507)])
        );
        assert_eq!(continuous[&empty], before[&empty]);
        assert_eq!(continuous[&hidden], before[&hidden]);
        let inventory_frames = projected
            .iter()
            .filter(|record| {
                matches!(
                    record.message.known_opcode(),
                    Some(Opcode::ItemGrant | Opcode::ConsumeItem)
                )
            })
            .map(|record| &record.message)
            .collect::<Vec<_>>();
        assert_eq!(
            inventory_frames,
            [
                &remove(time, visible, 40014).message,
                &remove(time, visible, 40020).message,
                &ItemGrantBody {
                    actor: visible,
                    instance: 40028,
                    item: 507
                }
                .encode(),
                &remove(time, empty, 40029).message,
                &ItemGrantBody {
                    actor: empty,
                    instance: 40029,
                    item: 489
                }
                .encode(),
            ]
        );
        let non_items = |records: &[ReplayRecord]| {
            records
                .into_iter()
                .filter(|record| {
                    !matches!(
                        record.message.known_opcode(),
                        Some(Opcode::ItemGrant | Opcode::ConsumeItem)
                    )
                })
                .map(|record| (record.time.to_bits(), record.message.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(non_items(&projected), non_items(&original));
    }

    #[test]
    fn sequential_grants_and_terminal_inventory_use_instance_identity() {
        let actor = 1500;
        let mut local = Inventory::from([(actor, BTreeMap::new())]);
        let mut continuous = local.clone();
        let mut projected = Vec::new();
        let grant = |instance, item| ReplayRecord {
            time: 1.0,
            message: ItemGrantBody {
                actor,
                instance,
                item,
            }
            .encode(),
        };
        assert!(apply(&grant(1, 465), &mut local, &mut continuous, &mut projected).unwrap());
        local.get_mut(&actor).unwrap().clear();
        assert!(!apply(&grant(1, 465), &mut local, &mut continuous, &mut projected).unwrap());
        assert!(apply(&grant(2, 465), &mut local, &mut continuous, &mut projected).unwrap());
        assert!(projected.is_empty());

        // One instance disappeared while this player was outside the recording's visibility.
        local.get_mut(&actor).unwrap().remove(&2);
        let mut report = StatisticsWireBody::default();
        for slot in 0..HERO_COUNT {
            let id = actor + slot as u32;
            report.players[slot] = id;
            local.entry(id).or_default();
            continuous.entry(id).or_default();
        }
        let statistics = ReplayRecord {
            time: 2.0,
            message: report.encode(),
        };
        assert!(apply(&statistics, &mut local, &mut continuous, &mut projected).unwrap());
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].message, remove(2.0, actor, 2).message);
        assert_eq!(continuous[&actor], BTreeMap::from([(1, 465)]));
    }
}
