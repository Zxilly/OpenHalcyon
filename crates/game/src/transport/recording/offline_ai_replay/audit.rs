use crate::Room;
use halcyon_data::EntityTemplate;
use halcyon_sim::{
    CombatEvent, Command, DamageSchool, Event, Kind, LifecycleEvent, PlayerScore, Position,
    ProgressionEvent, TICK_HZ, TeamScore, World, map_3v3::KrakenPhase,
};
use halcyon_types::BotDifficulty;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) const ROSTERS: [([&str; 6], BotDifficulty); 6] = [
    (
        [
            "Ringo",
            "Catherine",
            "Glaive",
            "Kestrel",
            "Lance",
            "Fortress",
        ],
        BotDifficulty::Medium,
    ),
    (
        [
            "Catherine",
            "Ringo",
            "Kestrel",
            "Glaive",
            "Fortress",
            "Lance",
        ],
        BotDifficulty::Medium,
    ),
    (
        ["Viola", "Amael", "Joule", "Ishtar", "Grace", "Kinetic"],
        BotDifficulty::Medium,
    ),
    (
        ["Baron", "Lyra", "Ozo", "Gwen", "Sanfeng", "Reim"],
        BotDifficulty::VeryHard,
    ),
    (
        ["Hero016", "Lorelai", "Vox", "Varya", "Yates", "Grumpjaw"],
        BotDifficulty::Easy,
    ),
    (
        [
            "Idris",
            "Adagio",
            "Inara",
            "Petal",
            "Churnwalker",
            "Blackfeather",
        ],
        BotDifficulty::Hard,
    ),
];

#[derive(Clone, Copy, Serialize)]
struct Actor {
    id: u32,
    team: u8,
    kind: Kind,
    template: u16,
    lane_minion: bool,
    position: Position,
    hp: f32,
    max_hp: f32,
    gold: u32,
    level: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
struct CampMember {
    id: u32,
    anchor: Position,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Camp {
    marker: u32,
    template: u16,
    anchor: Position,
    first_spawn_tick: Option<u64>,
    next_spawn_tick: Option<u64>,
    members: Vec<CampMember>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Row<'a> {
    Event {
        tick: u64,
        sequence: usize,
        event: &'a Event,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<Actor>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<Actor>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_hp_tick_start: Option<f32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_position_tick_start: Option<Position>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_position_tick_start: Option<Position>,
        #[serde(skip_serializing_if = "Option::is_none")]
        damage: Option<Damage>,
    },
    CampChange {
        tick: u64,
        previous: Option<&'a Camp>,
        current: &'a Camp,
    },
    HeroSample {
        tick: u64,
        actors: Vec<HeroSample>,
    },
}

#[derive(Serialize)]
struct HeroSample {
    actor: Actor,
    order: Command,
}

#[derive(Serialize)]
struct Damage {
    school: DamageSchool,
    critical: bool,
    absorbed: f32,
    unclamped_hp_damage: f32,
    basic_projectile_release_tick: Option<u64>,
    hp_before_impact: f32,
}

#[derive(Serialize)]
struct Summary<'a> {
    schema: u8,
    match_id: Uuid,
    seed: String,
    mode: &'a str,
    difficulty: BotDifficulty,
    decision_ticks: u64,
    tick_hz: u64,
    started_at: &'a str,
    end_tick: u64,
    winner: u8,
    natural_end: bool,
    participants: &'a [halcyon_protocol::ReplayParticipantSummary],
    hero_scores: Vec<HeroScore<'a>>,
    team_scores: &'a [TeamScore; 2],
}

#[derive(Serialize)]
struct HeroScore<'a> {
    actor: Actor,
    gold_and_combat: &'a PlayerScore,
    creep_score: u32,
    ambient_minion_kills: u32,
}

pub(super) struct Audit<'a> {
    root: PathBuf,
    id: Uuid,
    mode: &'a str,
    difficulty: BotDifficulty,
    writer: BufWriter<File>,
    actors: BTreeMap<u32, Actor>,
    camps: Vec<Camp>,
}

impl<'a> Audit<'a> {
    pub(super) fn new(root: &Path, id: Uuid, mode: &'a str, difficulty: BotDifficulty) -> Self {
        let root = root.join(id.to_string());
        std::fs::create_dir(&root).unwrap();
        Self {
            writer: BufWriter::new(File::create(root.join("audit.jsonl")).unwrap()),
            root,
            id,
            mode,
            difficulty,
            actors: BTreeMap::new(),
            camps: Vec::new(),
        }
    }

    pub(super) fn capture(&mut self, room: &Room, events: &[Event]) {
        let tick = room.world.tick;
        let camps = camps(&room.world);
        for (index, camp) in camps.iter().enumerate() {
            let previous = self.camps.get(index);
            if previous != Some(camp) {
                write_row(
                    &mut self.writer,
                    Row::CampChange {
                        tick,
                        previous,
                        current: camp,
                    },
                );
            }
        }
        self.camps = camps;

        let actors = actors(&room.world);
        for (sequence, event) in events.iter().enumerate() {
            let Some((source_id, target_id)) = actors_for_event(event) else {
                continue;
            };
            let source = actors
                .get(&source_id)
                .or_else(|| self.actors.get(&source_id))
                .copied();
            let target = actors
                .get(&target_id)
                .or_else(|| self.actors.get(&target_id))
                .copied();
            let source_before = self.actors.get(&source_id);
            let target_before = self.actors.get(&target_id);
            let damage = match event {
                Event::Combat(CombatEvent::Damage {
                    amount,
                    hp,
                    presentation: Some(p),
                    ..
                }) => Some(Damage {
                    school: p.school,
                    critical: p.critical,
                    absorbed: p.absorbed,
                    unclamped_hp_damage: p.unclamped_hp_damage,
                    basic_projectile_release_tick: p.basic_projectile_release_tick,
                    hp_before_impact: hp + amount,
                }),
                _ => None,
            };
            write_row(
                &mut self.writer,
                Row::Event {
                    tick,
                    sequence,
                    event,
                    source,
                    target,
                    target_hp_tick_start: target_before.map(|actor| actor.hp),
                    source_position_tick_start: source_before.map(|actor| actor.position),
                    target_position_tick_start: target_before.map(|actor| actor.position),
                    damage,
                },
            );
        }
        if tick.is_multiple_of(TICK_HZ) {
            write_row(
                &mut self.writer,
                Row::HeroSample {
                    tick,
                    actors: room
                        .world
                        .entities
                        .iter_views()
                        .filter(|view| view.entity().kind == Kind::Hero)
                        .map(|view| HeroSample {
                            actor: actors[&view.entity().id],
                            order: view.order(),
                        })
                        .collect(),
                },
            );
        }
        self.actors = actors;
    }

    pub(super) fn finish(mut self, room: &Room, metadata: &super::RecordingMetadata) {
        self.writer.flush().unwrap();
        let hero_scores = self
            .actors
            .values()
            .filter_map(|actor| {
                let score = room.world.player_score(actor.id)?;
                Some(HeroScore {
                    actor: *actor,
                    gold_and_combat: score,
                    creep_score: score.combat_counters.creep_score,
                    ambient_minion_kills: score.combat_counters.ambient_minion_kills,
                })
            })
            .collect();
        let summary = Summary {
            schema: 1,
            match_id: self.id,
            seed: (self.id.as_u128() as u64).to_string(),
            mode: self.mode,
            difficulty: self.difficulty,
            decision_ticks: self.difficulty.decision_ticks(),
            tick_hz: TICK_HZ,
            started_at: &metadata.started_at,
            end_tick: room.world.tick,
            winner: room.world.winner.expect("natural match ending"),
            natural_end: true,
            participants: &metadata.participants,
            hero_scores,
            team_scores: room.world.team_scores(),
        };
        serde_json::to_writer_pretty(
            File::create(self.root.join("audit-summary.json")).unwrap(),
            &summary,
        )
        .unwrap();
    }
}

fn write_row(output: &mut impl Write, row: Row<'_>) {
    serde_json::to_writer(&mut *output, &row).unwrap();
    output.write_all(b"\n").unwrap();
}

fn actors(world: &World) -> BTreeMap<u32, Actor> {
    world
        .entities
        .iter_views()
        .map(|view| {
            let entity = view.entity();
            (
                entity.id,
                Actor {
                    id: entity.id,
                    team: entity.team,
                    kind: entity.kind,
                    template: entity.type_id,
                    lane_minion: entity.kind == Kind::Minion
                        && EntityTemplate::from_raw(entity.type_id).is_some_and(|template| {
                            template.is_aral_lane_minion() || template.is_solo_lane_minion()
                        }),
                    position: view.position(),
                    hp: view.hp(),
                    max_hp: view.max_hp(),
                    gold: view.progression().gold,
                    level: view.level(),
                },
            )
        })
        .collect()
}

fn actors_for_event(event: &Event) -> Option<(u32, u32)> {
    match event {
        Event::Combat(
            CombatEvent::Attack { source, target, .. }
            | CombatEvent::BasicProjectile { source, target, .. }
            | CombatEvent::GwenProjectile { source, target, .. }
            | CombatEvent::LyraProjectile { source, target, .. }
            | CombatEvent::KestrelProjectile { source, target, .. }
            | CombatEvent::RingoProjectile { source, target, .. }
            | CombatEvent::BaronProjectile { source, target, .. }
            | CombatEvent::NpcProjectile { source, target, .. }
            | CombatEvent::Damage { source, target, .. }
            | CombatEvent::Heal { source, target, .. },
        ) => Some((*source, *target)),
        Event::Combat(CombatEvent::ProjectileEnded { source, target, .. }) => {
            Some((*source, target.unwrap_or_default()))
        }
        Event::Combat(
            CombatEvent::Cast { source, target, .. }
            | CombatEvent::AbilityProjectile { source, target, .. },
        ) => Some((
            *source,
            match target {
                halcyon_sim::CastTarget::Entity(id) => *id,
                _ => 0,
            },
        )),
        Event::Lifecycle(LifecycleEvent::Death { id, killer }) => Some((*killer, *id)),
        Event::Lifecycle(LifecycleEvent::Spawn { id } | LifecycleEvent::Respawn { id, .. }) => {
            Some((0, *id))
        }
        Event::Progression(
            ProgressionEvent::GoldAward { id, .. }
            | ProgressionEvent::PassiveIncomePulse { id, .. }
            | ProgressionEvent::AmbientGold { id, .. }
            | ProgressionEvent::XpGain { id, .. }
            | ProgressionEvent::Assist { id, .. }
            | ProgressionEvent::CreepScore { id, .. }
            | ProgressionEvent::Level { id, .. }
            | ProgressionEvent::Bloodrage { id, .. }
            | ProgressionEvent::SecondaryResource { id, .. }
            | ProgressionEvent::Learned { source: id, .. },
        ) => Some((*id, 0)),
        Event::Objective(_) | Event::Item(_) | Event::Lifecycle(LifecycleEvent::End { .. }) => {
            Some((0, 0))
        }
        _ => None,
    }
}

fn camps(world: &World) -> Vec<Camp> {
    let blitz = world.blitz_state();
    let fold = world.halcyon_fold_state();
    world
        .minimap_camps()
        .into_iter()
        .enumerate()
        .map(|(index, marker)| {
            let member = |id| CampMember {
                id,
                anchor: marker.position,
            };
            let members = if let Some(blitz) = blitz {
                blitz.objectives[index]
                    .members
                    .into_iter()
                    .flatten()
                    .map(member)
                    .collect()
            } else if let Some(fold) = fold {
                match index {
                    0..=7 => fold.camps[index]
                        .members
                        .iter()
                        .map(|item| CampMember {
                            id: item.entity_id,
                            anchor: item.anchor,
                        })
                        .collect(),
                    8..=9 => fold.minion_mines[index - 8]
                        .entity_id
                        .into_iter()
                        .map(member)
                        .collect(),
                    10 => fold.gold_mine.entity_id.into_iter().map(member).collect(),
                    11 => match fold.kraken {
                        KrakenPhase::Jungle { entity_id } => vec![member(entity_id)],
                        _ => Vec::new(),
                    },
                    _ => unreachable!("Fold native camp markers"),
                }
            } else {
                Vec::new()
            };
            Camp {
                marker: marker.actor,
                template: marker.template.as_raw(),
                anchor: marker.position,
                first_spawn_tick: marker.first_spawn_tick,
                next_spawn_tick: marker.next_spawn_tick,
                members,
            }
        })
        .collect()
}
