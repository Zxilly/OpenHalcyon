use super::*;
use crate::heroes::engine::BuffStatKind;
use crate::{AbilitySlot, World};
use halcyon_data::GameData;

fn room() -> World {
    let data = GameData::builtin();
    let mut w = World::from_data(601, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    for (seat, name) in [(0, "Fortress"), (1, "Ringo"), (2, "Fortress")] {
        w.select_hero(seat, name, data).unwrap();
    }
    w.use_blitz().unwrap();
    w.install_map_data(data).unwrap();
    w.enable_builtin_hero_kits();
    w.tick = 16 * TICK_HZ;
    for (i, x) in [0., 2., 0., 4., 0., 5.].into_iter().enumerate() {
        w.entities[i].bot = false;
        w.entities.set_position(i, Position { x, y: 0. });
        w.entities.set_ability_ranks(i, [1, 1, 1]);
    }
    w
}

fn pack(w: &mut World, caster: usize, events: &mut Vec<Event>) -> Vec<usize> {
    w.kit_execute_release(caster, AbilitySlot::C, 1, CastTarget::SelfCast, events)
        .unwrap();
    let indices: Vec<_> = w
        .living_summons(w.entities[caster].id, Species::Wolf)
        .map(|(id, _)| w.index(id).unwrap())
        .collect();
    assert_eq!(indices.len(), 3);
    indices
}

fn deaths(events: &[Event], actor: u32) -> usize {
    events.iter().filter(|event| matches!(event, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == actor)).count()
}

#[test]
fn a_pack_divides_living_heroes_by_owner_and_releases_dead_targets() {
    let mut w = room();
    let mut events = Vec::new();
    let one = pack(&mut w, 0, &mut events);
    let two = pack(&mut w, 2, &mut events);
    let targets = |world: &World, wolves: &[usize]| {
        let mut targets: Vec<_> = wolves
            .iter()
            .filter_map(|&i| world.entities.attack_target(i))
            .collect();
        targets.sort_unstable();
        targets
    };
    w.step();
    for wolves in [&one, &two] {
        assert_eq!(targets(&w, wolves), [2, 4, 6]);
    }
    w.entities.set_hp(1, 0.);
    w.step();
    assert_eq!(targets(&w, &one), [4, 6]);
    // Dead minions leave the ordered ECS index at the end of the tick.
    let ids = one.iter().map(|&i| w.entities[i].id).collect::<Vec<_>>();
    let others = two.iter().map(|&i| w.entities[i].id).collect::<Vec<_>>();
    w.entities.set_hp(0, 0.);
    let events = w.step();
    for &id in &ids {
        assert_eq!(deaths(&events, id), 1);
        assert!(w.index(id).is_none());
    }
    assert!(
        others
            .iter()
            .all(|&id| w.index(id).is_some_and(|i| w.entities.hp(i) > 0.))
    );
    let events = w.step();
    assert!(ids.iter().all(|&id| deaths(&events, id) == 0));
}

#[test]
fn wolf_protection_is_bound_to_the_spawn_and_splits_weapon_from_spell_damage() {
    use crate::combat::shot::{Part, Weapon};
    use crate::ecs::progression::AttackDamage;
    let mut w = room();
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    ctx.add_buff(0, BuffStatKind::Armor, 50., 3.);
    ctx.add_buff(0, BuffStatKind::Shield, 25., 3.);
    let wolves = pack(&mut w, 0, &mut events);
    let i = wolves[0];
    let stats = w.entities[i].stats;
    assert_eq!((stats.armor, stats.shield), (160., 155.));
    let hp = w.entities.hp(i);
    let id = w.entities[i].id;
    let shooter = w.entities[1].id;
    // Attack power, a critical hit, and two components of the same shot
    // must all leave a full-health wolf alive until the third attack.
    let weapon = Weapon {
        damage: 12.,
        critical: true,
        primary: true,
        released_at: Some(w.tick),
    };
    let bonus = AttackDamage {
        shot: Some(Part::Bonus(weapon)),
        ..(DamageSchool::Crystal, false).into()
    };
    w.hurt_attack_bonus(shooter, 1, i, hp * 4., bonus, &mut events);
    let attack = AttackDamage {
        shot: Some(Part::Weapon { opening_hp: hp }),
        ..(DamageSchool::Weapon, true).into()
    };
    w.hurt_basic_with_critical(shooter, 1, i, 12., attack, &mut events);
    assert!((w.entities.hp(i) - 2. * hp / 3.).abs() < 0.001);
    w.hurt_basic(shooter, 1, i, hp * 4., DamageSchool::Weapon, &mut events);
    assert!((w.entities.hp(i) - hp / 3.).abs() < 0.001);
    w.hurt_basic(shooter, 1, i, 1., DamageSchool::Weapon, &mut events);
    assert_eq!(w.entities.hp(i), 0.);
    assert_eq!(deaths(&events, id), 1);
    let i = wolves[1];
    w.hurt(shooter, 1, i, 27., DamageSchool::Crystal, &mut events);
    assert_eq!(w.entities.hp(i), hp - 27.);
    let turret = AttackDamage {
        npc_source_kind: Some(Kind::Tower),
        ..(DamageSchool::Weapon, false).into()
    };
    w.hurt_basic_with_critical(9999, 1, i, 1., turret, &mut events);
    assert!((w.entities.hp(i) - (hp * 0.25 - 27.)).abs() < 0.001);
    let independent = w.spawn_with_stats(0, Kind::Minion, stats, Position { x: 1., y: 0. }, false);
    let other = w.index(independent).unwrap();
    w.hurt_basic(shooter, 1, other, 12., DamageSchool::Weapon, &mut events);
    assert_eq!(w.entities.hp(other), hp - 12.);
    let replacement = pack(&mut w, 0, &mut events);
    assert!(replacement.iter().all(|i| !wolves.contains(i)));
    assert!(
        wolves
            .iter()
            .all(|&i| deaths(&events, w.entities[i].id) == 1)
    );
    assert_eq!(w.entities.hp(other), hp - 12.);
}
