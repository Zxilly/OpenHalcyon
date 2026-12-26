//! Test-only replay witness. Read the simulation before visibility filters or
//! replay corrections, using the same actor IDs and X/Z plane as the client.
//! When wire batches are observed via [`Oracle::observe`], `buff_defs` reflects
//! the authoritative wire-layer buff definitions visible to the client.
use super::{TICK_HZ, wire_id};
use crate::abilities::hero_wire::resolve_sim_buff_for_actor;
use crate::modes::scene::hero_passives;
use halcyon_protocol::{
    BuffChange, BuffDefinition, BuffPrefix, DeathBody, DestroyEntityBody, Fields, HeroDeathState,
    HeroSpawnBody, Message, NativeBuffFlags, Opcode,
};
use halcyon_sim::World;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::File,
    io::{self, BufWriter, Write},
    num::NonZeroU64,
    path::PathBuf,
};
use uuid::Uuid;

const DEFAULT_STRIDE: u64 = 4;
const TIMEOUT_SLACK_SECONDS: f64 = 0.1;

// Persistent wire definitions whose client controller folds/refreshes/replaces
// grants on reapplication, matching WireClientModel and WireHeroModel.
const REAPPLY_REPLACE_DEFS: [BuffDefinition; 4] = [
    BuffDefinition::InaraCSpeedBoost,
    BuffDefinition::TonyPerkBarrierControl,
    BuffDefinition::MaleneLightEmpAttack,
    BuffDefinition::MaleneDarkEmpAttack,
];
const REAPPLY_REFRESH_DEFS: [BuffDefinition; 12] = [
    BuffDefinition::AmbientGoldStacks,
    BuffDefinition::SpeedDecayingUsingBuffVar,
    BuffDefinition::AralOnSpawnPlatform,
    BuffDefinition::SpawnStageMidMatchSpeedBoost,
    BuffDefinition::SpawnStageMatchStartSpeedBoost,
    BuffDefinition::SpawnStageMatchStartShoppingDelay,
    BuffDefinition::RevealToBestowersTeam,
    BuffDefinition::IdrisABarrierLockout,
    BuffDefinition::LanceCircleStrafing,
    BuffDefinition::SkyeLockedOnSkye,
    BuffDefinition::SkyeLockedOnTarget,
    BuffDefinition::SkyeCircleStrafing,
];
const MAP_DEFS_KEPT_BY_DEATH: [BuffDefinition; 2] = [
    BuffDefinition::RiverAuraChecker,
    BuffDefinition::RiverCombatLockout,
];
const DEATH_CLEAR_INVENTORY_DEFS: [BuffDefinition; 3] = [
    BuffDefinition::ItemSprintBoots,
    BuffDefinition::ItemStormguardBanner,
    BuffDefinition::ItemStormcrown,
];

#[derive(Clone, Copy)]
struct TrackedWireBuff {
    prefix: BuffPrefix,
    /// Whether this buff was declared via `0x043F ApplyBuffExtended`.
    extended: bool,
    /// `None` means indefinite (persistent) until cancel or death.
    expires_at: Option<f64>,
    refreshed_at: Option<u64>,
    /// Current tracked stack count (`None` if unknown).
    stacks: Option<u32>,
    /// Stack cap set by `0x0442 ModifyBuffMaxStacks`.
    max_stacks: Option<u16>,
}

#[derive(Default)]
struct WireBuffTracker {
    alive: BTreeMap<u32, bool>,
    buffs: BTreeMap<u32, Vec<TrackedWireBuff>>,
    wire_buffs: crate::replication::wire_buffs::SharedWireBuffInstances,
}

fn wire_seconds(tick: u64) -> f64 {
    f64::from(tick as f32 / TICK_HZ as f32)
}

fn buff_client_expires_on_timeout(definition: u16) -> bool {
    if definition == BuffDefinition::Withdraw.as_raw() {
        return false;
    }
    NativeBuffFlags::from_raw(definition).is_none_or(NativeBuffFlags::client_expires_on_timeout)
}

fn buff_native_survives_death(definition: u16) -> bool {
    NativeBuffFlags::from_raw(definition).is_none_or(NativeBuffFlags::survives_death)
}

fn buff_ends_on_zero_stacks(definition: u16) -> bool {
    NativeBuffFlags::from_raw(definition).is_some_and(NativeBuffFlags::ends_on_zero_stacks)
}

fn is_in_defs(definition: u16, defs: &[BuffDefinition]) -> bool {
    defs.iter().any(|def| def.as_raw() == definition)
}

fn is_caine_ammo_def(definition: u16) -> bool {
    matches!(
        BuffDefinition::from_raw(definition),
        Some(BuffDefinition::CaineAmmoPerk | BuffDefinition::CaineAmmoPerkTalent)
    )
}

impl WireBuffTracker {
    fn observe(&mut self, tick: u64, messages: &[Message]) {
        self.wire_buffs.set_tick(tick);
        let reserved = self.wire_buffs.reserve(messages);
        let rewritten = reserved.rewritten(messages).ok();
        let messages = rewritten.as_deref().unwrap_or(messages);
        let now = wire_seconds(tick);
        for message in messages {
            match message.known_opcode() {
                Some(Opcode::HeroSpawn) => {
                    if let Ok(spawn) = HeroSpawnBody::read_unpadded_or_padded(&message.body) {
                        self.alive
                            .insert(spawn.actor, spawn.death_state == HeroDeathState::Alive);
                    }
                }
                Some(Opcode::ActorRespawn) => {
                    if let Ok(respawn) =
                        halcyon_protocol::ActorRespawnBody::read_body(&message.body)
                    {
                        self.alive.insert(respawn.actor, true);
                    }
                }
                Some(Opcode::DestroyEntity) => {
                    if let Ok(body) = DestroyEntityBody::read_body(&message.body) {
                        self.alive.remove(&body.actor);
                        self.buffs.remove(&body.actor);
                    }
                }
                Some(Opcode::ActorDeath) => {
                    if let Ok(death) = DeathBody::read_body(&message.body) {
                        let was_alive = self.alive.get(&death.victim).copied().unwrap_or(true);
                        if !was_alive {
                            continue;
                        }
                        self.alive.insert(death.victim, false);
                        if let Some(entries) = self.buffs.get_mut(&death.victim) {
                            entries.retain(|buff| Self::survives_death(death.victim, *buff));
                        }
                    }
                }
                Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended) => {
                    if let Ok(Fields::BuffApplication(app)) = message.fields() {
                        self.apply_buff(now, app);
                    }
                }
                Some(Opcode::ModifyBuffDuration) => {
                    if let Some(mutation) = message.buff_mutation()
                        && let BuffChange::Duration(duration) = mutation.change
                        && let Some(entries) = self.buffs.get_mut(&mutation.target)
                        && let Some(buff) = entries
                            .iter_mut()
                            .find(|b| b.prefix.instance == mutation.instance)
                    {
                        if duration.is_finite() && duration >= 0.0 {
                            buff.expires_at = Some(now + f64::from(duration));
                            buff.refreshed_at = Some(tick);
                        } else {
                            buff.expires_at = None;
                            buff.refreshed_at = None;
                        }
                    }
                }
                Some(Opcode::CancelBuff) => {
                    if let Some(mutation) = message.buff_mutation() {
                        let is_dead = !self.alive.get(&mutation.target).copied().unwrap_or(true);
                        if let Some(entries) = self.buffs.get_mut(&mutation.target) {
                            let dropped_lock_source = is_dead
                                .then(|| {
                                    entries
                                        .iter()
                                        .find(|b| {
                                            b.expires_at.is_none()
                                                && b.prefix.instance == mutation.instance
                                                && b.prefix.definition
                                                    == BuffDefinition::SkyeHardLockIndicator
                                                        .as_raw()
                                        })
                                        .map(|b| b.prefix.source)
                                })
                                .flatten();
                            entries.retain(|b| {
                                b.prefix.instance != mutation.instance
                                    && !(b.expires_at.is_none()
                                        && dropped_lock_source == Some(b.prefix.source)
                                        && b.prefix.definition
                                            == BuffDefinition::SkyeLockedOnTarget.as_raw())
                            });
                        }
                    }
                }
                Some(Opcode::TimeoutBuff) => {
                    if let Some(mutation) = message.buff_mutation()
                        && let Some(entries) = self.buffs.get_mut(&mutation.target)
                    {
                        let keep = entries
                            .iter()
                            .find(|b| b.prefix.instance == mutation.instance)
                            .is_some_and(|buff| {
                                (buff.refreshed_at.is_some()
                                    && buff
                                        .expires_at
                                        .is_some_and(|end| end > now + TIMEOUT_SLACK_SECONDS))
                                    || !buff_client_expires_on_timeout(buff.prefix.definition)
                            });
                        if !keep {
                            entries.retain(|b| b.prefix.instance != mutation.instance);
                        }
                    }
                }
                Some(Opcode::ModifyBuffStack) => {
                    if let Some(stack) = message.buff_stack()
                        && let Some(entries) = self.buffs.get_mut(&stack.target)
                        && let Some(idx) = entries
                            .iter()
                            .position(|b| b.prefix.instance == stack.instance)
                    {
                        let clamped = entries[idx]
                            .max_stacks
                            .map_or(stack.count, |limit| stack.count.min(u32::from(limit)));
                        entries[idx].stacks = Some(clamped);
                        if clamped == 0 && buff_ends_on_zero_stacks(entries[idx].prefix.definition)
                        {
                            entries.remove(idx);
                        }
                    }
                }
                Some(Opcode::ModifyBuffMaxStacks) => {
                    if let Ok(body) =
                        halcyon_protocol::ModifyBuffMaxStacksBody::read_body(&message.body)
                        && let Some(entries) = self.buffs.get_mut(&body.target)
                        && let Some(idx) = entries
                            .iter()
                            .position(|b| b.prefix.instance == body.instance)
                    {
                        let limit = (body.max_stacks & 0xFFFF) as u16;
                        let had_nonzero = entries[idx].stacks.is_some_and(|c| c > 0);
                        entries[idx].max_stacks = Some(limit);
                        if let Some(count) = entries[idx].stacks {
                            entries[idx].stacks = Some(count.min(u32::from(limit)));
                        }
                        if limit == 0
                            && had_nonzero
                            && buff_ends_on_zero_stacks(entries[idx].prefix.definition)
                        {
                            entries.remove(idx);
                        }
                    }
                }
                Some(Opcode::DecrementBuffStack) => {
                    if let Ok(body) =
                        halcyon_protocol::DecrementBuffStackBody::read_body(&message.body)
                        && let Some(entries) = self.buffs.get_mut(&body.target)
                        && let Some(idx) = entries
                            .iter()
                            .position(|b| b.prefix.instance == body.instance)
                        && let Some(before) = entries[idx].stacks
                    {
                        let next = before.saturating_sub(body.count);
                        let clamped = entries[idx]
                            .max_stacks
                            .map_or(next, |limit| next.min(u32::from(limit)));
                        entries[idx].stacks = Some(clamped);
                        if clamped == 0 && buff_ends_on_zero_stacks(entries[idx].prefix.definition)
                        {
                            entries.remove(idx);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn apply_buff(&mut self, now: f64, app: halcyon_protocol::BuffApplication<'_>) {
        let prefix = app.prefix;
        let extended = app.extras.is_some();
        let initial_stacks = Some(app.extras.map_or(1, |extras| u32::from(extras.stacks)));
        let duration = prefix.duration();
        let entries = self.buffs.entry(prefix.target).or_default();
        if duration.is_finite() && duration >= 0.0 {
            entries.retain(|b| {
                b.prefix.instance != prefix.instance
                    && b.expires_at.is_none_or(|end| {
                        end > now || b.prefix.definition == BuffDefinition::Withdraw.as_raw()
                    })
            });
            entries.push(TrackedWireBuff {
                prefix,
                extended,
                expires_at: Some(now + f64::from(duration)),
                refreshed_at: None,
                stacks: initial_stacks,
                max_stacks: None,
            });
            return;
        }
        if entries
            .iter()
            .any(|b| b.expires_at.is_none() && b.prefix.instance == prefix.instance)
        {
            return;
        }
        let has_own = entries.iter().any(|b| {
            b.expires_at.is_none()
                && b.prefix.definition == prefix.definition
                && b.prefix.source == prefix.source
        });
        if prefix.source == prefix.target {
            if hero_passives::increment_capacity(&app).is_some() {
                return;
            }
            if prefix.definition == BuffDefinition::BaronPerkAAlternateTubes.as_raw()
                && (has_own || app.extras.is_none())
            {
                return;
            }
            if is_caine_ammo_def(prefix.definition) && has_own {
                return;
            }
        }
        if is_in_defs(prefix.definition, &REAPPLY_REFRESH_DEFS) && has_own {
            return;
        }
        if is_in_defs(prefix.definition, &REAPPLY_REPLACE_DEFS) {
            entries.retain(|b| {
                !(b.expires_at.is_none()
                    && b.prefix.definition == prefix.definition
                    && b.prefix.source == prefix.source)
            });
        }
        entries.push(TrackedWireBuff {
            prefix,
            extended,
            expires_at: None,
            refreshed_at: None,
            stacks: initial_stacks,
            max_stacks: None,
        });
    }

    fn survives_death(actor: u32, buff: TrackedWireBuff) -> bool {
        let def = buff.prefix.definition;
        if buff.expires_at.is_some() {
            return buff_native_survives_death(def)
                || is_in_defs(def, &MAP_DEFS_KEPT_BY_DEATH)
                || (buff.prefix.source == actor && def == BuffDefinition::RebootCooldown.as_raw());
        }
        if is_in_defs(def, &DEATH_CLEAR_INVENTORY_DEFS) {
            return false;
        }
        if buff_native_survives_death(def) || is_in_defs(def, &MAP_DEFS_KEPT_BY_DEATH) {
            return true;
        }
        // Self-applied persistent buffs with native f2c=0:
        // Extended hero passive declarations (`0x043F`) and permanent controllers
        // with native f24=0 (`!client_expires_on_timeout`, e.g. hero passives,
        // equipment controllers, meters, forms) survive death in retail checkpoints;
        // compact self-applied combat stances with f24=1 & f2c=0 clear on death
        // directly from `NATIVE_BUFF_FLAGS` without a hardcoded stance whitelist.
        buff.prefix.source == actor && (buff.extended || !buff_client_expires_on_timeout(def))
    }

    fn active_defs(&self, actor: u32, tick: u64) -> Vec<u16> {
        let now = wire_seconds(tick);
        let Some(entries) = self.buffs.get(&actor) else {
            return Vec::new();
        };
        let defs: BTreeSet<u16> = entries
            .iter()
            .filter(|buff| {
                buff.expires_at.is_none_or(|end| {
                    end > now || buff.prefix.definition == BuffDefinition::Withdraw.as_raw()
                })
            })
            .map(|buff| buff.prefix.definition)
            .collect();
        defs.into_iter().collect()
    }
}

#[derive(Serialize)]
struct OracleSnapshot {
    tick: u64,
    time_s: f64,
    actors: Vec<OracleActorSnapshot>,
}

#[derive(Serialize)]
struct OracleActorSnapshot {
    entity_id: u32,
    template_id: u32,
    x: f32,
    z: f32,
    hp: f32,
    max_hp: f32,
    energy: f32,
    max_energy: f32,
    barrier: f32,
    fortified: f32,
    level: u8,
    gold: i32,
    alive: bool,
    buff_defs: Vec<u16>,
}

impl OracleSnapshot {
    fn capture(world: &World, wire_buffs: Option<&WireBuffTracker>) -> Self {
        let actors = world
            .entities
            .iter_views()
            .map(|actor| {
                let position = actor.position();
                let vitals = actor.vitals();
                let progression = actor.progression();
                let shields = actor.shield_state();
                let entity_id = u32::from(wire_id(actor.id));
                let buff_defs = match wire_buffs {
                    Some(tracker) => tracker.active_defs(entity_id, world.tick),
                    None => {
                        let mut defs: Vec<_> = world
                            .active_actor_buffs(actor.id)
                            .into_iter()
                            .filter_map(|mut buff| resolve_sim_buff_for_actor(world, &mut buff))
                            .map(|definition| definition.as_raw())
                            .collect();
                        defs.sort_unstable();
                        defs.dedup();
                        defs
                    }
                };
                OracleActorSnapshot {
                    entity_id,
                    template_id: u32::from(actor.type_id),
                    x: position.x,
                    z: position.y,
                    hp: vitals.hp,
                    max_hp: vitals.max_hp,
                    energy: vitals.energy,
                    max_energy: vitals.max_energy,
                    barrier: shields.barrier,
                    fortified: shields.fortified_health,
                    level: progression.level,
                    gold: progression
                        .gold
                        .try_into()
                        .expect("oracle gold exceeds i32"),
                    alive: actor.lifecycle().alive,
                    buff_defs,
                }
            })
            .collect();
        Self {
            tick: world.tick,
            time_s: world.tick as f64 / TICK_HZ as f64,
            actors,
        }
    }

    fn write_line(&self, out: &mut impl Write) -> io::Result<()> {
        serde_json::to_writer(&mut *out, self)?;
        out.write_all(b"\n")
    }
}

pub(super) struct Oracle {
    output: Option<(BufWriter<File>, NonZeroU64)>,
    wire_buffs: WireBuffTracker,
    observed_wire: bool,
}

fn resolve_oracle_path(
    jsonl_env: Option<&OsStr>,
    dir_env: Option<&OsStr>,
    room: Uuid,
) -> Option<PathBuf> {
    if let Some(path) = jsonl_env.filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(
            path.to_string_lossy().replace("{room}", &room.to_string()),
        ));
    }
    dir_env
        .filter(|p| !p.is_empty())
        .map(|dir| PathBuf::from(dir).join(format!("{room}.jsonl")))
}

impl Oracle {
    pub(super) fn disabled() -> Self {
        Self {
            output: None,
            wire_buffs: WireBuffTracker::default(),
            observed_wire: false,
        }
    }

    pub(super) fn from_env(room: Uuid) -> Self {
        let Some(path) = resolve_oracle_path(
            std::env::var_os("HALCYON_ORACLE_STATE_JSONL").as_deref(),
            std::env::var_os("HALCYON_ORACLE_STATE_DIR").as_deref(),
            room,
        ) else {
            return Self::disabled();
        };
        let stride = std::env::var_os("HALCYON_ORACLE_STATE_STRIDE")
            .map(|s| {
                s.to_string_lossy()
                    .parse()
                    .expect("HALCYON_ORACLE_STATE_STRIDE must be a positive integer")
            })
            .unwrap_or(NonZeroU64::new(DEFAULT_STRIDE).unwrap());
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).expect("create oracle state directory");
        }
        let file = File::create(&path)
            .unwrap_or_else(|e| panic!("create oracle state {}: {e}", path.display()));
        Self {
            output: Some((BufWriter::new(file), stride)),
            wire_buffs: WireBuffTracker::default(),
            observed_wire: false,
        }
    }

    pub(super) fn observe(&mut self, tick: u64, messages: &[Message]) {
        if self.output.is_none() {
            return;
        }
        self.observed_wire = true;
        self.wire_buffs.observe(tick, messages);
    }

    pub(super) fn sample(&mut self, world: &World) {
        if let Some((out, stride)) = &mut self.output
            && world.tick.is_multiple_of(stride.get())
        {
            let tracker = self.observed_wire.then_some(&self.wire_buffs);
            OracleSnapshot::capture(world, tracker)
                .write_line(out)
                .expect("write oracle state");
        }
    }

    pub(super) fn finish(self) {
        if let Some((mut out, _)) = self.output {
            out.flush().expect("flush oracle state");
        }
    }
}

#[test]
fn oracle_actor_jsonl_matches_python_fixture() {
    let snapshot = OracleSnapshot {
        tick: 4,
        time_s: 0.2,
        actors: vec![OracleActorSnapshot {
            entity_id: 1500,
            template_id: 244,
            x: 10.,
            z: 20.,
            hp: 800.,
            max_hp: 1000.,
            energy: 300.,
            max_energy: 400.,
            barrier: 10.,
            fortified: 15.,
            level: 1,
            gold: 555,
            alive: true,
            buff_defs: vec![174, 60000],
        }],
    };
    let mut line = Vec::new();
    snapshot.write_line(&mut line).unwrap();
    let fixture = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/fixtures/oracle_state.jsonl"
    ));
    assert_eq!(
        String::from_utf8(line).unwrap(),
        fixture.replace("\r\n", "\n")
    );
}

#[test]
fn oracle_samples_opening_and_completed_ticks_at_stride() {
    let mut world = World::new(1, 1);
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut oracle = Oracle {
        output: Some((
            BufWriter::new(file.reopen().unwrap()),
            NonZeroU64::new(DEFAULT_STRIDE).unwrap(),
        )),
        wire_buffs: WireBuffTracker::default(),
        observed_wire: false,
    };
    for tick in 0..=DEFAULT_STRIDE {
        world.tick = tick;
        oracle.sample(&world);
    }
    oracle.finish();
    let text = std::fs::read_to_string(file.path()).unwrap();
    let rows: Vec<serde_json::Value> = text
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["tick"], 0);
    assert_eq!(rows[1]["tick"], DEFAULT_STRIDE);
    assert_eq!(rows[1]["time_s"], DEFAULT_STRIDE as f64 / TICK_HZ as f64);
    let first = world.entities.view(0);
    let actor = &rows[1]["actors"][0];
    assert_eq!(actor["entity_id"], 1500);
    assert_eq!(actor["template_id"], first.type_id);
    assert_eq!(actor["z"].as_f64().unwrap() as f32, first.position().y);
    assert_eq!(actor["hp"].as_f64().unwrap() as f32, first.hp());
}

#[test]
fn wire_buff_tracker_matches_client_timeout_cancel_and_death_rules() {
    use halcyon_protocol::{BuffApplication, BuffMutation};

    const HERO: u32 = 1500;
    const ENEMY: u32 = 1501;
    let grant = |instance, def: BuffDefinition, duration: f32, source: u32| {
        let mut prefix = BuffPrefix {
            target: HERO,
            source,
            duration_bits: 0,
            instance,
            definition: def.as_raw(),
        };
        prefix.set_duration(duration);
        BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let mutate = |instance, change| {
        BuffMutation {
            target: HERO,
            instance,
            change,
            padding: &[],
        }
        .to_message()
        .unwrap()
    };

    let mut tracker = WireBuffTracker::default();
    tracker.observe(
        0,
        &[
            grant(1, BuffDefinition::BlitzRegeneration, -1.0, HERO),
            grant(2, BuffDefinition::Withdraw, 2.0, HERO),
            grant(3, BuffDefinition::Stunned, 2.0, ENEMY),
            grant(4, BuffDefinition::Revealed, 5.0, ENEMY),
        ],
    );
    assert_eq!(
        tracker.active_defs(HERO, 0),
        vec![
            BuffDefinition::Stunned.as_raw(),
            BuffDefinition::Withdraw.as_raw(),
            BuffDefinition::Revealed.as_raw(),
            BuffDefinition::BlitzRegeneration.as_raw(),
        ]
    );
    // Timeout spares Withdraw (bit 9) while dropping Stunned (f24=1).
    tracker.observe(
        40,
        &[
            mutate(2, BuffChange::Timeout),
            mutate(3, BuffChange::Timeout),
        ],
    );
    assert_eq!(
        tracker.active_defs(HERO, 40),
        vec![
            BuffDefinition::Withdraw.as_raw(),
            BuffDefinition::Revealed.as_raw(),
            BuffDefinition::BlitzRegeneration.as_raw(),
        ]
    );
    // Explicit Cancel removes Withdraw.
    tracker.observe(41, &[mutate(2, BuffChange::Cancel)]);
    assert_eq!(
        tracker.active_defs(HERO, 41),
        vec![
            BuffDefinition::Revealed.as_raw(),
            BuffDefinition::BlitzRegeneration.as_raw(),
        ]
    );
    // Death keeps self persistent controller (BlitzRegeneration) and f2c=1 timed Revealed,
    // while clearing f2c=0 timed Stunned.
    tracker.observe(
        50,
        &[
            grant(5, BuffDefinition::Stunned, 5.0, HERO),
            Message::actor_death(HERO, ENEMY),
        ],
    );
    assert_eq!(
        tracker.active_defs(HERO, 50),
        vec![
            BuffDefinition::Revealed.as_raw(),
            BuffDefinition::BlitzRegeneration.as_raw(),
        ]
    );
}

#[test]
fn wire_buff_tracker_uses_native_flags_table_and_clears_self_stances_on_death() {
    use halcyon_protocol::{BuffApplication, BuffExtras};

    const HERO: u32 = 1500;
    const ENEMY: u32 = 1501;
    let grant = |instance, def: BuffDefinition, duration: f32, extras: Option<BuffExtras>| {
        let mut prefix = BuffPrefix {
            target: HERO,
            source: HERO,
            duration_bits: 0,
            instance,
            definition: def.as_raw(),
        };
        prefix.set_duration(duration);
        BuffApplication {
            prefix,
            extras,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let ext = Some(BuffExtras {
        stacks: 1,
        words: [0; 4],
    });

    let mut tracker = WireBuffTracker::default();
    tracker.observe(
        0,
        &[
            grant(1, BuffDefinition::BlitzRegeneration, -1.0, None),
            grant(2, BuffDefinition::IdrisPostAbilityBonuses, 1.2, None),
            grant(3, BuffDefinition::AmaelACharged, -1.0, None),
            grant(4, BuffDefinition::AmaelPowerReady, -1.0, None),
            grant(5, BuffDefinition::ViolaHarmonyNotes, -1.0, None),
            grant(6, BuffDefinition::ViolaDiscordNotes, -1.0, None),
            grant(7, BuffDefinition::ViolaGrantDissonanza, -1.0, None),
            grant(8, BuffDefinition::ViolaMusicNotePlacement1, -1.0, ext),
            grant(9, BuffDefinition::YlvaACharged, -1.0, None),
            grant(10, BuffDefinition::LanceGuardOverdrive, -1.0, None),
            grant(11, BuffDefinition::IshtarOnDeath, -1.0, ext),
            grant(12, BuffDefinition::GlaiveAbilityPerkBloodsong, -1.0, None),
        ],
    );
    for def in [
        BuffDefinition::ViolaHarmonyNotes,
        BuffDefinition::ViolaDiscordNotes,
        BuffDefinition::ViolaGrantTempesta,
        BuffDefinition::ViolaGrantBallata,
        BuffDefinition::ViolaGrantDissonanza,
        BuffDefinition::ViolaGrantLullaby,
        BuffDefinition::AmaelACharged,
        BuffDefinition::AmaelPowerReady,
        BuffDefinition::YlvaACharged,
        BuffDefinition::LanceGuardOverdrive,
    ] {
        assert!(
            !buff_native_survives_death(def.as_raw())
                && buff_client_expires_on_timeout(def.as_raw()),
            "{def:?} must have native f2c=0 and f24=1"
        );
    }
    // Native NATIVE_BUFF_FLAGS (f2c=0 & f24=1) clears compact self-applied combat stances
    // (Amael, Viola, Ylva, Lance) and timed IdrisPostAbilityBonuses (825) on death without a
    // hardcoded stance whitelist, while f24=0 controllers (BlitzRegeneration, Bloodsong) and
    // extended hero passive declarations (ViolaMusicNotePlacement1, IshtarOnDeath) survive.
    tracker.observe(10, &[Message::actor_death(HERO, ENEMY)]);
    assert_eq!(
        tracker.active_defs(HERO, 10),
        vec![
            BuffDefinition::BlitzRegeneration.as_raw(),
            BuffDefinition::GlaiveAbilityPerkBloodsong.as_raw(),
            BuffDefinition::IshtarOnDeath.as_raw(),
            BuffDefinition::ViolaMusicNotePlacement1.as_raw(),
        ]
    );
}

#[test]
fn wire_buff_tracker_zero_stack_termination_uses_native_f2e_flag() {
    use halcyon_protocol::{
        BuffApplication, BuffExtras, BuffStack, DecrementBuffStackBody, ModifyBuffMaxStacksBody,
    };

    const HERO: u32 = 1500;
    let grant_ext = |instance, def: BuffDefinition, stacks: u16| {
        let mut prefix = BuffPrefix {
            target: HERO,
            source: HERO,
            duration_bits: 0,
            instance,
            definition: def.as_raw(),
        };
        prefix.set_duration(-1.0);
        BuffApplication {
            prefix,
            extras: Some(BuffExtras {
                stacks,
                words: [0; 4],
            }),
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let set_stack = |instance, count| {
        BuffStack {
            target: HERO,
            instance,
            count,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let set_max = |instance, max_stacks| {
        ModifyBuffMaxStacksBody {
            target: HERO,
            instance,
            max_stacks,
        }
        .encode()
    };
    let dec_stack = |instance, count| {
        DecrementBuffStackBody {
            target: HERO,
            instance,
            count,
        }
        .encode()
    };

    let mut tracker = WireBuffTracker::default();
    tracker.observe(
        0,
        &[
            // f2e=1 definitions: end when stacks reach 0 via 0x0443, 0x0442, or 0x0447.
            grant_ext(1, BuffDefinition::CaineAmmoPerk, 4),
            grant_ext(2, BuffDefinition::SkyeLockedOnTarget, 2),
            grant_ext(3, BuffDefinition::Stunned, 3),
            // f2e=0 definitions: persist at 0 stacks.
            grant_ext(4, BuffDefinition::AmaelEmpowerMeter, 4),
            grant_ext(5, BuffDefinition::BaptistePerkSoulStacks, 4),
            grant_ext(6, BuffDefinition::SawHeroicPerkSpinUp, 4),
        ],
    );
    tracker.observe(
        1,
        &[
            set_stack(1, 0),
            set_max(2, 0),
            dec_stack(3, 3),
            set_stack(4, 0),
            set_max(5, 0),
            dec_stack(6, 4),
        ],
    );
    assert_eq!(
        tracker.active_defs(HERO, 1),
        vec![
            BuffDefinition::SawHeroicPerkSpinUp.as_raw(),
            BuffDefinition::BaptistePerkSoulStacks.as_raw(),
            BuffDefinition::AmaelEmpowerMeter.as_raw(),
        ]
    );
}

#[test]
fn wire_buff_tracker_preserves_river_aura_checker_on_raw_instance_collision() {
    use halcyon_protocol::BuffApplication;

    const HERO: u32 = 1500;
    const ENEMY: u32 = 1501;
    const COLLIDING_RAW: u32 = 6541;
    let grant = |target, source, instance, def: BuffDefinition, duration: f32| {
        let mut prefix = BuffPrefix {
            target,
            source,
            duration_bits: 0,
            instance,
            definition: def.as_raw(),
        };
        prefix.set_duration(duration);
        BuffApplication {
            prefix,
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };

    let mut tracker = WireBuffTracker::default();
    tracker.observe(
        1,
        &[grant(
            HERO,
            u32::MAX,
            COLLIDING_RAW,
            BuffDefinition::RiverAuraChecker,
            -1.0,
        )],
    );
    assert_eq!(
        tracker.active_defs(HERO, 1),
        vec![BuffDefinition::RiverAuraChecker.as_raw()]
    );

    // A colliding timed buff with the same raw instance ID is remapped onto a
    // fresh wire handle by SharedWireBuffInstances, preserving RiverAuraChecker (186).
    tracker.observe(
        7800,
        &[grant(
            HERO,
            ENEMY,
            COLLIDING_RAW,
            BuffDefinition::Stunned,
            0.2,
        )],
    );
    assert_eq!(
        tracker.active_defs(HERO, 7800),
        vec![
            BuffDefinition::Stunned.as_raw(),
            BuffDefinition::RiverAuraChecker.as_raw(),
        ]
    );
    assert_eq!(
        tracker.active_defs(HERO, 7810),
        vec![BuffDefinition::RiverAuraChecker.as_raw()]
    );
}

#[test]
fn resolve_oracle_path_supports_explicit_file_and_per_match_directory() {
    let room = Uuid::from_u128(0xff8a_37e1_0000_0000_0000_0000_ff8a_37e1);
    assert_eq!(resolve_oracle_path(None, None, room), None);
    assert_eq!(
        resolve_oracle_path(Some(OsStr::new("")), Some(OsStr::new("")), room),
        None
    );
    assert_eq!(
        resolve_oracle_path(None, Some(OsStr::new("oracle_dir")), room),
        Some(PathBuf::from("oracle_dir").join(format!("{room}.jsonl")))
    );
    assert_eq!(
        resolve_oracle_path(
            Some(OsStr::new("explicit/{room}.jsonl")),
            Some(OsStr::new("oracle_dir")),
            room,
        ),
        Some(PathBuf::from(format!("explicit/{room}.jsonl")))
    );
}
