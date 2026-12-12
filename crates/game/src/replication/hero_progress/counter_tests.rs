use super::*;
use halcyon_sim::{Command, LifecycleEvent, Position};

fn assert_frames(out: &[Message], fixture: &[(u16, &str)]) {
    assert_eq!(out.len(), fixture.len());
    for (m, (opcode, bytes)) in out.iter().zip(fixture) {
        let expected = (0..bytes.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&bytes[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(m.opcode, *opcode);
        assert_eq!(m.body, expected);
    }
}

#[test]
fn aral_credited_death_and_shared_assist_preserve_pair_order() {
    let mut world = World::new(15, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 0, 1, 0, 1, 1]).unwrap();
    world.use_aral_lane().unwrap();
    let mut out = Vec::new();
    let death = LifecycleEvent::Death { id: 1, killer: 6 }.into();
    append_combat(&mut out, &world, &death, |_| true);
    for id in [5, 3] {
        let assist = ProgressionEvent::Assist { id, shared: true }.into();
        assert!(append(&world, &mut out, &assist, |_| true));
    }
    // ff8a37e1 #9434, retaining only the two counter opcodes.
    assert_frames(
        &out[1..],
        &[
            (0x41c, "000005dcffffffff3f8000002a000000000000000000"),
            (0x41d, "000005dc3f8000000a0001000000"),
            (0x41c, "000005e1ffffffff3f80000029000000000000000000"),
            (0x41d, "000005e13f800000090001000000"),
            (0x41d, "000005e03f8000000b0001000000"),
            (0x41d, "000005e03f0000000c0001000000"),
            (0x41d, "000005de3f8000000b0001000000"),
            (0x41d, "000005de3f0000000c0001000000"),
        ],
    );
    out.clear();
    let assist = ProgressionEvent::Assist {
        id: 2,
        shared: false,
    }
    .into();
    assert!(append(&world, &mut out, &assist, |_| false));
    assert!(out.is_empty());
    append(&world, &mut out, &assist, |_| true);
    // ff8a37e1 #39245, one helper.
    assert_frames(
        &out,
        &[
            (0x41d, "000005dd3f8000000b0001000000"),
            (0x41d, "000005dd3f8000000c0001000000"),
        ],
    );
}

#[test]
fn rise_uncredited_tower_death_only_changes_the_death_total() {
    let mut world = World::new(3, 10);
    world.use_sovereigns_rise_5v5(None).unwrap();
    let mut out = Vec::new();
    let death = LifecycleEvent::Death {
        id: 1,
        killer: 2009,
    }
    .into();
    append_combat(&mut out, &world, &death, |_| true);
    // c65272bb #14430 and #29774 with the victim mapped to seat 0.
    assert_frames(
        &out[1..],
        &[(0x41c, "000005dcffffffff3f8000002a000000000000000000")],
    );
    out.clear();
    for (id, ambient) in [(1, false), (2, true)] {
        let event = ProgressionEvent::CreepScore { id, ambient }.into();
        append(&world, &mut out, &event, |_| true);
    }
    // c65272bb #11008, last hit then ambient credit.
    assert_frames(
        &out,
        &[
            (0x41d, "000005dc3f8000000e0001000000"),
            (0x41d, "000005dc3f8000000f0001000000"),
            (0x41d, "000005dd3f8000000d0001000000"),
        ],
    );
}

#[test]
fn rise_death_resets_only_a_nonempty_streak_and_never_replays_it() {
    let mut world = World::new(3, 10);
    world.use_sovereigns_rise_5v5(None).unwrap();
    for (killer, victim) in [(1, 2), (4, 1)] {
        world
            .entities
            .set_position(killer - 1, Position { x: 0., y: 0. });
        world
            .entities
            .set_position(victim - 1, Position { x: 1., y: 0. });
        world.entities.set_hp(victim - 1, 0.1);
        world
            .command(killer as u32, Command::Attack(victim as u32))
            .unwrap();
        let death =
            (0..12)
                .find_map(|_| {
                    world.step().into_iter().find(|e| matches!(e,
                Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == victim as u32
            ))
                })
                .expect("hero death");
        let mut live = Vec::new();
        append_combat(&mut live, &world, &death, |_| true);
        if victim == 1 {
            assert_frames(
                &live[1..],
                &[
                    (0x41c, "000005dcffffffff3f8000002a000000000000000000"),
                    (0x41d, "000005dc3f8000000a0001000000"),
                    (0x41d, "000005dc00000000090101000000"),
                    (0x41c, "000005dfffffffff3f80000029000000000000000000"),
                    (0x41d, "000005df3f800000090001000000"),
                ],
            );
        }
        let mut baseline = Vec::new();
        append_counter_snapshot(&mut baseline, &world, killer as u32);
        assert!(baseline.is_empty());
    }
}
