//! Several recipients can walk the same tick. Verify that only an
//! adjacent grant for the same contact changes its presentation order.
use super::super::{AbilityWireState, Plan, Step, World};
use super::*;
use halcyon_sim::{ImpactEffect, ProgressionEvent};

fn delta(id: u32, delta: f32) -> Event {
    ProgressionEvent::TravelSpeedChanged { id, delta }.into()
}

fn interruption(id: u32, before_impact: bool) -> Event {
    ProgressionEvent::AralRespawnSpeedInterrupted { id, before_impact }.into()
}

fn sight(target: u32) -> Event {
    Ability::HellfireSight {
        source: 1,
        target,
        instance: 3,
    }
    .into()
}

fn fortified() -> Event {
    Ability::ReimFortified {
        source: 3,
        amount: 25.,
        after: 50.,
    }
    .into()
}

fn hit(source: u32, target: u32) -> Event {
    CombatEvent::Damage {
        source,
        target,
        projectile: None,
        presentation: None,
        effect: ImpactEffect::Standard,
        amount: 50.,
        hp: 75.,
    }
    .into()
}

fn assert_order(events: &[Event], legacy: bool, order: &[usize]) {
    let mut world = World::new(1, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let mut wire = AbilityWireState::default();
    let plan = Plan::for_events(&world, &mut wire, events, legacy, &[]);
    for _ in 0..2 {
        let emitted = plan
            .iter()
            .filter_map(|step| match step {
                Step::Project(_) => None,
                Step::Event(i, event) => {
                    assert!(std::ptr::eq(&events[i], event));
                    Some(i)
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(emitted, order);
    }
}

#[test]
fn late_beams_claim_only_their_own_adjacent_debits() {
    let events = [
        delta(2, -0.5),
        delta(2, -0.6),
        hit(1, 2),
        delta(4, -1. / 6.),
        hit(1, 4),
        delta(4, -0.5),
        hit(1, 2),
        delta(2, 1. / 6.),
        hit(1, 2),
        delta(2, -0.5),
        sight(2),
        hit(1, 2),
        delta(2, -0.5),
        interruption(2, true),
        hit(1, 2),
        delta(2, -0.5),
        interruption(2, false),
        hit(1, 2),
        delta(2, -0.5),
        interruption(3, true),
        hit(1, 2),
        delta(2, -0.5),
        interruption(2, true),
        sight(2),
        hit(1, 2),
        delta(2, -0.5),
    ];
    let mut world = World::new(1, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let plan = Plan::for_events(&world, &mut AbilityWireState::default(), &events, true, &[]);
    let links: Vec<_> = (0..events.len())
        .filter_map(|i| plan.travel_impact(i).map(|target| (i, target)))
        .collect();
    assert_eq!(links, [(0, 2), (1, 2), (3, 4), (12, 14)]);
    assert_eq!(plan.travel_start(14), 12);
    for hit in [17, 20, 24] {
        assert_eq!(plan.travel_start(hit), hit);
    }
}

#[test]
fn separate_hits_rotate_their_own_grants_and_keep_spear_flashes_in_place() {
    let events = [
        sight(2),
        delta(2, -0.5),
        hit(1, 2),
        fortified(),
        Ability::ReimSpellSight {
            source: 3,
            target: 4,
            instance: 7,
        }
        .into(),
        delta(4, -1. / 6.),
        hit(3, 4),
        fortified(),
        delta(6, -0.5),
        hit(3, 6),
        Ability::VaryaSpearHit {
            source: 5,
            target: 2,
            projectile: None,
        }
        .into(),
        delta(2, -0.5),
        Ability::VaryaSpearBeam {
            source: 5,
            target: 4,
            previous: 2,
        }
        .into(),
        delta(4, -0.5),
    ];
    assert_order(
        &events,
        true,
        &[1, 0, 2, 5, 3, 4, 6, 8, 7, 9, 10, 11, 12, 13],
    );
    assert_order(&events, false, &(0..events.len()).collect::<Vec<_>>());
}

#[test]
fn unrelated_grants_and_recoveries_keep_their_original_indices() {
    let events = [
        sight(2),
        delta(4, -0.5),
        sight(2),
        delta(2, 1. / 6.),
        sight(2),
        hit(1, 2),
        delta(2, -0.5),
        fortified(),
        delta(4, -0.5),
        hit(1, 4),
        fortified(),
        delta(4, -0.5),
        hit(3, 2),
        fortified(),
        Ability::ReimSpellSight {
            source: 1,
            target: 4,
            instance: 7,
        }
        .into(),
        delta(4, -0.5),
    ];
    assert_order(&events, true, &(0..events.len()).collect::<Vec<_>>());
}
