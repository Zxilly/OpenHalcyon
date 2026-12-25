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
    // This checkpoint predates controller 123 and used per-tick base HP.
    if let crate::ecs::rules::Layout::Aral { stage, .. } = &mut world.layout {
        stage.regen_ready_at = None;
    }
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
    let mut travel = Vec::new();
    let mut bulwark = Vec::new();
    let mut slow_grants = Vec::new();
    let mut renewed = std::collections::BTreeSet::new();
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
        // Track the new travel and Bulwark events independently of the
        // original cast, impact, death and recovery trace.
        events.retain(|event| {
            if let Event::Progression(crate::ProgressionEvent::TravelSpeedChanged { id, delta }) =
                event
            {
                travel.push((tick, *id, *delta));
                return false;
            }
            if let Event::Progression(crate::ProgressionEvent::EnergyRestored {
                id, amount, ..
            }) = event
            {
                assert!(*amount > 0.);
                renewed.insert(*id);
                return false;
            }
            if let Event::HeroAbility(
                crate::HeroAbilityEvent::BulwarkSlow {
                    source,
                    target,
                    duration,
                    ..
                }
                | crate::HeroAbilityEvent::BulwarkHit {
                    source,
                    target,
                    immunity: duration,
                },
            ) = event
            {
                bulwark.push((tick, *source, *target, *duration));
                return false;
            }
            true
        });
        casts += events
            .iter()
            .filter(|event| matches!(event, Event::Combat(CombatEvent::Cast { .. })))
            .count();
        // The old checkpoint recorded the recipient in the source field.
        // Check the actual casters separately before comparing the entire
        // historical event stream in its original representation.
        for event in &mut events {
            if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                && buff.kind == crate::SimBuffKind::Slow
            {
                slow_grants.push((tick, buff.source, buff.target, buff.remaining_seconds));
                buff.source = buff.target;
            }
        }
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
    // Both fields hit three targets, pulse first. At tick 60 only
    // actor 2 has left and returned after both immunities expired.
    let mut contacts = vec![];
    for source in [1, 3] {
        for duration in [1.5, 2.5] {
            contacts.extend([2, 4, 6].map(|target| (8, source, target, duration)));
        }
    }
    contacts.extend([(60, 1, 2, 2.5), (60, 3, 2, 2.5)]);
    assert_eq!(bulwark, contacts);
    assert_eq!(
        slow_grants,
        [
            (4, 2, 1, 0.9),
            (4, 2, 3, 0.9),
            (4, 2, 5, 0.9),
            (8, 1, 2, 1.5),
            (8, 1, 4, 1.5),
            (8, 1, 6, 1.5),
        ]
    );
    assert_eq!(casts, 4);
    let mut expected = vec![
        (8, 2, -0.5),
        (8, 4, -0.5),
        (8, 6, -0.5),
        (24, 1, -0.5),
        (24, 3, -0.5),
        (24, 5, -0.5),
    ];
    for tick in [110, 130, 150] {
        expected.extend([(tick, 4, 1. / 6.), (tick, 6, 1. / 6.)]);
    }
    assert_eq!(travel, expected);
    assert_eq!(
        format!("{:x}", events_only.finalize()),
        "8b16db2bdc718af4d67ab0260b305e765b69298c60238e56f9dfad036d0730b4"
    );
    // The initial slow now ends at tick 38 for targets that stay
    // inside the wall. This changes the generic slow refresh trace.
    assert_eq!(
        format!("{:x}", full_events.finalize()),
        "397e467a859bf5d7f853bb9bca24b262b9e95d7cef7ee515b5378b614b5fba40"
    );
    assert_eq!(
        format!("{:x}", before_release_costs.finalize()),
        "ac8823c9ecb92717ef99da07315f945e1a26f75f38aec0b2ce379a50081ff6d9"
    );
    // Arcane Renewal reports the energy it gives these casters.
    assert_eq!(renewed.into_iter().collect::<Vec<_>>(), [2, 4]);
    assert!((world.entities.energy(1) - 468.1812).abs() < 0.001);
    assert!((world.entities.energy(3) - 473.97064).abs() < 0.001);
    // The complete checkpoint includes controls, future slows and reveal deadlines
    // in addition to ARAL travel, stages, item IDs and tower stats.
    let actual = format!("{:x}", trace.finalize());
    assert_eq!(
        actual,
        "6204d7ba098700adc0f35fc837299be857447581b8ffb713ee7f404374be9463"
    );
}
