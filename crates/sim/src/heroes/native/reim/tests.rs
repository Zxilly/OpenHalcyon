use super::*;
use crate::{BasicItem, CombatEvent, Position, SimBuffKind, World};
use halcyon_data::GameData;
use std::num::NonZeroU8;

fn aral(level: u8) -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(8033, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Reim", data).unwrap();
    world.select_hero(1, "Ringo", data).unwrap();
    world.enable_builtin_hero_kits();
    world.use_aral_lane().unwrap();
    world.tick = 30 * TICK_HZ;
    world.entities.set_level(0, level);
    world.entities[0].item_stats.crystal = 30.;
    world.entities[1].stats.shield = 0.;
    world
        .set_named_talent(
            1,
            Some(("Talent_Reim_LongWinter", NonZeroU8::new(10).unwrap())),
            data,
        )
        .unwrap();
    assert!((world.native_crystal(0) - 41.25).abs() < 0.001);
    world
}

fn hit(events: &[Event], effect: ImpactEffect) -> Option<(f32, f32)> {
    let at = events.iter().position(|e| {
        matches!(e,
            Event::Combat(CombatEvent::Damage { source: 1, effect: got, .. }) if *got == effect
        )
    })?;
    let Event::Combat(CombatEvent::Damage { amount, .. }) = events[at] else {
        unreachable!()
    };
    // A first hit can also remove travel before its damage.
    let gain = events[..at]
        .iter()
        .rev()
        .find_map(|e| match *e {
            Event::HeroAbility(HeroAbilityEvent::ReimFortified {
                source: 1, amount, ..
            }) => Some(amount),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing grant before {effect:?}: {events:?}"));
    Some((gain, amount))
}

#[test]
fn frostguard_refresh_keeps_the_next_pulse_and_independent_targets() {
    // ARAL 01 #31553..31681. Refresh on the very frame a pulse is due.
    let mut w = aral(8);
    let stats = w.stats[4];
    w.spawn_lane_minion(1, stats, Position { x: 1., y: 4. }, &mut vec![]);
    let minion = w.entities.len() - 1;
    let mut hits = vec![];
    let start = w.tick;
    for step in 0..=100 {
        w.tick = start + step;
        let mut events = vec![];
        if step == 0 || step == 18 {
            frost(&mut HeroKitContext::new(&mut w, &mut events, 0), 1);
            assert_eq!(w.entities.spells::<Frost>().count(), 1);
        }
        if step == 4 {
            frost(&mut HeroKitContext::new(&mut w, &mut events, 0), minion);
            assert_eq!(w.entities.spells::<Frost>().count(), 2);
        }
        w.advance_spell_family::<Frost>(&mut events);
        if let Some((gain, damage)) = hit(&events, ImpactEffect::ReimFrost) {
            if step == 12 {
                assert_eq!(gain, 1.);
                w.entities.set_hp(minion, 0.);
            } else {
                assert!((gain - 0.15 * damage).abs() < 0.001);
                if step < 96 {
                    assert!((damage - 24.28125).abs() < 0.001);
                } else {
                    assert!(damage > 0. && damage < 24.28125);
                }
                hits.push(step);
            }
        }
    }
    assert_eq!(hits, [8, 18, 28, 38, 48, 58, 68, 78, 88, 96]);
    assert!(w.entities.spells::<Frost>().next().is_none());
    assert!(w.entities.shield_state(0).fortified_health > 33.);
    assert!(
        !w.active_actor_buffs(1)
            .iter()
            .any(|b| b.kind == SimBuffKind::FortifiedHealth)
    );
}

#[test]
fn spellfire_and_frostguard_both_read_the_infused_crystal_on_a_live_mark() {
    // 01 #43385..43529. The 43492 infusion happens between ticks,
    // with neither 324 nor 657 refreshed until after these two hits.
    let mut w = aral(9);
    w.shop.enable_all_store_for_test();
    w.entities.set_gold(0, 20_000);
    w.purchase(1, BasicItem::Spellfire).unwrap();
    w.entities[0].item_stats.crystal = 130.;
    assert_eq!(w.native_crystal(0), 178.75);
    let mut events = vec![];
    w.hurt(1, 0, 1, 10., DamageSchool::Crystal, &mut events);
    let start = w.tick;
    for step in 1..=24 {
        w.tick = start + step;
        events.clear();
        if step == 16 {
            frost(&mut HeroKitContext::new(&mut w, &mut events, 0), 1);
        }
        if step == 20 {
            w.entities[0].item_stats.crystal += 570. / 11.;
        }
        crate::items::passives::advance_passives(&mut w, &mut events);
        w.advance_spell_family::<Frost>(&mut events);
        match step {
            10 | 20 | 24 => {
                let (effect, expected) = match step {
                    10 => (ImpactEffect::SpellfireBurn, 20.0625),
                    20 => (ImpactEffect::SpellfireBurn, 26.),
                    _ => (ImpactEffect::ReimFrost, 72.5),
                };
                let (gain, damage) = hit(&events, effect).expect("recorded pulse");
                assert!((damage - expected).abs() < 0.001, "{step}: {damage}");
                assert!((gain - expected * 0.15).abs() < 0.001);
            }
            _ => assert!(!events.iter().any(|event| matches!(
                event,
                Event::Combat(CombatEvent::Damage { source: 1, .. })
            ))),
        }
    }
    assert_eq!(
        w.entities
            .item_runtime(1)
            .unwrap()
            .spellfire_burn
            .unwrap()
            .cadence
            .next_due(crate::periodic::Tail::Prorate),
        Some(start + 30)
    );
}

#[test]
fn frostguard_discards_stale_grants_and_ignores_structures_and_non_aral() {
    let mut w = aral(4);
    let mut events = vec![];
    w.reim_fortified(1, 1, 100.1, &mut events);
    w.reim_fortified(1, 1, 84.75, &mut events);
    assert!((w.entities.shield_state(0).fortified_health - 27.7275).abs() < 0.001);
    w.tick = w.entities.hero_kit(0).unwrap().fortified_until;
    w.reim_fortified(1, 1, 84.75, &mut events);
    assert!((w.entities.shield_state(0).fortified_health - 12.7125).abs() < 0.001);
    let tower = w
        .entities
        .iter()
        .position(|a| a.kind == Kind::Tower)
        .unwrap();
    w.reim_fortified(1, tower, 100., &mut events);
    let mut fallback = World::new(1, 6);
    fallback.entities[0].type_id = EntityTemplate::Reim.as_raw();
    fallback.reim_fortified(1, 1, 100., &mut events);
    assert_eq!(events.len(), 3);
}
