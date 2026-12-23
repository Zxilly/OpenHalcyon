//! The passive senses moving heroes that Ylva's team cannot see.
use crate::{Command, Event, HeroAbilityEvent, Kind, Position, TICK_HZ, World};
use halcyon_data::GameData;

const YLVA: usize = 0;
const PREY: usize = 1;
const INTERVAL: u64 = 2 * TICK_HZ;
/// Two seconds between pulses leave the prey this many ticks to get moving.
const APPROACH: u64 = 3;

#[derive(Debug, PartialEq)]
struct Pulse {
    tick: u64,
    target: u32,
    duration: f32,
}

fn at(x: f32, y: f32) -> Position {
    Position { x, y }
}

fn room(ylva: Position) -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(19, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.select_hero(YLVA, "Ylva", data).unwrap();
    world.select_hero(PREY, "Caine", data).unwrap();
    world.use_aral_lane().unwrap();
    world.install_map_data(data).unwrap();
    world.enable_builtin_hero_kits();
    for i in 0..world.entities.len() {
        world.entities[i].bot = false;
        // Nobody else may lend sight or draw attacks near the pair.
        if i != YLVA && i != PREY && world.entities[i].kind == Kind::Hero {
            let x = if world.entities[i].team == 0 {
                -78.
            } else {
                79.
            };
            world.entities.set_position(i, at(x, 0.));
        }
    }
    world.entities.set_position(YLVA, ylva);
    world
}

fn step(world: &mut World) -> Vec<Pulse> {
    let events = world.step();
    let tick = world.tick;
    events
        .into_iter()
        .filter_map(|event| match event {
            Event::HeroAbility(HeroAbilityEvent::YlvaPerkDetected {
                source,
                target,
                duration,
            }) => {
                assert_eq!(source, world.entities[YLVA].id);
                Some(Pulse {
                    tick,
                    target,
                    duration,
                })
            }
            _ => None,
        })
        .collect()
}

/// Puts the prey at `from` shortly before a scan and reports that scan.
fn scan(world: &mut World, from: Position, to: Option<Position>) -> Vec<Pulse> {
    world.entities.set_position(PREY, at(60., 0.));
    while world.tick % INTERVAL != INTERVAL - APPROACH {
        assert!(step(world).is_empty(), "the prey is out of reach");
    }
    world.entities.set_position(PREY, from);
    let prey = world.entities[PREY].id;
    let order = to.map_or(Command::Stop, Command::MoveTo);
    world.command(prey, order).unwrap();
    let mut pulses = vec![];
    for _ in 0..APPROACH {
        pulses.extend(step(world));
    }
    assert!(world.tick.is_multiple_of(INTERVAL));
    pulses
}

fn distance(world: &World) -> f32 {
    world
        .entities
        .position(YLVA)
        .dist(world.entities.position(PREY))
}

fn sensed(world: &World) -> Vec<Pulse> {
    vec![Pulse {
        tick: world.tick,
        target: world.entities[PREY].id,
        duration: 1.0,
    }]
}

fn assert_still_hidden(world: &World) {
    assert!(!world.visible_index(0, PREY));
    assert_eq!(world.entities.status(PREY).reveal_until, 0);
}

fn assert_walking(world: &World) {
    let walked = |tick| world.entities.walked_position(PREY, tick).is_some();
    assert!(walked(world.tick) || walked(world.tick - 1));
}

/// Inside the brush beside the lane.
const BRUSH: Position = Position { x: -21., y: -4.5 };

/// Crosses the lane so that the distance to Ylva stays almost constant.
fn across(x: f32) -> [Position; 2] {
    [at(x, -1.7), at(x, -0.3)]
}

#[test]
fn ylva_senses_a_hero_moving_through_brush_without_revealing_it() {
    let mut world = room(at(-10., -1.));
    let pulses = scan(&mut world, BRUSH, Some(at(BRUSH.x + 2.5, BRUSH.y)));
    assert!(world.in_brush(world.entities.position(PREY)));
    assert!((9.0..12.0).contains(&distance(&world)));
    assert_still_hidden(&world);
    assert_eq!(pulses, sensed(&world));
    step(&mut world);
    assert_still_hidden(&world);
}

#[test]
fn ylva_senses_a_hero_moving_in_fog_up_to_twenty_metres() {
    let mut world = room(at(-14., -1.));
    let [from, to] = across(5.85);
    let pulses = scan(&mut world, from, Some(to));
    assert!((19.8..20.0).contains(&distance(&world)));
    assert_still_hidden(&world);
    assert_eq!(pulses, sensed(&world));

    let [from, to] = across(7.);
    let pulses = scan(&mut world, from, Some(to));
    assert!((21.0..21.1).contains(&distance(&world)));
    assert_walking(&world);
    assert_still_hidden(&world);
    assert_eq!(pulses, []);
}

#[test]
fn ylva_ignores_stationary_and_visible_heroes() {
    let mut world = room(at(-10., -1.));
    assert_eq!(scan(&mut world, BRUSH, None), []);
    assert!((9.0..12.0).contains(&distance(&world)));
    assert_still_hidden(&world);

    let pulses = scan(&mut world, at(-4., -1.), Some(at(-1., -1.)));
    assert!(world.visible_index(0, PREY));
    assert_walking(&world);
    assert_eq!(pulses, []);
}

#[test]
fn ylva_pulses_once_every_two_seconds() {
    let mut world = room(at(-14., -1.));
    let ends = across(5.85);
    let mut pulses = scan(&mut world, ends[0], Some(ends[1]));
    let prey = world.entities[PREY].id;
    for tick in 0..3 * INTERVAL {
        let goal = ends[usize::from(tick / 3 % 2 == 1)];
        world.command(prey, Command::MoveTo(goal)).unwrap();
        pulses.extend(step(&mut world));
        assert_walking(&world);
        assert_still_hidden(&world);
    }
    assert_eq!(pulses.len(), 4);
    for pair in pulses.windows(2) {
        assert_eq!(pair[1].tick - pair[0].tick, INTERVAL);
    }
}
