//! All eight ARAL 00 Shimmer Strikes on the Lorelai player's stream.
//! Map Alpha to the control room's ally at 1502, Lyra to enemy 1501 and Lance to enemy 1503.
use super::*;
use halcyon_protocol::{
    BuffDefinition as Def, ImpactBody, ModifyCooldownBody, OrbitAction, OrbitPosition,
    PlayTargetAbilityBody,
};

type Original = BTreeMap<usize, Message>;
fn fixture() -> Original {
    fixtures::indexed(include_str!(
        "../../../modes/aral/fixtures/idris_shimmer.tsv"
    ))
    .map(|(_, n, m)| (n, m))
    .collect()
}
fn impact(m: &Message) -> Option<ImpactBody> {
    m.is(Opcode::HealthImpact)
        .then(|| ImpactBody::read_body(&m.body).unwrap())
}
fn is_first(m: &Message) -> bool {
    m.is(Opcode::PlayTargetAbility)
        && PlayTargetAbilityBody::read_exact_or_padded(&m.body).is_ok_and(|b| b.actor == 1500)
}
fn is_leap(m: &Message) -> bool {
    m.is(Opcode::PlayPointAbility)
        && PlayPointAbilityBody::read_exact_or_padded(&m.body).is_ok_and(|b| b.actor == 1500)
}
fn tracked(m: &Message) -> Option<ProjectileFire<'_, 1, 3>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireTracked(p)) => Some(p),
        _ => None,
    }
}
fn buff(m: &Message, def: Def) -> bool {
    grant(m).is_some_and(|g| g.prefix.definition == def.as_raw())
}
fn find(sent: &[Message], def: Def) -> usize {
    sent.iter()
        .position(|m| buff(m, def))
        .unwrap_or_else(|| panic!("missing {def:?}"))
}
#[track_caller]
fn compare_buff(m: &Message, original: &Message) -> u32 {
    let actual = grant(m).unwrap_or_else(|| {
        panic!(
            "wanted {:?} but got {:?}",
            grant(original).unwrap().prefix,
            m
        )
    });
    let expected = grant(original).unwrap();
    let (a, b) = (actual.prefix, expected.prefix);
    assert_eq!(
        (a.definition, a.duration_bits, actual.extras),
        (b.definition, b.duration_bits, expected.extras)
    );
    a.instance
}
fn timer(m: &Message) -> Option<ModifyCooldownBody> {
    m.is(Opcode::ModifyCooldown)
        .then(|| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
}
fn point(p: OrbitPosition) -> Position {
    Position {
        x: f32::from_bits(p.x_bits),
        y: f32::from_bits(p.z_bits),
    }
}
fn step_until(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    predicate: impl Fn(&Message) -> bool,
) -> Vec<Message> {
    let mut out = vec![];
    for _ in 0..TICK_HZ {
        let batch = advance(r, rx, 1);
        let done = batch.iter().any(&predicate);
        out.extend(batch);
        if done {
            return out;
        }
    }
    panic!(
        "missing action, received {:?}",
        out.iter()
            .filter_map(Message::known_opcode)
            .collect::<Vec<_>>()
    )
}

#[tokio::test]
async fn idris_replays_each_host_orbit_and_both_leap_paths() {
    let f = fixture();
    let mut checked = (0, 0, 0);
    // Elapsed wall time from 0406 to 0407 in each original stream (ms).
    for (k, n, exit, dash, rank, cp, elapsed_ms) in [
        (25290, 25338, 25560, 25576, 1, 130.90909, 1008u64),
        (38451, 38484, 38575, 38612, 1, 130.90909, 550u64),
        (44756, 44817, 44973, 44989, 1, 130.90909, 813u64),
        (51375, 51410, 51590, 51613, 2, 90., 863u64),
        (62640, 62706, 62914, 62936, 2, 135., 998u64),
        (74294, 74373, 74682, 74729, 2, 150., 1192u64),
        (84482, 84531, 84663, 84712, 3, 150., 524u64),
        (99153, 99195, 99560, 99635, 3, 200., 1096u64),
    ] {
        let p = PlayTargetAbilityBody::read_exact_or_padded(&f[&k].body).unwrap();
        let Some(OrbitAction::Start {
            position: start,
            center,
            parameter,
            unknown,
            ..
        }) = f[&n].orbit_action()
        else {
            panic!()
        };
        let Some(OrbitAction::Cancel { position: end, .. }) = f[&exit].orbit_action() else {
            panic!()
        };
        assert_eq!(center, p.target);
        let enemy = center != 1501;
        let (j, host) = match center {
            1501 => (2, 1502),
            1502 => (1, 1501),
            1505 => (3, 1503),
            _ => unreachable!(),
        };
        let release = PositionBody::read_body(&f[&(k + 1)].body).unwrap();
        let origin = Position {
            x: release.x,
            y: release.y,
        };
        let play = PlayPointAbilityBody::read_exact_or_padded(&f[&(exit - 7)].body).unwrap();
        // #99312 is also crystal damage on Lyra but uses the flight
        // presentation. Compare the full type of the detachment pulse.
        let final_hit = enemy.then(|| impact(&f[&(exit + 7)]).unwrap());
        let num_pulses = f
            .range(n..dash)
            .filter_map(|(_, m)| impact(m))
            .filter(|hit| {
                hit.target == center
                    && hit.source == 1500
                    && hit.operand < 0.
                    && final_hit.is_some_and(|s| (s.word, s.byte) == (hit.word, hit.byte))
            })
            .count();

        aral(EntityTemplate::Idris, |r, rx| {
            for i in 1..6 {
                let x = if r.world.entities[i].team == 0 {
                    -76.
                } else {
                    76.
                };
                r.world.entities.set_position(i, Position { x, y: 4. });
            }
            let start_pos = point(start);
            let end_pos = point(end);
            // The sampled center is the host's position *after* the blink delay.
            r.world.entities.set_position(0, origin);
            r.world.entities.set_position(
                j,
                Position {
                    x: origin.x + 0.1,
                    y: origin.y,
                },
            );
            r.world.entities.set_ability_ranks(0, [1, 1, rank]);
            r.world.entities[0].item_stats.crystal = cp;
            if rank == 1 {
                r.world.entities[0].item_stats.cooldown = 0.102_272_734;
            }
            r.world
                .set_named_talent(
                    1,
                    Some((
                        "Talent_Idris_ShimmerHeal",
                        std::num::NonZeroU8::new(5).unwrap(),
                    )),
                    GameData::builtin(),
                )
                .unwrap();
            for i in [0, j] {
                r.world.entities.set_max_hp(i, 4000.);
                r.world.entities.set_hp(i, 4000.);
            }
            declare_victim(r, j, 16 + j as u8);
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: host,
                    selector: p.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            let sent = step_until(r, rx, is_first);
            let first = sent.iter().position(is_first).unwrap();
            assert_eq!(sent.iter().filter(|m| is_first(m)).count(), 1);
            let target = PlayTargetAbilityBody::read_exact_or_padded(&sent[first].body).unwrap();
            assert_eq!(
                (target.actor, target.target, target.selector),
                (1500, host, p.selector)
            );
            assert_eq!(sent[first + 1], Message::position(1500, origin.x, origin.y));
            for offset in 2..=if enemy { 4 } else { 3 } {
                compare_buff(&sent[first + offset], &f[&(k + offset)]);
            }
            r.world.entities.set_position(j, start_pos);
            let attached = step_until(r, rx, |m| buff(m, Def::IdrisCAttachedLeapModal));
            let role = if enemy {
                Def::IdrisCAttachedEnemy
            } else {
                Def::IdrisCAttachedAlly
            };
            let at = find(&attached, role);
            let role_original = *f.range(k..n).find(|(_, m)| buff(m, role)).unwrap().0;
            let host_mark = compare_buff(&attached[at], &f[&role_original]);
            assert_eq!(grant(&attached[at]).unwrap().prefix.target, host);
            let delta = if enemy { 1 } else { 2 };
            if enemy {
                // The four recorded hosts spent Travel at #37043,
                // #51199, #71037 and #97770. A fresh host still has it.
                assert!(check_opening_travel(&attached[at + 1..at + 2], &[host]).is_empty());
            } else {
                compare_buff(&attached[at + 1], &f[&(role_original + 1)]);
            }
            let got = impact(&attached[at + 2]).unwrap();
            let want = impact(&f[&(role_original + delta)]).unwrap();
            assert_eq!(
                (got.target, got.source, got.word, got.byte, got.flag),
                (host, 1500, want.word, want.byte, want.flag)
            );
            if enemy {
                assert_eq!(got.operand, want.operand);
                checked.0 += 1;
            } else {
                assert!(
                    (got.operand - 2800.).abs() < 0.001,
                    "{got:?}, hp {}",
                    r.world.entities.max_hp(j)
                );
                checked.1 += 1;
            }
            assert!(!attached.iter().any(|m| timer(m).is_some()));
            let handler = find(&attached, Def::IdrisCAttachmentHandler);
            let h = *f
                .range(k..n)
                .find(|(_, m)| buff(m, Def::IdrisCAttachmentHandler))
                .unwrap()
                .0;
            let timer_id = compare_buff(&attached[handler], &f[&h]);
            let shot = tracked(&attached[handler + 1]).unwrap();
            let original = tracked(&f[&(h + 1)]).unwrap();
            assert_eq!(
                (shot.operand, shot.profile_word, shot.values, shot.slots),
                (
                    original.operand,
                    original.profile_word,
                    original.values,
                    [16, 16, 16 + j as u8]
                )
            );
            let attachment = compare_buff(&attached[handler + 2], &f[&(h + 2)]);
            let own = impact(&attached[handler + 3]).unwrap();
            assert_eq!((own.target, own.source), (1500, 1500));
            assert!(
                (own.operand - 2800.).abs() < 0.001,
                "{own:?}, hp {}",
                r.world.entities.max_hp(0)
            );
            let orbit = handler + 4;
            let Some(OrbitAction::Start {
                actor,
                position,
                center,
                parameter: param,
                unknown: words,
                ..
            }) = attached[orbit].orbit_action()
            else {
                panic!("missing orbit #{n}")
            };
            assert_eq!(
                (actor, center, position, param, words),
                (1500, host, start, parameter, unknown),
                "#{n}"
            );
            assert_eq!(
                attached[orbit + 1],
                Message::position(1500, origin.x, origin.y)
            );
            let protected = compare_buff(&attached[orbit + 2], &f[&(n + 2)]);
            let caught = compare_buff(&attached[orbit + 3], &f[&(n + 3)]);
            compare_buff(&attached[orbit + 4], &f[&(n + 4)]);
            let modal = grant(&attached[find(&attached, Def::IdrisCAttachedLeapModal)])
                .unwrap()
                .prefix
                .instance;

            let resume = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert_eq!(
                resume.iter().filter(|m| m.orbit_action().is_some()).count(),
                1
            );
            assert!(
                resume
                    .iter()
                    .any(|m| grant(m).is_some_and(|a| a.prefix.instance == modal))
            );
            assert!(
                !resume
                    .iter()
                    .any(|m| impact(m).is_some() || tracked(m).is_some())
            );
            let checkpoint =
                crate::transport::recording::keyframe::Snapshot::capture(r, 0, r.world.tick);
            let recorded = attached
                .iter()
                .filter(|m| crate::transport::recording::is_recordable_message((*m).clone()))
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(
                recorded
                    .iter()
                    .filter(|m| m.orbit_action().is_some())
                    .count(),
                1
            );
            let seek = checkpoint.render_observed(&recorded);
            assert_eq!(
                seek.iter().filter(|m| m.orbit_action().is_some()).count(),
                1
            );
            assert!(seek.iter().any(|m| buff(m, Def::IdrisCAttachedLeapModal)));
            assert!(!seek.iter().any(|m| buff(m, Def::HealPercentUsingBuffVar)
                || impact(m).is_some()
                || tracked(m).is_some()));
            r.world.entities.set_position(j, end_pos);
            // The second release runs on the next tick. Submit before
            // the sampled 0407 so it does not slip past a pulse boundary.
            let held = advance(r, rx, elapsed_ms * TICK_HZ / 1000 - TICK_HZ / 5 - 1);
            let pulses = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(impact)
                    .filter(|h| {
                        h.source == 1500 && h.target == host && h.byte == 1 && h.operand < 0.
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(pulses(&held).len(), num_pulses.saturating_sub(1), "#{exit}");
            r.receive(
                0,
                0,
                RequestPointAbilityBody {
                    coordinates: play.coordinates,
                    selector: play.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            let after = advance(r, rx, 14);
            let leap = after.iter().position(is_leap).unwrap_or_else(|| {
                panic!(
                    "no leap #{exit}, {:?}",
                    after
                        .iter()
                        .filter_map(Message::known_opcode)
                        .collect::<Vec<_>>()
                )
            });
            assert_eq!(after.iter().filter(|m| is_leap(m)).count(), 1);
            // Shimmer Strike's own grants already make Idris untargetable.
            let sends = |def: Def| {
                [&sent, &attached, &seek, &held, &after]
                    .into_iter()
                    .flatten()
                    .any(|m| buff(m, def))
            };
            for def in [
                Def::IdrisCAttachmentHandler,
                role,
                Def::IdrisCAttached,
                Def::Invulnerable,
                Def::IdrisDontCatch,
                Def::IdrisStaminaPaused,
                Def::IdrisCAttachedLeapModal,
            ] {
                assert!(sends(def), "missing {def:?} #{exit}");
            }
            assert!(!sends(Def::Untargetable), "#{exit}");
            assert_eq!(
                PlayPointAbilityBody::read_exact_or_padded(&after[leap].body).unwrap(),
                play
            );
            assert_eq!(
                after[leap + 1],
                Message::position(1500, end_pos.x, end_pos.y)
            );
            for offset in [2, 3] {
                compare_buff(&after[leap + offset], &f[&(exit - 7 + offset)]);
            }
            let cancel = leap + 7;
            let Some(OrbitAction::Cancel {
                actor, position, ..
            }) = after[cancel].orbit_action()
            else {
                panic!("missing orbit cancel #{exit}")
            };
            assert_eq!((actor, position), (1500, end));
            assert_eq!(
                after.iter().filter_map(timer).collect::<Vec<_>>(),
                [timer(&f[&(exit - 2)]).unwrap()],
                "#{exit}"
            );
            for (offset, instance, target) in [
                (4, timer_id, 1500),
                (6, attachment, 1500),
                (8, protected, 1500),
                (9, caught, 1500),
                (10, modal, 1500),
                (11, host_mark, host),
            ] {
                let actual = after[leap + offset].buff_mutation().unwrap();
                let expected = f[&(exit - 7 + offset)].buff_mutation().unwrap();
                assert_eq!(
                    (actual.instance, actual.target, actual.change),
                    (instance, target, expected.change)
                );
            }
            let restored = r
                .ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0);
            assert!(
                !restored
                    .iter()
                    .any(|m| m.orbit_action().is_some() || buff(m, Def::IdrisCAttachedLeapModal))
            );
            assert_eq!(
                pulses(&after).len(),
                usize::from(enemy),
                "#{exit} {:?}",
                pulses(&after)
            );
            if enemy {
                for offset in [5, 6] {
                    compare_buff(&after[cancel + offset], &f[&(exit + offset)]);
                }
                let pulse = impact(&after[cancel + 7]).unwrap();
                let sample = impact(&f[&(exit + 7)]).unwrap();
                assert_eq!(
                    (pulse.source, pulse.target, pulse.word, pulse.byte),
                    (1500, host, sample.word, sample.byte)
                );
                assert!(pulse.operand < 0.);
                assert!(pulses(&held).iter().all(|p| p.operand == pulse.operand));
                checked.2 += num_pulses;
            }
            let jump = after
                .iter()
                .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                .unwrap_or_else(|| {
                    panic!(
                        "no dash #{dash} actor={:?} expected={:?}, sent={:?}",
                        r.world.entities.position(0),
                        f[&dash].forced_move(),
                        after
                            .iter()
                            .filter_map(Message::known_opcode)
                            .collect::<Vec<_>>()
                    )
                });
            let got = after[jump].forced_move().unwrap();
            let sample = f[&dash].forced_move().unwrap();
            assert_eq!(got.mode, sample.mode);
            for (a, b) in got
                .destination
                .into_iter()
                .chain([got.speed])
                .zip(sample.destination.into_iter().chain([sample.speed]))
            {
                assert!((a - b).abs() < 0.001, "#{dash} {got:?} {sample:?}");
            }
            assert_eq!(
                after[jump + 1],
                Message::position(1500, end_pos.x, end_pos.y)
            );
            if enemy {
                let sweep = after
                    .iter()
                    .position(|m| {
                        impact(m).is_some_and(|p| {
                            p.source == 1500 && p.target == host && p.byte == 0 && p.word == 10
                        })
                    })
                    .unwrap();
                assert!(cancel < sweep && sweep < jump);
            }
        });
    }
    assert_eq!(checked, (4, 4, 11));
}
