use crate::AbilitySlot;
use crate::CastTarget;
use crate::Command;
use crate::Entity;
use crate::Event;
use crate::Position;
use crate::Room;
use crate::World;
use crate::ecs::rules::Layout;
use crate::ecs::score::DamageSchool;
use halcyon_data::GameData;

#[test]
fn ordinary_damage_keeps_captain_state_unallocated_and_checkpoint_stable() {
    let mut world = World::new(29, 6);
    world.hurt(2, 1, 0, 10., DamageSchool::Weapon, &mut Vec::new());
    assert!(
        world
            .entities
            .status(0)
            .captain_effects
            .read()
            .stormguard
            .is_none()
    );
    let checkpoint = world.state_digest();
    world.entities.status_mut(0).captain_effects.arm();
    assert_eq!(checkpoint, world.state_digest());
    println!(
        "entity={} status={} active_captain={}",
        size_of::<Entity>(),
        size_of::<crate::combat::Status>(),
        size_of::<crate::combat::CaptainState>(),
    );
}

fn room(hero: &str) -> World {
    let data = GameData::builtin();
    let mut w = World::from_data(29, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.select_hero(0, hero, data).unwrap();
    w.use_aral_lane().unwrap();
    for i in 0..w.entities.len().min(6) {
        w.entities.set_position(
            i,
            Position {
                x: i as f32 * 2.,
                y: 0.,
            },
        );
        let mut vitals = w.entities.vitals(i);
        vitals.hp = 2500.;
        vitals.max_hp = 2500.;
        w.entities.set_vitals(i, vitals);
        w.entities[i].stats.shield = 0.;
    }
    w.entities.set_level(0, 6);
    w.entities.set_skill_points(0, 3);
    w.entities.set_energy(0, 900.);
    w
}
fn cast(
    w: &mut Room<'_>,
    slot: AbilitySlot,
    target: CastTarget,
    delay: u64,
    events: &mut Vec<Event>,
) {
    w.command(1, Command::Learn(slot)).unwrap();
    w.command(1, Command::Cast { slot, target }).unwrap();
    w.tick += delay;
    w.advance_cast(0, events);
}
#[test]
fn wolf_maw_hits_the_first_body_once_pulls_over_time_and_cannot_reach_an_ally() {
    let mut w = room("Yates");
    let mut out = vec![];
    w.entities.set_position(1, Position { x: 5., y: 0. });
    w.entities.set_position(3, Position { x: 3., y: 0. });
    w.entities.set_position(2, Position { x: 1., y: 0. });
    let hp = w.entities.hp(3);
    cast(
        &mut w,
        AbilitySlot::A,
        CastTarget::Point(Position { x: 9., y: 0. }),
        1,
        &mut out,
    );
    assert_eq!(w.entities.energy(0), 820.);
    for _ in 0..10 {
        w.tick += 1;
        w.advance_flail(0, &mut out);
    }
    assert_eq!(w.entities.hp(3), hp - 165.);
    assert!((w.entities.position(3).x - 1.2).abs() < 0.001);
    assert_eq!(w.entities.hp(1), hp);
    assert_eq!(w.entities.hp(2), hp);
    assert!(w.entities.status(0).captain_effects.read().flail.is_none());
}
#[test]
fn iron_mandate_channels_can_cancel_and_only_affects_the_landing_circle() {
    let mut w = room("Yates");
    let mut out = vec![];
    w.entities[0].item_stats.crystal = 40.;
    let p = Position { x: 12., y: 0. };
    w.entities.set_position(1, Position { x: 18., y: 0. });
    w.entities.set_position(3, Position { x: 18.1, y: 0. });
    w.entities.set_position(2, p);
    w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
    let c = Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::Point(p),
    };
    w.command(1, c).unwrap();
    w.command(1, Command::Stop).unwrap();
    assert_eq!(w.entities.energy(0), 900.);
    w.command(1, c).unwrap();
    w.tick = 19;
    w.advance_cast(0, &mut out);
    assert_eq!(w.entities.position(0), Position::default());
    w.tick = 20;
    w.advance_cast(0, &mut out);
    assert_eq!(w.entities.position(0), p);
    assert_eq!(w.entities.energy(0), 800.);
    assert_eq!(w.entities.status(2).barrier, 300.);
    assert_eq!(w.entities.status(1).generic_slow_until(), 80);
    assert_eq!(w.entities.status(1).active_slow_factor(w.tick), 0.7);
    assert!(w.entities.hp(1) < 2500.);
    assert_eq!(w.entities.hp(3), 2500.);
}
#[test]
fn stormguard_caps_the_burst_shares_only_the_excess_and_pulses() {
    let mut w = room("Catherine");
    let mut out = vec![];
    cast(&mut w, AbilitySlot::B, CastTarget::SelfCast, 1, &mut out);
    let cap = 2500. * 0.075;
    w.hurt(2, 1, 0, cap + 300., DamageSchool::Weapon, &mut out);
    assert_eq!(w.entities.hp(0), 2500. - cap);
    for j in [1, 3, 5] {
        assert_eq!(w.entities.hp(j), 2400.)
    }
    w.tick = 21;
    w.advance_stormguard(0, &mut out);
    assert_eq!(w.entities.hp(1), 2355.);
    assert_eq!(w.entities.hp(3), 2400.);
    w.tick = 78;
    w.hurt(2, 1, 0, cap + 300., DamageSchool::Weapon, &mut out);
    assert_eq!(w.entities.hp(0), 2500. - cap - cap - 300.);
}
#[test]
fn blast_tremor_hits_only_the_forward_sector_and_silence_permits_basic_actions() {
    let mut w = room("Catherine");
    let mut out = vec![];
    w.entities.set_position(3, Position { x: 0., y: 4. });
    w.entities.set_position(5, Position { x: 11.1, y: 0. });
    cast(
        &mut w,
        AbilitySlot::C,
        CastTarget::Point(Position { x: 10., y: 0. }),
        20,
        &mut out,
    );
    assert_eq!(w.entities.hp(1), 2100.);
    assert_eq!(w.entities.status(1).silence.until(), 50);
    assert_eq!(w.entities.hp(3), 2500.);
    assert_eq!(w.entities.hp(5), 2500.);
    assert_eq!(w.entities.hp(2), 2500.);
    assert_eq!(w.entities.status(0).reveal_until, 80);
    assert!(
        w.command(
            2,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(1)
            }
        )
        .is_err()
    );
    w.command(2, Command::Attack(1)).unwrap();
}
#[test]
fn iron_mandate_checks_landing_ground_and_releases_overdue_overwhelm_after_landing() {
    let mut w = room("Yates");
    let mut out = vec![];
    w.layout = Layout::Validation;
    w.entities.set_position(0, Position { x: 16., y: 3. });
    w.entities.set_position(1, Position { x: 25., y: 3. });
    w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
    assert!(
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(w.entities.position(1))
            }
        )
        .is_err()
    );
    cast(&mut w, AbilitySlot::B, CastTarget::SelfCast, 1, &mut out);
    w.tick = 22;
    w.command(1, Command::Learn(AbilitySlot::C)).unwrap();
    assert!(
        w.command(
            1,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(Position { x: 19., y: 3. })
            }
        )
        .is_err()
    );
    let landing = w.entities.position(1);
    w.command(
        1,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(landing),
        },
    )
    .unwrap();
    for _ in 0..19 {
        w.step();
    }
    assert_eq!(w.entities.status(1).stun.until(), 0);
    assert_eq!(w.entities.position(0).x, 16.);
    assert!(
        w.entities
            .status(0)
            .captain_effects
            .read()
            .overwhelm
            .is_some()
    );
    w.step();
    assert_eq!(w.entities.position(0), landing);
    assert_eq!(w.entities.status(1).stun.until(), 58);
    assert!(
        w.entities
            .status(0)
            .captain_effects
            .read()
            .overwhelm
            .is_none()
    );
}
#[test]
fn captain_bots_choose_each_learned_slot_through_the_common_command_path() {
    for (hero, slot, self_cast) in [
        ("Catherine", AbilitySlot::A, true),
        ("Catherine", AbilitySlot::B, true),
        ("Catherine", AbilitySlot::C, false),
        ("Yates", AbilitySlot::A, false),
        ("Yates", AbilitySlot::B, true),
        ("Yates", AbilitySlot::C, false),
    ] {
        let mut w = room(hero);
        w.command(1, Command::Learn(slot)).unwrap();
        w.entities[0].bot = true;
        let action = w.decide(0);
        let expected = if self_cast {
            CastTarget::SelfCast
        } else {
            CastTarget::Point(w.entities.position(1))
        };
        assert_eq!(
            action,
            Command::Cast {
                slot,
                target: expected
            },
            "{hero} {slot:?}"
        );
        w.order(0, action).unwrap();
    }
}

#[test]
fn wolf_maw_pull_and_iron_mandate_emit_forced_move_events() {
    use crate::{CombatEvent, ForcedMoveKind};

    let mut w = room("Yates");
    let mut pull_events = Vec::new();
    w.entities.set_position(1, Position { x: 6.0, y: 0.0 });
    w.entities.set_position(3, Position { x: 18.0, y: 0.0 });
    w.entities.set_position(5, Position { x: 20.0, y: 0.0 });
    let victim_id = w.entities[1].id;
    let yates_id = w.entities[0].id;
    cast(
        &mut w,
        AbilitySlot::A,
        CastTarget::Point(Position { x: 9.0, y: 0.0 }),
        1,
        &mut pull_events,
    );
    for _ in 0..10 {
        w.tick += 1;
        w.advance_flail(0, &mut pull_events);
    }
    let pulls: Vec<_> = pull_events
        .iter()
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                source,
                kind: ForcedMoveKind::Pull,
                origin,
                destination,
                speed,
                duration_seconds,
                ..
            }) => Some((actor, source, origin, destination, speed, duration_seconds)),
            _ => None,
        })
        .collect();
    assert_eq!(
        pulls.len(),
        1,
        "Wolf's Maw pull must announce one ForcedMoveKind::Pull: {pull_events:?}"
    );
    assert_eq!((pulls[0].0, pulls[0].1), (victim_id, yates_id));
    assert!((pulls[0].2.x - 6.0).abs() < 0.01);
    assert!((pulls[0].3.x - w.entities.position(1).x).abs() < 0.01);
    assert!(pulls[0].4 > 0.0 && pulls[0].5 > 0.0);

    let mut blink_events = Vec::new();
    let landing = Position { x: 12.0, y: 0.0 };
    w.land_mandate(0, 0, landing, &mut blink_events);
    assert!(
        blink_events.iter().any(|e| matches!(
            *e,
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                source,
                kind: ForcedMoveKind::Blink,
                destination,
                ..
            }) if actor == yates_id && source == yates_id && destination.dist(landing) < 0.01
        )),
        "Iron Mandate landing must emit ForcedMoveKind::Blink: {blink_events:?}"
    );
}
