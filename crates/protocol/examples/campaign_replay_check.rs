#[path = "support/continuous_inventory.rs"]
mod continuous_inventory;

use halcyon_protocol::ce::KnownQueue;
use halcyon_protocol::{
    AttributeChange, ConsumeItemBody, DestroyEntityBody, EndMatchBody, EndMatchReason,
    HeroSpawnBody, ItemGrantBody, Message, ModifyGameModeVarBody, Opcode, REPLAY_FORMAT_VERSION,
    ReplayManifest, ReplayReader, StatisticsWireBody, VGR_HEADER_EXTENSION_OPCODE, VgrHeaderFrame,
    ZoneAction,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, BufReader},
    path::Path,
};
use uuid::Uuid;

const TICK_HZ: f32 = 20.0;
const EMPTY_ITEM: u32 = 0xffff;
const HERO_COUNT: usize = 6;
// HeroSpawn includes the reusable flask and vision totem. The equipment
// row in 048D only reports purchases. Match both handle and template.
const FREE_TOOLS: [(u32, u32); 2] = [(2000, 457), (2001, 526)];
const BLUE_SCORE_KEY: u32 = 0x7c9d_df52;
const RED_SCORE_KEY: u32 = 0xe674_f03d;

#[derive(Clone, Debug, PartialEq, Serialize)]
struct TerminalHero {
    actor: u32,
    team: u8,
    hero: String,
    points: f32,
    equipment: Vec<u32>,
}

#[derive(Serialize)]
struct ReplaySummary {
    room: Uuid,
    queue: String,
    generation: u64,
    first_tick: u64,
    chunks: usize,
    records: u64,
    terminal_tick: u64,
    terminal_seconds: f32,
    team_points: [u32; 2],
    winning_wire_team: u32,
    actors: Vec<TerminalHero>,
}

fn require(condition: bool, reason: &str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(reason))
    }
}

fn track_zone(message: &Message, zones: &mut BTreeSet<u32>) -> io::Result<bool> {
    if !matches!(
        message.known_opcode(),
        Some(
            Opcode::CreateZoneOfControl
                | Opcode::CreateRectZoneOfControl
                | Opcode::DestroyZoneOfControl
        )
    ) {
        return Ok(true);
    }
    match message.zone_action() {
        Some(ZoneAction::Create { id, .. } | ZoneAction::Rectangle { id, .. }) => {
            Ok(zones.insert(id))
        }
        Some(ZoneAction::Destroy { id, .. }) => Ok(zones.remove(&id)),
        None => Err(io::Error::other("invalid replay zone action")),
    }
}

fn inspect(root: &Path, continuous: bool) -> io::Result<ReplaySummary> {
    let manifest: ReplayManifest = serde_json::from_reader(BufReader::new(fs::File::open(
        root.join("replay_manifest.json"),
    )?))?;
    let room = Uuid::parse_str(&manifest.match_id).map_err(io::Error::other)?;
    require(
        root.file_name()
            .is_some_and(|name| name == room.to_string().as_str()),
        "room directory differs from manifest",
    )?;
    require(
        manifest.version == REPLAY_FORMAT_VERSION
            && matches!(
                KnownQueue::parse(&manifest.queue),
                Some(KnownQueue::BlitzBotsSolo | KnownQueue::BlitzPvpPure)
            )
            && manifest.participants.len() == HERO_COUNT
            && manifest.chunk_count == manifest.chunks.len() as u64
            && !manifest.chunks.is_empty(),
        "expected a six-seat Blitz manifest",
    )?;
    let segments = fs::read_dir(root)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("seat-0-"))
        .collect::<Vec<_>>();
    require(
        segments.len() == 1,
        "expected one seat-zero recording generation",
    )?;
    let segment = segments[0].path();
    let segment_manifest: ReplayManifest = serde_json::from_reader(BufReader::new(
        fs::File::open(segment.join("replay_manifest.json"))?,
    ))?;
    require(
        segment_manifest == manifest,
        "room and segment manifests differ",
    )?;

    let mut header_reader =
        ReplayReader::new(BufReader::new(fs::File::open(segment.join("header.vgr"))?));
    let header_record = header_reader
        .next_record()?
        .ok_or_else(|| io::Error::other("missing VGR segment header"))?;
    let header = VgrHeaderFrame::from_message(&header_record.message)?;
    require(
        header.version == REPLAY_FORMAT_VERSION
            && header.match_id == *room.as_bytes()
            && header.queue.trimmed_str() == Some(manifest.queue.as_str())
            && header.generation > 0
            && header.first_tick == manifest.chunks[0].first_tick
            && header.participant_count == HERO_COUNT as u8
            && header.tick_hz == TICK_HZ as u16
            && header_reader.next_record()?.is_none(),
        "invalid VGR segment header",
    )?;

    let mut previous_time = 0.0;
    let mut record_count = 0u64;
    let mut terminal = None;
    let mut previous_stats: Option<(f32, StatisticsWireBody)> = None;
    let mut team_points = [None, None];
    let mut all_spawned = BTreeMap::new();
    let mut actors = BTreeMap::<u32, halcyon_protocol::ItemStacks>::new();
    let mut zones = BTreeSet::new();
    for (index, chunk) in manifest.chunks.iter().enumerate() {
        let filename = format!("{:08}.vgr", chunk.index);
        require(
            chunk.index == index as u64
                && (chunk.file_name == filename
                    || chunk.file_name == format!("{filename}.partial")),
            "non-contiguous or unexpected chunk filename",
        )?;
        let file = fs::File::open(segment.join(&chunk.file_name))?;
        require(
            file.metadata()?.len() == chunk.bytes,
            "chunk size differs from manifest",
        )?;
        let mut reader = ReplayReader::new(BufReader::new(file));
        let mut count = 0;
        if !continuous {
            actors.clear();
        }
        let mut points = BTreeMap::new();
        while let Some(record) = reader.next_record()? {
            require(
                terminal.is_none(),
                "gameplay records follow the terminal frame",
            )?;
            require(
                record.time.is_finite() && record.time >= previous_time,
                "invalid or regressing replay time",
            )?;
            if count == 0 {
                require(
                    (record.time * TICK_HZ).round() as u64 == chunk.first_tick,
                    "first frame tick differs from manifest",
                )?;
            }
            previous_time = record.time;
            count += 1;
            let message = &record.message;
            require(
                message.opcode != VGR_HEADER_EXTENSION_OPCODE,
                "host VGR header found inside gameplay chunk",
            )?;
            if continuous {
                require(
                    track_zone(message, &mut zones)?,
                    "unpaired or duplicate zone action in continuous replay",
                )?;
            }
            match message.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body)?;
                    let identity = (spawn.team, spawn.skin);
                    require(
                        *all_spawned.entry(spawn.actor).or_insert(identity) == identity,
                        "hero changed team or skin between snapshots",
                    )?;
                    actors
                        .entry(spawn.actor)
                        .or_default()
                        .extend(continuous_inventory::embedded_items(&spawn)?);
                }
                Some(Opcode::DestroyEntity) => {
                    let (body, _) = DestroyEntityBody::read_with_padding(&message.body)?;
                    actors.remove(&body.actor);
                }
                Some(Opcode::ItemGrant) => {
                    let (item, _) = ItemGrantBody::read_with_padding(&message.body)?;
                    if let Some(known) = actors.get_mut(&item.actor) {
                        require(
                            item.apply_to(known).is_some() || !continuous,
                            "duplicate item instance in continuous replay",
                        )?;
                    }
                }
                Some(Opcode::ItemActivated) => {
                    if let Some((actor, handle)) = message.self_targeted_item()
                        && let Some(items) = actors.get_mut(&actor)
                    {
                        halcyon_protocol::ItemStack::consume_self_targeted(items, handle);
                    }
                }
                Some(Opcode::ConsumeItem) => {
                    let (item, _) = ConsumeItemBody::read_with_padding(&message.body)?;
                    if let Some(known) = actors.get_mut(&item.actor) {
                        item.apply_to(known);
                    }
                }
                Some(Opcode::ModifyActorAttribute) => {
                    let (change, _) = AttributeChange::read_with_padding(&message.body)?;
                    if change.index == AttributeChange::BLITZ_POINTS_INDEX && change.set_mode != 0 {
                        points.insert(change.actor, (record.time, change.value));
                    }
                }
                Some(Opcode::ModifyGameModeVar) => {
                    let (mode, _) = ModifyGameModeVarBody::read_with_padding(&message.body)?;
                    match mode.key {
                        BLUE_SCORE_KEY => team_points[0] = Some(mode.value),
                        RED_SCORE_KEY => team_points[1] = Some(mode.value),
                        _ => {}
                    }
                }
                Some(Opcode::EndMatch) => {
                    let (body, pad) = EndMatchBody::read_with_padding(&message.body)?;
                    require(
                        pad.iter().all(|&byte| byte == 0)
                            && (body.reason == EndMatchReason::ScoreOrTimeLimit
                                || (KnownQueue::parse(&manifest.queue)
                                    == Some(KnownQueue::BlitzPvpPure)
                                    && body.reason == EndMatchReason::Surrender))
                            && matches!(body.team_word, 1 | 2),
                        "invalid Blitz terminal frame",
                    )?;
                    let Some((time, report)) = previous_stats.take() else {
                        return Err(io::Error::other("typed statistics must precede EndMatch"));
                    };
                    require(
                        time == record.time,
                        "statistics timestamp differs from result",
                    )?;
                    let mut final_actors = Vec::new();
                    for (slot, participant) in manifest.participants.iter().enumerate() {
                        let actor = report
                            .slot(slot)
                            .ok_or_else(|| io::Error::other("missing statistics slot"))?;
                        require(
                            participant.slot as usize == slot
                                && actor.team == participant.team + 1
                                && all_spawned.get(&actor.player)
                                    == Some(&(u32::from(actor.team), participant.skin)),
                            "hero team or skin differs from manifest",
                        )?;
                        let known = actors.get(&actor.player).ok_or_else(|| {
                            io::Error::other("hero not declared in terminal chunk")
                        })?;
                        let &(at, score) = points
                            .get(&actor.player)
                            .ok_or_else(|| io::Error::other("missing terminal points snapshot"))?;
                        require(
                            at == record.time
                                && score.is_finite()
                                && score >= 0.0
                                && score.fract() == 0.0,
                            "invalid terminal points snapshot",
                        )?;
                        let equipment = actor
                            .items
                            .into_iter()
                            .filter(|&item| item != EMPTY_ITEM)
                            .collect::<Vec<_>>();
                        let mut expected = equipment.clone();
                        expected.sort_unstable();
                        let mut observed = known.clone();
                        // Older replays omit the tools altogether. If either
                        // handle is present both grants must be intact.
                        if FREE_TOOLS.iter().any(|(id, _)| observed.contains_key(id)) {
                            for (id, template) in FREE_TOOLS {
                                require(
                                    observed.remove(&id)
                                        == Some(halcyon_protocol::ItemStack::single(template)),
                                    "invalid starter equipment in terminal snapshot",
                                )?;
                            }
                        }
                        let mut observed = observed
                            .into_values()
                            .map(|s| s.template)
                            .collect::<Vec<_>>();
                        observed.sort_unstable();
                        require(
                            expected == observed,
                            "terminal inventory differs from typed statistics",
                        )?;
                        final_actors.push(TerminalHero {
                            actor: actor.player,
                            team: actor.team,
                            hero: participant.hero.clone(),
                            points: score,
                            equipment,
                        });
                    }
                    require(
                        final_actors
                            .iter()
                            .map(|actor| actor.actor)
                            .collect::<BTreeSet<_>>()
                            .len()
                            == HERO_COUNT,
                        "duplicate hero in terminal statistics",
                    )?;
                    let tick = (record.time * TICK_HZ).round() as u64;
                    require(
                        tick == chunk.last_tick,
                        "terminal tick differs from manifest",
                    )?;
                    terminal = Some((tick, body.team_word, final_actors));
                }
                _ => {}
            }
            previous_stats = if message.is(Opcode::PostMatchStats) {
                Some((record.time, StatisticsWireBody::read_exact(&message.body)?))
            } else {
                None
            };
        }
        require(
            count > 0
                && count == chunk.record_count
                && (previous_time * TICK_HZ).round() as u64 == chunk.last_tick,
            "record count or final frame tick differs from manifest",
        )?;
        record_count += count;
    }
    require(all_spawned.len() >= HERO_COUNT, "incomplete hero coverage")?;
    require(
        manifest.total_bytes == manifest.chunks.iter().map(|chunk| chunk.bytes).sum::<u64>(),
        "sum of manifest chunk sizes differs",
    )?;
    let (terminal_tick, winning_wire_team, actors) =
        terminal.ok_or_else(|| io::Error::other("missing natural Blitz terminal frame"))?;
    require(
        terminal_tick
            .checked_sub(header.first_tick)
            .and_then(|ticks| ticks.checked_add(1))
            == Some(manifest.duration_ticks),
        "replay duration differs from manifest",
    )?;
    Ok(ReplaySummary {
        room,
        queue: manifest.queue,
        generation: header.generation,
        first_tick: header.first_tick,
        chunks: manifest.chunks.len(),
        records: record_count,
        terminal_tick,
        terminal_seconds: previous_time,
        team_points: [
            team_points[0].ok_or_else(|| io::Error::other("missing blue team points"))?,
            team_points[1].ok_or_else(|| io::Error::other("missing red team points"))?,
        ],
        winning_wire_team,
        actors,
    })
}

fn main() -> io::Result<()> {
    let paths = env::args_os().skip(1).collect::<Vec<_>>();
    if let [flag, source, destination, segment] = paths.as_slice()
        && flag == "--continuous-output"
    {
        let source = Path::new(source);
        let destination = Path::new(destination);
        let original = inspect(source, false)?;
        let segment = segment
            .to_str()
            .ok_or_else(|| io::Error::other("invalid stream name"))?;
        require(
            segment
                .strip_prefix("seat-0-")
                .and_then(|rest| rest.split_once('-'))
                .is_some_and(|(generation, uuid)| {
                    generation.parse::<u64>().is_ok_and(|n| n > 0) && Uuid::parse_str(uuid).is_ok()
                }),
            "invalid stream name",
        )?;
        require(
            !destination.exists(),
            "choose a fresh projected room directory",
        )?;
        continuous_inventory::project(source, destination, segment)?;
        let projected = inspect(destination, true)?;
        require(
            (
                original.room,
                original.queue,
                original.generation,
                original.first_tick,
                original.chunks,
                original.terminal_tick,
                original.team_points,
                original.winning_wire_team,
                original.actors,
            ) == (
                projected.room,
                projected.queue.clone(),
                projected.generation,
                projected.first_tick,
                projected.chunks,
                projected.terminal_tick,
                projected.team_points,
                projected.winning_wire_team,
                projected.actors.clone(),
            ),
            "continuous replay changed authoritative terminal data",
        )?;
        return serde_json::to_writer_pretty(io::stdout(), &[projected]).map_err(io::Error::other);
    }
    let (continuous, paths) = match paths.split_first() {
        Some((flag, rest)) if flag == "--continuous" => (true, rest),
        _ => (false, paths.as_slice()),
    };
    require(
        !paths.is_empty(),
        "usage: campaign_replay_check [--continuous] <room-directory>...",
    )?;
    let reports = paths
        .iter()
        .map(|path| {
            inspect(Path::new(path), continuous).map_err(|error| {
                io::Error::other(format!("{}: {error}", Path::new(path).display()))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    serde_json::to_writer_pretty(io::stdout(), &reports).map_err(io::Error::other)
}
