//! ARAL 01. Attackable mines have their own sight and health, including
//! while the seat has no current vision of the registered caster.

use super::super::{QUEUE_DEPTH, Recorder, is_recordable_message};
use super::*;
use halcyon_data::{CombatChildTemplate, EntityTemplate};
use halcyon_protocol::{ActorResource, ResourceChange};
use tokio::sync::mpsc;

const OWNER: u32 = 1503;

fn samples() -> BTreeMap<usize, Message> {
    [
        include_str!("../../../modes/aral/fixtures/ylva_mine.tsv"),
        include_str!("../../../modes/aral/fixtures/ylva_fang.tsv"),
        include_str!("../../../modes/aral/fixtures/ylva_mine_attacks.tsv"),
    ]
    .into_iter()
    .flat_map(aral::fixtures::indexed)
    .filter(|(game, ..)| *game == 1)
    .map(|(_, packet, m)| (packet, m))
    .collect()
}

fn declaration(sample: &Message) -> EntitySpawnBody {
    let (mut body, _) = EntitySpawnBody::read_padded(&sample.body).unwrap();
    // Local child slots and the deterministic visibility requirement
    // replace the original allocator's slot and opaque initial bytes.
    body.slot = 153;
    body.visibility_required = EntitySpawnBody::VISIBILITY_ALL_REQUIRED;
    body.forward[1] = 0.;
    body
}

fn scene() -> Snapshot {
    let tick = 30 * TICK_HZ;
    let queue = KnownQueue::CasualAral.as_str();
    let mut hero = HeroSpawnBody::new(u32::from(EntityTemplate::Ylva.as_raw()), 0, OWNER, 2, 3);
    hero.death_state = HeroDeathState::Dead;
    hero.hp = 0.;
    Snapshot {
        buff_boundary: 0,
        skye_owners: Default::default(),
        tick,
        phase: TickPhase::Before,
        solo_rise: false,
        ability_timers: RiseAbilityTimers::default(),
        reboots: Vec::new(),
        settings: messages::world_settings(0, queue),
        roster: vec![],
        actors: vec![hero.encode()],
        visible: BTreeSet::new(),
        masked_blitz: Vec::new(),
        masked_units: Default::default(),
        scene: messages::scene_mode_at(queue, 1, tick),
    }
}

fn controllers(batch: &[Message]) -> Vec<BuffPrefix> {
    batch
        .iter()
        .filter_map(|m| {
            let Fields::BuffApplication(app) = m.fields().ok()? else {
                return None;
            };
            assert!(app.extras.is_none());
            Some(app.prefix)
        })
        .collect()
}

fn assert_absent(batch: &[Message]) {
    assert!(controllers(batch).is_empty());
    assert!(!batch.iter().any(|m| matches!(
        m.known_opcode(),
        Some(Opcode::EntitySpawn | Opcode::ModifyVisibility | Opcode::ModifyActorAttribute)
    )));
}

#[test]
fn only_pristine_world_allocated_mines_are_recordable() {
    let rows = samples();
    for ix in [6737, 30536] {
        let mine = declaration(&rows[&ix]);
        assert!(is_recordable_message(mine.encode()));
        let mut padded = mine.encode();
        padded.pad_transport_body();
        assert!(is_recordable_message(padded.clone()));
        *padded.body.last_mut().unwrap() = 1;
        assert!(!is_recordable_message(padded));
        for change in [
            |m: &mut EntitySpawnBody| m.actor = 2083,
            |m: &mut EntitySpawnBody| m.slot = 149,
            |m: &mut EntitySpawnBody| m.slot = 200,
            |m: &mut EntitySpawnBody| m.set_owner_actor(Some(1506)),
            |m: &mut EntitySpawnBody| m.skin ^= 1,
            |m: &mut EntitySpawnBody| m.hp = 60.,
            |m: &mut EntitySpawnBody| m.position[0] = f32::NAN,
            |m: &mut EntitySpawnBody| m.visibility_mask[0] = 15,
            |m: &mut EntitySpawnBody| {
                let other = CombatChildTemplate::ArdanArenaWarningIndicator;
                m.template = u32::from(other.as_raw());
                m.skin = other.default_skin_hash();
            },
        ] {
            let mut invalid = mine.clone();
            change(&mut invalid);
            assert!(!is_recordable_message(invalid.encode()));
        }
    }
}

#[test]
fn both_mines_keep_only_delivered_health_visibility_and_controllers_after_owner_death() {
    let rows = samples();
    for (birth, hidden, seen, armed, attack, death, removed) in [
        (6737, 6794, 7201, 7152, 6992, 7289, 7299),
        (30536, 30547, 30969, 30938, 31820, 32294, 32314),
    ] {
        let mine = declaration(&rows[&birth]);
        let mut frame = scene();
        let mut effects = Effects::default();
        let live = [
            mine.encode(),
            rows[&(birth + 1)].clone(),
            rows[&(birth + 2)].clone(),
            rows[&(birth + 3)].clone(),
        ];
        assert!(live.iter().cloned().all(is_recordable_message));
        let start = frame.tick - 2 * TICK_HZ - 1;
        effects.observe(start, &live);
        effects.observe(
            start + 1,
            &[rows[&hidden].clone(), Message::actor_death(OWNER, u32::MAX)],
        );
        let observer = Message::actor_visibility(mine.actor, 0, 1, [0, 0]);
        let drain = ResourceChange {
            actor: mine.actor,
            value: -1.,
            index: ActorResource::Hp.raw(),
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        let current = [
            rows[&armed].clone(),
            rows[&attack].clone(),
            drain,
            observer.clone(),
            rows[&seen].clone(),
        ];
        assert!(current.iter().cloned().all(is_recordable_message));
        effects.observe(frame.tick - 1, &current);
        let seek = frame.render(&effects);
        let restored = seek
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .collect::<Vec<_>>();
        assert_eq!(restored, [&mine.encode()]);
        assert_eq!(
            seek.iter()
                .filter_map(AttributeChange::read)
                .map(|hp| hp.value)
                .collect::<Vec<_>>(),
            [39.]
        );
        assert_eq!(
            seek.iter()
                .filter(|m| m.is(Opcode::ModifyVisibility))
                .collect::<Vec<_>>(),
            [&observer, &rows[&seen]]
        );
        assert_eq!(
            controllers(&seek),
            controllers(&[live[1].clone(), rows[&armed].clone()])
        );
        assert!(
            !seek
                .iter()
                .any(|m| m.is(Opcode::HealthImpact) || m.is(Opcode::ModifyActorResource))
        );
        frame.actors.clear();
        assert_absent(&frame.render(&effects));
        frame = scene();
        let mut other = Effects::default();
        other.observe(start, &live[1..]);
        other.observe(frame.tick - 1, &current);
        assert_absent(&frame.render(&other));
        other.observe(frame.tick, std::slice::from_ref(&live[0]));
        let late = frame.render(&other);
        assert!(controllers(&late).is_empty());
        assert!(
            !late
                .iter()
                .any(|m| m.is(Opcode::ModifyVisibility) || m.is(Opcode::ModifyActorAttribute))
        );
        effects.observe(frame.tick, std::slice::from_ref(&rows[&death]));
        assert_absent(&frame.render(&effects));
        effects.observe(frame.tick + 1, std::slice::from_ref(&rows[&removed]));
        assert_absent(&frame.render(&effects));
    }
}

#[test]
fn rejoin_replaces_mine_slots_and_drops_declarations_lost_while_disconnected() {
    let rows = samples();
    let frame = scene();
    let effects = SharedEffects::default();
    let fang = declaration(&rows[&4318]);
    let binding = declaration(&rows[&30536]);
    let mut live = vec![fang.encode()];
    live.extend((4319..=4321).map(|ix| rows[&ix].clone()));
    effects.lock().observe(frame.tick - 3 * TICK_HZ, &live);
    effects
        .lock()
        .observe(frame.tick - TICK_HZ, std::slice::from_ref(&rows[&4598]));
    let fuse = (8477..=8482)
        .map(|ix| rows[&ix].clone())
        .collect::<Vec<_>>();
    effects.lock().observe(frame.tick, &fuse);
    let mut expected = controllers(&[
        rows[&4319].clone(),
        rows[&8479].clone(),
        rows[&8480].clone(),
        rows[&8482].clone(),
    ]);
    expected.sort_by_key(|p| p.instance);
    assert_eq!(controllers(&frame.render(&effects.lock())), expected);
    assert_absent(&frame.render_before(&effects.lock(), &live));
    let mut replacement = vec![binding.encode()];
    replacement.extend((30537..=30539).map(|ix| rows[&ix].clone()));
    assert_absent(&frame.render_before(&effects.lock(), &replacement));
    effects.lock().observe(frame.tick, &replacement);
    assert_eq!(
        controllers(&frame.render(&effects.lock())),
        controllers(&replacement)
    );
    assert!(!effects.lock().children.contains(fang.actor));
    let rejoin = |batch: &[Message]| {
        let (tx, mut samples) = mpsc::channel(QUEUE_DEPTH);
        let mut recorder = Recorder {
            wire_buffs: Default::default(),
            solo_rise: false,
            tx,
            budget: Arc::default(),
            queued_bytes: Arc::default(),
            last_chunk: None,
            effects: effects.clone(),
            blitz: None,
        };
        let mut response = vec![frame.scene.clone(), frame.actors[0].clone()];
        response.extend_from_slice(batch);
        recorder.wire_buffs.reserve(&response);
        // The recording stores compact instances.
        let compact = recorder.wire_buffs.rewritten(&response).unwrap();
        let compact = controllers(&compact[2..]);
        recorder
            .record_scene(frame.tick, response, Some(&frame))
            .unwrap();
        let sample = samples.try_recv().unwrap();
        let mut saved = sample.checkpoint.unwrap().1;
        saved.extend(sample.records);
        assert_eq!(controllers(&saved), compact);
        saved
    };
    // No placement and no stale 1052 alongside the current 1053.
    replacement[2] = rows[&30938].clone();
    let saved = rejoin(&replacement);
    assert_eq!(
        saved.iter().filter(|m| m.is(Opcode::EntitySpawn)).count(),
        1
    );
    assert_eq!(
        controllers(&frame.render(&effects.lock())),
        controllers(&replacement)
    );
    assert_absent(&rejoin(&[]));
    assert_absent(&frame.render(&effects.lock()));
    effects.lock().observe(frame.tick, &live);
    effects.lock().observe(
        frame.tick,
        &[DestroyEntityBody { actor: fang.actor }.encode_padded()],
    );
    assert_absent(&frame.render(&effects.lock()));
}
