use super::*;
use halcyon_sim::{LifecycleEvent as Life, ProgressionEvent as Progress, RewardSource, SigilDebit};

fn death(id: u32) -> Event {
    Life::Death { id, killer: 1 }.into()
}

fn award(victim: u32) -> Event {
    Progress::GoldAward {
        id: 1,
        amount: 200,
        reward: RewardSource::HeroKill {
            victim,
            extra_quarters: 0,
        },
    }
    .into()
}

fn settled(id: u32) -> Event {
    Progress::HeroDefeatSettled { id }.into()
}

fn sample(target: u32, field: u64) -> Event {
    Event::HeroAbility(Ability::LyraSigilHarm {
        source: 1,
        target,
        field: Some(field),
    })
}

fn pay(field: u64) -> Event {
    Event::HeroAbility(Ability::LyraSigilDrain {
        source: 1,
        field: Some(field),
        debit: SigilDebit::Units(100.),
        exhausted: false,
    })
}

/// Check original indices and the delivery order on both consumers.
/// Only sample and payment have a prefix in these groups.
fn sequence(events: &[Event], expected: &[usize]) {
    let mut world = aral();
    world.select_hero(0, "Lyra", GameData::builtin()).unwrap();
    let mut state = AbilityWireState::default();
    let mut scene = Vec::new();
    for child in [sigil_child(41, 40000, 153), sigil_child(42, 40001, 154)] {
        child.declaration(&world, &mut scene);
        state.active_children.push(child);
    }
    let plan = Plan::for_events(&world, &mut state, events, true, &[]);
    let mut seen = vec![false; events.len()];
    let mut ordered = Vec::new();
    let mut player = roster(None);
    let mut observer = roster(None);
    for view in [&mut player, &mut observer] {
        view.mirror.observe_child_lifecycle(&scene);
    }
    let mut sent = Vec::new();
    for step in plan.iter() {
        match step {
            Step::Event(index, event) => {
                assert!(std::ptr::eq(event, &events[index]));
                assert!(!std::mem::replace(&mut seen[index], true));
                ordered.push(index);
                let count = usize::from(matches!(event, Event::HeroAbility(_)));
                assert_eq!(sent.len(), count, "event {index}");
                sent.clear();
            }
            Step::Project(p) => {
                let mut observed = Vec::new();
                p.observer(&mut observer, true, &mut observed);
                p.seat(&world, &mut player, 0, Some(1), |_| true, &mut sent);
                assert_eq!(sent, observed);
            }
        }
    }
    assert!(seen.into_iter().all(|s| s));
    assert!(sent.is_empty());
    assert_eq!(ordered, expected, "{events:?}");
}

#[test]
fn shared_and_separate_payments_preserve_whole_defeats() {
    sequence(
        &[
            sample(2, 41),
            death(2),
            award(2),
            settled(2),
            death(4),
            award(4),
            settled(4),
            sample(4, 41),
            pay(41),
        ],
        &[0, 7, 8, 1, 2, 3, 4, 5, 6],
    );
    sequence(
        &[
            death(2),
            award(2),
            settled(2),
            death(4),
            award(4),
            settled(4),
            sample(2, 41),
            sample(4, 42),
            pay(42),
            pay(41),
        ],
        &[6, 7, 8, 3, 4, 5, 9, 0, 1, 2],
    );
    sequence(
        &[
            death(2),
            award(2),
            settled(2),
            sample(2, 41),
            pay(41),
            sample(2, 42),
            pay(42),
        ],
        &[3, 4, 5, 6, 0, 1, 2],
    );
}

#[test]
fn incomplete_or_interleaved_payouts_keep_simulation_order() {
    for events in [
        vec![death(2), award(2), sample(2, 41), pay(41)],
        vec![death(2), settled(2), sample(2, 41), pay(42)],
        vec![pay(41), death(2), settled(2), sample(2, 41)],
        vec![death(2), settled(2), death(2), sample(2, 41), pay(41)],
        vec![
            death(2),
            death(4),
            settled(2),
            settled(4),
            sample(2, 41),
            pay(41),
        ],
        vec![
            death(2),
            death(4),
            settled(4),
            settled(2),
            sample(4, 41),
            pay(41),
        ],
        vec![
            death(2),
            award(2),
            settled(2),
            death(4),
            sample(2, 41),
            pay(41),
        ],
        vec![
            death(2),
            settled(2),
            sample(2, 41),
            death(4),
            pay(41),
            settled(4),
        ],
    ] {
        sequence(&events, &(0..events.len()).collect::<Vec<_>>());
    }
}

#[test]
fn a_new_life_cannot_use_the_previous_sample_or_defeat() {
    for start in [
        Event::from(Life::Spawn { id: 2 }),
        Life::Respawn {
            id: 2,
            position: Position { x: 0., y: 0. },
        }
        .into(),
    ] {
        for events in [
            vec![death(2), settled(2), start.clone(), sample(2, 41), pay(41)],
            vec![death(2), settled(2), sample(2, 41), start.clone(), pay(41)],
            vec![sample(2, 41), start.clone(), death(2), settled(2), pay(41)],
            vec![death(2), start.clone(), settled(2), sample(2, 41), pay(41)],
        ] {
            sequence(&events, &[0, 1, 2, 3, 4]);
        }
        sequence(
            &[
                death(2),
                settled(2),
                sample(2, 41),
                pay(41),
                start,
                death(2),
                settled(2),
                sample(2, 41),
                pay(41),
            ],
            &[2, 3, 0, 1, 4, 7, 8, 5, 6],
        );
    }
}
