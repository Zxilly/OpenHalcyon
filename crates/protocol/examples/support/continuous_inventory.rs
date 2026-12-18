use super::{HERO_COUNT, TICK_HZ, require, track_zone};
use halcyon_protocol::{
    AttributeChange, ConsumeItemBody, DestroyEntityBody, HeroSpawnBody, ItemGrantBody, ItemStacks,
    Opcode, ReplayManifest, ReplayReader, ReplayRecord, ReplayWriter, StatisticsWireBody,
    WorldClockBody,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

type Inventory = BTreeMap<u32, ItemStacks>;

/// Modern checkpoints and previously hidden heroes at settlement carry
/// equipment in 0x03F3 itself. Legacy streams can still use 0x043D grants.
pub(super) fn embedded_items(spawn: &HeroSpawnBody) -> io::Result<ItemStacks> {
    spawn.inventory_stacks()
}

pub(super) fn project(source: &Path, output: &Path, segment_name: &str) -> io::Result<()> {
    let mut manifest: ReplayManifest =
        serde_json::from_slice(&fs::read(source.join("replay_manifest.json"))?)?;
    let source = source.join(segment_name);
    let destination = output.join(segment_name);
    fs::create_dir_all(&destination)?;
    fs::copy(source.join("header.vgr"), destination.join("header.vgr"))?;
    let mut continuous = Inventory::new();
    let mut zones = BTreeSet::new();
    for chunk in &mut manifest.chunks {
        let bytes = fs::read(source.join(&chunk.file_name))?;
        let mut reader = ReplayReader::new(bytes.as_slice());
        let mut original = Vec::new();
        while let Some(record) = reader.next_record()? {
            original.push(record);
        }
        let projected = project_chunk(original, &mut continuous, &mut zones)?;
        require(
            projected
                .first()
                .is_some_and(|record| (record.time * TICK_HZ).round() as u64 == chunk.first_tick)
                && projected.last().is_some_and(|record| {
                    (record.time * TICK_HZ).round() as u64 == chunk.last_tick
                }),
            "continuous projection changed the replay chunk boundaries",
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
    zones: &mut BTreeSet<u32>,
) -> io::Result<Vec<ReplayRecord>> {
    let checkpoint = opening_checkpoint(&original)?;
    let settlement = settlement_inventory_range(&original);
    let mut terminal = Inventory::new();
    if let Some(range) = &settlement {
        for record in &original[..range.end] {
            observe_inventory(record, &mut terminal)?;
        }
    }
    let mut local = Inventory::new();
    let mut projected = Vec::new();
    for (index, record) in original.into_iter().enumerate() {
        if !track_zone(&record.message, zones)? {
            continue;
        }
        if settlement
            .as_ref()
            .is_some_and(|range| range.contains(&index))
            && record.message.is(Opcode::ItemGrant)
        {
            let (grant, _) = ItemGrantBody::read_with_padding(&record.message.body)?;
            if let Some(held) = terminal.get(&grant.actor)
                && held
                    .get(&grant.instance)
                    .is_some_and(|s| s.template == grant.item)
            {
                remove_stale(record.time, grant.actor, held, continuous, &mut projected);
            }
        }
        if apply(&record, &mut local, continuous, &mut projected)? {
            let time = record.time;
            projected.push(record);
            if let Some((actor, items)) = checkpoint
                .as_ref()
                .and_then(|snapshot| snapshot.get(&index))
            {
                remove_stale(time, *actor, items, continuous, &mut projected);
            }
        }
    }
    Ok(projected)
}

// Recorder snapshots include full inventory only for heroes declared in the
// roster/settings/clock prefix. A hero hidden at the checkpoint has no declaration.
type OpeningCheckpoint = BTreeMap<usize, (u32, ItemStacks)>;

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
            checkpoint.insert(index, (body.actor, embedded_items(&body)?));
        } else if message.is(Opcode::ItemGrant) {
            let (body, _) = ItemGrantBody::read_with_padding(&message.body)?;
            if let Some((_, items)) = slots
                .get(&body.actor)
                .and_then(|slot| checkpoint.get_mut(slot))
            {
                require(
                    body.apply_to(items).is_some(),
                    "duplicate checkpoint item instance",
                )?;
            }
        }
    }
    Ok(Some(checkpoint))
}

// The recorder inserts terminal equipment immediately before the absolute
// Blitz points for all six heroes. Keep earlier same-tick gameplay independent.
fn settlement_inventory_range(records: &[ReplayRecord]) -> Option<std::ops::Range<usize>> {
    let stats = records
        .iter()
        .rposition(|record| record.message.is(Opcode::PostMatchStats))?;
    let time = records[stats].time;
    let score_start = stats.checked_sub(HERO_COUNT)?;
    let report = StatisticsWireBody::read_exact(&records[stats].message.body).ok()?;
    let mut expected = report.players[..HERO_COUNT].to_vec();
    let mut actors = Vec::with_capacity(HERO_COUNT);
    for record in &records[score_start..stats] {
        let change = AttributeChange::read(&record.message)?;
        if record.time != time
            || change.index != AttributeChange::BLITZ_POINTS_INDEX
            || change.layer != AttributeChange::BLITZ_POINTS_LAYER
            || change.set_mode == 0
        {
            return None;
        }
        actors.push(change.actor);
    }
    actors.sort_unstable();
    expected.sort_unstable();
    if actors != expected {
        return None;
    }
    let equipment_count = records[..score_start]
        .iter()
        .rev()
        .take_while(|record| {
            record.time == time
                && matches!(
                    record.message.known_opcode(),
                    Some(Opcode::HeroSpawn | Opcode::ItemGrant | Opcode::ConsumeItem)
                )
        })
        .count();
    Some(score_start - equipment_count..score_start)
}

fn remove_stale(
    time: f32,
    actor: u32,
    held: &ItemStacks,
    continuous: &mut Inventory,
    projected: &mut Vec<ReplayRecord>,
) {
    if let Some(live) = continuous.get_mut(&actor) {
        live.retain(|instance, item| {
            let keep = held
                .get(instance)
                .is_some_and(|target| target.template == item.template);
            if !keep {
                projected.extend((0..item.count).map(|_| remove(time, actor, *instance)));
            }
            keep
        });
    }
}

fn observe_inventory(record: &ReplayRecord, inventory: &mut Inventory) -> io::Result<()> {
    let message = &record.message;
    match message.known_opcode() {
        Some(Opcode::HeroSpawn) => {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body)?;
            inventory
                .entry(spawn.actor)
                .or_default()
                .extend(embedded_items(&spawn)?);
        }
        Some(Opcode::DestroyEntity) => {
            let (body, _) = DestroyEntityBody::read_with_padding(&message.body)?;
            inventory.remove(&body.actor);
        }
        Some(Opcode::ItemGrant) => {
            let (body, _) = ItemGrantBody::read_with_padding(&message.body)?;
            if let Some(items) = inventory.get_mut(&body.actor) {
                body.apply_to(items);
            }
        }
        Some(Opcode::ItemActivated) => {
            if let Some((actor, handle)) = message.self_targeted_item()
                && let Some(items) = inventory.get_mut(&actor)
            {
                halcyon_protocol::ItemStack::consume_self_targeted(items, handle);
            }
        }
        Some(Opcode::ConsumeItem) => {
            let (body, _) = ConsumeItemBody::read_with_padding(&message.body)?;
            if let Some(items) = inventory.get_mut(&body.actor) {
                body.apply_to(items);
            }
        }
        _ => {}
    }
    Ok(())
}

fn apply(
    record: &ReplayRecord,
    local: &mut Inventory,
    continuous: &mut Inventory,
    projected: &mut Vec<ReplayRecord>,
) -> io::Result<bool> {
    observe_inventory(record, local)?;
    let message = &record.message;
    match message.known_opcode() {
        Some(Opcode::HeroSpawn) => {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body)?;
            continuous
                .entry(spawn.actor)
                .or_default()
                .extend(embedded_items(&spawn)?);
        }
        Some(Opcode::DestroyEntity) => {
            let (body, _) = DestroyEntityBody::read_with_padding(&message.body)?;
            continuous.remove(&body.actor);
        }
        Some(Opcode::ItemGrant) => {
            let (body, _) = ItemGrantBody::read_with_padding(&message.body)?;
            if let Some(items) = continuous.get_mut(&body.actor) {
                if let Some(stack) = items.get(&body.instance) {
                    if stack.template == body.item {
                        return Ok(false);
                    }
                    projected.extend(
                        (0..stack.count).map(|_| remove(record.time, body.actor, body.instance)),
                    );
                    items.remove(&body.instance);
                }
                return Ok(body.apply_to(items).is_some());
            }
        }
        Some(Opcode::ItemActivated) => {
            if let Some((actor, handle)) = message.self_targeted_item()
                && let Some(items) = continuous.get_mut(&actor)
            {
                halcyon_protocol::ItemStack::consume_self_targeted(items, handle);
            }
        }
        Some(Opcode::ConsumeItem) => {
            let (body, _) = ConsumeItemBody::read_with_padding(&message.body)?;
            if let Some(items) = continuous.get_mut(&body.actor) {
                return Ok(body.apply_to(items));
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
                projected.extend(
                    halcyon_protocol::reconcile_inventory(actor.player, live, terminal)
                        .into_iter()
                        .map(|message| ReplayRecord {
                            time: record.time,
                            message,
                        }),
                );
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
    use halcyon_protocol::{ItemStack, Message, ZoneAction};

    fn singles<const N: usize>(items: [(u32, u32); N]) -> ItemStacks {
        items
            .into_iter()
            .map(|(id, template)| (id, ItemStack::single(template)))
            .collect()
    }

    #[test]
    fn embedded_gear_survives_checkpoint_and_deduplicates_later_grants() {
        let mut hero = HeroSpawnBody::new(440, 0, 1515, 1, 15);
        hero.item_count = 2;
        hero.item_ids[..2].copy_from_slice(&[457, 526]);
        hero.item_handles[..2].copy_from_slice(&[2000, 2001]);
        hero.item_stacks[..2].fill(1);
        let record = |message| ReplayRecord {
            time: 10.0,
            message,
        };
        let mut records: Vec<_> = (0..HERO_COUNT)
            .map(|_| record(Message::known(Opcode::PlayerInfo, [])))
            .collect();
        records.extend([
            record(Message::known(Opcode::MatchSettings, [])),
            record(Message::known(Opcode::SceneSettings, [])),
            record(WorldClockBody { seconds: 10.0 }.encode()),
            record(hero.encode()),
            record(Message::known(Opcode::SceneLoadedDismiss, [])),
            record(
                ItemGrantBody {
                    actor: 1515,
                    instance: 2001,
                    item: 526,
                }
                .encode(),
            ),
        ]);
        let mut live = Inventory::from([(
            1515,
            BTreeMap::from([
                (2000, ItemStack::single(457)),
                (2002, ItemStack::single(513)),
            ]),
        )]);
        let projected = project_chunk(records, &mut live, &mut BTreeSet::new()).unwrap();
        assert_eq!(
            live[&1515],
            BTreeMap::from([
                (2000, ItemStack::single(457)),
                (2001, ItemStack::single(526))
            ])
        );
        assert!(!projected.iter().any(|r| r.message.is(Opcode::ItemGrant)));
        let removals: Vec<_> = projected
            .iter()
            .filter(|r| r.message.is(Opcode::ConsumeItem))
            .map(|r| {
                ConsumeItemBody::read_with_padding(&r.message.body)
                    .unwrap()
                    .0
                    .instance
            })
            .collect();
        assert_eq!(removals, [2002]);
    }

    #[test]
    fn malformed_embedded_inventory_is_rejected() {
        let mut hero = HeroSpawnBody::new(440, 0, 1515, 1, 15);
        hero.item_count = 11;
        assert!(embedded_items(&hero).is_err());
        hero.item_count = 2;
        hero.item_ids[..2].copy_from_slice(&[457, 526]);
        hero.item_handles[..2].copy_from_slice(&[2000, 2000]);
        hero.item_stacks[..2].fill(1);
        assert!(embedded_items(&hero).is_err());
        hero.item_handles[1] = 2001;
        hero.item_stacks[1] = 0;
        assert!(embedded_items(&hero).is_err());
    }

    #[test]
    fn zone_projection_pairs_lifetimes_across_chunks() {
        let create = |id| {
            ZoneAction::Rectangle {
                id,
                owner: 1500,
                p0_xz_bits: [0, 0],
                p1_xz_bits: [1.0f32.to_bits(), 0],
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let destroy = |id| {
            ZoneAction::Destroy { id, suffix: &[] }
                .to_message()
                .unwrap()
        };
        let record = |message| ReplayRecord {
            time: 10.0,
            message,
        };
        let mut inventory = Inventory::new();
        let mut zones = BTreeSet::new();
        let first = project_chunk(
            vec![record(destroy(41)), record(create(42))],
            &mut inventory,
            &mut zones,
        )
        .unwrap();
        assert_eq!(first, [record(create(42))]);
        let second = project_chunk(
            vec![
                record(create(42)),
                record(destroy(42)),
                record(destroy(42)),
                record(create(42)),
            ],
            &mut inventory,
            &mut zones,
        )
        .unwrap();
        assert_eq!(second, [record(destroy(42)), record(create(42))]);
    }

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
                singles([(40002, 464), (40008, 489), (40014, 505), (40020, 460)]),
            ),
            (empty, singles([(40029, 489)])),
            (hidden, singles([(40030, 489)])),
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
            &mut BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(
            continuous[&visible],
            singles([(40002, 464), (40008, 489), (40028, 507)])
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
                .iter()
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
    fn terminal_grant_clears_stale_slot_before_grant_without_double_consume() {
        let actor = 1500;
        let time = 296.25;
        let mut report = StatisticsWireBody::default();
        let mut original = Vec::new();
        let mut continuous = Inventory::new();
        let mut push = |message| original.push(ReplayRecord { time, message });
        for slot in 0..HERO_COUNT {
            let id = actor + slot as u32;
            report.players[slot] = id;
            continuous.insert(id, BTreeMap::new());
            push(HeroSpawnBody::new(925, 0x4260_123e, id, 2, slot as u8).encode());
        }
        let grant = |instance| {
            ItemGrantBody {
                actor,
                instance,
                item: 465,
            }
            .encode()
        };
        // Continuous playback has one extra item omitted from this chunk.
        continuous
            .get_mut(&actor)
            .unwrap()
            .insert(7, ItemStack::single(465));
        for instance in 1..=5 {
            push(grant(instance));
        }
        let gameplay = Message::new(0xff11, [1]);
        push(gameplay.clone());
        push(grant(6));
        // This duplicate cleanup is consumed once, before the new grant fills the sixth slot.
        push(remove(time, actor, 7).message);
        let score_messages = (0..HERO_COUNT)
            .map(|slot| {
                AttributeChange {
                    actor: actor + slot as u32,
                    source: u32::MAX,
                    value: 1.0,
                    index: AttributeChange::BLITZ_POINTS_INDEX,
                    layer: AttributeChange::BLITZ_POINTS_LAYER,
                    set_mode: 1,
                }
                .message()
            })
            .collect::<Vec<_>>();
        for score in &score_messages {
            push(score.clone());
        }
        push(report.encode());
        let mut observed = continuous.clone();
        let projected = project_chunk(original, &mut continuous, &mut BTreeSet::new()).unwrap();
        for record in &projected {
            observe_inventory(record, &mut observed).unwrap();
            assert!(observed.values().all(|items| items.len() <= 6));
        }
        assert_eq!(
            observed[&actor].keys().copied().collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 6]
        );
        let suffix = projected
            .iter()
            .skip(HERO_COUNT + 5)
            .map(|record| &record.message)
            .collect::<Vec<_>>();
        assert_eq!(
            &suffix[..3],
            [&gameplay, &remove(time, actor, 7).message, &grant(6)]
        );
        assert_eq!(
            &suffix[3..3 + HERO_COUNT],
            score_messages.iter().collect::<Vec<_>>()
        );
        assert_eq!(suffix.last(), Some(&&report.encode()));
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
        assert_eq!(continuous[&actor], singles([(1, 465)]));
    }
}
