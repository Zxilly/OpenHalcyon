//! Timed ARAL records and counterexamples in game/fixtures/basic_launch.tsv.
//! Check the actual combat queue, without a wire presenter or bot scheduler.
use super::SpellEffect;
use crate::{CombatEvent, Command, Event, Position, ProjectileEnd, ProjectileId, World};
use halcyon_data::GameData;

fn duel(hero: &str, haste: f32) -> World {
    duel_on(hero, haste, |w| w.use_aral_lane().unwrap())
}

fn duel_on(hero: &str, haste: f32, select_map: fn(&mut World)) -> World {
    let data = GameData::builtin();
    let mut w = World::from_data(245, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.select_hero(0, hero, data).unwrap();
    select_map(&mut w);
    w.enable_builtin_hero_kits();
    w.entities.set_level(0, 4);
    w.entities[0].item_stats.attack_speed = haste;
    for (slot, x) in [0., 4., -15., 4.5, -18., 14.].into_iter().enumerate() {
        w.entities[slot].bot = false;
        w.entities.set_position(slot, Position { x, y: 2. });
    }
    w.command(1, Command::Attack(2)).unwrap();
    w
}

fn play(w: &mut World) -> ProjectileId {
    let mut dry = false;
    for _ in 0..64 {
        for e in w.step() {
            match e {
                Event::Combat(CombatEvent::CaineDryFire { source: 1, .. }) => dry = true,
                Event::Combat(CombatEvent::BasicProjectile { source: 1, .. }) => {
                    panic!("fire before attack")
                }
                Event::Combat(CombatEvent::Attack {
                    projectile: Some(id),
                    source: 1,
                    target: 2,
                }) => {
                    if dry {
                        assert_eq!(id, ProjectileId::Hero(1));
                    }
                    return id;
                }
                _ => {}
            }
        }
    }
    panic!("missing ranged play for template {}", w.entities[0].type_id)
}

fn step(w: &mut World, ticks: u64) -> Vec<Event> {
    let mut events = Vec::new();
    for _ in 0..ticks {
        w.tick += 1;
        w.advance_spell_family::<SpellEffect>(&mut events);
    }
    events
}

fn launches(events: &[Event]) -> Vec<ProjectileId> {
    events
        .iter()
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::BasicProjectile { projectile, .. }) => Some(projectile),
            _ => None,
        })
        .collect()
}

fn ended(events: &[Event]) -> Vec<(ProjectileId, ProjectileEnd)> {
    events
        .iter()
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::ProjectileEnded {
                projectile, reason, ..
            }) => Some((projectile, reason)),
            _ => None,
        })
        .collect()
}

#[test]
fn recovery_only_speed_ends_the_cycle_sooner_without_accelerating_the_muzzle() {
    let w = duel("Ringo", 0.);
    let normal = w.attack_cadence(0, 0., 0.);
    let faster = w.attack_cadence(0, 0.5, 0.);
    let recovery = w.attack_cadence(0, 0., 0.5);
    assert_eq!(normal.speed, recovery.speed);
    assert!(faster.speed > normal.speed);
    assert_eq!(faster.interval, recovery.interval);
    assert!(recovery.interval < normal.interval);
    assert_eq!(w.weapon_delay(0, 2, normal), w.weapon_delay(0, 2, recovery));
    assert!(w.weapon_delay(0, 2, faster) < w.weapon_delay(0, 2, normal));
}

#[test]
fn attack_speed_is_sampled_at_play_and_flight_begins_at_fire() {
    for (hero, haste, delay) in [
        ("Ringo", 0., 4),
        ("Ringo", 0.464, 2),
        ("Celeste", 0., 4),
        ("Caine", 0.6, 2),
        ("Vox", 0., 4),
        ("Ylva", 0., 4),
        ("Magnus", 0., 4),
        ("Malene", 0., 4),
        ("Ishtar", 0., 4),
        ("Kestrel", 0., 4),
        ("Hero010", 0., 4),
        ("Skye", 0., 4),
        ("Gwen", 0., 4),
        ("SAW", 0., 4),
    ] {
        let mut w = duel(hero, haste);
        let hp = w.entities.hp(1);
        let id = play(&mut w);
        let tick = w.tick;
        w.entities[0].item_stats.attack_speed = if haste > 0. { 0. } else { 1. };
        assert!(step(&mut w, delay - 1).is_empty(), "{hero}");
        let fire = step(&mut w, 1);
        assert_eq!(launches(&fire), [id], "{hero}");
        assert!(fire.iter().any(|e| matches!(*e, Event::Combat(
            CombatEvent::BasicProjectile {source:1, target:2, release_tick, ..}
        ) if release_tick == tick)));
        assert_eq!(w.entities.hp(1), hp);
        w.command(1, Command::Stop).unwrap();
        let before = step(&mut w, 4);
        assert!(ended(&before).is_empty(), "{hero}");
        let impact = step(&mut w, 1);
        assert_eq!(ended(&impact), [(id, ProjectileEnd::Arrived)], "{hero}");
        assert!(w.entities.hp(1) < hp, "{hero}");
    }
}

#[test]
fn fold_ranged_weapons_reserve_a_basic_before_their_projectile_launches() {
    for hero in ["Kestrel", "Ishtar", "Magnus", "Hero010"] {
        let mut w = duel_on(hero, 0., |w| w.use_halcyon_fold().unwrap());
        assert_eq!(w.basic_launch(0), Some(crate::BasicLaunch::Reserved));
        let hp = w.entities.hp(1);
        let id = play(&mut w);
        assert_eq!(w.entities.hp(1), hp, "{hero}: damage before the launch");
        let played = w.tick;
        let fire = (0..8)
            .map(|_| step(&mut w, 1))
            .find(|events| !launches(events).is_empty())
            .unwrap_or_else(|| panic!("{hero}: missing launch"));
        assert_eq!(launches(&fire), [id], "{hero}");
        assert!(w.tick > played, "{hero}: launched on the attack tick");
        assert_eq!(w.entities.hp(1), hp, "{hero}: damage at the launch");
        let impact = step(&mut w, 20);
        assert_eq!(ended(&impact), [(id, ProjectileEnd::Arrived)], "{hero}");
        assert!(w.entities.hp(1) < hp, "{hero}");
    }
}

#[test]
fn blitz_silvernail_fires_after_the_attack_play() {
    let mut w = duel_on("Silvernail", 0., |w| {
        w.use_blitz().unwrap();
        w.tick += w.blitz_prep_remaining_ticks();
    });
    assert_eq!(w.basic_launch(0), Some(crate::BasicLaunch::Reserved));
    let hp = w.entities.hp(1);
    let id = play(&mut w);
    let fire = (0..8)
        .map(|_| step(&mut w, 1))
        .find(|events| !launches(events).is_empty())
        .unwrap();
    assert_eq!(launches(&fire), [id]);
    assert_eq!(w.entities.hp(1), hp);
    assert_eq!(ended(&step(&mut w, 20)), [(id, ProjectileEnd::Arrived)]);
    assert!(w.entities.hp(1) < hp);
}

#[test]
fn rise_ishtar_reserves_the_weapon_until_after_attack_play() {
    check_rise_weapon_release("Ishtar");
}

#[test]
fn rise_vox_reserves_the_weapon_until_after_attack_play() {
    check_rise_weapon_release("Vox");
}

#[test]
fn rise_magnus_reserves_the_weapon_until_after_attack_play() {
    check_rise_weapon_release("Magnus");
}

#[test]
fn rise_basics_without_hero_kits_still_launch_on_play() {
    use halcyon_data::EntityTemplate::{Caine, Celeste, Kinetic, Magnus, Vox};
    let mut w = World::new(77, 10);
    w.use_sovereigns_rise_5v5(None).unwrap();
    for hero in [Caine, Celeste, Kinetic, Magnus, Vox] {
        w.entities[0].type_id = hero.as_raw();
        assert_eq!(w.basic_launch(0), Some(crate::BasicLaunch::OnPlay));
    }
}

#[test]
fn rise_kinetic_reserves_the_weapon_until_after_attack_play() {
    check_rise_weapon_release("Kinetic");
}

#[test]
fn rise_celeste_reserves_the_weapon_until_after_attack_play() {
    check_rise_weapon_release("Celeste");
}

#[test]
fn rise_caine_spends_the_round_on_release() {
    check_rise_weapon_release("Caine");
}

fn check_rise_weapon_release(hero: &str) {
    let data = GameData::builtin();
    let mut w = World::from_data(77, 10, data).unwrap();
    w.select_hero(0, hero, data).unwrap();
    w.use_sovereigns_rise_5v5(None).unwrap();
    w.enable_builtin_hero_kits();
    w.set_external_bot_driver(true);
    w.tick = 60 * crate::TICK_HZ;
    w.entities.set_position(0, Position { x: 0., y: 0. });
    w.entities.set_position(1, Position { x: 4., y: 0. });
    w.command(1, Command::Attack(2)).unwrap();
    assert_eq!(w.basic_launch(0), Some(crate::BasicLaunch::Reserved));
    let id = play(&mut w);
    let played = w.tick;
    let hp = w.entities.hp(1);
    let rounds = w.caine_magazine(1).map(|clip| clip.remaining);
    let fire = (0..8)
        .map(|_| step(&mut w, 1))
        .find(|events| !launches(events).is_empty())
        .unwrap_or_else(|| panic!("{hero} must launch the reserved projectile"));
    assert_eq!(launches(&fire), [id]);
    assert!(w.tick > played);
    assert_eq!(w.entities.hp(1), hp);
    if hero == "Caine" {
        assert_eq!(w.caine_magazine(1).unwrap().remaining + 1, rounds.unwrap());
    }
    let impact = step(&mut w, 20);
    assert_eq!(ended(&impact), [(id, ProjectileEnd::Arrived)]);
    assert!(w.entities.hp(1) < hp);
}

#[test]
fn a_terminated_order_before_fire_cannot_be_resumed_by_retargeting() {
    for order in [Command::Stop, Command::Attack(4)] {
        let mut w = duel("Ringo", 0.);
        let id = play(&mut w);
        let hp = w.entities.hp(1);
        w.command(1, order).unwrap();
        let cancel = step(&mut w, 1);
        w.command(1, Command::Attack(2)).unwrap();
        assert_eq!(ended(&cancel), [(id, ProjectileEnd::CancelledBeforeLaunch)]);
        assert!(step(&mut w, 16).is_empty());
        assert_eq!(w.entities.hp(1), hp);
        assert!(w.finish_projectiles().is_empty());
    }
}

#[test]
fn death_of_a_committed_victim_still_shows_fire_without_damage() {
    // 04 #4426 -> #4445 target death -> #4460, and 31 more timed launches.
    let mut w = duel("Ringo", 0.3);
    let id = play(&mut w);
    w.entities.set_hp(1, 0.);
    let events = step(&mut w, 20);
    assert_eq!(launches(&events), [id]);
    assert_eq!(ended(&events), [(id, ProjectileEnd::TargetLost)]);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::Damage { .. })))
    );
}

#[test]
fn surrender_cancels_just_the_reservation() {
    let mut w = duel("Ringo", 0.);
    let id = play(&mut w);
    assert_eq!(
        ended(&w.finish_projectiles()),
        [(id, ProjectileEnd::CancelledBeforeLaunch)]
    );
    assert!(step(&mut w, 20).is_empty());
}

#[test]
fn a_new_order_cannot_revive_the_old_windup_in_the_same_tick() {
    for command in [
        Command::Stop,
        Command::Attack(4),
        Command::MoveTo(Position { x: 0., y: 4. }),
    ] {
        let mut w = duel("Ringo", 0.);
        let id = play(&mut w);
        w.command(1, command).unwrap();
        w.command(1, Command::Attack(2)).unwrap();
        let events = step(&mut w, 12);
        assert_eq!(ended(&events), [(id, ProjectileEnd::CancelledBeforeLaunch)]);
        assert!(launches(&events).is_empty());
    }
    let mut w = duel("Ringo", 0.);
    let id = play(&mut w);
    assert!(w.command(1, Command::Attack(3)).is_err());
    w.command(1, Command::Attack(2)).unwrap();
    assert_eq!(launches(&step(&mut w, 8)), [id]);
}

#[test]
fn attack_reset_replaces_only_the_unlaunched_attempt() {
    use crate::{AbilitySlot, CastTarget, HeroAbilityEvent};
    // ARAL 04 #4406, #4414, #4426 and #4460. Twirling Silver
    // restarts the same target. Only the second attempt fires.
    for launched in [false, true] {
        let mut w = duel("Ringo", 0.);
        w.entities.set_ability_ranks(0, [1, 1, 0]);
        w.entities.status_mut(0).double_down = Some(77);
        let first = play(&mut w);
        let mut events = step(&mut w, if launched { 4 } else { 1 });
        w.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::SelfCast, &mut events)
            .unwrap();
        w.command(1, Command::Attack(2)).unwrap();
        for _ in 0..13 {
            events.extend(w.step());
        }
        let second = events
            .iter()
            .find_map(|e| match *e {
                Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: 2,
                    projectile: Some(id),
                }) => Some(id),
                _ => None,
            })
            .expect("replacement attack");
        assert_ne!(first, second);
        let fires = launches(&events);
        if launched {
            assert_eq!(fires, [first, second]);
            assert!(ended(&events).contains(&(first, ProjectileEnd::Arrived)));
        } else {
            assert_eq!(fires, [second]);
            assert!(ended(&events).contains(&(first, ProjectileEnd::CancelledBeforeLaunch)));
        }
        let spent = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::HeroAbility(HeroAbilityEvent::DoubleDown {
                        source: 1,
                        instance: 77,
                        attack_target: Some(2)
                    })
                )
            })
            .count();
        assert_eq!(spent, 1);
    }
}

#[test]
fn removed_lane_target_fires_once_then_retires_without_hitting_a_replacement() {
    let mut w = duel("Ringo", 0.);
    let at = Position { x: 2., y: 2. };
    let target = w.spawn_with_stats(1, crate::Kind::Minion, w.stats[5], at, false);
    w.command(1, Command::Attack(target)).unwrap();
    let id = (0..10)
        .find_map(|_| {
            w.step().into_iter().find_map(|e| match e {
                Event::Combat(CombatEvent::Attack {
                    projectile: Some(id),
                    source: 1,
                    target: t,
                }) if t == target => Some(id),
                _ => None,
            })
        })
        .expect("shot at minion");
    let i = w.index(target).unwrap();
    w.entities.set_hp(i, 0.);
    let mut events = w.step();
    assert!(w.index(target).is_none());
    let other = w.spawn_with_stats(1, crate::Kind::Minion, w.stats[5], at, false);
    assert_ne!(target, other);
    let hp = w.entities.hp(w.index(other).unwrap());
    events.extend(step(&mut w, 15));
    assert_eq!(launches(&events), [id]);
    assert_eq!(ended(&events), [(id, ProjectileEnd::TargetLost)]);
    assert_eq!(w.entities.hp(w.index(other).unwrap()), hp);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::Damage { source: 1, .. })))
    );
}

fn paired_play() -> (World, ProjectileId, crate::CastProjectile) {
    use crate::{AbilitySlot, CastTarget, HeroAbilityEvent};
    let mut w = duel("Ringo", 0.);
    w.entities.set_ability_ranks(0, [1, 1, 0]);
    w.set_named_talent(
        1,
        Some((
            "Talent_Ringo_BulletSplit",
            std::num::NonZeroU8::new(10).unwrap(),
        )),
        GameData::builtin(),
    )
    .unwrap();
    w.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::SelfCast, &mut Vec::new())
        .unwrap();
    w.entities.status_mut(0).double_down = Some(77);
    w.command(1, Command::Attack(2)).unwrap();
    for _ in 0..10 {
        let frame = w.step();
        let mut attack = None;
        for e in &frame {
            match *e {
                Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: 2,
                    projectile,
                }) => attack = projectile,
                Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
                    source: 1,
                    projectile,
                    twirling: true,
                    critical: true,
                    double_down: Some(77),
                    split: Some(extra),
                }) => {
                    assert_eq!(attack, Some(projectile));
                    assert_eq!(extra.target, CastTarget::Entity(4));
                    assert_ne!(extra.id, projectile);
                    assert!(launches(&frame).is_empty());
                    return (w, projectile, extra);
                }
                _ => {}
            }
        }
    }
    panic!("expected Ringo release with two projectile IDs")
}

#[test]
fn each_target_owns_its_own_launch_and_impact() {
    use ProjectileEnd::{Arrived, CancelledBeforeLaunch, TargetLost};
    for (primary_alive, secondary_alive) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let (mut w, main, extra) = paired_play();
        if !primary_alive {
            w.entities.set_hp(1, 0.);
        }
        if !secondary_alive {
            w.entities.set_hp(3, 0.);
        }
        let events = step(&mut w, 16);
        assert_eq!(launches(&events), [main]);
        let split = events.iter().find_map(|e| match *e {
            Event::Combat(CombatEvent::BasicProjectile {
                projectile,
                secondary,
                ..
            }) if projectile == main => secondary,
            _ => None,
        });
        assert_eq!(split, secondary_alive.then_some(extra));
        let ends = ended(&events);
        assert_eq!(ends.len(), 2);
        assert!(ends.contains(&(main, if primary_alive { Arrived } else { TargetLost })));
        assert!(ends.contains(&(
            extra.id,
            if secondary_alive {
                Arrived
            } else {
                CancelledBeforeLaunch
            }
        )));
        for (target, id, live) in [(2, main, primary_alive), (4, extra.id, secondary_alive)] {
            let hits = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: victim,
                        projectile,
                        ..
                    }) if victim == target => Some(projectile),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(hits, vec![Some(id); if live { 2 } else { 0 }]);
        }
        assert_eq!(w.entities.status(0).double_down, None);
        assert!(w.finish_projectiles().is_empty());
    }
}

#[test]
fn a_stopped_or_abandoned_play_releases_both_ids_and_preserves_the_grant() {
    for surrender in [false, true] {
        let (mut w, main, extra) = paired_play();
        let events = if surrender {
            w.finish_projectiles()
        } else {
            w.command(1, Command::Stop).unwrap();
            step(&mut w, 16)
        };
        assert!(launches(&events).is_empty());
        let ends = ended(&events);
        assert_eq!(ends.len(), 2);
        for id in [main, extra.id] {
            assert!(ends.contains(&(id, ProjectileEnd::CancelledBeforeLaunch)));
        }
        assert_eq!(w.entities.status(0).double_down, Some(77));
        assert_eq!(w.entities.combat_clock(0).attempt, None);
        assert!(w.finish_projectiles().is_empty());
        assert!(step(&mut w, 16).is_empty());
    }
}

#[test]
fn a_prior_attempt_cannot_spend_a_later_grant() {
    let (mut w, main, _) = paired_play();
    w.entities.status_mut(0).double_down = Some(78);
    let events = step(&mut w, 16);
    assert_eq!(launches(&events), [main]);
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::HeroAbility(crate::HeroAbilityEvent::DoubleDown {
            source: 1,
            attack_target: Some(_),
            ..
        })
    )));
    assert_eq!(w.entities.status(0).double_down, Some(78));
}

#[test]
fn entering_a_lock_cancels_even_when_it_expires_before_the_next_spell_step() {
    use crate::ecs::control::{Duration, Response};
    for response in [
        Response::Marker,
        Response::Cast,
        Response::Channel,
        Response::Windup,
    ] {
        let mut w = duel("Ringo", 0.);
        let id = play(&mut w);
        w.stun_control(0, 2, Duration::ticks(1), response, &mut Vec::new());
        let events = step(&mut w, 16);
        if response == Response::Marker {
            assert_eq!(launches(&events), [id]);
            assert_eq!(ended(&events), [(id, ProjectileEnd::Arrived)]);
        } else {
            assert_eq!(
                ended(&events),
                [(id, ProjectileEnd::CancelledBeforeLaunch)],
                "{response:?}"
            );
            assert!(launches(&events).is_empty());
        }
    }
}

#[test]
fn order_changes_and_short_stuns_cancel_both_stages_of_a_channel() {
    use crate::ecs::control::{Duration, Response};
    for after_light in [false, true] {
        for lock in [false, true] {
            let mut w = duel("Lyra", 0.);
            let id = play(&mut w);
            let first = step(&mut w, if after_light { 2 } else { 0 });
            assert_eq!(
                first.iter().any(|e| matches!(
                    e,
                    Event::Combat(CombatEvent::LyraProjectile { heavy: None, .. })
                )),
                after_light
            );
            let energy = w.entities.energy(0);
            if lock {
                w.stun_control(0, 2, Duration::ticks(1), Response::Windup, &mut Vec::new());
            } else {
                w.command(1, Command::Stop).unwrap();
                w.command(1, Command::Attack(2)).unwrap();
            }
            let events = step(&mut w, 32);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::LyraProjectile { .. })))
            );
            assert_eq!(w.entities.energy(0), energy);
            assert_eq!(
                ended(&events),
                [(
                    id,
                    if after_light {
                        ProjectileEnd::Arrived
                    } else {
                        ProjectileEnd::CancelledBeforeLaunch
                    }
                )]
            );
        }
    }
}

#[test]
fn a_reselected_melee_target_cannot_restore_a_cancelled_swing() {
    use crate::ecs::control::{Duration, Response};
    for lock in [false, true] {
        let mut w = duel("Tony", 0.);
        w.entities.set_position(1, Position { x: 1., y: 2. });
        assert!((0..10).any(|_| w.step().iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::AttackSwingStarted {
                source: 1,
                target: 2,
                ..
            })
        ))));
        let hp = w.entities.hp(1);
        if lock {
            w.stun_control(0, 2, Duration::ticks(1), Response::Cast, &mut Vec::new());
        } else {
            w.command(1, Command::Stop).unwrap();
            w.command(1, Command::Attack(2)).unwrap();
        }
        let events = step(&mut w, 10);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    Event::Combat(CombatEvent::AttackSwingCancelled {
                        source: 1,
                        target: 2
                    })
                ))
                .count(),
            1
        );
        assert_eq!(w.entities.hp(1), hp);
    }
}

#[test]
fn shooter_death_only_cancels_projectiles_that_have_not_launched() {
    for launched in [false, true] {
        let mut w = duel("Ringo", 0.);
        let id = play(&mut w);
        let mut events = step(&mut w, if launched { 4 } else { 1 });
        w.entities.set_hp(0, 0.);
        events.extend(step(&mut w, 16));
        assert_eq!(launches(&events), if launched { vec![id] } else { vec![] });
        assert_eq!(
            ended(&events),
            [(
                id,
                if launched {
                    ProjectileEnd::Arrived
                } else {
                    ProjectileEnd::CancelledBeforeLaunch
                }
            )]
        );
    }
}
