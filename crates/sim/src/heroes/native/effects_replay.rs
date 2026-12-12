use crate::AbilitySlot;
use crate::CastTarget;
use crate::CombatEvent;
use crate::Command;
use crate::Event;
use crate::Position;
use crate::World;
use halcyon_data::GameData;
use sha2::{Digest, Sha256};

pub(crate) fn field_replay_world(data: &GameData) -> World {
    let mut world = World::from_data(23, 6, data).unwrap();
    // These rules were added after the recorded checkpoint. Later
    // skills are outside this fixture, but the digest includes the whole book.
    let book = std::sync::Arc::make_mut(&mut world.abilities);
    book.verse = None;
    book.skedaddle = None;
    book.super_kick = None;
    book.hero_kits = None;
    world.use_six_human_roster().unwrap();
    for (seat, name) in [(0, "Lyra"), (1, "Adagio"), (2, "Lyra"), (3, "Adagio")] {
        world.select_hero(seat, name, data).unwrap();
    }
    world.use_aral_lane().unwrap();
    // This pre-migration fixture predates native tower attachment allocation.
    world.next_id = 517;
    world
}

/// Replays simultaneous casts and their overlapping field, heal and burn ticks.
#[test]
fn overlapping_bulwark_and_fire_match_baseline() {
    let data = GameData::builtin();
    let mut world = field_replay_world(data);
    for seat in 0..world.entities.len().min(6) {
        world.entities.set_position(
            seat,
            Position {
                x: seat as f32 * 0.6,
                y: 0.,
            },
        );
        let mut vitals = world.entities.vitals(seat);
        vitals.max_hp = 4000.;
        vitals.hp = 2000.;
        vitals.energy = 500.;
        world.entities.set_vitals(seat, vitals);
        let mut prog = world.entities.progression(seat);
        prog.skill_points = 3;
        prog.level = 6;
        world.entities.set_progression(seat, prog);
    }
    for actor in 1..=4 {
        let (slot, target) = if actor % 2 == 1 {
            (AbilitySlot::B, CastTarget::SelfCast)
        } else {
            (AbilitySlot::A, CastTarget::Entity(actor))
        };
        world.command(actor, Command::Learn(slot)).unwrap();
        world
            .command(actor, Command::Cast { slot, target })
            .unwrap();
    }
    let mut trace = Sha256::new();
    let mut events_only = Sha256::new();
    let mut full_events = Sha256::new();
    let mut before_release_costs = Sha256::new();
    let mut casts = 0;
    for tick in 1..=150 {
        if tick == 20 || tick == 60 {
            let y = world.entities.position(1).y;
            world.entities.set_position(
                1,
                Position {
                    x: if tick == 20 { 9. } else { 1. },
                    y,
                },
            );
        }
        let mut events = world.step();
        casts += events
            .iter()
            .filter(|event| matches!(event, Event::Combat(CombatEvent::Cast { .. })))
            .count();
        serde_json::to_writer(&mut full_events, &events).unwrap();
        // Keep checking the entire historical trace as well. Only the
        // release's optional debit was added to the serialized event.
        for event in &mut events {
            if let Event::Combat(CombatEvent::CastReleased { energy_spent, .. }) = event {
                assert!(energy_spent.take().is_some_and(|cost| cost > 0.));
            }
        }
        serde_json::to_writer(&mut before_release_costs, &events).unwrap();
        let legacy_events: Vec<&Event> = events
            .iter()
            .filter(|event| {
                !matches!(
                    event,
                    Event::Combat(
                        CombatEvent::CastStarted { .. }
                            | CombatEvent::CastReleased { .. }
                            | CombatEvent::CastCancelled { .. }
                            | CombatEvent::ForcedMove { .. }
                            | CombatEvent::ProjectileSpawned { .. }
                            | CombatEvent::BuffApplied { .. }
                            | CombatEvent::BuffUpdated { .. }
                            | CombatEvent::BuffRemoved { .. }
                    )
                )
            })
            .collect();
        serde_json::to_writer(&mut trace, &legacy_events).unwrap();
        serde_json::to_writer(&mut events_only, &legacy_events).unwrap();
        trace.update(world.state_digest().as_bytes());
    }
    assert_eq!(casts, 4);
    assert_eq!(
        format!("{:x}", events_only.finalize()),
        "8b16db2bdc718af4d67ab0260b305e765b69298c60238e56f9dfad036d0730b4"
    );
    assert_eq!(
        format!("{:x}", full_events.finalize()),
        "8dc6e6ef37b49b5dd58e1e9ef7310c1097a9869e0bef8db69939430913ce9465"
    );
    assert_eq!(
        format!("{:x}", before_release_costs.finalize()),
        "6e6654cff0286e7ad6d9e216a261694ecc236a7ce53df402bc279d4ea0aefa49"
    );
    // Arcane Renewal changes these casters' energy while preserving the event stream.
    assert!((world.entities.energy(1) - 468.1812).abs() < 0.001);
    assert!((world.entities.energy(3) - 473.97064).abs() < 0.001);
    let actual = format!("{:x}", trace.finalize());
    assert_eq!(
        actual,
        "486b0428e913371399ecc6d99c0090d5311048f01307a4fe36e489991d0cfa26"
    );
}
