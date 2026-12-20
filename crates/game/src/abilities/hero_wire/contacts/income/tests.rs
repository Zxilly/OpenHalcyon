//! Counterexamples for ordering events in a tick. Packet values and
//! seat delivery are exercised in the Gwen and Varya ARAL room replays.
use super::*;
use crate::abilities::hero_wire::AbilityWireState;
use crate::abilities::hero_wire::{
    ProjectileFinish,
    contacts::{Plan, Step},
};
use halcyon_sim::{
    AbilitySlot, ActiveSimBuff, CastTarget, ForcedMoveKind, HeroAbilityEvent as Ability,
    ImpactEffect, Position, ProjectileEnd, ProjectileId, SimBuffKind,
};

const FIRST: ProjectileId = ProjectileId::Hero(1);
const SECOND: ProjectileId = ProjectileId::Hero(2);

fn plan<'a>(events: &'a [Event], legacy: bool, shots: &[ProjectileId]) -> Plan<'a> {
    let mut world = World::new(8, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_max_hp(1, 1000.);
    let mut state = AbilityWireState::default();
    for (i, &id) in shots.iter().enumerate() {
        state.track_projectile(
            id,
            1,
            Some(ProjectileFinish::AcesHigh),
            10 + i as u32,
            Position::default(),
            Default::default(),
        );
    }
    Plan::for_events(&world, &mut state, events, legacy, &[])
}

fn order(plan: &Plan<'_>) -> Vec<usize> {
    plan.iter()
        .filter_map(|step| match step {
            Step::Event(i, event) => {
                assert!(std::ptr::eq(event, &plan.events()[i]));
                Some(i)
            }
            Step::Project(_) => None,
        })
        .collect()
}

fn hit(id: ProjectileId, before: f32) -> Event {
    CombatEvent::Damage {
        projectile: Some(id),
        effect: ImpactEffect::GwenWeapon,
        presentation: None,
        source: 1,
        target: 2,
        amount: 10.,
        hp: before - 10.,
    }
    .into()
}

fn end(projectile: ProjectileId, target: Option<u32>, reason: ProjectileEnd) -> Event {
    CombatEvent::ProjectileEnded {
        projectile,
        source: 1,
        target,
        position: None,
        reason,
    }
    .into()
}

fn stop(id: ProjectileId) -> Event {
    end(id, Some(2), ProjectileEnd::Arrived)
}

fn stamina(origin: SecondaryOrigin) -> Event {
    Progress::SecondaryResource {
        id: 2,
        delta: 0.75,
        current: 64.,
        max: 125.,
        origin,
    }
    .into()
}

fn payment() -> [Event; 3] {
    [
        Progress::HealthRegenerated { id: 2, delta: 6.5 }.into(),
        Progress::GoldAward {
            id: 2,
            amount: 15,
            reward: RewardSource::PeriodicIncome,
        }
        .into(),
        Progress::XpGain {
            id: 2,
            amount: 1.8,
            reward: RewardSource::PeriodicIncome,
        }
        .into(),
    ]
}

#[test]
fn preserves_cast_motion_and_hit_rewards_while_advancing_only_natural_payments() {
    let [hp, gold, xp] = payment();
    let events = [
        CombatEvent::CastReleased {
            source: 3,
            slot: AbilitySlot::B,
            target: CastTarget::SelfCast,
            energy_spent: Some(60.),
        }
        .into(),
        CombatEvent::ForcedMove {
            actor: 3,
            source: 3,
            kind: ForcedMoveKind::Dash,
            lock: None,
            origin: Position::default(),
            destination: Position { x: 3., y: 0. },
            speed: 10.,
            height: 0.,
            duration_seconds: 0.3,
        }
        .into(),
        hit(FIRST, 900.),
        Progress::Bloodrage { id: 4, delta: 10. }.into(),
        stamina(SecondaryOrigin::Effect),
        Progress::GoldAward {
            id: 1,
            amount: 15,
            reward: RewardSource::Bounty,
        }
        .into(),
        Progress::EnergyRestored {
            id: 5,
            amount: 7.,
            energy: 200.,
        }
        .into(),
        stop(FIRST),
        hp,
        gold,
        xp,
        Progress::HealthRegenerated { id: 3, delta: 0.5 }.into(),
        Progress::PassiveIncomePulse {
            id: 3,
            gold: 1.5,
            xp: 0.18,
        }
        .into(),
        Progress::EnergyRestored {
            id: 3,
            amount: 7.,
            energy: 200.,
        }
        .into(),
        Progress::Level { id: 3, level: 7 }.into(),
        stamina(SecondaryOrigin::Regeneration),
    ];
    let plan = plan(&events, true, &[FIRST]);
    assert!(std::ptr::eq(plan.events(), events.as_slice()));
    let expected = [0, 1, 15, 8, 9, 10, 11, 12, 13, 14, 2, 3, 4, 5, 6, 7];
    assert_eq!(order(&plan), expected);
    assert_eq!(order(&plan), expected);
}

#[test]
fn natural_payments_cannot_split_a_projectile_from_its_travel_debits() {
    let debit = |id, delta| Progress::TravelSpeedChanged { id, delta }.into();
    let [hp, gold, xp] = payment();
    let events = [
        debit(4, -0.5),
        debit(2, -0.5),
        debit(2, -0.6),
        hit(FIRST, 900.),
        stop(FIRST),
        hp,
        gold,
        xp,
        stamina(SecondaryOrigin::Regeneration),
    ];
    let active = plan(&events, true, &[FIRST]);
    assert_eq!(order(&active), [0, 8, 5, 6, 7, 1, 2, 3, 4]);
    assert_eq!(
        order(&plan(&events, true, &[])),
        (0..events.len()).collect::<Vec<_>>()
    );
}

#[test]
fn keeps_health_at_its_original_cap_across_multiple_hits_and_levels() {
    for before in [1000., 999., 993.5, 950.] {
        let [hp, gold, xp] = payment();
        let mut events = vec![
            hit(FIRST, before),
            hit(FIRST, before - 10.),
            stop(FIRST),
            hit(SECOND, before - 20.),
            stop(SECOND),
            hp,
            gold,
            xp,
        ];
        let indices = |events: &[Event]| order(&plan(events, true, &[FIRST, SECOND]));
        if before + 6.5 > 1000. {
            assert_eq!(indices(&events), [6, 7, 0, 1, 2, 3, 4, 5]);
        } else {
            assert_eq!(indices(&events), [5, 6, 7, 0, 1, 2, 3, 4]);
        }
        events.push(Progress::Level { id: 2, level: 12 }.into());
        assert_eq!(indices(&events), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }
}

#[test]
fn requires_the_same_legacy_projectile_and_a_visible_terminal_message() {
    for (legacy, tracked, finish) in [
        (false, true, Some(stop(FIRST))),
        (true, false, Some(stop(FIRST))),
        (true, true, Some(stop(SECOND))),
        (true, true, Some(end(FIRST, None, ProjectileEnd::Arrived))),
        (
            true,
            true,
            Some(end(FIRST, Some(2), ProjectileEnd::TargetLost)),
        ),
        (true, true, None),
    ] {
        let mut events = vec![hit(FIRST, 900.)];
        events.extend(finish);
        events.extend(payment());
        events.push(stamina(SecondaryOrigin::Regeneration));
        let plan = plan(&events, legacy, if tracked { &[FIRST] } else { &[] });
        assert_eq!(order(&plan), (0..events.len()).collect::<Vec<_>>());
    }
}

#[test]
fn a_stop_cannot_consume_another_shooters_contact_or_flight() {
    let mut wrong_hit = hit(FIRST, 900.);
    let mut wrong_stop = stop(FIRST);
    if let Event::Combat(CombatEvent::Damage { source, .. }) = &mut wrong_hit {
        *source = 3;
    }
    if let Event::Combat(CombatEvent::ProjectileEnded { source, .. }) = &mut wrong_stop {
        *source = 3;
    }
    let income = stamina(SecondaryOrigin::Regeneration);
    let unrelated = [wrong_hit, stop(FIRST), income.clone()];
    assert_eq!(order(&plan(&unrelated, true, &[FIRST])), [0, 1, 2]);
    let events = [hit(FIRST, 900.), wrong_stop, stop(FIRST), income];
    let plan = plan(&events, true, &[FIRST]);
    assert_eq!(order(&plan), [3, 0, 1, 2]);
    let mut steps = plan.iter();
    assert!(steps.any(|s| matches!(s, Step::Event(1, _))));
    assert!(matches!(steps.next(), Some(Step::Project(_))));
}

#[test]
fn an_absorbed_primary_hit_keeps_the_flash_and_stun_together() {
    let flash = |projectile| {
        Ability::VaryaSpearHit {
            source: 1,
            target: 2,
            projectile: Some(projectile),
        }
        .into()
    };
    let events = [
        flash(SECOND),
        flash(FIRST),
        CombatEvent::BuffApplied {
            projectile: Some(FIRST),
            buff: ActiveSimBuff {
                instance: 41,
                target: 2,
                source: 1,
                kind: SimBuffKind::Stun,
                remaining_seconds: 0.5,
                stacks: 1,
            },
        }
        .into(),
        stop(FIRST),
        Progress::PassiveIncomePulse {
            id: 1,
            gold: 1.5,
            xp: 0.18,
        }
        .into(),
    ];
    let plan = plan(&events, true, &[FIRST, SECOND]);
    assert_eq!(order(&plan), [0, 4, 1, 2, 3]);
    let mut steps = plan.iter();
    assert!(matches!(steps.next(), Some(Step::Project(_))));
    assert!(matches!(steps.next(), Some(Step::Event(0, _))));
    assert!(matches!(steps.next(), Some(Step::Event(4, _))));
    assert!(matches!(steps.next(), Some(Step::Project(_))));
}

#[test]
fn observers_receive_only_declared_stops_at_their_own_event() {
    use crate::replication::slots::tower_aggro::View;
    use halcyon_protocol::{Fields, HeroSpawnBody, ProjectileAction};
    let events = [
        hit(FIRST, 1000.),
        stop(FIRST),
        hit(SECOND, 990.),
        stop(SECOND),
        stop(FIRST),
    ];
    let plan = plan(&events, true, &[FIRST, SECOND]);
    for (scene, count) in [(false, 2), (true, 0), (true, 1), (true, 2)] {
        let mut view = View::default();
        for i in 0..count {
            view.declarations(&[HeroSpawnBody::new(
                halcyon_data::EntityTemplate::Gwen.as_raw().into(),
                0,
                1500 + i,
                0,
                16 + i as u8,
            )
            .encode()]);
        }
        let mut stops = Vec::new();
        let mut preceding = None;
        for step in plan.iter() {
            match step {
                Step::Event(i, _) => preceding = Some(i),
                Step::Project(projection) => {
                    let mut out = Vec::new();
                    projection.observer(&mut view, scene, &mut out);
                    for message in out {
                        if let Ok(Fields::Projectile(ProjectileAction::Detonate {
                            projectile,
                            ..
                        })) = message.fields()
                        {
                            stops.push((preceding, projectile));
                        }
                    }
                }
            }
        }
        if scene && count == 2 {
            assert_eq!(stops, [(Some(0), 10), (Some(2), 11)]);
        } else {
            assert!(stops.is_empty());
        }
    }
}
