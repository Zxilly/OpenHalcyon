use super::Status;
use crate::{CombatEvent, Event, SimBuffKind, World};

fn aral_controls() -> World {
    let data = halcyon_data::GameData::builtin();
    let mut w = World::from_data(77, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    for (i, hero) in [(0, "Lance"), (1, "Idris"), (2, "Varya")] {
        w.select_hero(i, hero, data).unwrap();
    }
    w.use_aral_lane().unwrap();
    w
}

#[test]
fn an_initial_scaled_stun_keeps_its_precision_without_double_granting() {
    use crate::heroes::engine::HeroKitContext;
    for mut world in [World::new(7, 6), aral_controls()] {
        let mut events = Vec::new();
        let now = world.tick;
        let target = world.entities[1].id;
        world.reconcile_sim_buffs(&mut events);
        events.clear();
        HeroKitContext::new(&mut world, &mut events, 0).apply_precise_stun(1, 0.123);
        world.reconcile_sim_buffs(&mut events);
        let [Event::Combat(CombatEvent::BuffApplied { buff, .. })] = &events[..] else {
            panic!("scaled stun: {events:?}");
        };
        assert_eq!(
            (buff.kind, buff.target, buff.remaining_seconds),
            (SimBuffKind::Stun, target, 0.123)
        );
        assert_eq!(world.entities.status(1).stun.effective().remaining(now), 2);
        let snapshot = world
            .active_actor_buffs(target)
            .into_iter()
            .find(|b| b.kind == SimBuffKind::Stun)
            .unwrap();
        assert_eq!(
            (snapshot.instance, snapshot.remaining_seconds),
            (buff.instance, 0.1)
        );
    }
}

#[test]
fn a_retired_actor_cannot_receive_a_downgraded_control_or_its_marker() {
    use crate::heroes::engine::HeroKitContext;
    let mut world = aral_controls();
    world.entities[1].type_id = halcyon_data::EntityTemplate::Phinn.as_raw();
    world.entities.set_hp(1, 0.);
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
    ctx.apply_stun_ticks(1, 30);
    ctx.apply_silence_ticks(1, 10);
    ctx.apply_root_ticks(1, 30);
    ctx.apply_slow_ticks(1, 0.5, 10);
    let status = world.entities.status(1);
    assert!(events.is_empty(), "{events:?}");
    assert!(!status.silence.active(world.tick));
    assert!(!status.root.active(world.tick));
    assert_eq!(status.active_slow_remaining(world.tick), 0);
}

#[test]
fn a_replacement_control_must_name_its_new_source_even_if_the_clock_shrinks() {
    use crate::heroes::engine::HeroKitContext;
    let mut world = aral_controls();
    let mut events = Vec::new();
    world.reconcile_sim_buffs(&mut events);
    events.clear();
    HeroKitContext::new(&mut world, &mut events, 0).apply_root_ticks(1, 20);
    world.reconcile_sim_buffs(&mut events);
    let [Event::Combat(CombatEvent::BuffApplied { buff: initial, .. })] = &events[..] else {
        panic!("{events:?}")
    };
    let id = initial.instance;
    events.clear();
    world.entities.status_mut(1).cleanse_controls();
    HeroKitContext::new(&mut world, &mut events, 2).apply_root_ticks(1, 5);
    world.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..],[
        Event::Combat(CombatEvent::BuffRemoved{target:2,instance,timed_out:false}),
        Event::Combat(CombatEvent::BuffApplied{ buff, .. })
    ] if *instance==id && (buff.source,buff.target,buff.instance,buff.remaining_seconds)==(3,2,id,0.25)),
        "{events:?}"
    );
}

#[test]
fn reapplying_at_the_deadline_starts_a_new_grant_instead_of_reviving_a_timer() {
    let mut w = World::new(7, 6);
    let mut events = Vec::new();
    w.entities.status_mut(0).slow_from(2, 0.4, 20, 0);
    w.reconcile_sim_buffs(&mut events);
    let actor = w.entities[0].id;
    let id = w
        .active_actor_buffs(actor)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::Slow)
        .unwrap()
        .instance;
    events.clear();
    w.tick = 20;
    w.entities.status_mut(0).slow_from(2, 0.4, 40, 20);
    w.reconcile_sim_buffs(&mut events);
    w.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..],[
        Event::Combat(CombatEvent::BuffRemoved{target,instance,timed_out:true}),
        Event::Combat(CombatEvent::BuffApplied{ buff, .. })
    ] if (*target,*instance)==(actor,id) && (buff.source,buff.target,buff.instance,buff.remaining_seconds)==(2,actor,id,1.)),
        "{events:?}"
    );
}

#[test]
fn renewing_a_lock_for_its_original_duration_uses_the_absolute_deadline() {
    let mut w = World::new(7, 6);
    let mut events = Vec::new();
    let actor = w.entities[0].id;
    w.entities.status_mut(0).root.apply(2, 20, 0);
    w.reconcile_sim_buffs(&mut events);
    let id = w
        .active_actor_buffs(actor)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::Root)
        .unwrap()
        .instance;
    events.clear();
    w.tick = 1;
    w.entities.status_mut(0).root.apply(2, 21, 1);
    w.reconcile_sim_buffs(&mut events);
    w.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..],[
        Event::Combat(CombatEvent::BuffUpdated{target,instance,remaining_seconds:Some(1.),stacks:None})
    ] if (*target,*instance)==(actor,id)),
        "{events:?}"
    );
    events.clear();
    // No intervening diff is necessary to identify a natural expiration.
    w.tick = 21;
    w.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..],[
        Event::Combat(CombatEvent::BuffRemoved{target,instance,timed_out:true})
    ] if (*target,*instance)==(actor,id)),
        "{events:?}"
    );
}

#[test]
fn cancelling_even_a_one_tick_lock_in_its_grant_tick_is_a_cleanse() {
    let mut w = World::new(7, 6);
    let mut events = Vec::new();
    let actor = w.entities[0].id;
    w.entities.status_mut(0).silence.apply(2, 1, 0);
    w.reconcile_sim_buffs(&mut events);
    let id = w
        .active_actor_buffs(actor)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::Silence)
        .unwrap()
        .instance;
    events.clear();
    w.entities.status_mut(0).cleanse_controls();
    w.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..],[
        Event::Combat(CombatEvent::BuffRemoved{target,instance,timed_out:false})
    ] if (*target,*instance)==(actor,id)),
        "{events:?}"
    );
}

#[test]
fn a_control_attempt_after_a_lethal_contact_cannot_interrupt_the_retired_actor() {
    use crate::heroes::engine::HeroKitContext;
    let mut w = aral_controls();
    w.entities.set_hp(1, 0.);
    let mut events = Vec::new();
    let before = w.next_id;
    HeroKitContext::new(&mut w, &mut events, 0).apply_stun_ticks(1, 30);
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(w.next_id, before);
    assert!(!w.entities.status(1).stun.active(w.tick));
}

#[test]
fn overlapping_stuns_keep_each_deadline_without_restarting_the_controller() {
    use crate::heroes::engine::HeroKitContext;
    // ARAL 00 #46742, #53679, #76231 and #87680. The remaining
    // Lance lock may be shorter OR longer than Varya's half second.
    for remaining in [14u64, 17, 2, 26, 10] {
        let mut w = aral_controls();
        w.tick = 100;
        let mut events = Vec::new();
        HeroKitContext::new(&mut w, &mut events, 0).apply_stun_ticks(1, remaining + 1);
        w.reconcile_sim_buffs(&mut events);
        let active = |w: &World| {
            w.active_actor_buffs(2)
                .into_iter()
                .filter(|b| b.kind == SimBuffKind::Stun)
                .collect::<Vec<_>>()
        };
        let first = active(&w)[0];
        w.tick += 1;
        events.clear();
        HeroKitContext::new(&mut w, &mut events, 2).apply_stun_ticks(1, 10);
        w.reconcile_sim_buffs(&mut events);
        let snapshot = active(&w);
        let [previous, next] = snapshot.as_slice() else {
            panic!("expected independent stun applications, got {snapshot:?}");
        };
        assert_eq!(
            (
                previous.source,
                previous.instance,
                previous.remaining_seconds
            ),
            (1, first.instance, remaining as f32 / crate::TICK_HZ as f32)
        );
        assert_eq!((next.source, next.remaining_seconds), (3, 0.5));
        assert_ne!(next.instance, previous.instance);
        assert!(!events.iter().any(|event| matches!(event, Event::Combat(
            CombatEvent::BuffApplied{ buff, .. }) if buff.kind == SimBuffKind::Stun
        )));
        assert!(!events.iter().any(|event| matches!(event, Event::Combat(
            CombatEvent::BuffUpdated{instance,..}) if *instance == first.instance
        )));
        assert_eq!(
            w.entities.status(1).stun.source(),
            Some(if remaining < 10 { 3 } else { 1 })
        );
        let start = w.tick;
        for d in 1..=remaining.max(10) {
            w.tick = start + d;
            events.clear();
            w.reconcile_sim_buffs(&mut events);
            let actual = active(&w);
            assert_eq!(
                actual.len(),
                usize::from(d < remaining) + usize::from(d < 10)
            );
            assert!(!w.entities.status(1).stun.has_expired_grant(w.tick));
            if actual.is_empty() {
                assert_eq!(w.entities.status(1).stun.source(), None);
            }
            assert_eq!(w.entities.status(1).stun.active(w.tick), !actual.is_empty());
            for (duration, instance) in [(remaining, first.instance), (10, next.instance)] {
                assert_eq!(events.iter().any(|event| matches!(event,Event::Combat(
                    CombatEvent::BuffRemoved { target:2, instance:id, timed_out:true }) if *id == instance
                )), duration==d);
            }
        }
    }
}

#[test]
fn shared_control_edges_distinguish_an_application_from_entering_a_lock() {
    use super::status::{Control, Transition::*};
    let mut control = Control::default();
    assert_eq!(control.apply(1, 10, 10), Inactive);
    assert_eq!(control.apply(2, 20, 10), Entered);
    assert_eq!(control.apply(3, 18, 12), Covered);
    assert_eq!(control.apply(3, 20, 12), Covered);
    assert_eq!((control.source(), control.remaining(12)), (Some(2), 8));
    assert_eq!(control.apply(4, 24, 14), Extended);
    assert!(control.active(23));
    assert!(!control.active(24));
    assert_eq!(control.apply(5, 26, 24), Entered);
    control.clear();
    assert_eq!((control.source(), control.remaining(24)), (None, 0));
    assert_eq!(control.apply(6, 25, 24), Entered);
}

#[test]
fn movement_cleanse_preserves_silence_and_full_cleanse_releases_every_lock() {
    let mut s = Status::default();
    s.silence.apply(1, 20, 4);
    s.stun.apply(2, 18, 4);
    s.root.apply(3, 16, 4);
    s.slow_from(5, 0.4, 30, 4);
    s.clear_movement_impairments();
    assert_eq!((s.silence.source(), s.silence.remaining(5)), (Some(1), 15));
    assert_eq!(
        (s.stun.source(), s.root.source(), s.generic_slow(5)),
        (None, None, None)
    );
    s.cleanse_controls();
    assert!(!s.silence.active(5));
    assert_eq!(s.silence.source(), None);
}

#[test]
fn attack_reveal_checkpoints_distinguish_future_expiry_before_masks_diverge() {
    let mut first = World::new(23, 6);
    let mut second = World::new(23, 6);
    let enemy = 1 - first.entities[0].team;
    first.reveal_attacker_for(0, enemy, 3);
    second.reveal_attacker_for(0, enemy, 4);
    let mask = |w: &World| w.entities.visibility_state(0).attack_revealed_mask;
    assert_eq!(mask(&first), 1 << enemy);
    assert_eq!(mask(&first), mask(&second));
    assert_ne!(first.state_digest(), second.state_digest());
    first.reveal_attacker_for(0, enemy, 4);
    assert_eq!(first.state_digest(), second.state_digest());
    first.reveal_attacker_for(0, enemy, 2);
    assert_eq!(first.state_digest(), second.state_digest());
    for _ in 0..3 {
        first.step();
    }
    assert_eq!(mask(&first), 1 << enemy);
    first.step();
    assert_eq!(mask(&first), 0);
}

#[test]
fn control_owners_belong_to_the_winning_deadline() {
    let mut s = Status::default();
    for (source, until) in [(1, 20), (2, 19), (3, 20)] {
        s.stun.apply(source, until, 0);
        s.root.apply(source, until, 0);
        s.silence.apply(source, until, 0);
    }
    assert_eq!(
        [s.stun.source(), s.root.source(), s.silence.source()],
        [Some(1); 3]
    );
    s.stun.apply(4, 21, 0);
    s.root.apply(4, 21, 0);
    s.silence.apply(4, 21, 0);
    assert_eq!(
        [s.stun.source(), s.root.source(), s.silence.source()],
        [Some(4); 3]
    );
    s.stun.clear();
    s.root.clear();
    s.silence.clear();
    assert_eq!(
        [s.stun.source(), s.root.source(), s.silence.source()],
        [None; 3]
    );
}

#[test]
fn slow_handoff_replaces_the_owner_while_refresh_keeps_the_instance() {
    let mut world = World::new(23, 6);
    let mut events = Vec::new();
    world.reconcile_sim_buffs(&mut events);
    events.clear();
    let target = world.entities[0].id;
    let status = world.entities.status_mut(0);
    status.slow_from(2, 0.4, 10, 0);
    status.slow_from(4, 0.8, 30, 0);
    world.reconcile_sim_buffs(&mut events);
    let [Event::Combat(CombatEvent::BuffApplied { buff, .. })] = &events[..] else {
        panic!("initial slow {events:?}");
    };
    let instance = buff.instance;
    assert_eq!(
        (buff.kind, buff.source, buff.target, buff.remaining_seconds),
        (SimBuffKind::Slow, 2, target, 0.5)
    );
    events.clear();
    world.tick = 10;
    world.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..], [
        Event::Combat(CombatEvent::BuffRemoved {target: t, instance: i, timed_out: false}),
        Event::Combat(CombatEvent::BuffApplied { buff, .. })
    ] if (*t,*i) == (target,instance) && (buff.source, buff.target, buff.instance, buff.remaining_seconds)
        == (4,target,instance,1.)),
        "{events:?}"
    );
    let active = world
        .active_actor_buffs(target)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::Slow)
        .unwrap();
    assert_eq!(
        (active.source, active.instance, active.remaining_seconds),
        (4, instance, 1.)
    );
    events.clear();
    world.entities.status_mut(0).slow_from(4, 0.8, 50, 10);
    world.reconcile_sim_buffs(&mut events);
    world.reconcile_sim_buffs(&mut events);
    assert!(
        matches!(&events[..], [
        Event::Combat(CombatEvent::BuffUpdated {target: t, instance: i, remaining_seconds: Some(2.), stacks: None})
    ] if (*t,*i) == (target,instance)),
        "{events:?}"
    );
}

#[test]
fn a_crystal_cannot_evict_a_missing_ordinary_hero_slow() {
    for crystal_first in [true, false] {
        for duration in [10, 30] {
            let mut world = World::new(23, 6);
            let crystal = world
                .entities
                .iter()
                .find(|e| e.kind == crate::Kind::Crystal)
                .unwrap()
                .id;
            let caster = world.entities[1].id;
            let status = world.entities.status_mut(0);
            if crystal_first {
                status.slow_from_crystal(crystal, 0);
            }
            status.slow_from(caster, 0.6, duration, 0);
            if !crystal_first {
                status.slow_from_crystal(crystal, 0);
            }
            assert_eq!(status.active_slow_factor(0), 0.4);
            assert_eq!(status.generic_slow_until(), duration.max(crate::TICK_HZ));
            assert_eq!(world.actor_unrepresented_pace(0, |_, _| false), 0.6);
            assert_eq!(
                world.actor_unrepresented_pace(0, |source, _| source == caster),
                1.
            );
            world.tick = duration;
            assert_eq!(world.actor_unrepresented_pace(0, |_, _| false), 1.);
        }
    }
}

#[test]
fn each_weaker_slow_survives_the_stronger_one_until_its_own_deadline() {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut status = Status::default();
        for i in order {
            let (factor, until) = [(0.4, 10), (0.6, 20), (0.8, 30)][i];
            status.slow_from(i as u32 + 1, factor, until, 1);
        }
        for (tick, factor) in [
            (9, 0.4),
            (10, 0.6),
            (19, 0.6),
            (20, 0.8),
            (29, 0.8),
            (30, 1.),
        ] {
            assert_eq!(
                status.active_slow_factor(tick),
                factor,
                "{order:?} at {tick}"
            );
            assert_eq!(status.active_slow_remaining(tick), 30 - tick);
        }
    }
}

#[test]
fn ordinary_sources_follow_the_winning_slow_and_clear_together() {
    let mut status = Status::default();
    status.slow_from(1, 0.75, 75, 1);
    status.slow_from(2, 0.25, 25, 1);
    status.slow_from(3, 0.5, 50, 1);
    status.slow_from(4, 0.9, 50, 1);
    status.slow_from(5, f32::NAN, 100, 1);
    status.slow_from(6, 1., 100, 1);
    status.slow_from(7, 0.1, 1, 1);
    for (tick, source, end) in [(24, 2, 25), (25, 3, 50), (50, 1, 75)] {
        let winner = status.generic_slow(tick).unwrap();
        assert_eq!((winner.source, winner.until), (source, end));
    }
    status.slow_from(8, 0.4, 85, 25);
    assert_eq!(status.generic_slow(25).unwrap().source, 8);
    assert_eq!(status.generic_slow(85), None);
    status.clear_slow();
    assert_eq!(status.active_slow_factor(25), 1.);
    assert_eq!(status.active_slow_remaining(25), 0);
    assert_eq!(status.generic_slow(25), None);
}
