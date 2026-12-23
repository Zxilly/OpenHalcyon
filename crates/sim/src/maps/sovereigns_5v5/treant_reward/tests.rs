use super::super::CAMP_SPAWN_TICK;
use super::*;
use crate::{DamageSchool, Position, World};
use halcyon_data::{BotDifficulty, GameData};

const HERO: usize = 0;

fn killed(template: EntityTemplate) -> (World, u32, Vec<Event>) {
    killed_by(template, "Tony")
}

fn killed_by(template: EntityTemplate, hero: &str) -> (World, u32, Vec<Event>) {
    let mut world = World::new(42, 10);
    world.assign_teams(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1]).unwrap();
    world.select_hero(HERO, hero, GameData::builtin()).unwrap();
    world
        .use_sovereigns_rise_5v5(Some(GameData::builtin()))
        .unwrap();
    world.set_bot_difficulty(Some(BotDifficulty::VeryEasy));
    world.configure_solo_rise_owner(0);
    world.tick = CAMP_SPAWN_TICK;
    world.advance_5v5(&mut Vec::new());
    let camp = world
        .entities
        .iter()
        .position(|e| e.type_id == template.as_raw())
        .unwrap();
    let source = world.entities[camp].id;
    let origin = world.entities.position(camp);
    world.entities.set_position(
        HERO,
        Position {
            x: origin.x + 1.8,
            ..origin
        },
    );
    world.entities.set_hp(camp, 1.);
    let mut events = Vec::new();
    world.hurt_basic(
        world.entities[HERO].id,
        world.entities[HERO].team,
        camp,
        500.,
        DamageSchool::Weapon,
        &mut events,
    );
    let mut vitals = world.entities.vitals(HERO);
    vitals.max_hp = 5000.;
    vitals.hp = 1000.;
    vitals.max_energy = 1000.;
    vitals.energy = 0.;
    world.entities.set_vitals(HERO, vitals);
    world.entities.set_level(HERO, 2);
    (world, source, events)
}

fn changes(events: &[Event], from: u32) -> Vec<TreantRewardChange> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Objective(ObjectiveEvent::TreantReward {
                actor: 1,
                source,
                change,
            }) if source == from => Some(change),
            _ => None,
        })
        .collect()
}

fn step(world: &mut World) -> Vec<Event> {
    world.tick += 1;
    let mut events = Vec::new();
    world.advance_treant_rewards(&mut events);
    events
}

#[test]
fn c65272bb_level_scaling_is_bit_exact() {
    let bits = |level| {
        let (hp, energy) = TreantReward::pulse(level);
        (hp.to_bits(), energy.to_bits())
    };
    assert_eq!(bits(2), (0x4107_c1f0, 0x40cb_a2e9));
    assert_eq!(bits(3).0, 0x4124_d936);
    assert_eq!(TreantReward::barrier(2).to_bits(), 0x42e3_45d1);
    assert_eq!(bits(12), ((400_f32 / 15.).to_bits(), 20_f32.to_bits()));
    assert_eq!(bits(0), bits(1));
    assert_eq!(bits(13), bits(12));
}

#[test]
fn healing_treant_orb_lands_before_any_recovery_and_follows_the_current_level() {
    let (mut world, source, lethal) = killed(EntityTemplate::HealingTreant);
    let death = world.tick;
    assert!(changes(&lethal, source).is_empty());
    assert!(!lethal.iter().any(|event| matches!(
        event,
        Event::Combat(CombatEvent::Heal { source: s, .. }) if *s == source
    )));
    assert_eq!(world.entities.hp(HERO), 1000.);
    assert_eq!(world.entities.status(HERO).barrier, 0.);

    while world.tick < death + 41 {
        let events = step(&mut world);
        let expected: &[_] = if world.tick == death + 28 {
            &[TreantRewardChange::Launched {
                orb: TreantOrb::HealingBarrier,
            }]
        } else {
            &[]
        };
        assert_eq!(changes(&events, source), expected);
        assert_eq!(world.active_treant_buffs(1).count(), 0);
    }

    let landed = changes(&step(&mut world), source);
    let [
        TreantRewardChange::Granted {
            recovery,
            barrier: Some(barrier),
        },
        TreantRewardChange::Pulse { hp, energy },
    ] = landed[..]
    else {
        panic!("unexpected landing {landed:?}")
    };
    assert_eq!(barrier.instance, recovery + 1);
    assert_eq!(barrier.shields.barrier.to_bits(), 0x42e3_45d1);
    assert_eq!((hp.to_bits(), energy.to_bits()), (0x4107_c1f0, 0x40cb_a2e9));
    assert_eq!(
        world.active_treant_buffs(1).collect::<Vec<_>>(),
        [
            (recovery, TreantBuff::Recovery),
            (barrier.instance, TreantBuff::Barrier)
        ]
        .map(|(instance, buff)| ActiveTreantBuff {
            source,
            instance,
            buff,
            remaining_ticks: 300,
        })
    );

    world.entities.set_level(HERO, 3);
    let mut pulses = 1;
    for age in 1..=300 {
        for change in changes(&step(&mut world), source) {
            let TreantRewardChange::Pulse { hp, .. } = change else {
                panic!("repeated grant at {age}")
            };
            assert!(age % 20 == 0);
            assert_eq!(hp.to_bits(), 0x4124_d936);
            pulses += 1;
        }
    }
    assert_eq!(pulses, 15);
    assert_eq!(world.active_treant_buffs(1).count(), 0);
    assert!(world.entities.vitals(HERO).hp > 1000.);
    assert!(changes(&step(&mut world), source).is_empty());
}

#[test]
fn other_treants_grant_only_the_recovery_after_eighteen_ticks() {
    for template in [
        EntityTemplate::WeaponTreant,
        EntityTemplate::GoldTreant,
        EntityTemplate::CrystalTreant,
    ] {
        let (mut world, source, lethal) = killed(template);
        let death = world.tick;
        assert_eq!(
            changes(&lethal, source),
            [TreantRewardChange::Launched {
                orb: TreantOrb::Recovery
            }]
        );
        while world.tick < death + 17 {
            assert!(changes(&step(&mut world), source).is_empty());
        }
        let landed = changes(&step(&mut world), source);
        assert!(
            matches!(
                landed[..],
                [
                    TreantRewardChange::Granted { barrier: None, .. },
                    TreantRewardChange::Pulse { .. }
                ]
            ),
            "{template:?}: {landed:?}"
        );
        assert_eq!(world.entities.status(HERO).barrier, 0.);
        let pulses: usize = (0..320)
            .map(|_| changes(&step(&mut world), source).len())
            .sum();
        assert_eq!(pulses, 14);
    }
}

#[test]
fn a_dead_hero_receives_no_orb_and_keeps_no_recovery() {
    // Died in flight.
    let (mut world, source, _) = killed(EntityTemplate::HealingTreant);
    let death = world.tick;
    world.entities.set_hp(HERO, 0.);
    while world.tick < death + 41 {
        step(&mut world);
    }
    assert!(changes(&step(&mut world), source).is_empty());
    world.entities.set_hp(HERO, 1000.);
    assert!(changes(&step(&mut world), source).is_empty());

    // Died between two pulses. A respawn does not resume them.
    let (mut world, source, _) = killed(EntityTemplate::GoldTreant);
    let death = world.tick;
    while world.tick < death + 25 {
        step(&mut world);
    }
    assert_eq!(world.active_treant_buffs(1).count(), 1);
    world.entities.set_hp(HERO, 0.);
    step(&mut world);
    world.entities.set_hp(HERO, 1000.);
    assert_eq!(world.active_treant_buffs(1).count(), 0);
    assert!((0..40).all(|_| changes(&step(&mut world), source).is_empty()));
}

#[test]
fn alpha_reboot_rejects_both_landing_and_an_active_recovery_pulse() {
    for already_active in [false, true] {
        let (mut world, source, _) = killed_by(EntityTemplate::HealingTreant, "Alpha");
        world.tick += 41;
        if already_active {
            step(&mut world);
            assert_eq!(world.active_treant_buffs(1).count(), 2);
        }
        let mut vitals = world.entities.vitals(HERO);
        vitals.max_hp = 600.;
        world.entities.set_vitals(HERO, vitals);
        assert!(world.try_alpha_reboot(HERO, 6, &mut Vec::new()));
        let reboot = world.entities.vitals(HERO);
        assert!(reboot.hp > reboot.max_hp);
        assert_eq!(world.active_treant_buffs(1).count(), 0);
        for _ in 0..TICK_HZ {
            assert!(changes(&step(&mut world), source).is_empty());
        }
        let after = world.entities.vitals(HERO);
        assert_eq!((after.hp, after.energy), (reboot.hp, reboot.energy));
        assert_eq!(world.entities.shield_state(HERO).barrier, 0.);
    }
}

#[test]
fn ozo_amplifies_the_barrier_and_displays_the_uncapped_heal() {
    let (mut world, source, _) = killed_by(EntityTemplate::HealingTreant, "Ozo");
    world.entities.set_level(HERO, 1);
    world.entities.set_hp(HERO, 4998.);
    world.tick += 41;
    let events = step(&mut world);
    let [
        TreantRewardChange::Granted {
            barrier: Some(barrier),
            ..
        },
        TreantRewardChange::Pulse { hp, energy },
    ] = changes(&events, source)[..]
    else {
        panic!("missing Ozo reward")
    };
    assert!((barrier.shields.barrier - 117.).abs() < 1e-5);
    assert_eq!(world.entities.shield_state(HERO), barrier.shields);
    assert!((hp - 7.8).abs() < 1e-5);
    assert_eq!(energy, 5.);
    assert_eq!(world.entities.hp(HERO), 5000.);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::Heal {
            amount: 2.,
            kind: crate::HealKind::TreantRecovery,
            ..
        })
    )));
}

#[test]
fn mortal_wounds_reduce_the_barrier_and_only_the_affected_pulses() {
    let (mut world, source, _) = killed(EntityTemplate::HealingTreant);
    world.entities.set_level(HERO, 1);
    world.tick += 41;
    world
        .entities
        .item_runtime_or_insert(HERO)
        .mortal_wounds_until = world.tick + 2;
    let events = step(&mut world);
    let Some(TreantRewardChange::Pulse { hp, energy }) = changes(&events, source).pop() else {
        panic!("missing wounded pulse")
    };
    assert_eq!(world.entities.shield_state(HERO).barrier, 67.);
    assert!((hp - 67. / 15.).abs() < 1e-5);
    assert_eq!(world.entities.hp(HERO), 1000. + hp);
    assert_eq!(energy, 5.);
    world.tick += TICK_HZ - 1;
    assert_eq!(
        changes(&step(&mut world), source),
        [TreantRewardChange::Pulse {
            hp: 100. / 15.,
            energy: 5.,
        }]
    );
}

#[test]
fn defeat_after_the_map_phase_immediately_hides_both_grants() {
    let (mut world, _, _) = killed(EntityTemplate::HealingTreant);
    world.tick += 41;
    step(&mut world);
    assert_eq!(world.active_treant_buffs(1).count(), 2);
    world.entities.set_hp(HERO, 0.);
    assert_eq!(world.active_treant_buffs(1).count(), 0);
}

#[test]
fn only_the_treant_owned_barrier_is_excluded_from_generic_buffs() {
    let (mut world, _, _) = killed(EntityTemplate::HealingTreant);
    world.tick += 41;
    step(&mut world);
    let generic = |world: &World| {
        world
            .active_actor_buffs(1)
            .iter()
            .any(|buff| buff.kind == crate::SimBuffKind::Barrier)
    };
    assert!(!generic(&world));
    world.entities.status_mut(HERO).barrier_until += 1;
    assert!(generic(&world));
}

#[test]
fn full_health_still_publishes_the_nominal_pulse() {
    let (mut world, source, _) = killed(EntityTemplate::CrystalTreant);
    let death = world.tick;
    let mut vitals = world.entities.vitals(HERO);
    vitals.hp = vitals.max_hp;
    vitals.energy = vitals.max_energy;
    world.entities.set_vitals(HERO, vitals);
    while world.tick < death + 17 {
        step(&mut world);
    }
    let events = step(&mut world);
    let Some(TreantRewardChange::Pulse { hp, energy }) = changes(&events, source).pop() else {
        panic!("missing pulse")
    };
    assert_eq!((hp.to_bits(), energy.to_bits()), (0x4107_c1f0, 0x40cb_a2e9));
    let after = world.entities.vitals(HERO);
    assert_eq!((after.hp, after.energy), (vitals.hp, vitals.energy));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Combat(CombatEvent::Heal { .. })))
    );
}
