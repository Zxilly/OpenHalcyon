//! ARAL 04. Use incoming post-mitigation operands, independently of the
//! client encoder and the attack variance of the attackers' equipment.
use super::*;
use crate::{CombatEvent, DamageSchool, HealKind, LifecycleEvent, World};

mod julias_gift;

const ARDAN: usize = 0;
const ALLY: usize = 4;
const RINGO: u32 = 4;

fn world(a: u8, b: u8) -> World {
    let data = halcyon_data::GameData::builtin();
    let mut w = World::from_data(71, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.enable_builtin_hero_kits();
    w.select_hero(ARDAN, "Ardan", data).unwrap();
    w.select_hero(3, "Ringo", data).unwrap();
    w.select_hero(ALLY, "Ringo", data).unwrap();
    w.entities.set_ability_ranks(ARDAN, [a, b, 0]);
    w.tick = 1000;
    w
}

fn guard(w: &mut World, target: usize, amount: f32) {
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(w, &mut events, ARDAN);
    ctx.grant_barrier(target, amount, 2., None);
    ctx.add_mark(target, marks::VANGUARD_GUARDED, 1, 1, 2.);
}

#[test]
fn two_components_on_a_full_shield_still_count_two_impacts_and_gifts() {
    let mut w = world(1, 3);
    w.entities.set_max_hp(ARDAN, 1528.92);
    w.entities.set_hp(ARDAN, f32::from_bits(0x4484_f70c));
    guard(&mut w, ARDAN, 75.);
    w.tick += 2;
    let before = w.entities.hp(ARDAN);
    let deadline = w.tick + 314;
    w.entities.cooldown_mut(ARDAN)[SLOT.idx()] = deadline;
    let mut instances = Vec::new();
    let mut total = 0.;
    // #3783..3790. Both incoming hits spend the 75 shield and the two
    // green numbers have exactly the same bits, despite the first heal.
    for (bits, school) in [
        (0x418d_c6c0, DamageSchool::Crystal),
        (0x424f_0e3f, DamageSchool::Weapon),
    ] {
        let raw = f32::from_bits(bits);
        let mut events = Vec::new();
        w.hurt(RINGO, 1, ARDAN, raw, school, &mut events);
        let mut observed = events.iter().filter(|e| {
            matches!(
                e,
                Event::HeroAbility(
                    HeroAbilityEvent::VanguardHit { .. } | HeroAbilityEvent::JuliasGift { .. }
                ) | Event::Combat(CombatEvent::Damage { .. } | CombatEvent::Heal { .. })
            )
        });
        let Some(Event::HeroAbility(HeroAbilityEvent::VanguardHit {
            source: 1,
            seconds,
            instance,
        })) = observed.next()
        else {
            panic!("missing self guard {events:?}");
        };
        assert_eq!(seconds.to_bits(), 0);
        instances.push(*instance);
        let Some(Event::Combat(CombatEvent::Damage {
            source: RINGO,
            target: 1,
            amount,
            presentation: Some(p),
            ..
        })) = observed.next()
        else {
            panic!("missing absorbed impact {events:?}");
        };
        assert_eq!(*amount, 0.);
        assert_eq!(w.impact_damage(*p, *amount), raw);
        assert!(
            matches!(observed.next(), Some(Event::HeroAbility(HeroAbilityEvent::JuliasGift {
            source: 1, attacker: RINGO, amount,
        })) if amount.to_bits() == 0x406e_2ead)
        );
        assert!(matches!(
            observed.next(),
            Some(Event::Combat(CombatEvent::Heal {
                source: 1,
                target: 1,
                kind: HealKind::JuliasGift { attacker: RINGO },
                ..
            }))
        ));
        assert!(observed.next().is_none());
        total += raw;
    }
    assert_ne!(instances[0], instances[1]);
    assert_eq!(w.entities.cooldown(ARDAN)[SLOT.idx()], deadline);
    assert_eq!(w.player_score(RINGO).unwrap().damage_to_heroes, total);
    assert!((w.entities.status(ARDAN).barrier - (75. - total)).abs() < 0.00001);
    assert!((w.entities.hp(ARDAN) - before - 2. * f32::from_bits(0x406e_2ead)).abs() < 0.0002);
    w.tick += 1;
    let mut after = Vec::new();
    w.hurt(RINGO, 1, ARDAN, 30., DamageSchool::True, &mut after);
    assert_eq!(w.entities.status(ARDAN).barrier, 0.);
    assert!(after.iter().any(|e| matches!(e,
        Event::HeroAbility(HeroAbilityEvent::JuliasGift { amount, .. })
        if *amount > 3.6 && *amount < 3.7)));
    w.tick += 1;
    after.clear();
    w.hurt(RINGO, 1, ARDAN, 1., DamageSchool::True, &mut after);
    assert!(
        after
            .iter()
            .any(|e| matches!(e, Event::HeroAbility(HeroAbilityEvent::VanguardHit { .. })))
    );
    assert!(after.iter().any(|e| matches!(
        e,
        Event::HeroAbility(HeroAbilityEvent::JuliasGift { amount: 0.75, .. })
    )));
}

#[test]
fn vanguard_adjusts_the_protectors_cd_on_each_direct_ally_hit_until_expiry() {
    for (rank, seconds) in [(2, 1.6), (4, 3.2)] {
        let mut w = world(rank, 5);
        let mut events = Vec::new();
        let start = w.tick;
        let deadline = start + 300;
        w.entities.cooldown_mut(ARDAN)[SLOT.idx()] = deadline;
        guard(&mut w, ALLY, 50.);
        for (elapsed, effect, hit) in [
            (0, ImpactEffect::Standard, false),
            (4, ImpactEffect::SpellfireBurn, false),
            (10, ImpactEffect::Standard, true),
            (10, ImpactEffect::Standard, true),
            (39, ImpactEffect::Standard, true),
            (40, ImpactEffect::Standard, false),
        ] {
            events.clear();
            w.tick = start + elapsed;
            let cooldown = w.entities.cooldown(ARDAN)[SLOT.idx()];
            w.hurt_with_effect(
                RINGO,
                1,
                ALLY,
                20.,
                (DamageSchool::Weapon, effect),
                &mut events,
            );
            let hits: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::HeroAbility(HeroAbilityEvent::VanguardHit {
                        source: 1,
                        seconds,
                        ..
                    }) => Some(*seconds),
                    _ => None,
                })
                .collect();
            assert_eq!(hits, if hit { vec![seconds] } else { vec![] });
            let ticks = if hit { seconds_to_ticks(seconds) } else { 0 };
            assert_eq!(w.entities.cooldown(ARDAN)[SLOT.idx()], cooldown - ticks);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::HeroAbility(HeroAbilityEvent::JuliasGift { .. })))
            );
        }
    }
}

#[test]
fn vanguard_max_rank_uses_ability_data_and_cannot_make_an_unlearned_b_ready() {
    for b in [0, 5] {
        let mut w = world(5, b);
        let mut events = Vec::new();
        let start = w.tick;
        w.entities.cooldown_mut(ARDAN)[SLOT.idx()] = start + 280;
        vanguard_overdrive(&mut HeroKitContext::new(&mut w, &mut events, ARDAN), 5);
        guard(&mut w, ALLY, 240.);
        w.tick += 1;
        w.hurt(RINGO, 1, ALLY, 1., DamageSchool::Weapon, &mut events);
        let reductions: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::HeroAbility(
                    HeroAbilityEvent::BloodForBloodReduction { seconds, .. }
                    | HeroAbilityEvent::VanguardHit { seconds, .. },
                ) => Some(*seconds),
                _ => None,
            })
            .collect();
        if b == 0 {
            assert!(reductions.is_empty());
            assert_eq!(w.actor_secondary_resource(1), Some((0., 10.)));
        } else {
            assert_eq!(reductions, [8., 4.8]);
            assert_eq!(w.entities.cooldown(ARDAN)[SLOT.idx()], start + 24);
        }
    }
}

#[test]
fn julias_gift_keeps_full_health_silent_and_publishes_the_tiny_and_lethal_pulses() {
    let mut w = world(4, 5);
    let mut events = Vec::new();
    w.entities.set_max_hp(ARDAN, 3288.04);
    w.entities.set_hp(ARDAN, 3288.04);
    for _ in 0..2 {
        w.hurt(RINGO, 1, ARDAN, 10., DamageSchool::Weapon, &mut events);
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::HeroAbility(HeroAbilityEvent::JuliasGift { .. })))
    );
    // #64745/6. One ULP short of full at level 12, hit by the tower.
    w.tick += 1;
    w.entities.set_hp(ARDAN, 3288.04_f32.next_down());
    events.clear();
    w.hurt(
        RINGO,
        1,
        ARDAN,
        f32::from_bits(0x43f1_c24f),
        DamageSchool::True,
        &mut events,
    );
    assert!(events.iter().any(|e| matches!(e,
        Event::HeroAbility(HeroAbilityEvent::JuliasGift { amount, .. }) if amount.to_bits() == 0x3603_126f)));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::Heal { .. })))
    );
    w.tick += 1;
    w.entities.set_hp(ARDAN, 1.);
    events.clear();
    w.hurt(RINGO, 1, ARDAN, 100., DamageSchool::True, &mut events);
    let gift = events
        .iter()
        .position(|e| matches!(e, Event::HeroAbility(HeroAbilityEvent::JuliasGift { .. })))
        .unwrap();
    let death = events
        .iter()
        .position(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id: 1, .. })))
        .unwrap();
    assert!(gift < death);
    assert_eq!(w.entities.hp(ARDAN), 0.);
}
