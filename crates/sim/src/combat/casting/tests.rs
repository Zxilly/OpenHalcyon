use super::*;
use crate::{Position, World};
use halcyon_data::GameData;

use AbilitySlot::{A, B, C};
use CastTarget::{Entity, Point, SelfCast};

mod registration;

fn roster(name: &str) -> World {
    let data = GameData::builtin();
    let mut w = World::from_data(77, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.select_hero(0, name, data).unwrap();
    w.select_hero(1, "Gwen", data).unwrap();
    w.enable_builtin_hero_kits();
    w
}

fn aral(name: &str) -> World {
    let mut w = roster(name);
    w.use_aral_lane().unwrap();
    w.entities.set_position(0, Position { x: 0., y: 4. });
    w.entities.set_position(1, Position { x: 3., y: 4. });
    w.entities.set_ability_ranks(0, [1, 1, 1]);
    w.entities.set_max_energy(0, 2000.);
    w.entities.set_energy(0, 2000.);
    w.state.pending_item_events.clear();
    w
}

#[test]
fn knockback_during_jump_jets_replaces_the_arc_but_keeps_the_landing_bonus() {
    // Blitz 20261426, 143.85 and 144.20. The second slide owns the
    // position even when it finishes before the original jump.
    let mut w = aral("Baron");
    let target = Point(Position { x: -8., y: 4. });
    let release = w.preview_cast(1, B, target).unwrap().release_tick;
    w.command(1, Command::Cast { slot: B, target }).unwrap();
    while w.tick < release + 2 {
        w.step();
    }
    let landing = w.entities.combat_clock(0).dashing_until;
    assert!(landing > w.tick);
    let position = w.entities.position(0);
    let mut events = Vec::new();
    HeroKitContext::new(&mut w, &mut events, 1).knockback(
        0,
        Position {
            x: position.x - 1.,
            ..position
        },
        2.,
        0.,
    );
    w.hold_aral_pushes(&events);
    let pushed = w.entities.position(0);
    assert!(pushed.x > position.x);
    assert_eq!(w.entities.combat_clock(0).dashing_until, 0);
    while w.tick < landing {
        assert_eq!(w.baron_quick_attack_charges(1), 0);
        w.step();
        assert_eq!(w.entities.position(0), pushed);
    }
    assert_eq!(w.baron_quick_attack_charges(1), 2);
}

#[test]
fn old_cast_start_replays_omit_the_new_debit_and_still_round_trip() {
    #[derive(serde::Serialize)]
    enum Archived {
        CastStarted {
            source: u32,
            slot: AbilitySlot,
            target: CastTarget,
            windup_ticks: u64,
        },
    }
    let old = Archived::CastStarted {
        source: 1,
        slot: A,
        target: Entity(2),
        windup_ticks: 4,
    };
    let bytes = serde_json::to_vec(&old).unwrap();
    let event: Event = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(
        event,
        Event::Combat(CombatEvent::CastStarted {
            energy_spent: None,
            aim_height: None,
            selector_override: None,
            ..
        })
    ));
    assert_eq!(serde_json::to_vec(&event).unwrap(), bytes);
    let mut w = aral("Ringo");
    w.command(
        1,
        Command::Cast {
            slot: A,
            target: Entity(2),
        },
    )
    .unwrap();
    let start = &w.state.pending_item_events[0];
    let encoded = serde_json::to_vec(start).unwrap();
    assert_eq!(&serde_json::from_slice::<Event>(&encoded).unwrap(), start);
}

#[test]
fn policy_uses_actual_mode_and_available_catalog() {
    let mut native = World::new(1, 2);
    let hero = Hero::Ringo.as_raw();
    assert_eq!(
        native.cast_policy(hero, A).route,
        Route::Legacy(Skill::Achilles)
    );
    native.enable_builtin_hero_kits();
    assert_eq!(native.cast_policy(hero, A).route, Route::Kit);
    let aral = aral("Ringo");
    assert!(aral.abilities.ringo_a.is_some());
    assert_eq!(
        aral.cast_policy(Hero::Adagio.as_raw(), C).route,
        Route::Legacy(Skill::Verse)
    );
    let mut blitz = roster("Ringo");
    blitz.use_blitz().unwrap();
    for slot in [A, B, C] {
        let policy = aral.cast_policy(hero, slot);
        assert_eq!((policy.route, policy.debit), (Route::Kit, DebitAt::Start));
        let policy = blitz.cast_policy(hero, slot);
        assert_eq!((policy.route, policy.debit), (Route::Kit, DebitAt::Release));
    }
    for (hero, slot, at) in [
        (Hero::Ylva, A, CooldownAt::ChargeEnd),
        (Hero::Amael, A, CooldownAt::ChargeEnd),
        (Hero::Skye, A, CooldownAt::ControllerEnd),
        (Hero::Idris, C, CooldownAt::ControllerEnd),
        (Hero::Idris, A, CooldownAt::EffectEnd),
        (Hero::Varya, C, CooldownAt::EffectEnd),
        (Hero::Lyra, A, CooldownAt::ControllerEnd),
        (Hero::Varya, A, CooldownAt::Release),
        (Hero::Varya, B, CooldownAt::RecastEnd),
        (Hero::Inara, C, CooldownAt::RecastEnd),
    ] {
        assert_eq!(aral.cast_policy(hero.as_raw(), slot).cooldown, at);
    }
}

#[test]
fn preview_and_rejection_leave_recall_orders_and_pending_events_untouched() {
    let mut w = roster("Ringo");
    w.use_blitz().unwrap();
    w.install_map_data(GameData::builtin()).unwrap();
    let cmd = Command::Cast {
        slot: B,
        target: SelfCast,
    };
    assert_eq!(w.preview_cast(1, B, SelfCast), Err("blitz prep active"));
    assert_eq!(w.command(1, cmd), Err("blitz prep active"));
    for _ in 0..crate::maps::blitz::BLITZ_PREP_TICKS {
        w.step();
    }
    w.entities.set_position(0, Position { x: -10., y: 4.5 });
    w.entities.set_ability_ranks(0, [1, 1, 1]);
    w.command(1, Command::Recall).unwrap();
    let recall = w.hero_recalling_until(1).unwrap();
    let digest = w.state_digest();
    let pending = w.state.pending_item_events.len();
    for _ in 0..3 {
        let preview = w.preview_cast(1, B, SelfCast).unwrap();
        assert_eq!(preview.debit_at, DebitAt::Release);
        let err = w.preview_cast(1, A, SelfCast).unwrap_err();
        assert_eq!(
            w.command(
                1,
                Command::Cast {
                    slot: A,
                    target: SelfCast
                }
            ),
            Err(err)
        );
    }
    assert_eq!(w.state_digest(), digest);
    assert_eq!(w.state.pending_item_events.len(), pending);
    assert_eq!(w.hero_recalling_until(1), Some(recall));
    w.command(1, cmd).unwrap();
    assert_eq!(w.hero_recalling_until(1), None);
    assert_eq!(w.preview_cast(1, B, SelfCast), Err("cast in progress"));
    assert_eq!(w.command(1, cmd), Err("cast in progress"));
}

#[test]
fn aral_actor_edges_and_command_to_launch_timings_match_the_recorded_plays() {
    use crate::ecs::world::basic_attack_collision_radius as radius;
    for (hero, slot, distance) in [("Ringo", A, 8.88), ("Ylva", B, 6.59)] {
        let mut w = aral(hero);
        let max_distance = w.effective_cast_range(1, slot).unwrap()
            + radius(&w.entities[0])
            + radius(&w.entities[1]);
        assert!(
            max_distance >= distance && max_distance < 10.,
            "{hero} {max_distance}"
        );
        w.entities.set_position(1, Position { x: distance, y: 4. });
        let plan = w.preview_cast(1, slot, Entity(2)).unwrap();
        if slot == A {
            assert_eq!(plan.release_tick, w.tick + 1);
            assert_eq!(w.preview_cast(1, B, SelfCast).unwrap().release_tick, w.tick);
            assert_eq!(
                w.preview_cast(1, C, Entity(2)).unwrap().release_tick,
                w.tick + 36
            );
        }
        w.entities.set_position(
            1,
            Position {
                x: max_distance + 0.01,
                y: 4.,
            },
        );
        assert_eq!(w.preview_cast(1, slot, Entity(2)), Err("cast out of range"));
    }
}

#[test]
fn prepaid_casts_have_one_debit_and_keep_start_cue_order() {
    for (name, slot, target, cue) in [
        (
            "Varya",
            A,
            Point(Position { x: 3., y: 4. }),
            StartCue::VaryaSpear,
        ),
        ("Varya", C, SelfCast, StartCue::VaryaStorm),
        ("Ringo", A, Entity(2), StartCue::Standard),
        ("Ringo", B, SelfCast, StartCue::Standard),
        ("Ringo", C, Entity(2), StartCue::Standard),
    ] {
        let mut w = aral(name);
        let plan = w.preview_cast(1, slot, target).unwrap();
        assert!(plan.cost > 0.);
        assert_eq!(plan.debit_at, DebitAt::Start);
        let storm = cue == StartCue::VaryaStorm;
        assert_eq!(
            plan.cooldown_at,
            if storm {
                CooldownAt::EffectEnd
            } else {
                CooldownAt::Release
            }
        );
        w.entities.set_energy(0, plan.cost);
        w.command(1, Command::Cast { slot, target }).unwrap();
        assert_eq!(w.entities.energy(0), 0.);
        assert_eq!(w.entities.cooldown(0)[slot.idx()], 0);
        assert_eq!(w.entities.cast(0).unwrap().release, plan.release_tick);
        let pending = &w.state.pending_item_events;
        let index = pending
            .iter()
            .position(|event| {
                matches!(event, Event::Combat(CombatEvent::CastStarted {
            energy_spent, ..
        }) if *energy_spent == (cue == StartCue::Standard).then_some(plan.cost))
            })
            .unwrap();
        match cue {
            StartCue::Standard => {
                assert_eq!(index, 0);
                if slot == C {
                    assert!(!pending.iter().any(|e| matches!(
                        e,
                        Event::HeroAbility(HeroAbilityEvent::HellfireStarted { .. })
                    )));
                    w.entities.set_position(1, Position { x: 23., y: 4. });
                }
            }
            StartCue::VaryaSpear => assert!(
                matches!(pending[index+1], Event::HeroAbility(HeroAbilityEvent::VaryaSpearStarted { cost, .. }) if cost == plan.cost)
            ),
            StartCue::VaryaStorm => assert!(
                matches!(pending[index-1], Event::HeroAbility(HeroAbilityEvent::VaryaStormStarted { cost, .. }) if cost == plan.cost)
            ),
        }
        w.tick = plan.release_tick;
        let mut events = Vec::new();
        w.advance_cast(0, &mut events);
        assert!(
            matches!(
                events.first(),
                Some(Event::Combat(CombatEvent::CastReleased {
                    energy_spent: None,
                    ..
                }))
            ),
            "{name} {slot:?}: {events:?}"
        );
        assert_eq!(w.entities.energy(0), 0.);
        assert_eq!(
            w.entities.cooldown(0)[slot.idx()],
            if storm {
                0
            } else {
                w.tick + plan.cooldown_ticks
            }
        );
    }
}

#[test]
fn aral_lance_wall_spends_only_stamina_before_the_windup() {
    let mut w = aral("Lance");
    let target = Point(Position { x: 3., y: 4. });
    let cast = Command::Cast { slot: B, target };
    let plan = w.preview_cast(1, B, target).unwrap();
    assert_eq!((plan.debit_at, plan.cost), (DebitAt::Start, 30.));
    assert_eq!(plan.release_tick, w.tick + crate::TICK_HZ / 5);

    let energy = w.entities.energy(0);
    w.set_kit_resource(0, plan.cost - 1., 0., &mut Vec::new());
    assert_eq!(w.command(1, cast), Err("insufficient resource"));
    assert!(w.state.pending_item_events.is_empty());

    w.set_kit_resource(0, plan.cost, 0., &mut Vec::new());
    w.command(1, cast).unwrap();
    assert_eq!(w.kit_resource(1), 0.);
    assert_eq!(w.entities.energy(0), energy);
    assert_eq!(w.pending_cast_energy(1), 0.);
    assert_eq!(w.entities.cooldown(0)[B.idx()], 0);
    assert!(matches!(
        w.state.pending_item_events.as_slice(),
        [
            Event::Combat(CombatEvent::CastStarted { source: 1, slot: B, energy_spent: None, .. }),
            Event::Progression(crate::ProgressionEvent::SecondaryResource { id: 1, delta, .. }),
            ..
        ] if *delta == -plan.cost
    ));

    // No regeneration between admission and release. The paid cast must
    // still succeed with an empty stamina bar.
    w.tick = plan.release_tick;
    let mut events = Vec::new();
    w.advance_cast(0, &mut events);
    assert!(matches!(
        events.first(),
        Some(Event::Combat(CombatEvent::CastReleased {
            source: 1,
            slot: B,
            energy_spent: None,
            ..
        }))
    ));
    assert_eq!(
        w.entities.cooldown(0)[B.idx()],
        w.tick + plan.cooldown_ticks
    );
    assert_eq!(w.entities.energy(0), energy);
    assert_eq!(w.kit_resource(1), 0.);
}

#[test]
fn gift_of_fire_contacts_include_only_applied_outer_burns() {
    for (x, expected) in [(4.44, true), (5.1, false)] {
        let mut w = aral("Adagio");
        w.entities.set_position(1, Position { x, y: 4. });
        w.entities.set_ability_ranks(0, [5, 1, 1]);
        w.command(
            1,
            Command::Cast {
                slot: A,
                target: SelfCast,
            },
        )
        .unwrap();
        assert!(w.arcane_fire_contacts().is_empty());
        for _ in 0..crate::TICK_HZ {
            w.step();
        }
        assert_eq!(w.arcane_fire_contacts().contains(&(1, 2)), expected);
    }
}

#[test]
fn verse_reserves_on_start_and_cancel_clears_only_protection() {
    let mut w = aral("Adagio");
    let plan = w.preview_cast(1, C, SelfCast).unwrap();
    assert_eq!(
        (plan.debit_at, plan.cooldown_at),
        (DebitAt::Start, CooldownAt::Start)
    );
    assert_eq!(plan.cost, 140.);
    w.command(
        1,
        Command::Cast {
            slot: C,
            target: SelfCast,
        },
    )
    .unwrap();
    assert!(w.entities.cast(0).unwrap().verse.is_some());
    assert!(!w.cancel_cast(1, C, Entity(2)));
    assert!(w.cancel_cast(1, C, SelfCast));
    assert!(w.entities.cast(0).is_none());
    assert_eq!(w.entities.energy(0), 2000. - plan.cost);
    assert_eq!(
        w.entities.cooldown(0)[C.idx()],
        w.tick + plan.cooldown_ticks
    );
    assert_eq!(w.preview_cast(1, C, SelfCast), Err("ability not ready"));
}

#[test]
fn an_immediate_cancel_preserves_only_the_unpublished_debit_for_the_matching_cast() {
    for (hero, slot, target) in [
        ("Varya", A, Point(Position { x: 3., y: 4. })),
        ("Varya", C, SelfCast),
        ("Ringo", C, Entity(2)),
    ] {
        for flushed in [false, true] {
            let mut w = aral(hero);
            let cost = w.preview_cast(1, slot, target).unwrap().cost;
            w.command(1, Command::Cast { slot, target }).unwrap();
            if flushed {
                w.state.pending_item_events.clear();
            }
            let before = w.state_digest();
            assert!(w.cancel_requested_windup(1, slot, Entity(3)).is_none());
            assert_eq!(w.state_digest(), before);
            let result = w.cancel_requested_windup(1, slot, target).unwrap();
            assert_eq!(result.unpublished_energy_spent, (!flushed).then_some(cost));
            assert_eq!(w.entities.energy(0), 2000. - cost);
            assert!(w.entities.cast(0).is_none());
            assert!(w.state.pending_item_events.is_empty());
            assert!(w.cancel_requested_windup(1, slot, target).is_none());
        }
    }
}

#[test]
fn explicit_then_native_cancel_then_retry_before_tick_keeps_only_live_start() {
    let mut w = aral("Karas");
    let target = Point(Position { x: 3., y: 4. });
    let command = Command::Cast { slot: A, target };
    w.command(1, command).unwrap();
    assert!(w.cancel_cast(1, A, target));
    w.command(1, command).unwrap();
    assert!(w.cancel_native_ability(1, A).is_some());
    assert!(w.cancel_native_ability(1, A).is_none());
    assert_eq!(w.entities.energy(0), 2000.);
    w.command(1, command).unwrap();
    assert!(matches!(
        w.state.pending_item_events.as_slice(),
        [
            Event::Combat(CombatEvent::CastStarted { .. }),
            Event::Combat(CombatEvent::CastCancelled { .. }),
            Event::Combat(CombatEvent::CastStarted { .. })
        ]
    ));
    let cast = w.entities.cast(0).unwrap();
    w.tick = cast.release;
    let mut events = Vec::new();
    w.advance_cast(0, &mut events);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Combat(CombatEvent::CastReleased { .. })))
            .count(),
        1
    );
}

#[test]
fn cancel_before_the_controller_starts_leaves_no_queued_play() {
    for (hero, target) in [
        ("Ylva", SelfCast),
        ("Skye", Point(Position { x: 2., y: 4. })),
    ] {
        let mut w = aral(hero);
        let command = Command::Cast { slot: A, target };
        w.command(1, command).unwrap();
        assert!(w.cancel_native_ability(1, A).is_some());
        assert!(w.entities.cast(0).is_none());
        assert!(w.state.pending_item_events.is_empty());
        assert_eq!(w.entities.energy(0), 2000.);
        assert_eq!(w.entities.cooldown(0)[A.idx()], 0);
        w.command(1, command).unwrap();
        assert!(w.entities.cast(0).is_some());
    }
}

#[test]
fn loss_of_target_on_release_has_one_cancel_no_success_or_cooldown() {
    for (hero, slot, debit) in [("Ringo", C, DebitAt::Start), ("Ylva", B, DebitAt::Release)] {
        let mut w = aral(hero);
        let target = Entity(2);
        let preview = w.preview_cast(1, slot, target).unwrap();
        assert_eq!(preview.debit_at, debit);
        w.command(1, Command::Cast { slot, target }).unwrap();
        w.entities.set_hp(1, 0.);
        let mut events = Vec::new();
        w.tick = preview.release_tick;
        w.advance_cast(0, &mut events);
        assert!(matches!(
            events.as_slice(),
            [Event::Combat(CombatEvent::CastCancelled { source: 1, .. })]
        ));
        assert_eq!(
            w.entities.energy(0),
            if debit == DebitAt::Start {
                2000. - preview.cost
            } else {
                2000.
            }
        );
        assert_eq!(w.entities.cooldown(0)[slot.idx()], 0);
    }
}

#[test]
fn rejected_callback_restores_cost_cooldown_and_charges() {
    use crate::heroes::engine::AbilityKitSpec;

    fn reject(
        _: &mut HeroKitContext<'_, '_>,
        _: AbilitySlot,
        _: u8,
        _: CastTarget,
    ) -> Result<bool, &'static str> {
        Err("callback rejected")
    }
    static FAILING: AbilityKitSpec = AbilityKitSpec::DEFAULT.with_exec(reject);

    let point = Point(Position { x: 3., y: 4. });
    for (name, slot, target, initialized) in [
        ("Kestrel", A, point, true),
        ("Ylva", A, SelfCast, true),
        ("Lance", B, point, true),
        ("Lance", B, point, false),
    ] {
        let mut w = aral(name);
        if initialized {
            w.entities.hero_kit_or_insert(0);
        } else {
            w.entities.clear_hero_kit(0);
        }
        let before = w.state_digest();
        let mut validated = w.kit_castable(0, slot, target).unwrap();
        assert!(validated.cost > 0.);
        if name == "Kestrel" {
            assert!(w.kit_max_charges(0, A) > 0);
        }
        validated.ability = &FAILING;
        let mut events = vec![w.cancellation(1, B)];
        assert_eq!(
            w.kit_commit_cast(validated, &mut events),
            Err("callback rejected")
        );
        assert_eq!(w.state_digest(), before, "{name} initialized={initialized}");
        assert_eq!(events, [w.cancellation(1, B)]);
    }
}

#[test]
fn expired_recast_cannot_fall_back_to_a_paid_first_cast() {
    let mut w = aral("Inara");
    let expiry = w.tick + 1;
    w.entities.hero_kit_or_insert(0).recast_until[C.idx()] = expiry;
    let target = Point(Position { x: 1., y: 4. });
    assert_eq!(w.preview_cast(1, C, target).unwrap().cost, 0.);
    w.command(1, Command::Cast { slot: C, target }).unwrap();
    let release = w.entities.cast(0).unwrap().release;
    w.tick = release.max(expiry);
    let mut events = Vec::new();
    w.advance_cast(0, &mut events);
    assert!(matches!(
        events.as_slice(),
        [Event::Combat(CombatEvent::CastCancelled {
            source: 1,
            slot: C
        })]
    ));
    assert_eq!(w.entities.energy(0), 2000.);
    assert_eq!(w.entities.cooldown(0)[C.idx()], 0);
}

#[test]
fn entering_stun_finishes_one_charge_before_another_hit_can_kill() {
    use crate::ecs::control::{Duration, Response};
    use crate::{DamageSchool, LifecycleEvent, SimBuffKind};

    // ARAL 01 #6306..6310 and 02 #9391..9395 close both marks
    // and start the cooldown in the initial interruption group.
    for hero in ["Ylva", "Amael"] {
        for response in [Response::Channel, Response::Cast, Response::Windup] {
            let mut w = aral(hero);
            let mut events = Vec::new();
            let cast = w.kit_castable(0, A, SelfCast).unwrap();
            let duration = cast.cooldown_ticks;
            w.kit_commit_cast(cast, &mut events).unwrap();
            w.tick += 2;
            let span = Duration::ticks(crate::TICK_HZ);
            events.clear();
            w.stun_control(0, 2, span, Response::Marker, &mut events);
            assert!(w.actor_ability_recast_stage(1, A).is_some());
            events.clear();
            w.stun_control(0, 2, span, response, &mut events);
            w.stun_control(0, 4, span, response, &mut events);
            w.hurt(4, 1, 0, 50000., DamageSchool::True, &mut events);
            w.reconcile_sim_buffs(&mut events);
            assert!(
                matches!(events.as_slice(), [
                Event::Combat(CombatEvent::BuffApplied { buff, .. }),
                Event::Combat(CombatEvent::BuffRemoved { target: 1, timed_out: false, .. }),
                Event::Combat(CombatEvent::BuffRemoved { target: 1, timed_out: false, .. }),
                Event::Combat(CombatEvent::AbilityOverrideChanged { source: 1, slot: A, stage: 0, .. }),
                Event::Combat(CombatEvent::StunMarker { .. }), ..
            ] if buff.kind == SimBuffKind::Stun),
                "{hero} {response:?} {events:?}"
            );
            assert!(events.contains(&Event::Lifecycle(LifecycleEvent::Death {
                id: 1,
                killer: 4
            })));
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(
                        e,
                        Event::Combat(CombatEvent::AbilityOverrideChanged {
                            source: 1,
                            slot: A,
                            ..
                        })
                    ))
                    .count(),
                1
            );
            assert_eq!(w.entities.cooldown(0)[A.idx()], w.tick + duration);
        }
    }
}

#[test]
fn recast_clock_keeps_the_paid_duration_until_timeout_or_death() {
    for (name, slot) in [("Varya", B), ("Inara", C)] {
        for death in [false, true] {
            let mut w = aral(name);
            w.entities[0].item_stats.cooldown = 0.15;
            let mut events = Vec::new();
            let start = w.kit_castable(0, slot, SelfCast).unwrap();
            let duration = start.cooldown_ticks;
            w.kit_commit_cast(start, &mut events).unwrap();
            let until = w.entities.hero_kit(0).unwrap().recast_until[slot.idx()];
            assert_eq!(w.entities.cooldown(0)[slot.idx()], until + duration);
            w.tick += 3;
            w.entities[0].item_stats.cooldown = 0.;
            w.entities.set_ability_ranks(0, [2, 2, 2]);
            let target = Point(Position { x: 2., y: 4. });
            let action = w.preview_cast(1, slot, target).unwrap();
            assert_eq!(action.cooldown_at, CooldownAt::RecastEnd);
            assert_eq!(action.cooldown_ticks, duration);
            if death {
                w.kit_on_death(0);
            } else {
                w.tick = until;
                w.tick_hero_kits(&mut events);
            }
            assert!(w.actor_ability_recast_stage(1, slot).is_none());
            assert_eq!(w.entities.cooldown(0)[slot.idx()], w.tick + duration);
            w.tick += duration - 1;
            assert_eq!(w.preview_cast(1, slot, SelfCast), Err("cooldown"));
            w.tick += 1;
            assert!(w.preview_cast(1, slot, SelfCast).is_ok());
        }
    }
}

#[test]
fn varya_move_and_button_recasts_wait_for_landing_and_obey_silence() {
    let mut w = aral("Varya");
    let start = w.kit_castable(0, B, SelfCast).unwrap();
    let duration = start.cooldown_ticks;
    let mut events = Vec::new();
    w.kit_commit_cast(start, &mut events).unwrap();
    w.tick = w.entities.hero_kit(0).unwrap().timers[0];
    let aim = Point(Position { x: 3., y: 4. });
    w.commit_move_recast(0, B, aim, &mut events).unwrap();
    let landing = w.entities.hero_kit(0).unwrap().forced_move_lock_until;
    assert!(landing > w.tick);
    events.clear();
    for (tick, error) in [(landing - 1, "cooldown"), (landing, "crowd controlled")] {
        w.tick = tick;
        if tick == landing {
            w.entities.status_mut(0).silence.set_unattributed(tick + 1);
        }
        let before = w.state_digest();
        assert_eq!(w.preview_cast(1, B, aim), Err(error));
        assert_eq!(w.commit_move_recast(0, B, aim, &mut events), Err(error));
        assert_eq!(w.state_digest(), before);
        assert!(events.is_empty());
    }
    w.tick += 1;
    w.commit_move_recast(0, B, aim, &mut events).unwrap();
    let landing = w.entities.hero_kit(0).unwrap().forced_move_lock_until;
    assert_eq!(w.entities.cooldown(0)[B.idx()], landing + duration);
    assert!(w.actor_ability_recast_stage(1, B).is_none());
    assert_eq!(w.preview_cast(1, B, SelfCast), Err("cooldown"));
}

#[test]
fn rona_second_hit_requires_an_enemy_but_can_switch_victims() {
    for kind in [crate::Kind::Hero, crate::Kind::Minion, crate::Kind::Tower] {
        let mut w = aral("Hero016");
        let mut events = Vec::new();
        w.entities[3].kind = kind;
        for j in [2, 3] {
            w.entities.set_position(j, Position { x: 3., y: 5. });
        }
        let first = w.kit_castable(0, B, Entity(2)).unwrap();
        w.kit_commit_cast(first, &mut events).unwrap();
        let impact = w.entities.hero_kit(0).unwrap().forced_move_lock_until;
        assert_eq!(impact - w.tick, crate::TICK_HZ * 3 / 10);
        while w.tick < impact {
            assert!(w.actor_ability_recast_stage(1, B).is_none());
            assert_eq!(w.kit_resource(1), 0.);
            w.step();
        }
        let rage = w.kit_resource(1);
        assert!(rage > 0.);
        let original = w.entities.hp(1);
        for target in [
            SelfCast,
            Entity(1),
            Entity(3),
            Point(w.entities.position(3)),
        ] {
            let before = w.state_digest();
            assert!(w.preview_cast(1, B, target).is_err(), "{kind:?} {target:?}");
            assert!(w.command(1, Command::Cast { slot: B, target }).is_err());
            assert_eq!(w.state_digest(), before);
            assert_eq!(w.kit_resource(1), rage);
        }
        let victim = w.entities.hp(3);
        let second = w.kit_castable(0, B, Entity(4)).unwrap();
        w.kit_commit_cast(second, &mut events).unwrap();
        assert_eq!(w.kit_resource(1), 0.);
        assert!(w.actor_ability_recast_stage(1, B).is_none());
        assert_eq!(w.entities.hp(1), original);
        assert!(w.entities.hp(3) < victim, "{kind:?}");
    }
}

#[test]
fn rona_foesplitter_keeps_the_release_point_and_rechecks_the_victim_on_arrival() {
    for invalid in [false, true] {
        let mut w = aral("Hero016");
        let mut events = Vec::new();
        let first = w.kit_castable(0, B, Entity(2)).unwrap();
        w.kit_commit_cast(first, &mut events).unwrap();
        let impact = w.entities.hero_kit(0).unwrap().forced_move_lock_until;
        let end = Position { x: 1., y: 4. };
        w.entities.set_position(1, Position { x: 8., y: 4. });
        if invalid {
            w.entities[1].team = 0;
        }
        let old = w.entities.hp(1);
        while w.tick < impact {
            assert_eq!(w.entities.hp(1), old);
            w.step();
        }
        assert!(w.entities.position(0).dist(end) < 0.001);
        assert_eq!(w.entities.hp(1) < old, !invalid);
        assert_eq!(w.actor_ability_recast_stage(1, B).is_some(), !invalid);
        assert_eq!(w.kit_resource(1) > 0., !invalid);
    }
}

#[test]
fn rona_basic_rage_checks_active_hero_wounds_and_only_advances_b_outside_the_window() {
    use crate::heroes::engine::marks::RONA_SECOND_HIT;
    use crate::{Kind, TICK_HZ};
    // ARAL 04 #3350, #5165, #14430, #78510, #97634 and #99212.
    for (kind, wound, window, expected) in [
        (Kind::Hero, None, false, 8.),
        (Kind::Minion, None, true, 8.),
        (Kind::Hero, Some(0), false, 16.),
        (Kind::Tower, Some(0), false, 8.),
        (Kind::Hero, Some(2), false, 16.),
        (Kind::Hero, Some(2), true, 16.),
    ] {
        let mut w = aral("Hero016");
        w.entities[1].kind = kind;
        let mut events = Vec::new();
        if let Some(source) = wound {
            HeroKitContext::new(&mut w, &mut events, source).apply_mortal_wound(1, 2.);
        }
        if window {
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            ctx.add_mark(0, RONA_SECOND_HIT, 1, 1, 3.);
            ctx.open_recast(B, 1, 2, 3.);
        }
        let ready = w.tick + 10 * TICK_HZ;
        w.entities.cooldown_mut(0)[B.idx()] = ready;
        events.clear();
        w.kit_on_basic_attack(0, 1, 10., false, &mut events);
        assert_eq!(w.kit_resource(1), expected, "{kind:?}/{wound:?}/{window}");
        let reductions = events.iter().filter(|e| {
            matches!(
                e,
                Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction {
                    source: 1,
                    slot: B,
                    seconds: 1.,
                })
            )
        });
        assert_eq!(reductions.count(), usize::from(!window));
        let cut = if window { 0 } else { TICK_HZ };
        assert_eq!(w.entities.cooldown(0)[B.idx()], ready - cut);
        w.tick += 2 * TICK_HZ;
        w.kit_on_basic_attack(0, 1, 10., false, &mut events);
        assert_eq!(w.kit_resource(1), expected + 8.);
    }
}

#[test]
fn ozo_bangarang_rejects_non_heroes_before_and_during_charge() {
    for kind in [
        crate::Kind::Minion,
        crate::Kind::Tower,
        crate::Kind::Neutral,
    ] {
        let mut w = aral("Ozo");
        let target = Entity(2);
        let order = Command::Cast { slot: C, target };
        w.entities[1].kind = kind;
        let before = w.state_digest();
        assert!(w.preview_cast(1, C, target).is_err(), "{kind:?}");
        assert!(w.command(1, order).is_err());
        assert_eq!(w.state_digest(), before);
        w.entities[1].kind = crate::Kind::Hero;
        w.command(1, order).unwrap();
        w.entities[1].kind = kind;
        w.tick = w.entities.cast(0).unwrap().release;
        let mut events = Vec::new();
        w.advance_cast(0, &mut events);
        assert!(matches!(
            events.as_slice(),
            [Event::Combat(CombatEvent::CastCancelled {
                source: 1,
                slot: C
            })]
        ));
        assert_eq!(w.entities.energy(0), 2000.);
        assert_eq!(w.entities.cooldown(0)[C.idx()], 0);
    }
}

#[test]
fn churnwalker_needs_a_live_owned_chain_at_both_cast_boundaries() {
    use crate::heroes::engine::marks::CHURNWALKER_TETHER;
    use crate::heroes::kits::churnwalker_hook_impact;
    for slot in [B, C] {
        let mut w = aral("Churnwalker");
        let target = if slot == B {
            SelfCast
        } else {
            Point(w.entities.position(1))
        };
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        churnwalker_hook_impact(&mut ctx, 1, 0.01, 9.5);
        let original_hp = w.entities.hp(1);
        let original_pos = w.entities.position(1);
        let check = |world: &World, expected| {
            assert_eq!(
                world.preview_cast(1, slot, target).is_ok(),
                expected,
                "{slot:?}"
            );
        };
        check(&w, true);
        w.entities.set_hp(1, 0.);
        check(&w, false);
        w.entities.set_hp(1, original_hp);
        w.entities.set_position(1, Position { x: 10., y: 4. });
        check(&w, false);
        w.entities.set_position(1, original_pos);
        HeroKitContext::new(&mut w, &mut events, 2).add_mark(1, CHURNWALKER_TETHER, 1, 1, 8.);
        check(&w, false);
        HeroKitContext::new(&mut w, &mut events, 0).add_mark(1, CHURNWALKER_TETHER, 1, 1, 10.);
        check(&w, true);
        w.command(1, Command::Cast { slot, target }).unwrap();
        w.tick = w.entities.cast(0).unwrap().release;
        w.entities.set_position(1, Position { x: 10., y: 4. });
        let origin = w.entities.position(0);
        events.clear();
        w.advance_cast(0, &mut events);
        assert!(
            matches!(events.as_slice(), [
            Event::Combat(CombatEvent::CastCancelled { source: 1, slot: cancelled })
        ] if *cancelled == slot),
            "{slot:?} {events:?}"
        );
        assert_eq!(w.entities.position(0), origin);
        assert_eq!(w.entities.energy(0), 2000.);
        assert_eq!(w.entities.cooldown(0)[slot.idx()], 0);
        w.entities.set_position(1, original_pos);
        w.tick = 8 * crate::TICK_HZ;
        assert_eq!(w.kit_mark_stacks(2, CHURNWALKER_TETHER), 1);
        check(&w, false);
    }
}

#[test]
fn marked_recasts_recheck_ownership_and_keep_the_accepted_blink_victim() {
    use crate::heroes::engine::marks;
    for (name, slot, mark) in [
        ("Anka", A, marks::ANKA_MARKED),
        ("Inara", B, marks::BANISHING_MARK),
    ] {
        for replace_victim in [false, true] {
            if slot == B && replace_victim {
                continue;
            }
            let mut w = aral(name);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            ctx.open_recast(slot, 1, 2, 3.);
            ctx.add_mark(1, mark, 1, 1, 3.);
            let target = if slot == A {
                Point(w.entities.position(1))
            } else {
                Entity(2)
            };
            assert_eq!(w.preview_cast(1, slot, target).unwrap().cost, 0.);
            w.command(1, Command::Cast { slot, target }).unwrap();
            w.tick = w.entities.cast(0).unwrap().release;
            if replace_victim {
                let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
                ctx.open_recast(slot, 1, 4, 3.);
                ctx.add_mark(3, mark, 1, 1, 3.);
            } else {
                HeroKitContext::new(&mut w, &mut events, 2).add_mark(1, mark, 1, 1, 3.);
            }
            events.clear();
            let origin = w.entities.position(0);
            w.advance_cast(0, &mut events);
            assert!(
                matches!(events.as_slice(), [
                Event::Combat(CombatEvent::CastCancelled { source: 1, slot: cancelled })
            ] if *cancelled == slot),
                "{name} {events:?}"
            );
            assert_eq!(w.entities.position(0), origin);
            assert_eq!(w.entities.energy(0), 2000.);
            assert_eq!(w.entities.cooldown(0)[slot.idx()], 0);
            assert!(w.actor_ability_recast_stage(1, slot).is_some());
            assert_eq!(
                w.kit_mark_stacks(if replace_victim { 4 } else { 2 }, mark),
                1
            );
        }
    }
}

#[test]
fn cast_projection_matches_the_simulated_target_and_preserves_elevation() {
    for (name, slot) in [
        ("Celeste", A),
        ("Magnus", B),
        ("Karas", A),
        ("Vox", A),
        ("Ylva", C),
    ] {
        let w = aral(name);
        let range = w.effective_cast_range(1, slot).unwrap();
        let aim = w
            .project_cast_point(1, slot, Some(1.), [3. * range, 1. + 4. * range, 4.])
            .unwrap();
        assert!((aim[0] - 0.6 * range).abs() < 1e-5, "{name} {aim:?}");
        assert!((aim[1] - (1. + 0.8 * range)).abs() < 1e-5);
        assert_eq!(aim[2], 4.);
        let target = Point(Position {
            x: aim[0],
            y: aim[2],
        });
        assert_eq!(w.preview_cast(1, slot, target).unwrap().target, target);
    }
    let w = aral(Hero::Skaarf.hero_id().unwrap());
    let range = w.effective_cast_range(1, A).unwrap();
    let outside = [range + 2., 17., 4.];
    let aim = w.project_cast_point(1, A, Some(1.), outside).unwrap();
    assert!((aim[0] - (range - 0.1)).abs() < 1e-5);
    assert_eq!(aim[1], outside[1]);
    let near = [
        range + halcyon_data::ability_profiles::POINT_AIM_TOLERANCE * 0.5,
        17.,
        4.,
    ];
    assert_eq!(w.project_cast_point(1, A, Some(1.), near), Some(near));
    assert!(
        w.project_cast_point(1, A, Some(1.), [f32::NAN, 0., 0.])
            .is_none()
    );
}

#[test]
fn point_projection_preserves_the_raw_lane_gate_before_range_clamping() {
    for (name, slot) in [("Idris", B), ("Reim", A), ("Lance", A)] {
        let w = aral(name);
        for invalid in [[1000., 0., 4.], [0., 0., -1000.]] {
            assert_eq!(w.project_cast_point(1, slot, Some(0.), invalid), None);
        }
        let point = w
            .project_cast_point(1, slot, Some(0.), [60., 0., 4.])
            .unwrap();
        assert_eq!(point, [w.effective_cast_range(1, slot).unwrap(), 0., 4.]);
    }
}

#[test]
fn cast_release_rechecks_the_owner_before_a_prepaid_channel_or_callback() {
    for (name, slot, target) in [
        ("Adagio", C, SelfCast),
        ("Ylva", B, Entity(2)),
        ("Ringo", C, Entity(2)),
    ] {
        let mut w = aral(name);
        w.command(1, Command::Cast { slot, target }).unwrap();
        let energy = w.entities.energy(0);
        let cooldown = *w.entities.cooldown(0);
        w.entities.set_hp(0, 0.);
        w.tick = w.entities.cast(0).unwrap().release;
        let mut events = vec![];
        w.advance_cast(0, &mut events);
        w.advance_cast(0, &mut events);
        assert_eq!(events, [w.cancellation(0, slot)], "{name}");
        assert_eq!(w.entities.energy(0), energy);
        assert_eq!(*w.entities.cooldown(0), cooldown);
    }
}

#[test]
fn shin_variants_debit_ranked_energy_on_cast() {
    for (slot, variant, costs) in [
        (A, HeroSlot::A2, &[60., 70., 80., 90., 100.][..]),
        (B, HeroSlot::B2, &[60., 65., 70., 75., 80.][..]),
        (C, HeroSlot::C2, &[100., 120., 140.][..]),
    ] {
        for (rank, cost) in costs.iter().enumerate() {
            let mut w = aral("Shin");
            let mut ranks = [1; 3];
            ranks[slot.idx()] = rank as u8 + 1;
            w.entities.set_ability_ranks(0, ranks);
            // Select the alternate form without entering a free recast window.
            w.entities.hero_kit_or_insert(0).form = 1;
            let before = w.entities.energy(0);
            let target = Point(Position { x: 2., y: 4. });
            w.command(1, Command::Cast { slot, target }).unwrap();
            let cast = w.entities.cast(0).unwrap();
            assert_eq!(cast.variant.unwrap().action, variant);
            w.tick = cast.release;
            w.advance_cast(0, &mut Vec::new());
            assert_eq!(
                before - w.entities.energy(0),
                *cost,
                "{variant:?} rank {}",
                rank + 1
            );
        }
    }
}

#[test]
fn cast_rejects_a_changed_recast_stage_even_when_the_ability_id_is_the_same() {
    let mut w = aral("Kensei");
    let deadline = w.tick + 100;
    let kit = w.entities.hero_kit_or_insert(0);
    kit.recast_until[A.idx()] = deadline;
    kit.step_stage[A.idx()] = 1;
    let target = Point(Position { x: 2., y: 4. });
    w.command(1, Command::Cast { slot: A, target }).unwrap();
    assert_eq!(
        w.entities.cast(0).unwrap().variant.unwrap().action,
        HeroSlot::A2
    );
    w.entities.hero_kit_or_insert(0).step_stage[A.idx()] = 2;
    w.tick = w.entities.cast(0).unwrap().release;
    let mut events = vec![];
    w.advance_cast(0, &mut events);
    assert_eq!(events, [w.cancellation(0, A)]);
    assert_eq!(w.entities.energy(0), 2000.);
    assert_eq!(w.entities.cooldown(0)[A.idx()], 0);
}

#[test]
fn cast_cooldown_uses_one_final_clock_after_modifiers_and_keeps_wire_seconds() {
    let mut w = aral("Ringo");
    w.set_named_talent(
        1,
        Some((
            "Talent_Ringo_LongShot",
            std::num::NonZeroU8::new(4).unwrap(),
        )),
        GameData::builtin(),
    )
    .unwrap();
    let plan = w.preview_cast(1, A, Entity(2)).unwrap();
    let raw = plan.cooldown_seconds;
    assert!((raw - 11.61).abs() < 0.00001);
    assert_eq!(plan.cooldown_ticks, 233);
    assert_eq!(CooldownClock::Nearest.ticks(raw), 232);
    w.entities[0].item_stats.cooldown = 0.2;
    let adjusted = apply_linear_cdr(raw, 0.2);
    let plan = w.preview_cast(1, A, Entity(2)).unwrap();
    assert_eq!(plan.cooldown_seconds, adjusted);
    assert_eq!(
        plan.cooldown_ticks,
        (adjusted * crate::TICK_HZ as f32).ceil() as u64
    );
    w.command(
        1,
        Command::Cast {
            slot: A,
            target: Entity(2),
        },
    )
    .unwrap();
    w.tick = plan.release_tick;
    w.advance_cast(0, &mut vec![]);
    let remaining = w.entities.cooldown(0)[A.idx()] - w.tick;
    assert_eq!(remaining, plan.cooldown_ticks);
    assert_eq!(w.cast_cooldown_seconds(1, A, remaining), Some(adjusted));
    assert_eq!(w.cast_cooldown_seconds(1, A, remaining - 1), None);
    assert_eq!(w.cast_cooldown_seconds(1, A, 0), None);
    w.tick += 1;
    assert_eq!(w.cast_cooldown_seconds(1, A, remaining), None);
    assert_eq!(w.cooldown_clock(0, B), CooldownClock::Ceiling);
    assert_eq!(w.cooldown_clock(0, C), CooldownClock::Ceiling);
    let mut ordinary = roster("Ringo");
    ordinary.use_blitz().unwrap();
    assert_eq!(ordinary.cooldown_clock(0, A), CooldownClock::Nearest);
    assert_eq!(ordinary.cast_cooldown_seconds(1, A, remaining), None);
}

#[test]
fn successive_charges_keep_the_live_deadline_and_reprice_only_the_next_one() {
    let mut w = aral("Kestrel");
    let target = Point(Position { x: 3., y: 4. });
    let first = w.preview_cast(1, A, target).unwrap();
    let deadline = first.release_tick + first.cooldown_ticks;
    let capacity = w.kit_max_charges(0, A);
    assert!(capacity >= 3);
    for shot in 1..=2 {
        w.command(1, Command::Cast { slot: A, target }).unwrap();
        w.tick = w.entities.cast(0).unwrap().release;
        w.advance_cast(0, &mut vec![]);
        assert_eq!(
            w.ability_charge_state(1, A),
            Some((capacity - shot, deadline - w.tick))
        );
    }

    w.entities.set_ability_ranks(0, [5, 1, 1]);
    w.entities[0].item_stats.cooldown = 0.23;
    let next = w.preview_cast(1, A, target).unwrap();
    assert_eq!(
        next.cooldown_ticks,
        CooldownClock::Nearest.ticks(next.cooldown_seconds)
    );
    assert_ne!(first.cooldown_ticks, next.cooldown_ticks);
    w.tick = deadline - 1;
    w.tick_hero_kits(&mut vec![]);
    assert_eq!(w.ability_charge_state(1, A), Some((capacity - 2, 1)));
    w.tick = deadline;
    w.tick_hero_kits(&mut vec![]);
    assert_eq!(
        w.ability_charge_state(1, A),
        Some((capacity - 1, next.cooldown_ticks))
    );
    w.tick += next.cooldown_ticks;
    w.tick_hero_kits(&mut vec![]);
    assert_eq!(w.ability_charge_state(1, A), Some((capacity, 0)));
}

#[test]
fn actor_only_callback_is_rejected_before_any_commit() {
    let mut w = aral("Ardan");
    let digest = w.state_digest();
    let target = Point(Position { x: 1., y: 4. });
    let err = w.preview_cast(1, A, target).unwrap_err();
    assert_eq!(w.command(1, Command::Cast { slot: A, target }), Err(err));
    assert_eq!(w.state_digest(), digest);
    assert!(w.state.pending_item_events.is_empty());
}

#[test]
fn aral_hero_contact_only_reopens_cleared_attack_sight() {
    for hero in ["Ylva", "Lance", "Amael", "Ringo", "Vox"] {
        for clear in [false, true] {
            let mut w = aral(hero);
            w.entities.set_position(1, Position { x: 1., y: 4. });
            w.command(1, Command::Attack(2)).unwrap();
            let mut released = None;
            let mut hit = false;
            for _ in 0..crate::TICK_HZ * 2 {
                let events = w.step();
                let end = w.entities.status(0).attack_reveal_until[1];
                if events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::Damage {
                            source: 1,
                            target: 2,
                            ..
                        })
                    )
                }) {
                    let release = released.expect("no release before contact");
                    assert!(w.tick > release);
                    assert_eq!(
                        end,
                        if clear { w.tick } else { release } + crate::combat::ATTACK_REVEAL_TICKS,
                        "{hero}"
                    );
                    hit = true;
                    break;
                }
                if released.is_none() && w.attack_revealed_this_tick(0) {
                    released = Some(w.tick);
                    if clear {
                        w.clear_attack_reveal(1);
                    }
                }
            }
            assert!(hit, "{hero}");
        }
    }
}

#[test]
fn ylva_self_slow_lasts_through_both_charge_phases() {
    let mut w = aral("Ylva");
    // Sample after the independently decaying opening speed boost.
    w.tick = 35 * crate::TICK_HZ;
    w.entities.set_ability_ranks(0, [3, 1, 0]);
    let before = w.actor_move_speed_snapshot(0);
    w.command(
        1,
        Command::Cast {
            slot: A,
            target: SelfCast,
        },
    )
    .unwrap();
    for tick in 1..=40 {
        w.step();
        if matches!(tick, 4 | 40) {
            let speed = w.actor_move_speed_snapshot(0);
            assert_eq!(speed.effective, before.effective * 0.7);
            assert_eq!(speed.pct_amp, before.pct_amp - 0.3);
        }
    }
    assert!(w.cancel_ylva_charge(1));
    assert_eq!(w.actor_move_speed_snapshot(0), before);
}

#[test]
fn solo_jawbreaker_keeps_the_server_timer_without_a_release_cooldown_packet() {
    let data = GameData::builtin();
    let mut w = World::from_data(77, 10, data).unwrap();
    w.select_hero(0, "Tony", data).unwrap();
    w.enable_builtin_hero_kits();
    w.use_sovereigns_rise_5v5(Some(data)).unwrap();
    w.configure_solo_rise_owner(0);
    w.entities.set_ability_ranks(0, [1, 0, 0]);
    w.tick = 35 * crate::TICK_HZ;
    w.entities.set_position(0, Position::default());
    let before = w.actor_move_speed_snapshot(0);
    assert!(w.cooldown_follows_effect(0, A));
    assert!(!w.cooldown_follows_effect(0, B));
    assert!(!aral("Tony").cooldown_follows_effect(0, A));
    w.command(
        1,
        Command::Cast {
            slot: A,
            target: SelfCast,
        },
    )
    .unwrap();
    let release = (0..crate::TICK_HZ)
        .find_map(|_| {
            w.step()
                .iter()
                .any(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::Cast {
                            source: 1,
                            slot: A,
                            ..
                        })
                    )
                })
                .then_some(w.tick)
        })
        .unwrap();
    assert_eq!(
        w.actor_cooldowns(1).unwrap()[0],
        release + 12 * crate::TICK_HZ
    );
    let speed = w.actor_move_speed_snapshot(0);
    assert_eq!(speed.flat_bonus, before.flat_bonus);
    assert_eq!(speed.effective, before.effective + 2.);
    for _ in 0..4 * crate::TICK_HZ {
        w.step();
    }
    assert_eq!(w.actor_move_speed_snapshot(0), before);
}
