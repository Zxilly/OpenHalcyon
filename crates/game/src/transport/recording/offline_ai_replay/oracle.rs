//! Test-only replay witness. Read the simulation before visibility filters or
//! replay corrections, using the same actor IDs and X/Z plane as the client.
use super::{TICK_HZ, wire_id};
use crate::abilities::hero_wire::resolve_sim_buff_for_actor;
use halcyon_sim::World;
use serde::Serialize;
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    num::NonZeroU64,
    path::Path,
};
use uuid::Uuid;

const DEFAULT_STRIDE: u64 = 4;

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
    fn capture(world: &World) -> Self {
        let actors = world
            .entities
            .iter_views()
            .map(|actor| {
                let position = actor.position();
                let vitals = actor.vitals();
                let progression = actor.progression();
                let shields = actor.shield_state();
                let mut buff_defs: Vec<_> = world
                    .active_actor_buffs(actor.id)
                    .into_iter()
                    .filter_map(|mut buff| resolve_sim_buff_for_actor(world, &mut buff))
                    .map(|definition| definition.as_raw())
                    .collect();
                buff_defs.sort_unstable();
                buff_defs.dedup();
                OracleActorSnapshot {
                    entity_id: u32::from(wire_id(actor.id)),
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

pub(super) struct Oracle(Option<(BufWriter<File>, NonZeroU64)>);

impl Oracle {
    pub(super) fn from_env(room: Uuid) -> Self {
        let Some(path) = std::env::var_os("HALCYON_ORACLE_STATE_JSONL").filter(|p| !p.is_empty())
        else {
            return Self(None);
        };
        let stride = std::env::var_os("HALCYON_ORACLE_STATE_STRIDE")
            .map(|s| {
                s.to_string_lossy()
                    .parse()
                    .expect("HALCYON_ORACLE_STATE_STRIDE must be a positive integer")
            })
            .unwrap_or(NonZeroU64::new(DEFAULT_STRIDE).unwrap());
        // Campaigns can keep one file per match with a {room} placeholder.
        let path = path.to_string_lossy().replace("{room}", &room.to_string());
        if let Some(parent) = Path::new(&path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).expect("create oracle state directory");
        }
        let file =
            File::create(&path).unwrap_or_else(|e| panic!("create oracle state {path}: {e}"));
        Self(Some((BufWriter::new(file), stride)))
    }

    pub(super) fn sample(&mut self, world: &World) {
        if let Some((out, stride)) = &mut self.0
            && world.tick.is_multiple_of(stride.get())
        {
            OracleSnapshot::capture(world)
                .write_line(out)
                .expect("write oracle state");
        }
    }

    pub(super) fn finish(self) {
        if let Some((mut out, _)) = self.0 {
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
    let mut oracle = Oracle(Some((
        BufWriter::new(file.reopen().unwrap()),
        NonZeroU64::new(DEFAULT_STRIDE).unwrap(),
    )));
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
