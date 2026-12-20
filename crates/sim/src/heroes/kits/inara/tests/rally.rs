//! Controller and recipient timers are independent. The linear falloff
//! after leaving the radius is a model assumption, not a measured curve.
use super::*;
use crate::{SimBuffKind, TICK_HZ};

const CENTER: Position = Position { x: -42., y: -5. };
const NEAR: Position = Position { x: -42., y: 7. };
const FAR: Position = Position { x: -42., y: 12. };
const ALLY: usize = 2;
const SECOND: usize = 4;

fn squad() -> World {
    let mut w = inara_aral_world();
    w.tick = 30 * TICK_HZ;
    w.set_external_bot_driver(true);
    w.entities.set_position(0, CENTER);
    w.entities.set_position(ALLY, NEAR);
    w.entities.set_position(SECOND, FAR);
    w.entities.set_position(1, NEAR);
    w
}

fn cast(w: &mut World, i: usize, rank: u8) {
    w.kit_execute_release(i, AbilitySlot::C, rank, CastTarget::SelfCast, &mut vec![])
        .unwrap();
}

fn defeat(w: &mut World, i: usize) {
    let mut events = vec![];
    let (source, team) = (w.entities[1].id, w.entities[1].team);
    w.apply_damage(
        source,
        team,
        i,
        100_000.,
        (crate::DamageSchool::True, crate::ImpactEffect::Standard),
        &mut events,
    );
    assert_eq!(w.entities.hp(i), 0.);
    assert!(events.iter().any(|e|matches!(e,Event::Lifecycle(crate::LifecycleEvent::Death{id,..}) if *id==w.entities[i].id)));
    w.reconcile_sim_buffs(&mut events);
}

fn speed(w: &World, i: usize) -> Vec<(u32, f32)> {
    w.active_actor_buffs(w.entities[i].id)
        .into_iter()
        .filter_map(|b| {
            (b.kind == SimBuffKind::InaraRallySpeed).then_some((b.source, b.remaining_seconds))
        })
        .collect()
}

fn assert_curve(w: &World, i: usize, expected: f32) {
    assert_eq!(w.kit_bonus_stats(i).action_speed, expected);
    let s = w.actor_move_speed_snapshot(i);
    assert!(
        (s.effective - ((s.base + s.flat_bonus) * (1. + s.pct_amp) + expected)).abs() < 0.00001,
        "{s:?} + {expected}"
    );
}

#[test]
fn pulse_resamples_both_positions_refreshes_without_stacking_and_leaves_a_tail() {
    for rank in 1..=3 {
        let mut w = squad();
        let secs = f32::from(6 + rank);
        let lifetime = (6 + usize::from(rank)) * TICK_HZ as usize;
        let owner = w.entities[0].id;
        cast(&mut w, 0, rank);
        for _ in 0..2 {
            assert_curve(&w, ALLY, 0.);
            assert!(speed(&w, ALLY).is_empty());
            w.step();
        }
        assert_eq!(speed(&w, ALLY), [(owner, secs)]);
        assert!(speed(&w, 1).is_empty());
        assert!(speed(&w, SECOND).is_empty());
        assert_curve(&w, ALLY, 2.5);
        step_ticks(&mut w, 4);
        assert_curve(&w, ALLY, 2.5);
        w.entities.set_position(ALLY, FAR);
        step_ticks(&mut w, 4);
        assert_curve(&w, ALLY, 2.5 * ((lifetime - 4) as f32 / lifetime as f32));
        w.entities.set_position(0, NEAR);
        step_ticks(&mut w, 4);
        assert_eq!(speed(&w, ALLY), [(owner, secs)]);
        assert_eq!(speed(&w, SECOND), [(owner, secs)]);
        assert_curve(&w, ALLY, 2.5);
        let last = lifetime - 2;
        step_ticks(&mut w, last - 14);
        assert_eq!(speed(&w, ALLY), [(owner, secs)]);
        step_ticks(&mut w, lifetime / 2);
        assert_curve(&w, ALLY, 1.25);
        step_ticks(&mut w, lifetime / 2);
        assert_curve(&w, ALLY, 0.);
        assert!(speed(&w, ALLY).is_empty());
    }
}

#[test]
fn a_lost_owner_retires_the_mark_its_stats_and_the_unsampled_aura() {
    let mut w = squad();
    cast(&mut w, 0, 1);
    step_ticks(&mut w, 2);
    assert_curve(&w, ALLY, 2.5);
    let hp = w.entities.hp(0);
    defeat(&mut w, 0);
    assert!(speed(&w, ALLY).is_empty());
    assert_curve(&w, ALLY, 0.);
    // A life change between samples cannot resurrect the old controller.
    w.entities.set_hp(0, hp);
    w.entities.set_respawn(0, 0);
    step_ticks(&mut w, 4);
    assert!(speed(&w, ALLY).is_empty());
    assert_curve(&w, ALLY, 0.);
}

#[test]
fn a_second_source_replaces_the_owner_and_survives_the_first_source_death() {
    let mut w = squad();
    w.entities[SECOND].type_id = w.entities[0].type_id;
    w.entities.set_position(SECOND, NEAR);
    cast(&mut w, 0, 1);
    step_ticks(&mut w, 2);
    assert_eq!(speed(&w, ALLY), [(w.entities[0].id, 7.)]);
    cast(&mut w, SECOND, 2);
    step_ticks(&mut w, 2);
    assert_eq!(speed(&w, ALLY), [(w.entities[SECOND].id, 8.)]);
    defeat(&mut w, 0);
    step_ticks(&mut w, 4);
    assert_eq!(speed(&w, ALLY), [(w.entities[SECOND].id, 8.)]);
    assert_curve(&w, ALLY, 2.5);
}

#[test]
fn rise_keeps_its_single_immediate_flat_grant() {
    let (mut w, _, ally, _) = prepare_hero_matchup(kit_spec_by_hero_id("Inara").unwrap(), 440);
    w.use_sovereigns_rise_5v5(None).unwrap();
    let i = w.index(ally).unwrap();
    w.entities.set_position(0, CENTER);
    w.entities.set_position(i, NEAR);
    let before = w.kit_bonus_stats(i).move_speed_flat;
    cast(&mut w, 0, 1);
    assert_eq!(w.kit_bonus_stats(i).move_speed_flat, before + 2.5);
    assert_eq!(w.kit_bonus_stats(i).action_speed, 0.);
    assert!(speed(&w, i).is_empty());
    w.tick += 7 * TICK_HZ / 2;
    assert_eq!(w.kit_bonus_stats(i).move_speed_flat, before + 1.25);
}
