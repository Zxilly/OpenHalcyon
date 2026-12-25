use super::*;
use crate::replication::{messages, npc_attack};
use halcyon_sim::{CaineImpact, CombatEvent, Event};

fn loaded(world: &mut World) -> CaineMagazine {
    world.enable_builtin_hero_kits();
    world.entities[0].type_id = halcyon_data::EntityTemplate::Caine.as_raw();
    world.start_aral_caine(1).unwrap();
    for _ in 0..=CAINE_RELOAD_TICKS {
        world.step();
    }
    let clip = world.caine_magazine(1).unwrap();
    assert_eq!(clip.remaining, clip.perk.capacity());
    clip
}

fn balances(batch: &[Message]) -> Vec<(u32, u16)> {
    batch
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::BuffApplication(app)
                if app.prefix.target == 1500
                    && matches!(
                        Def::from_raw(app.prefix.definition),
                        Some(Def::CaineAmmoPerk | Def::CaineAmmoPerkTalent)
                    ) =>
            {
                Some((app.prefix.instance, app.extras?.stacks))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn hidden_reload_is_declared_once_on_reveal_and_before_the_first_visible_shot() {
    use crate::modes::aral;
    use crate::replication::aral_tests::{connect, room_with_six_seats};
    use crate::transport::Delivery;
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.phase(crate::RoomPhase::Running);
    let clip = loaded(&mut room.world);
    let seat = (1..6)
        .find(|&i| room.world.entities[i].team != room.world.entities[0].team)
        .unwrap();
    let team = room.world.entities[seat].team;
    let spawn = room.world.entities.position(seat);
    let near = room.world.entities.position(0);
    let mut rx = connect(&mut room, seat);
    let mut drain = || {
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Vec<_>>()
    };
    let masked = aral::opening(&mut room, seat, Some(team));
    let expected = [(handle(clip.instance), u16::from(clip.remaining))];
    assert!(balances(&masked).is_empty());
    assert_eq!(balances(&aral::opening(&mut room, seat, None)), expected);
    room.scene_views[seat].declarations(&masked);
    assert!(room.scene_views[seat].knows(1));
    // All seats receive 1208 and the three NoAmmo overrides at match
    // start even if they cannot see the 2.05s load that clears them.
    let blocked = effect(
        1500,
        clip.instance - 1,
        Def::CaineOutOfAmmo,
        CAINE_RELOAD_TICKS,
    );
    observe_empty(&mut room.scene_views[seat], &blocked);
    let load = Event::Combat(CombatEvent::CaineAmmo {
        actor: 1,
        change: CaineAmmo::Load {
            perk: clip.perk,
            instance: clip.instance,
            opening: true,
            clear_empty: true,
        },
    });
    room.replicate(&[load]);
    assert!(balances(&drain()).is_empty());
    for first in [true, false] {
        room.world.entities.set_position(seat, near);
        room.replicate(&[]);
        let batch = drain();
        assert!(room.visible[usize::from(team)].contains(&1));
        let unlocks = batch
            .iter()
            .filter(|m| m.is(crate::Opcode::ClearAbilityOverride))
            .count();
        assert_eq!(unlocks, if first { 3 } else { 0 });
        if first {
            assert_eq!(balances(&batch), expected);
        } else {
            assert!(balances(&batch).is_empty());
        }
        room.world.entities.set_position(seat, spawn);
        room.replicate(&[]);
        assert!(!room.visible[usize::from(team)].contains(&1));
        assert!(balances(&drain()).is_empty());
    }
    // Reconnect in fog. This socket did not witness the original grant.
    room.scene_views[seat] = View::default();
    room.scene_views[seat].declarations(&masked);
    room.world.entities.set_position(seat, near);
    let shot = |remaining| {
        Event::Combat(CombatEvent::CaineAmmo {
            actor: 1,
            change: CaineAmmo::Fire {
                instance: clip.instance,
                remaining,
                control: clip.instance + 9,
                empty: None,
            },
        })
    };
    room.replicate(&[shot(4), shot(3)]);
    let batch = drain();
    assert_eq!(balances(&batch), [(handle(clip.instance), 5)]);
    let stacks: Vec<_> = batch
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            let update = message.buff_stack()?;
            (update.instance == handle(clip.instance)).then_some((index, update.count))
        })
        .collect();
    assert_eq!(
        stacks.iter().map(|&(_, count)| count).collect::<Vec<_>>(),
        [4, 3]
    );
    assert_eq!(
        balances(&batch[..stacks[0].0]),
        [(handle(clip.instance), 5)]
    );
    assert!(
        !batch
            .iter()
            .any(|m| m.is(crate::Opcode::ClearAbilityOverride))
    );
    assert_eq!(
        room.scene_views[seat].caine_ammo[0].balance.unwrap().rounds,
        3
    );
}

#[tokio::test]
async fn restored_balances_keep_the_first_instance_until_empty_or_slot_reuse() {
    let shared = crate::replication::aral_tests::room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let clip = loaded(&mut room.world);
    let mut view = View::default();
    let spawn = halcyon_protocol::HeroSpawnBody::new(915, 0, 1500, 1, 16).encode();
    let mut scene = vec![spawn];
    messages::append_hero_snapshot(&mut scene, &room.world, room.world.entities.view(0));
    view.declarations(&scene);
    let mut out = vec![];
    reveal(&mut view, 1, clip, room.world.tick, &mut out);
    assert!(out.is_empty());
    let reload = CaineAmmo::Load {
        instance: clip.instance + 4,
        perk: clip.perk,
        opening: false,
        clear_empty: false,
    };
    deliver(&mut view, &room.world, 1, reload, &mut out);
    assert_eq!(
        balances(&out),
        [(handle(clip.instance + 4), u16::from(clip.remaining))]
    );
    out.clear();
    let shot = |remaining| CaineAmmo::Fire {
        instance: clip.instance,
        remaining,
        control: clip.instance + 7,
        empty: None,
    };
    deliver(&mut view, &room.world, 1, shot(2), &mut out);
    assert!(balances(&out).is_empty());
    assert_eq!(out[0].buff_stack().unwrap().instance, handle(clip.instance));
    let mut checkpoint = vec![];
    append_snapshot(
        &mut checkpoint,
        &room.world,
        1,
        &HeroSnapshot::MaskedAralRecording(view.caine_ammo[0]),
    );
    assert_eq!(balances(&checkpoint), [(handle(clip.instance), 2)]);
    deliver(&mut view, &room.world, 1, shot(0), &mut out);
    assert!(view.caine_ammo[0].balance.is_none());
    view.declarations(&scene);
    view.declarations(&[halcyon_protocol::HeroSpawnBody::new(268, 0, 1501, 1, 16).encode()]);
    assert!(view.caine_ammo[0].balance.is_none());
    out.clear();
    deliver(&mut view, &room.world, 1, shot(1), &mut out);
    assert!(out.is_empty());
}

#[test]
fn aral_caine_reload_shots_and_empty_clip_match_original_actor_stream() {
    // Seven excerpts from 01, Caine 1500. Generated ids are supplied by
    // the recording. No stack counts, timers or selector rows are copied.
    let local = |id: u32| id - u32::from(wire_id(0));
    let talent = CainePerk::DoubleBullets;
    let mut out = Vec::new();
    for change in [
        CaineAmmo::Load {
            perk: CainePerk::Standard,
            instance: local(3641),
            opening: false,
            clear_empty: false,
        },
        CaineAmmo::Load {
            perk: talent,
            instance: local(3817),
            opening: false,
            clear_empty: true,
        },
        CaineAmmo::Fire {
            instance: local(3817),
            remaining: 11,
            control: local(4429),
            empty: None,
        },
        CaineAmmo::Fire {
            instance: local(3817),
            remaining: 0,
            control: local(5378),
            empty: Some((local(5379), local(5380))),
        },
        CaineAmmo::OnceMore {
            perk: talent,
            instance: local(5413),
            rounds: 4,
            clear_empty: Some(local(5379)),
            fast_cast: local(5414),
            reset_c: true,
        },
        CaineAmmo::Fire {
            instance: local(5413),
            remaining: 3,
            control: local(5428),
            empty: None,
        },
        CaineAmmo::Load {
            perk: talent,
            instance: local(5547),
            opening: false,
            clear_empty: true,
        },
    ] {
        append(&mut out, 1, change);
    }
    check(
        out,
        include_str!("../../modes/aral/fixtures/aral_caine.tsv"),
    );
}

#[test]
fn caine_triple_tap_finish_matches_recorded_cancel_and_recovery() {
    // 01, Caine 1500 at levels 4, 7 and 8, with recorded buff handles.
    for (instance, recovery, cancel, timer) in [
        (
            0x1c62,
            0x3e07_3ecb,
            "000005dc00001c62000000000000",
            "000005dcd60c580b3e073ecb0100",
        ),
        (
            0x1d3a,
            0x3e00_0000,
            "000005dc00001d3a000000000000",
            "000005dcd60c580b3e0000000100",
        ),
        (
            0x2386,
            0x3dfb_823f,
            "000005dc00002386000000000000",
            "000005dcd60c580b3dfb823f0100",
        ),
    ] {
        let mut out = Vec::new();
        append(
            &mut out,
            1,
            CaineAmmo::TripleTapFinished {
                cancel_fast_cast: Some(instance - u32::from(wire_id(0))),
                attack_recovery: f32::from_bits(recovery),
            },
        );
        check(
            out,
            &format!(
                "time op body
0 0445 {cancel}
0 0428 {timer}
"
            ),
        );
    }
}

fn check(out: Vec<Message>, original: &str) {
    let rows = original.lines().skip(1);
    assert_eq!(out.len(), rows.clone().count());
    for (mut message, line) in out.into_iter().zip(rows) {
        let [_, op, body]: [&str; 3] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(
            crate::transport::recording::is_recordable_message(message.clone()),
            "{line}"
        );
        message.pad_transport_body();
        assert_eq!(
            message.opcode,
            u16::from_str_radix(op, 16).unwrap(),
            "{line}"
        );
        assert_eq!(
            message.body,
            crate::modes::aral::fixtures::bytes(body),
            "{line}"
        );
    }
}

#[test]
fn replay_only_accepts_infinite_duration_for_native_once_more_increments() {
    use crate::transport::recording::is_recordable_message;
    let valid = BuffApplication {
        prefix: BuffPrefix::timed_self(1500, 5413, Def::CaineAmmoPerkTalent, f32::INFINITY),
        extras: Some(BuffExtras {
            stacks: 4,
            words: [0; 4],
        }),
        suffix: &[],
    };
    let accepts = |b: BuffApplication<'_>| is_recordable_message(b.to_message().unwrap());
    assert!(accepts(valid));
    for rank in 1..=5 {
        for (perk, rounds) in [
            (CainePerk::Standard, rank + 1),
            (CainePerk::DoubleBullets, 2 * (rank + 1)),
        ] {
            assert!(is_recordable_message(grant(1509, 20, perk, rounds, true)));
        }
    }
    for invalid in [
        BuffPrefix {
            source: 1501,
            ..valid.prefix
        },
        BuffPrefix {
            instance: 1509,
            ..valid.prefix
        },
        BuffPrefix::timed_self(2000, 5413, Def::CaineAmmoPerkTalent, f32::INFINITY),
        BuffPrefix::timed_self(1500, 5413, Def::CaineAmmoControl, f32::INFINITY),
        BuffPrefix::timed_self(1500, 5413, Def::CaineAmmoPerkTalent, f32::NEG_INFINITY),
        BuffPrefix::timed_self(1500, 5413, Def::CaineAmmoPerkTalent, f32::NAN),
    ] {
        assert!(!accepts(BuffApplication {
            prefix: invalid,
            ..valid
        }));
    }
    for extras in [
        None,
        Some(BuffExtras {
            stacks: 5,
            words: [0; 4],
        }),
        Some(BuffExtras {
            stacks: 6,
            words: [1; 4],
        }),
    ] {
        assert!(!accepts(BuffApplication { extras, ..valid }));
    }
    assert!(!is_recordable_message(grant(
        1500,
        20,
        CainePerk::Standard,
        7,
        true
    )));
}

#[tokio::test]
async fn caine_dry_fire_and_impact_effects_match_original_release_order_and_payloads() {
    use crate::replication::{AttackReleaseEffects, AttackReveal, aral_tests::room_with_six_seats};
    use halcyon_sim::{CombatFeedback, FeedbackEffect, Position};
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.world.entities[0].type_id = halcyon_data::EntityTemplate::Caine.as_raw();
    room.world.entities.set_position(
        0,
        Position {
            x: f32::from_bits(0x4109_6e71),
            y: f32::from_bits(0x401c_474c),
        },
    );
    let local = |wire: u32| wire - u32::from(wire_id(0));
    let shot = |wire_target, effect| {
        Event::Combat(CombatEvent::CaineImpact {
            source: 1,
            target: local(wire_target),
            effect,
        })
    };
    let mut out = Vec::new();
    let reduction = CaineImpact::OnceMoreReduction { seconds: 1. };
    let slow = shot(
        1505,
        CaineImpact::Slow {
            instance: local(4438),
            movement_instance: 0,
            ticks: 40,
        },
    );
    messages::append_combat(&mut out, &room.world, &slow, |actor| actor != 6);
    assert!(out.is_empty());
    messages::append_combat(&mut out, &room.world, &slow, |_| true);
    messages::append_combat(&mut out, &room.world, &shot(1505, reduction), |actor| {
        actor == 1
    });
    let target = local(2015);
    let event = Event::Combat(CombatEvent::CaineDryFire { source: 1, target });
    assert!(npc_attack::release(&room.world, &event, false, &[], |id| id == 1).is_none());
    let play = npc_attack::release(&room.world, &event, false, &[], |_| true).unwrap();
    assert_eq!(npc_attack::actors(&play), Some((1, target)));
    out.push(play);
    out.push(npc_attack::release_position(&room, &event).unwrap());
    AttackReveal {
        actor: 1,
        instance: 5384,
        release: Some(AttackReleaseEffects {
            event: 0,
            global: Some(5385),
            baron_charge: None,
        }),
    }
    .grants(None)
    .append(true, &mut out);
    super::super::feedback::append(
        &mut out,
        1,
        CombatFeedback::Timed {
            effect: FeedbackEffect::CaineDryFire,
            instance: local(5386),
            show_text: false,
        },
    );
    for change in [
        CaineImpact::Passthrough {
            instance: local(6610),
        },
        reduction,
        CaineImpact::Explosion {
            instance: local(6616),
        },
    ] {
        messages::append_combat(&mut out, &room.world, &shot(6260, change), |_| true);
    }
    check(
        out,
        include_str!("../../modes/aral/fixtures/aral_caine_hits.tsv"),
    );
}

#[test]
fn caine_aral_opening_and_double_bullets_exchange_match_recording_01() {
    let local = |wire: u32| wire - u32::from(wire_id(0));
    let mut out = vec![];
    for change in [
        CaineAmmo::Controller {
            instance: local(2086),
        },
        CaineAmmo::BeginReload {
            opening: true,
            replaced: None,
            control: local(3548),
            empty: local(3549),
            speed: local(3550),
        },
        CaineAmmo::Load {
            perk: CainePerk::Standard,
            instance: local(3641),
            opening: true,
            clear_empty: true,
        },
        CaineAmmo::BeginReload {
            opening: false,
            replaced: Some(local(3641)),
            control: local(3720),
            empty: local(3721),
            speed: local(3722),
        },
        CaineAmmo::Load {
            perk: CainePerk::DoubleBullets,
            instance: local(3817),
            opening: false,
            clear_empty: true,
        },
    ] {
        append(&mut out, 1, change);
    }
    check(
        out,
        include_str!("../../modes/aral/fixtures/aral_caine_opening.tsv"),
    );
}

#[test]
fn caine_last_rites_markers_are_per_view_and_clear_once_on_recovery() {
    use crate::replication::slots::tower_aggro::View;
    use halcyon_sim::CaineMarker;
    let mut view = View::default();
    let mut out = vec![];
    let local = |wire: u32| wire - u32::from(wire_id(0));
    let mut marks = [(6, 6253), (4, 6254), (2, 6255)].map(|(target, instance)| CaineMarker {
        source: 1,
        target,
        instance: local(instance),
        indicator: None,
    });
    sync_markers(&mut view, &marks, |_| true, &mut out);
    assert!(out.is_empty());
    let declarations = [
        (915, 1500, 16),
        (420, 1501, 17),
        (436, 1503, 19),
        (266, 1505, 21),
    ]
    .map(|(template, actor, slot)| {
        halcyon_protocol::HeroSpawnBody::new(template, 0, actor, 1, slot).encode()
    });
    view.declarations(&declarations);
    sync_markers(&mut view, &marks, |_| true, &mut out);
    for instance in [6345, 6961] {
        marks[1].indicator = Some(local(instance));
        let before = out.len();
        sync_markers(&mut view, &marks, |_| false, &mut out);
        assert_eq!(out.len(), before);
        for _ in 0..2 {
            sync_markers(&mut view, &marks, |_| true, &mut out);
        }
        let mut late = View::default();
        late.declarations(&declarations);
        let mut snapshot = vec![];
        sync_markers(&mut late, &marks, |_| true, &mut snapshot);
        assert_eq!(snapshot.len(), 4);
        assert!(
            snapshot
                .iter()
                .all(|m| m.is(crate::Opcode::ApplyBuffCompact))
        );
        marks[1].indicator = None;
        sync_markers(&mut view, &marks, |_| true, &mut out);
        sync_markers(&mut view, &marks, |_| true, &mut out);
    }
    check(
        out,
        include_str!("../../modes/aral/fixtures/aral_caine_markers.tsv"),
    );
}

#[tokio::test]
async fn hidden_full_reload_on_live_clip_reveals_with_fresh_grant_and_keeps_anchor() {
    use crate::replication::wire_buffs::{SharedWireBuffInstances, Viewer};
    use std::collections::BTreeSet;

    let shared = crate::replication::aral_tests::room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let clip = loaded(&mut room.world);
    let mut view = View::default();
    let spawn = halcyon_protocol::HeroSpawnBody::new(915, 0, 1500, 1, 16).encode();
    let mut opening = vec![spawn];
    messages::append_hero_snapshot(&mut opening, &room.world, room.world.entities.view(0));
    view.declarations(&opening);

    let wire = SharedWireBuffInstances::default();
    let viewer = Viewer::Peer(1);
    wire.set_tick(room.world.tick);
    let opening_res = wire.reserve_for(viewer, &opening);
    let mut opening_wire = opening.clone();
    opening_res.rewrite(&mut opening_wire).unwrap();
    let anchor_wire = balances(&opening_wire)[0].0;

    let mut seen_grants = BTreeSet::from([anchor_wire]);
    for step in [1_u64, 41_u64] {
        room.world.tick += step;
        wire.set_tick(room.world.tick);
        // Viewer last saw Caine at partial rounds on the same clip anchor; Caine
        // then reloaded to full capacity in fog before returning to sight.
        view.caine_ammo[0].balance = Some(Balance {
            instance: clip.instance,
            perk: clip.perk,
            rounds: clip.perk.capacity() - 3,
        });
        let mut out = Vec::new();
        reveal(&mut view, 1, clip, room.world.tick, &mut out);
        let raw_balances = balances(&out);
        assert_eq!(raw_balances.len(), 1);
        assert_eq!(raw_balances[0].1, u16::from(clip.perk.capacity()));
        assert_ne!(
            raw_balances[0].0,
            handle(clip.instance),
            "full-clip reveal must never reuse the live anchor handle"
        );
        assert!(
            !out.iter().any(|m| m.buff_stack().is_some()),
            "reveal at full capacity must emit 0x043F, never 0x0443 count=capacity"
        );
        let balance = view.caine_ammo[0].balance.unwrap();
        assert_eq!(balance.instance, clip.instance);
        assert_eq!(balance.rounds, clip.perk.capacity());

        // Rewrite through wire_buffs and verify every 0x043F gets a strictly unique
        // wire handle while a subsequent visible shot still mutates the original anchor.
        let shot = CaineAmmo::Fire {
            instance: clip.instance,
            remaining: clip.perk.capacity() - 1,
            control: clip.instance + step as u32 + 10,
            empty: None,
        };
        deliver(&mut view, &room.world, 1, shot, &mut out);
        let res = wire.reserve_for(viewer, &out);
        res.rewrite(&mut out).unwrap();
        let wire_balances = balances(&out);
        assert_eq!(wire_balances.len(), 1);
        assert!(
            seen_grants.insert(wire_balances[0].0),
            "duplicate 0x043F wire instance {} on repeated hidden reload",
            wire_balances[0].0
        );
        let stack_update = out
            .iter()
            .find_map(Message::buff_stack)
            .expect("shot after reveal must emit 0x0443");
        assert_eq!(
            stack_update.instance, anchor_wire,
            "subsequent 0x0443 must still target the original live anchor"
        );
        assert_eq!(stack_update.count, u32::from(clip.perk.capacity() - 1));
    }
}
