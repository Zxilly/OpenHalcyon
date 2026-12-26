use super::*;
use crate::protocol_invariants_tests::confirm_seeded_solo_room;
use halcyon_data::{EntityTemplate, playable_hero_ability_profiles};
use halcyon_protocol::{
    ActorResource, AttributeChange, DeathBody, ImpactBody, MoveToBody, ResourceChange,
    ServerMoveBody,
};
use halcyon_sim::{AbilitySlot, BotDiagnostics, CastTarget, HeroAbilityEvent, Kind, SimBuffKind};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{BufWriter, Write};

mod aral;
mod hero_events;

const MODE: &str = "blitz_bots_solo";
const DIFFICULTY: BotDifficulty = BotDifficulty::Medium;
const MAX_TICKS: u64 = 3600 * TICK_HZ;
const HEALTH_WITNESS_INTERVAL: u64 = TICK_HZ / 4;
// An independent bound on unreported trickle healing between whole-second
// regeneration updates. The projection must agree exactly at each refresh.
const MAX_PENDING_HP: f32 = 0.5;

#[derive(Clone, Copy, Debug, Default)]
struct ProjectedHealth {
    template: u32,
    level: u8,
    hp: f32,
    max_hp: f32,
    alt_hp: f32,
    max_alt_hp: f32,
    rebooting: bool,
    shields: halcyon_sim::ActorShieldState,
}

impl ProjectedHealth {
    #[cfg(test)]
    fn from_hp(hp: f32) -> Self {
        Self {
            template: 0,
            level: 1,
            hp,
            max_hp: f32::INFINITY,
            alt_hp: 0.0,
            max_alt_hp: 0.0,
            rebooting: false,
            shields: halcyon_sim::ActorShieldState::default(),
        }
    }

    /// The client keeps the filled share on a gain and only clamps on a loss.
    /// While rebooting, `hp` tracks the reboot body rather than primary health.
    fn resize_health(&mut self, delta: f32) {
        if self.rebooting {
            self.max_hp += delta;
            return;
        }
        if self.hp > 0.0 && delta > 0.0 {
            // The unit fixtures start full, without a known maximum.
            let share = if self.max_hp.is_finite() && self.max_hp > 0.0 {
                self.hp / self.max_hp
            } else {
                1.0
            };
            self.hp += delta * share;
        }
        self.max_hp += delta;
        self.hp = self.hp.min(self.max_hp).max(0.0);
    }

    fn absorb_damage(&mut self, mut damage: f32) -> f32 {
        let blocked = self.shields.barrier.min(damage);
        self.shields.barrier -= blocked;
        damage -= blocked;
        let fortified = self
            .shields
            .fortified_health
            .min(self.hp.max(0.0))
            .min(damage * 0.5);
        self.shields.fortified_health -= fortified;
        damage - fortified
    }
}

fn hero_hp_per_level(template: u32) -> f32 {
    use std::sync::OnceLock;
    static TABLE: OnceLock<BTreeMap<u32, f32>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let data = halcyon_data::GameData::builtin();
        data.manifest
            .iter()
            .filter_map(|m| {
                let id = u32::from(m.entity_type_id);
                let name = m.name.trim_matches('*');
                data.unit(name).map(|u| (id, u.hp_per_level))
            })
            .collect()
    });
    table.get(&template).copied().unwrap_or(0.0)
}

/// Decode the recorded stream independently of the room's per-seat mirror.
/// Checkpoint HP sets anchor playback. Live combat and purchases use deltas.
fn observe_health(hp: &mut BTreeMap<u32, ProjectedHealth>, message: &Message) {
    match message.known_opcode() {
        Some(Opcode::HeroSpawn) => {
            let spawn = HeroSpawnBody::read_unpadded_or_padded(&message.body).unwrap();
            let max_alt_hp =
                (spawn.max_alt_hp + spawn.max_alt_hp_bonus) * (1. + spawn.max_alt_hp_pct);
            hp.insert(
                spawn.actor,
                ProjectedHealth {
                    template: spawn.template,
                    level: spawn.level.round() as u8,
                    hp: spawn.hp,
                    max_hp: ((spawn.max_hp + spawn.max_hp_bonus) * (1. + spawn.max_hp_pct))
                        .max(spawn.hp),
                    alt_hp: if spawn.alt_hp > 0.0 {
                        spawn.alt_hp
                    } else {
                        max_alt_hp
                    },
                    max_alt_hp,
                    rebooting: false,
                    shields: halcyon_sim::ActorShieldState {
                        barrier: spawn.barrier.max(0.0),
                        fortified_health: spawn.fortified_health.max(0.0),
                    },
                },
            );
        }
        Some(Opcode::ModifyActorResource) => {
            let change = ResourceChange::read(message).unwrap();
            let Some(state) = hp.get_mut(&change.actor) else {
                return;
            };
            match change.resource() {
                ActorResource::Hp => {
                    if change.set_mode != 0 {
                        // Termination Protocol clears only the primary pool while rebooting;
                        // RebootRecovered exits reboot by setting positive primary HP.
                        if state.rebooting && change.value < 0.0 {
                            return;
                        }
                        if change.value > 0.0 {
                            state.rebooting = false;
                            state.alt_hp = state.max_alt_hp;
                        }
                        state.hp = change.value.max(0.0);
                    } else {
                        state.hp = (state.hp + change.value).max(0.0);
                        if state.rebooting && state.max_alt_hp > 0.0 {
                            state.hp = state.hp.min(state.max_alt_hp);
                        }
                    }
                    if !state.rebooting {
                        state.max_hp = state.max_hp.max(state.hp);
                    }
                }
                ActorResource::Barrier => {
                    state.shields.barrier = if change.set_mode != 0 {
                        change.value.max(0.0)
                    } else {
                        (state.shields.barrier + change.value).max(0.0)
                    };
                }
                ActorResource::FortifiedHealth => {
                    state.shields.fortified_health = if change.set_mode != 0 {
                        change.value.max(0.0)
                    } else {
                        (state.shields.fortified_health + change.value).max(0.0)
                    };
                }
                _ => {}
            }
        }
        Some(Opcode::ModifyActorAttribute) => {
            let change = AttributeChange::read(message).unwrap();
            let Some(state) = hp.get_mut(&change.actor) else {
                return;
            };
            if change.index == crate::replication::hero_progress::ATTRIBUTE_MAX_ALT_HP {
                if change.set_mode != 0 {
                    state.max_alt_hp = change.value.max(0.0);
                } else {
                    state.max_alt_hp = (state.max_alt_hp + change.value).max(0.0);
                }
                if !state.rebooting {
                    state.alt_hp = state.max_alt_hp;
                }
                return;
            }
            if change.index != halcyon_sim::NativeItemStat::Health.wire_index() {
                return;
            }
            if change.layer != halcyon_sim::NativeItemStat::Health.layer() || change.set_mode != 0 {
                return;
            }
            state.resize_health(change.value);
        }
        Some(Opcode::ActorUndead) => {
            if let Ok(undead) =
                halcyon_protocol::ActorUndeadBody::read_exact_or_padded(&message.body)
                && let Some(state) = hp.get_mut(&undead.actor)
                && !state.rebooting
                && state.max_alt_hp > 0.0
            {
                state.hp = if state.alt_hp > 0.0 {
                    state.alt_hp
                } else {
                    state.max_alt_hp
                };
                state.rebooting = true;
            }
        }
        Some(Opcode::HealthImpact) => {
            let impact = ImpactBody::read_body(&message.body).unwrap();
            let Some(state) = hp.get_mut(&impact.target) else {
                return;
            };
            if impact.operand < 0.0 {
                let hp_loss = state.absorb_damage(-impact.operand);
                state.hp = (state.hp - hp_loss).max(0.0);
            } else {
                let cap = if state.rebooting && state.max_alt_hp > 0.0 {
                    state.max_alt_hp
                } else {
                    state.max_hp
                };
                state.hp = (state.hp + impact.operand).min(cap);
            }
        }
        Some(Opcode::LevelUp) => {
            if let Ok(level) = halcyon_protocol::LevelUpBody::read_exact_or_padded(&message.body)
                && let Some(state) = hp.get_mut(&level.actor)
                && level.operand > 0
            {
                let delta = level.operand as u8;
                let gained = f32::from(delta) * hero_hp_per_level(state.template);
                state.level = state.level.saturating_add(delta);
                state.resize_health(gained);
            }
        }
        Some(Opcode::ActorRespawn) => {
            if let Ok(respawn) = halcyon_protocol::ActorRespawnBody::read_body(&message.body)
                && let Some(state) = hp.get_mut(&respawn.actor)
                && state.max_hp.is_finite()
            {
                state.rebooting = false;
                state.alt_hp = state.max_alt_hp;
                state.hp = state.max_hp;
            }
        }
        Some(Opcode::ActorDeath) => {
            let death = DeathBody::read_body(&message.body).unwrap();
            if let Some(state) = hp.get_mut(&death.victim) {
                state.rebooting = false;
                state.alt_hp = state.max_alt_hp;
                state.hp = 0.0;
                state.shields = halcyon_sim::ActorShieldState::default();
            }
        }
        Some(Opcode::ActorDead) => {
            if let Ok((body, _)) = halcyon_protocol::ActorDeadBody::read_with_padding(&message.body)
                && let Some(state) = hp.get_mut(&body.actor)
            {
                state.rebooting = false;
                state.alt_hp = state.max_alt_hp;
                state.hp = 0.0;
                state.shields = halcyon_sim::ActorShieldState::default();
            }
        }
        _ => {}
    }
}

#[test]
fn recorded_hp_follows_native_item_impact_and_regeneration_deltas() {
    // c65272bb, Inara (1515). Between the 10.042s and 20.044s hero
    // snapshots only this 15.028s item modifier changes her HP.
    let mut hp = BTreeMap::from([(1515, ProjectedHealth::from_hp(805.0))]);
    let mut mirror = crate::replication::mirror::ClientActorMirror::default();
    let mut spawn = HeroSpawnBody::new(440, 0, 1515, 1, 15);
    spawn.hp = 805.0;
    mirror.observe_declaration(&spawn.encode(), 0, true);
    let item = Message::known(
        Opcode::ModifyActorAttribute,
        [
            0, 0, 5, 235, 255, 255, 255, 255, 67, 22, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
    );
    observe_health(&mut hp, &item);
    mirror.observe_sent(&item, 1);
    mirror.observe_flush(&[item], 1);
    assert_eq!(hp[&1515].hp, 955.0);
    assert_eq!(mirror.get(16).unwrap().last_known_hp, 955.0);

    // Same actor, 35.757s impact then 36.146s passive regeneration.
    let combat = [
        Message::known(
            Opcode::HealthImpact,
            [
                0, 0, 5, 235, 0, 0, 5, 242, 193, 236, 236, 79, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        Message::known(
            Opcode::ModifyActorResource,
            [0, 0, 5, 235, 64, 112, 0, 0, 0, 0, 1, 0, 0, 0],
        ),
    ];
    for m in &combat {
        observe_health(&mut hp, m);
    }
    mirror.observe_flush(&combat, 2);
    let expected = 955.0 + f32::from_bits(0xc1ec_ec4f) + 3.75;
    assert_eq!(hp[&1515].hp, expected);
    assert_eq!(mirror.get(16).unwrap().last_known_hp, expected);
}

#[derive(Serialize)]
struct HeroHealthWitness {
    actor: u32,
    team: u8,
    visible: bool,
    hp: f32,
    max_hp: f32,
    position: [f32; 2],
    walking_toward: Option<[f32; 2]>,
}

#[derive(Serialize)]
struct HealthWitness {
    tick: u64,
    actors: Vec<HeroHealthWitness>,
}

fn health_witness(room: &crate::Room) -> HealthWitness {
    let viewer_team = room.world.entities[0].team;
    let actors = room
        .world
        .entities
        .iter_views()
        .enumerate()
        .filter(|(_, actor)| actor.kind == Kind::Hero)
        .map(|(index, actor)| HeroHealthWitness {
            actor: u32::from(crate::replication::messages::wire_id(actor.id)),
            team: actor.team + 1,
            visible: actor.hp() > 0.0 && room.world.visible_index(viewer_team, index),
            hp: actor.hp(),
            max_hp: actor.max_hp(),
            position: [actor.position().x, actor.position().y],
            walking_toward: room
                .world
                .entities
                .movement_step(index, room.world.tick)
                .map(|(point, _)| [point.x, point.y]),
        })
        .collect();
    HealthWitness {
        tick: room.world.tick,
        actors,
    }
}

#[derive(Default, Debug, PartialEq, Eq, Serialize)]
struct SlotCoverage {
    attempts: u64,
    accepted: u64,
    rejected: u64,
    executed: u64,
    releases_with_active_cooldown: u64,
    typed_effects: u64,
    effect: Option<&'static str>,
    gap: Option<&'static str>,
}

#[derive(Debug, PartialEq, Serialize)]
struct HeroCoverage {
    hero: &'static str,
    template: u16,
    wire_actor: u32,
    special: hero_events::HeroEvidence,
    seat: u8,
    team: u8,
    initial_hp: f32,
    initial_energy: f32,
    initial_gold: u32,
    abilities: [SlotCoverage; 3],
    attacks: u64,
}

#[derive(Debug, PartialEq, Serialize)]
struct Outcome {
    room: Uuid,
    seed_offset: u64,
    world_seed: u64,
    winner: u8,
    final_tick: u64,
    event_digest: String,
    state_digest: String,
    heroes: Vec<HeroCoverage>,
}

#[derive(Debug, PartialEq, Serialize)]
struct MatchEvidence {
    outcome: Outcome,
    replay_chunks: u64,
    replay_records: usize,
    replay_payload_digest: String,
    health_witness_sha256: String,
}

#[derive(Serialize)]
struct Campaign {
    seed: u64,
    mode: &'static str,
    difficulty: BotDifficulty,
    distinct_heroes: usize,
    expected_matches: usize,
    complete: bool,
    repeat_verified: bool,
    replay_metadata_excluded: [&'static str; 3],
    ability_order: [&'static str; 3],
    matches: Vec<MatchEvidence>,
}

#[tokio::test]
#[ignore = "explicit offline QA campaign; set HALCYON_QA_HERO_CAMPAIGN_DIR"]
async fn seeded_hero_gameplay_campaign() {
    let root = PathBuf::from(
        std::env::var_os("HALCYON_QA_HERO_CAMPAIGN_DIR").expect("fresh absolute output directory"),
    );
    assert!(root.is_absolute());
    let directory = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::DirBuilderExt;
        let mut directory = directory;
        directory.mode(0o700);
        directory
    };
    directory
        .create(&root)
        .expect("choose a fresh QA output directory");
    let seed = std::env::var("HALCYON_QA_HERO_CAMPAIGN_SEED")
        .map(|value| value.parse::<u64>().expect("decimal 64-bit seed"))
        .unwrap_or(20_261_124);
    let mut profiles: Vec<_> = playable_hero_ability_profiles().collect();
    assert_eq!(profiles.len(), 57);
    assert_eq!(
        profiles
            .iter()
            .map(|p| p.template.as_raw())
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        profiles.len()
    );
    // Deterministic seeded order changes both team assignments and room seeds.
    profiles.sort_by_key(|p| {
        let mut hash = Sha256::new();
        hash.update(seed.to_be_bytes());
        hash.update(p.hero_id.as_bytes());
        hash.finalize()
    });
    let mut campaign = Campaign {
        seed,
        mode: MODE,
        difficulty: DIFFICULTY,
        distinct_heroes: profiles.len(),
        expected_matches: profiles.len().div_ceil(6),
        complete: false,
        repeat_verified: false,
        replay_metadata_excluded: ["wall-clock started_at", "stream UUID", "VGR header"],
        ability_order: ["A", "B", "C"],
        matches: Vec::new(),
    };
    campaign.save(&root);
    for (index, chunk) in profiles.chunks(6).enumerate() {
        let roster =
            std::array::from_fn(|seat| chunk.get(seat).copied().unwrap_or(profiles[seat]).hero_id);
        let match_seed = seed.wrapping_add(index as u64);
        let first = run(root.as_path(), roster, match_seed, true).await;
        let repeat_root = tempfile::tempdir().unwrap();
        let repeat = run(repeat_root.path(), roster, match_seed, false).await;
        assert_eq!(
            first.outcome, repeat.outcome,
            "seed {seed}, match {index}, roster {roster:?}"
        );
        assert_eq!(
            first.replay_payload_digest, repeat.replay_payload_digest,
            "serialized VGR record payload diverges for {roster:?}"
        );
        assert_eq!(first.replay_chunks, repeat.replay_chunks);
        assert_eq!(first.replay_records, repeat.replay_records);
        assert_eq!(first.health_witness_sha256, repeat.health_witness_sha256);
        println!(
            "{}: {:?}, {} ticks, winner {}, {} replay records (repeat verified)",
            first.outcome.room,
            roster,
            first.outcome.final_tick,
            first.outcome.winner,
            first.replay_records
        );
        assert!(
            campaign
                .matches
                .iter()
                .all(|m| m.outcome.room != first.outcome.room)
        );
        campaign.matches.push(first);
        campaign.save(&root);
    }
    campaign.complete = true;
    campaign.repeat_verified = true;
    campaign.save(&root);
}

impl Campaign {
    fn save(&self, root: &Path) {
        serde_json::to_writer_pretty(
            std::fs::File::create(root.join("campaign.json")).unwrap(),
            self,
        )
        .unwrap();
    }
}

async fn run(
    root: &Path,
    roster: [&'static str; 6],
    seed: u64,
    export_oracle: bool,
) -> MatchEvidence {
    let (rooms, id, shared, mut rx, mut opening) =
        confirm_seeded_solo_room(MODE, Some(roster), Some(DIFFICULTY), Some(seed));
    println!("{id}: seed offset {seed}, roster {roster:?}");
    let mut oracle = if export_oracle {
        oracle::Oracle::from_env(id)
    } else {
        oracle::Oracle::disabled()
    };
    rooms.set_replay_directory(root).unwrap();
    let mut health_timeline = Vec::new();
    let mut fortified_after_tick: Vec<Vec<(u32, f32, f32)>> = Vec::new();
    let (mut outcome, batches, metadata, settlement, owner_wire) = {
        let mut room = shared.lock().unwrap();
        assert_eq!(room.world.tick, 0);
        assert!(
            room.world.blitz_state().is_some(),
            "{id}: native Blitz world"
        );
        let actors: [u32; 6] = std::array::from_fn(|seat| {
            room.world.entities[seat].bot = true;
            let actor = &room.world.entities[seat];
            let profile = halcyon_data::hero_ability_profile_by_id(roster[seat]).unwrap();
            assert_eq!(actor.type_id, profile.template.as_raw());
            assert_eq!(actor.kind, Kind::Hero);
            actor.id
        });
        assert_eq!(
            actors
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            6
        );
        let mut diagnostics = BotDiagnostics::new(&room.world);
        let mut coverage = roster
            .into_iter()
            .enumerate()
            .map(|(seat, hero)| HeroCoverage {
                hero,
                template: room.world.entities[seat].type_id,
                wire_actor: u32::from(wire_id(actors[seat])),
                special: Default::default(),
                seat: seat as u8,
                team: room.world.entities[seat].team,
                initial_hp: room.world.entities.hp(seat),
                initial_energy: room.world.entities.energy(seat),
                initial_gold: room.world.entities.view(seat).gold(),
                abilities: Default::default(),
                attacks: 0,
            })
            .collect::<Vec<_>>();
        let mut digest = Sha256::new();
        let mut effects = hero_events::SimulationWitness::default();
        let mut replay_health = crate::transport::recording::health::ReplayHealth::default();
        let mut locomotion = crate::transport::recording::locomotion::ReplayLocomotion::default();
        replay_health.append(&room, 0, &mut opening, true);
        health_timeline.push(health_witness(&room));
        oracle.observe(0, &opening);
        oracle.sample(&room.world);
        let mut batches = vec![(0, opening, Some(keyframe::Snapshot::capture(&room, 0, 0)))];
        while room.world.winner.is_none() && room.world.tick < MAX_TICKS {
            let tick = room.world.tick + 1;
            let snapshot = tick
                .is_multiple_of(CHUNK_TICKS)
                .then(|| keyframe::Snapshot::capture(&room, 0, tick));
            let events = room.tick_with_bot_diagnostics(&mut diagnostics);
            assert_eq!(room.world.tick, tick, "{id}: Room must advance one tick");
            digest.update(tick.to_be_bytes());
            serde_json::to_writer(&mut digest, &events).unwrap();
            for event in events {
                effects.observe(&mut coverage, &actors, &event, tick);
                observe(&event, &actors, &mut coverage, &room.world, id);
            }
            effects.observe_children(&mut coverage, &actors, &room.world);
            for (seat, actor) in actors.iter().enumerate() {
                let view = room.world.entities.view(seat);
                assert_eq!(room.world.entities[seat].id, *actor);
                let (hp, energy) = (view.hp(), view.energy());
                assert!(
                    hp.is_finite() && hp >= 0.0 && view.max_hp().is_finite() && view.max_hp() > 0.0,
                    "{id} tick {tick} {} hp={hp} max={}",
                    roster[seat],
                    view.max_hp()
                );
                assert!(
                    energy.is_finite()
                        && energy >= -0.001
                        && view.max_energy().is_finite()
                        && view.max_energy() >= 0.0,
                    "{id} tick {tick} {} energy={energy} max={}",
                    roster[seat],
                    view.max_energy()
                );
            }
            let mut messages = Vec::new();
            while let Ok(delivery) = rx.try_recv() {
                messages.extend(delivery.into_records());
            }
            oracle.observe(tick, &messages);
            oracle.sample(&room.world);
            if snapshot.is_some() {
                replay_health.append(&room, 0, &mut messages, true);
                locomotion.append(&room, 0, &mut messages, true);
            }
            if tick.is_multiple_of(HEALTH_WITNESS_INTERVAL) {
                health_timeline.push(health_witness(&room));
            }
            fortified_after_tick.push(
                room.world
                    .entities
                    .iter_views()
                    .enumerate()
                    .filter(|(_, a)| a.kind == Kind::Hero)
                    .map(|(idx, a)| {
                        (
                            u32::from(crate::replication::messages::wire_id(a.id)),
                            a.max_hp(),
                            room.world.entities.shield_state(idx).fortified_health,
                        )
                    })
                    .collect(),
            );
            if snapshot.is_some() || !messages.is_empty() {
                batches.push((tick, messages, snapshot));
            }
        }
        for (row, actor) in coverage.iter_mut().zip(actors) {
            let orders = &diagnostics.heroes()[&actor];
            for (index, slot) in row.abilities.iter_mut().enumerate() {
                slot.attempts = orders.cast_attempts[index];
                slot.accepted = orders.cast_accepted[index];
                slot.rejected = slot.attempts.checked_sub(slot.accepted).unwrap();
                slot.gap = if slot.attempts == 0 {
                    Some("bot did not propose this ability in this match")
                } else if slot.accepted == 0 {
                    Some("no accepted cast order")
                } else if slot.executed == 0 {
                    Some("no authoritative cast release followed")
                } else if slot.typed_effects == 0 {
                    Some("release observed; no independently attributable typed effect measured")
                } else {
                    None
                };
            }
        }
        let participants = coverage
            .iter()
            .map(|row| {
                let index = usize::from(row.seat);
                ReplayParticipantSummary {
                    slot: row.seat,
                    team: room.world.entities[index].team,
                    hero: row.hero.into(),
                    skin: room.picks[index].skin,
                    bot: true,
                }
            })
            .collect();
        assert!(
            batches.last().is_some_and(|(tick, messages, _)| {
                *tick == room.world.tick
                    && messages.iter().any(|message| message.is(Opcode::EndMatch))
            }),
            "{id}: no native terminal delivery for {roster:?} at tick {}",
            room.world.tick
        );
        let metadata = RecordingMetadata {
            queue: room.queue.clone(),
            started_at: room.created.to_rfc3339(),
            participants,
        };
        (
            Outcome {
                room: id,
                seed_offset: seed,
                world_seed: id.as_u128() as u64,
                winner: room
                    .world
                    .winner
                    .unwrap_or_else(|| panic!("{id}: {roster:?} has no natural result at tick {}; scores {:?}; attacks {:?}; decisions {:?}", room.world.tick, room.world.team_scores(), coverage.iter().map(|row| row.attacks).collect::<Vec<_>>(), diagnostics.heroes().values().map(|row| row.decisions).collect::<Vec<_>>())),
                final_tick: room.world.tick,
                event_digest: format!("{:x}", digest.finalize()),
                state_digest: room.world.state_digest(),
                heroes: coverage,
            },
            batches,
            metadata,
            keyframe::BlitzSettlement::capture(&room, 0),
            u32::from(wire_id(actors[0])),
        )
    };
    oracle.finish();
    let (manifest, records) = record_replay(
        &rooms,
        root,
        id,
        outcome.final_tick,
        metadata,
        batches,
        settlement,
    )
    .await;
    assert_eq!(manifest.participants.len(), 6);
    assert!(
        manifest
            .participants
            .iter()
            .zip(roster)
            .all(|(participant, hero)| participant.bot && participant.hero == hero)
    );
    assert!(records.windows(2).all(|pair| pair[0].time <= pair[1].time));
    assert!(records.iter().any(|record| {
        record.message.is(Opcode::HeroSpawn)
            && HeroSpawnBody::read_unpadded_or_padded(&record.message.body)
                .is_ok_and(|body| body.actor == owner_wire)
    }));
    let owner_slot = records
        .iter()
        .filter(|record| record.message.is(Opcode::HeroSpawn))
        .find_map(|record| {
            let body = HeroSpawnBody::read_unpadded_or_padded(&record.message.body).ok()?;
            (body.actor == owner_wire).then_some(body.slot)
        })
        .unwrap();
    assert!(
        records.iter().any(|record| {
            (record.message.is(Opcode::MoveTo)
                && MoveToBody::read_exact_or_padded(&record.message.body)
                    .is_ok_and(|body| body.selector == owner_slot))
                || (record.message.is(Opcode::MoveToServerAuthoritative)
                    && ServerMoveBody::read_exact_or_padded(&record.message.body)
                        .is_ok_and(|body| body.selector == owner_slot))
        }),
        "{id}: replay has no native movement order for the walking seat-zero hero"
    );
    let terminal = records.last().expect("native VGR terminal");
    assert!(terminal.message.is(Opcode::EndMatch));
    assert_eq!(terminal.time, outcome.final_tick as f32 / TICK_HZ as f32);
    assert_eq!(
        terminal.message.body[..4],
        (u32::from(outcome.winner) + 1).to_be_bytes()
    );
    let last = manifest.chunks.last().unwrap();
    verify_blitz_terminal_chunk(&rooms.read_replay_chunk(id, last.index).unwrap());
    let mut stream = records.iter().peekable();
    let mut replay_hp: BTreeMap<u32, ProjectedHealth> = BTreeMap::new();
    let mut synced_fortified_tick: u64 = 0;
    let health_path = root.join(id.to_string()).join("health-witness.jsonl");
    let mut health_file = BufWriter::new(std::fs::File::create(&health_path).unwrap());
    for sample in &health_timeline {
        while let Some(frame) =
            stream.next_if(|row| (row.time * TICK_HZ as f32).round() as u64 <= sample.tick)
        {
            let frame_tick = (frame.time * TICK_HZ as f32).round() as u64;
            while synced_fortified_tick + 1 < frame_tick {
                synced_fortified_tick += 1;
                if let Some(entries) =
                    fortified_after_tick.get(synced_fortified_tick.saturating_sub(1) as usize)
                {
                    for &(actor, max_hp, fortified) in entries {
                        if let Some(state) = replay_hp.get_mut(&actor) {
                            state.max_hp = max_hp;
                            state.shields.fortified_health =
                                state.shields.fortified_health.min(fortified);
                        }
                    }
                }
            }
            observe_health(&mut replay_hp, &frame.message);
        }
        if sample.tick < outcome.final_tick {
            for actor in sample.actors.iter().filter(|actor| actor.visible) {
                let projected = replay_hp[&actor.actor].hp;
                if sample.tick.is_multiple_of(TICK_HZ) {
                    assert!(
                        (projected - actor.hp).abs() <= 1e-3,
                        "{id} tick {} actor {} HP projection {projected} vs {}",
                        sample.tick,
                        actor.actor,
                        actor.hp
                    );
                } else {
                    assert!(
                        (projected - actor.hp).abs() < MAX_PENDING_HP,
                        "{id} tick {} actor {} HP projection {projected} vs {}",
                        sample.tick,
                        actor.actor,
                        actor.hp
                    );
                }
            }
        }
        serde_json::to_writer(&mut health_file, sample).unwrap();
        writeln!(health_file).unwrap();
    }
    health_file.flush().unwrap();
    let health_witness_sha256 =
        format!("{:x}", Sha256::digest(std::fs::read(health_path).unwrap()));
    let mut payload = ReplayWriter::new(Sha256::new());
    let mut replay = hero_events::ReplayWitness::default();
    for record in &records {
        let tick = (record.time * TICK_HZ as f32).round() as u64;
        replay.observe(&mut outcome.heroes, &record.message, tick);
        payload.write_record(record.time, &record.message).unwrap();
    }
    MatchEvidence {
        outcome,
        replay_chunks: manifest.chunk_count,
        replay_records: records.len(),
        replay_payload_digest: format!("{:x}", payload.into_inner().finalize()),
        health_witness_sha256,
    }
}

fn observe(
    event: &Event,
    actors: &[u32; 6],
    coverage: &mut [HeroCoverage],
    world: &halcyon_sim::World,
    room: Uuid,
) {
    let tick = world.tick;
    use AbilitySlot::{B, C};
    let row = |source| actors.iter().position(|&id| id == source);
    let witness = match event {
        Event::Combat(CombatEvent::Cast {
            source,
            slot,
            target,
            ..
        }) => {
            match target {
                CastTarget::Entity(target) => {
                    assert_ne!(*target, 0, "{room} tick {tick}: invalid actor")
                }
                CastTarget::Point(point) => assert!(
                    point.x.is_finite() && point.y.is_finite(),
                    "{room} tick {tick}: non-finite cast point"
                ),
                CastTarget::SelfCast => {}
            }
            if let Some(index) = row(*source) {
                let coverage = &mut coverage[index].abilities[*slot as usize];
                coverage.executed += 1;
                let cooldown = world.actor_cooldowns(*source).unwrap()[*slot as usize];
                coverage.releases_with_active_cooldown += u64::from(cooldown > tick);
            }
            None
        }
        Event::Combat(CombatEvent::Attack { source, target, .. }) => {
            assert_ne!(source, target, "{room} tick {tick}: self-attack");
            if let Some(index) = row(*source) {
                coverage[index].attacks += 1;
            }
            None
        }
        Event::Combat(
            CombatEvent::Damage { amount, hp, .. } | CombatEvent::Heal { amount, hp, .. },
        ) => {
            assert!(
                amount.is_finite() && *amount >= 0.0 && hp.is_finite() && *hp >= 0.0,
                "{room} tick {tick}: {event:?}"
            );
            None
        }
        // Each Jawbreaker cast arms the first punch once. A2 and A3 are
        // subsequent basic attacks within that same window.
        Event::Combat(CombatEvent::BuffApplied { buff, .. })
            if buff.kind == SimBuffKind::TonyAChargedAttack1 && buff.source == buff.target =>
        {
            assert!(buff.remaining_seconds > 0.0);
            Some((
                buff.source,
                EntityTemplate::Tony,
                AbilitySlot::A,
                "first Jawbreaker punch armed",
            ))
        }
        Event::HeroAbility(HeroAbilityEvent::Skedaddle {
            source,
            immunity_seconds,
            speed_seconds,
            ..
        }) => {
            assert!(*immunity_seconds > 0.0 && *speed_seconds > 0.0);
            Some((
                *source,
                EntityTemplate::Gwen,
                B,
                "debuff immunity and movement speed granted",
            ))
        }
        Event::HeroAbility(HeroAbilityEvent::AmaelLunge {
            source,
            target,
            goal,
            speed,
            ..
        }) => {
            assert!(source != target && goal.x.is_finite() && goal.y.is_finite() && *speed > 0.0);
            Some((*source, EntityTemplate::Amael, C, "lunge started"))
        }
        Event::HeroAbility(HeroAbilityEvent::ChillWindsRoot {
            source,
            target,
            instance,
            ..
        }) => {
            assert!(source != target && *instance != 0);
            Some((*source, EntityTemplate::Reim, B, "Chill Winds root applied"))
        }
        Event::HeroAbility(HeroAbilityEvent::ChakramLaunch {
            source,
            id,
            origin,
            aim,
        }) => {
            assert!(
                *id != 0
                    && origin.x.is_finite()
                    && origin.y.is_finite()
                    && aim.x.is_finite()
                    && aim.y.is_finite()
            );
            Some((
                *source,
                EntityTemplate::Idris,
                B,
                "Chakram projectile launched",
            ))
        }
        Event::HeroAbility(HeroAbilityEvent::TwisterDash {
            source,
            goal,
            speed,
        }) => {
            assert!(goal.x.is_finite() && goal.y.is_finite() && *speed > 0.0);
            Some((
                *source,
                EntityTemplate::Karas,
                B,
                "Twister movement started",
            ))
        }
        Event::HeroAbility(HeroAbilityEvent::WaterwallApplied { source, target, id }) => {
            assert_ne!(*target, 0);
            assert_ne!(*id, 0);
            Some((*source, EntityTemplate::Lorelai, C, "Waterwall applied"))
        }
        _ => None,
    };
    if let Some((source, template, slot, effect)) = witness
        && let Some(index) = row(source)
    {
        assert_eq!(
            halcyon_data::hero_ability_profile_by_id(coverage[index].hero)
                .unwrap()
                .template,
            template
        );
        let slot = &mut coverage[index].abilities[slot as usize];
        slot.typed_effects += 1;
        slot.effect = Some(effect);
    }
}

#[test]
fn recorded_hp_switches_to_alt_hp_on_alpha_actor_undead_and_recovers() {
    let actor = 1500;
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, actor, 1, 9);
    (spawn.hp, spawn.max_hp, spawn.max_alt_hp) = (2687.06, 2687.06, 2600.0);
    let mut hp = BTreeMap::new();
    observe_health(&mut hp, &spawn.encode());
    assert_eq!(hp[&actor].hp, 2687.06);

    // Self-Destruct triggers ActorUndead without a preceding lethal HealthImpact.
    let undead = halcyon_protocol::ActorUndeadBody { actor }.encode_padded();
    observe_health(&mut hp, &undead);
    assert_eq!(hp[&actor].hp, 2600.0);
    assert!(hp[&actor].rebooting);

    // Primary-pool clear (-10_000) during reboot must not zero the reboot pool.
    let clear_primary = ResourceChange {
        actor,
        value: -10_000.0,
        index: ActorResource::Hp.raw(),
        set_mode: 1,
        flags: [1, 0],
    }
    .message();
    observe_health(&mut hp, &clear_primary);
    assert_eq!(hp[&actor].hp, 2600.0);

    // Reboot damage reduces the reboot bar; a level-up while rebooting grows
    // only primary max_hp without healing the reboot body.
    let hit = Message::health_impact(
        actor,
        1501,
        -150.0,
        crate::replication::impact::STANDARD_PRESENTATION,
        halcyon_protocol::HealthImpactType::Weapon.raw(),
        0,
    );
    observe_health(&mut hp, &hit);
    assert_eq!(hp[&actor].hp, 2450.0);

    let max_hp_before = hp[&actor].max_hp;
    let level_up = halcyon_protocol::LevelUpBody { actor, operand: 1 }.encode_padded();
    observe_health(&mut hp, &level_up);
    assert!(hp[&actor].rebooting);
    assert_eq!(hp[&actor].hp, 2450.0);
    assert!(hp[&actor].max_hp > max_hp_before);

    let recover = ResourceChange {
        actor,
        value: 2450.0,
        index: ActorResource::Hp.raw(),
        set_mode: 1,
        flags: [1, 0],
    }
    .message();
    observe_health(&mut hp, &recover);
    assert_eq!(hp[&actor].hp, 2450.0);
    assert!(!hp[&actor].rebooting);

    // A checkpoint HeroSpawn mid-reboot carries damaged alt_hp; ActorUndead switches to alt_hp.
    let mut checkpoint_spawn =
        HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, actor, 1, 9);
    (
        checkpoint_spawn.hp,
        checkpoint_spawn.max_hp,
        checkpoint_spawn.alt_hp,
        checkpoint_spawn.max_alt_hp,
    ) = (1413.3663, 2687.06, 1413.3663, 2600.0);
    observe_health(&mut hp, &checkpoint_spawn.encode());
    observe_health(&mut hp, &undead);
    assert!(hp[&actor].rebooting);
    assert_eq!(hp[&actor].hp, 1413.3663);

    // A checkpoint HeroSpawn before Reboot enters with full alt_hp; lethal hit + ActorUndead uses full alt_hp.
    let mut pre_reboot_spawn =
        HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, actor, 1, 9);
    (
        pre_reboot_spawn.hp,
        pre_reboot_spawn.max_hp,
        pre_reboot_spawn.alt_hp,
        pre_reboot_spawn.max_alt_hp,
    ) = (1681.2708, 2687.06, 2054.5454, 2054.5454);
    observe_health(&mut hp, &pre_reboot_spawn.encode());
    observe_health(&mut hp, &hit);
    observe_health(&mut hp, &undead);
    assert!(hp[&actor].rebooting);
    assert_eq!(hp[&actor].hp, 2054.5454);
}

#[test]
fn tony_jawbreaker_campaign_counts_the_opening_once_per_cast() {
    let world = halcyon_sim::World::new(397, 6);
    let actors = std::array::from_fn(|seat| world.entities[seat].id);
    let mut heroes = [HeroCoverage {
        hero: "Tony",
        template: EntityTemplate::Tony.as_raw(),
        wire_actor: u32::from(wire_id(actors[0])),
        seat: 0,
        team: 0,
        initial_hp: 0.,
        initial_energy: 0.,
        initial_gold: 0,
        attacks: 0,
        special: Default::default(),
        abilities: Default::default(),
    }];
    for kind in [
        SimBuffKind::TonyAChargedAttack1,
        SimBuffKind::TonyASpeedBoostAndDamage,
        SimBuffKind::TonyAChargedAttack2,
        SimBuffKind::TonyAChargedAttack3,
    ] {
        let event = Event::Combat(CombatEvent::BuffApplied {
            projectile: None,
            buff: halcyon_sim::ActiveSimBuff {
                source: actors[0],
                target: actors[0],
                kind,
                instance: 1,
                remaining_seconds: 4.,
                stacks: 1,
            },
        });
        observe(&event, &actors, &mut heroes, &world, Uuid::nil());
    }
    assert_eq!(
        heroes[0].abilities.each_ref().map(|a| a.typed_effects),
        [1, 0, 0]
    );
}
