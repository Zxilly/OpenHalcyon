use super::*;

const COST: f32 = 12.5;
const PERIOD: u64 = TICK_HZ / 2;
use crate::{
    BasicItem, CastTarget, CombatEvent, Event, ItemEvent, Position, ProgressionEvent, World,
};
use halcyon_data::GameData;

fn lane(rank: u8, rage: f32) -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(260, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Hero016", data).unwrap();
    world.select_hero(1, "Ringo", data).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world.tick = 30 * TICK_HZ;
    world.entities.set_ability_ranks(0, [1, 1, rank]);
    world.entities.set_position(0, Position { x: 0., y: 4. });
    world.entities.set_position(1, Position { x: 1., y: 4. });
    world.entities[1].stats.armor = 0.;
    world.set_kit_resource(0, rage, 0., &mut Vec::new());
    let mut events = Vec::new();
    world
        .kit_execute_release(0, AbilitySlot::C, rank, CastTarget::SelfCast, &mut events)
        .unwrap();
    assert!(damage(&events).is_empty());
    assert_eq!(world.kit_resource(1), rage - COST);
    world
}

fn damage(events: &[Event]) -> Vec<(u32, f32)> {
    events
        .iter()
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                amount,
                effect: ImpactEffect::RonaRedMist,
                presentation: Some(presentation),
                ..
            }) => {
                assert_eq!(presentation.school, DamageSchool::Weapon);
                Some((target, amount))
            }
            _ => None,
        })
        .collect()
}

fn tick_at(world: &mut World, due: &mut u64, at: u64) -> (bool, Vec<Event>) {
    world.tick = at;
    let mut events = Vec::new();
    let active = pulse(&mut HeroKitContext::new(world, &mut events, 0), due, 1.9);
    (active, events)
}

#[test]
fn prepaid_boundaries_do_not_drift_or_scale_the_last_hit_by_remaining_rage() {
    for (rage, late) in [(50., 0), (51., 2), (60., 2), (62., 7)] {
        let mut w = lane(1, rage);
        let start = w.tick;
        let mut due = start + PERIOD;
        for n in 1..=3 {
            let (active, events) = tick_at(&mut w, &mut due, start + n * PERIOD + 1);
            assert!(active);
            assert_eq!(damage(&events), [(2, 125.)]);
            assert_eq!(due, start + (n + 1) * PERIOD);
        }
        w.entities[0].item_stats.cooldown = 0.15;
        let (active, events) = tick_at(&mut w, &mut due, start + 4 * PERIOD + late);
        assert!(!active);
        let reset = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    Event::Progression(ProgressionEvent::SecondaryResource {
                        id: 1,
                        current: 0.,
                        max: 100.,
                        ..
                    })
                )
            })
            .unwrap();
        let tail = damage(&events[..reset]);
        if late == 0 {
            assert!(tail.is_empty());
        } else {
            assert_eq!(tail, [(2, late as f32 * 12.5)]);
        }
        assert_eq!(damage(&events[reset..]), [(2, 125.)]);
        assert_eq!(w.kit_resource(1), 0.);
        assert_eq!(w.rona_whirlwind_buffs(1), Some((4, Some(1.))));
        assert_eq!(w.rona_red_mist_cooldown(1), Some(10.625));
        assert_eq!(w.actor_cooldowns(1).unwrap()[2], w.tick + 213);
    }
}

#[test]
fn dynamic_weapon_damage_respects_lane_units_and_structure_guards() {
    let mut w = lane(3, 100.);
    let mut due = w.tick + PERIOD;
    let start = w.tick;
    let center = w.entities.position(0);
    let structure = |slot: u8| {
        w.entities
            .iter()
            .position(|e| w.aral_structure_slot(e.id) == Some(slot))
            .unwrap()
    };
    let [crystal, guard1, guard2, inner, outer] = [9, 11, 12, 14, 15].map(structure);
    w.entities.set_position(crystal, center);
    w.entities.set_position(
        outer,
        Position {
            x: 2.8,
            y: center.y,
        },
    );
    w.entities.set_position(inner, center);
    w.entities[inner].stats.armor = 58.;
    w.entities[outer].stats.armor = 45.;
    w.entities.set_position(3, center);
    w.entities[3].kind = Kind::Minion;
    w.entities[3].stats.armor = 0.;
    w.entities.set_position(2, center);
    let (_, events) = tick_at(&mut w, &mut due, start + PERIOD);
    let hits = damage(&events);
    assert_eq!(hits.len(), 3, "{hits:?}");
    assert_eq!(hits[..2], [(4, 112.5), (2, 225.)]);
    assert_eq!(hits[2].0, w.entities[outer].id);
    assert!((hits[2].1 - 225. * 100. / 145.).abs() < 0.001);
    w.entities.set_hp(outer, 0.);
    let (_, events) = tick_at(&mut w, &mut due, start + 2 * PERIOD);
    let hits = damage(&events);
    assert_eq!(hits.len(), 3);
    assert_eq!(hits[2].0, w.entities[inner].id);
    assert!((hits[2].1 - 142.40506).abs() < 0.001, "{hits:?}");
    for i in [inner, guard1, guard2] {
        w.entities.set_hp(i, 0.);
    }
    // The two purchased items supply +120. The hero hit adds another
    // five between the two 041E records (#84721, #84724, #84728).
    let home = w.aral_hero_pad(1).unwrap();
    w.entities.set_position(0, home);
    w.entities.set_gold(0, 20_000);
    for item in [BasicItem::SerpentMask, BasicItem::BreakingPoint] {
        w.purchase(1, item).unwrap();
    }
    w.entities.set_position(0, center);
    w.entities[1].stats.armor = 160.01;
    for (n, wp, expected) in [(3, 120., 327.), (4, 125., 331.25)] {
        assert_eq!(w.hero_stat_layers(0).wp_bonus, wp);
        let (_, events) = tick_at(&mut w, &mut due, start + n * PERIOD);
        let hits = damage(&events);
        assert_eq!(hits.last(), Some(&(w.entities[crystal].id, expected)));
        let change = events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    Event::Item(ItemEvent::EquipmentStacks {
                        actor: 1,
                        kind: BasicItem::BreakingPoint,
                        delta: 5.,
                        ..
                    })
                )
            })
            .unwrap();
        assert!(damage(&events[..change]).iter().any(|(id, _)| *id == 2));
        assert_eq!(
            damage(&events[change..]),
            [(w.entities[crystal].id, expected)]
        );
    }
}
