//! Original ARAL 00 and 04 point inputs. The recording's actor 1502 in
//! slot 18 maps to actor 1500 in slot 16 in this six-seat control session.
use super::*;
use crate::modes::aral::fixtures;
use halcyon_data::{AbilityParameter, AbilitySlot as Slot, CombatChildTemplate as Child};
use halcyon_protocol::{
    BuffApplication, EntitySpawnBody, Fields, PlayPointAbilityBody, PositionBody, ProjectileAction,
    ProjectileFire, ResourceChange,
};
use std::collections::BTreeMap;

mod alpha;
mod ardan_strike;
mod ardan_vanguard;
mod blackfeather;
mod bulwark;
mod caine;
mod cast_points;
mod celeste;
mod chakram;
mod dash_projectiles;
mod fog;
mod gauntlet;
mod glaive;
mod gwen;
mod hellfire;
mod idris;
mod inara;
mod karas;
mod lorelai;
mod lyra;
mod magnus;
mod malene;
mod recast_points;
mod reim;
mod ringo;
mod rona;
mod skaarf;
mod storm;
mod varya;
mod vox;
mod walking;
mod ylva;

const LORELAI: &str = include_str!("../../modes/aral/fixtures/lorelai_pools.tsv");
const LYRA: &str = include_str!("../../modes/aral/fixtures/lyra_sigil.tsv");

fn shots(m: &Message) -> Option<ProjectileFire<'_, 4, 2>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FirePoint(p)) => Some(p),
        _ => None,
    }
}

fn tracked(m: &Message) -> Option<ProjectileFire<'_, 1, 3>> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireTracked(p)) => Some(p),
        _ => None,
    }
}
fn end(m: &Message, id: u32) -> Option<([f32; 3], u8)> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::Detonate {
            projectile,
            position,
            flag,
            ..
        }) if id == projectile => Some((position, flag)),
        _ => None,
    }
}

fn near(dest: [f32; 3], expected: [f32; 3]) {
    for (a, b) in dest.into_iter().zip(expected) {
        assert!((a - b).abs() < 0.001, "{dest:?} vs {expected:?}");
    }
}

fn grant(m: &Message) -> Option<BuffApplication<'_>> {
    match m.fields().ok()? {
        Fields::BuffApplication(b) => Some(b),
        _ => None,
    }
}

fn cleanse_with_waterwall(
    r: &mut Room,
    rx: &mut mpsc::Receiver<Delivery>,
    live: halcyon_protocol::BuffPrefix,
) {
    assert_eq!(
        r.world.entities[1].type_id,
        EntityTemplate::Lorelai.as_raw()
    );
    let active = |room: &Room| {
        room.ability_wire
            .reconnect_frames(&room.world, &room.scene_views[0], 0)
            .iter()
            .filter_map(grant)
            .filter(|g| g.prefix.target == 1501 && g.prefix.definition == live.definition)
            .map(|g| g.prefix)
            .collect::<Vec<_>>()
    };
    let resumed = active(r);
    assert_eq!(resumed.len(), 1);
    let snapshot = resumed[0];
    assert_eq!(snapshot.instance, live.instance);
    assert_eq!(snapshot.source, live.source);
    assert!(snapshot.duration() > 0. && snapshot.duration() < live.duration());
    // A complete actor snapshot includes fallback movement buffs. Merging
    // the live ability state must leave exactly one native application.
    let mut opening = r.spawn_view(Some(0));
    r.ability_wire
        .append_reconnect_frames(&r.world, 0, &mut opening);
    let grants = opening
        .iter()
        .filter_map(grant)
        .filter(|g| {
            g.prefix.target == live.target
                && (g.prefix.definition == live.definition
                    || matches!(
                        halcyon_protocol::BuffDefinition::from_raw(g.prefix.definition),
                        Some(
                            halcyon_protocol::BuffDefinition::Rooted
                                | halcyon_protocol::BuffDefinition::Slow
                        )
                    ))
        })
        .map(|g| g.prefix)
        .collect::<Vec<_>>();
    assert_eq!(grants, [snapshot]);
    r.world.entities.set_ability_ranks(1, [1, 1, 1]);
    r.world.entities.set_energy(1, 500.);
    r.world
        .command(
            2,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(2),
            },
        )
        .unwrap();
    let after = advance(r, rx, 2);
    assert_eq!(
        after
            .iter()
            .filter_map(|m| m.buff_mutation())
            .filter(|b| b.target == 1501
                && b.instance == live.instance
                && b.change == halcyon_protocol::BuffChange::Cancel)
            .count(),
        1
    );
    assert!(active(r).is_empty());
}

fn spawn(m: &Message) -> Option<EntitySpawnBody> {
    m.is(Opcode::EntitySpawn)
        .then(|| EntitySpawnBody::read_padded(&m.body).unwrap().0)
}

fn equip_at_base(r: &mut Room, seat: usize, item: halcyon_sim::BasicItem) -> u32 {
    let before = r.world.entities.position(seat);
    let shop = r.world.entities.position(seat + 2);
    r.world.entities.set_position(seat, shop);
    r.world.entities.set_gold(seat, 16_000);
    let instance = r
        .world
        .purchase(r.world.entities[seat].id, item)
        .unwrap()
        .granted
        .instance;
    r.world.entities.set_position(seat, before);
    instance
}

fn take_scene(r: &mut Room, seat: usize) -> (Vec<Message>, mpsc::Receiver<Delivery>) {
    let player = r.players[seat];
    if let Some(old) = r.seats[seat].peers[0].as_ref().map(|peer| peer.generation) {
        r.detach(seat, 0, old);
    }
    let (tx, rx) = mpsc::channel(256);
    let (index, ch, _, _) = r.attach(player, tx, watch::channel(false).0).unwrap();
    assert_eq!((index, ch), (seat, 0));
    let mut scene = r
        .receive(
            seat,
            0,
            Message::known(Opcode::RequestSceneSnapshot, [0; 6]),
        )
        .unwrap();
    scene.extend(
        r.receive(
            seat,
            0,
            halcyon_protocol::ConfirmSceneOwnerBody {
                actor: u32::from(wire_id(r.world.entities[seat].id)),
                flag: 1,
            }
            .encode_padded(),
        )
        .unwrap(),
    );
    assert!(
        scene.iter().any(|m| m.is(Opcode::SceneSettings)),
        "missing scene: {:?}",
        scene.iter().map(|m| m.opcode).collect::<Vec<_>>()
    );
    r.receive(seat, 0, Message::known(Opcode::SceneReadyConfirm, [0; 6]))
        .unwrap();
    r.seats[seat].world_actor_written = true;
    r.world_connected(seat, 0);
    (scene, rx)
}

pub(super) fn watch_from(r: &mut Room, seat: usize) -> mpsc::Receiver<Delivery> {
    let (tx, rx) = mpsc::channel(512);
    r.generation += 1;
    r.seats[seat].peers[1] = Some(Peer {
        wire_buffs: r.wire_buff_instances.clone(),
        generation: r.generation,
        tx,
        stalled: watch::channel(false).0,
    });
    for i in [0, seat] {
        let e = &r.world.entities[i];
        r.scene_views[seat].declarations(&[HeroSpawnBody::new(
            e.type_id.into(),
            0,
            wire_id(e.id).into(),
            e.team.into(),
            16 + i as u8,
        )
        .encode()]);
    }
    rx
}

fn advance(r: &mut Room, rx: &mut mpsc::Receiver<Delivery>, ticks: u64) -> Vec<Message> {
    let mut sent = vec![];
    for _ in 0..ticks {
        r.tick();
        while let Ok(batch) = rx.try_recv() {
            sent.extend(batch.into_records());
        }
    }
    sent
}

#[tokio::test]
async fn aral_bad_mojo_launches_once_after_the_intervening_flask_barrier() {
    use halcyon_protocol::{ActorResource, BuffDefinition};
    use halcyon_sim::{AralStarter, Command, ProjectileDefinition};

    // 36d93919 #9640..9672. Preserve the original height across the
    // intervening item command, including on the enemy connection.
    aral(EntityTemplate::Baptiste, |r, rx| {
        r.world.entities.set_level(0, 5);
        r.world.entities.set_ability_ranks(0, [3, 0, 0]);
        r.world.entities.set_hp(0, 500.);
        let mut enemy = watch_from(r, 1);
        r.visible[1].extend([1, 2]);
        let coordinates = [4., f32::from_bits(0xb495_69cc), 4.];
        let request = RequestPointAbilityBody {
            coordinates,
            selector: 0,
        }
        .encode_padded();
        r.receive(0, 0, request).unwrap();
        let mut local = advance(r, rx, 1);
        r.world
            .command(
                1,
                Command::ActivateHealingFlask {
                    instance: AralStarter::HealingFlask.grant().instance,
                },
            )
            .unwrap();
        assert_eq!(r.world.entities.shield_state(0).barrier, 255.);
        r.world.verify_shield_states_synced().unwrap();
        local.extend(advance(r, rx, 10));
        let remote = std::iter::from_fn(|| enemy.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect::<Vec<_>>();
        for (sent, owner) in [(&local, true), (&remote, false)] {
            let play = sent
                .iter()
                .position(|m| *m == Message::ability_point_used(1500, coordinates, 0))
                .unwrap();
            let flask = sent
                .iter()
                .position(|m| {
                    grant(m).is_some_and(|g| {
                        g.prefix.target == 1500
                            && g.prefix.definition == BuffDefinition::ItemHealingFlask.as_raw()
                    })
                })
                .unwrap();
            let barrier = sent
                .iter()
                .position(|m| {
                    ResourceChange::read(m).is_some_and(|c| {
                        c.actor == 1500 && c.resource() == ActorResource::Barrier && c.value == 255.
                    })
                })
                .unwrap();
            // The activation echo goes only to witnesses. The owner
            // already pressed the button (see flask_pulses.tsv).
            let activated = sent.iter().position(|m| m.is(Opcode::ItemActivated));
            if owner {
                assert_eq!(activated, None);
            } else {
                let activated = activated.unwrap();
                assert!(play < activated && activated < flask);
            }
            let launches = sent
                .iter()
                .enumerate()
                .filter_map(|(index, m)| {
                    let shot = shots(m)
                        .filter(|s| s.operand == ProjectileDefinition::BaptisteBadMojo as u16)?;
                    assert_eq!(shot.values[..3], coordinates);
                    Some(index)
                })
                .collect::<Vec<_>>();
            assert_eq!(launches.len(), 1);
            assert!(play < flask && flask < barrier && barrier < launches[0]);
        }
    });
}

#[tokio::test]
async fn aral_fog_reveal_restores_vanguard_and_shroudstep_once_per_instance() {
    use halcyon_protocol::BuffDefinition as Def;

    for (hero, expected) in [
        (
            EntityTemplate::Ardan,
            &[Def::ArdanBarrier, Def::ArdanSpeedBoost][..],
        ),
        (
            EntityTemplate::Idris,
            &[
                Def::IdrisABarrier,
                Def::IdrisAEmpoweredAttackAvailable,
                Def::IdrisStaminaPaused,
            ][..],
        ),
    ] {
        aral_with_opponent(EntityTemplate::Gwen, Some(hero), |r, rx| {
            let enemy = 1;
            let id = r.world.entities[enemy].id;
            let actor = u32::from(wire_id(id));
            let pad = r.world.aral_hero_pad(id).unwrap();
            let lane = r.world.entities.position(enemy);
            let grants = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(grant)
                    .map(|b| b.prefix)
                    .filter(|p| {
                        p.target == actor && expected.iter().any(|d| d.as_raw() == p.definition)
                    })
                    .collect::<Vec<_>>()
            };
            r.world.entities.set_ability_ranks(enemy, [1, 1, 1]);
            r.world.entities.set_position(enemy, pad);
            advance(r, rx, 1);
            assert!(!r.visible[0].contains(&id));
            let target = if hero == EntityTemplate::Idris {
                CastTarget::Point(Position {
                    x: pad.x - 2.,
                    y: pad.y,
                })
            } else {
                CastTarget::Entity(id)
            };
            r.world
                .command(
                    id,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target,
                    },
                )
                .unwrap();
            let hidden = advance(r, rx, TICK_HZ);
            assert!(!r.visible[0].contains(&id));
            assert!(grants(&hidden).is_empty());

            r.world.entities.set_position(enemy, lane);
            let reveal = grants(&advance(r, rx, 1));
            assert!(r.visible[0].contains(&id));
            let resumed = grants(
                &r.ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0),
            );
            assert_eq!(reveal, resumed);
            assert_eq!(reveal.len(), expected.len(), "{hero:?} {reveal:?}");
            for def in expected {
                let p = reveal
                    .iter()
                    .find(|p| p.definition == def.as_raw())
                    .unwrap();
                assert!(p.duration() > 0.);
                if *def == Def::IdrisStaminaPaused {
                    assert!((p.duration() - 1.2).abs() < 0.001, "{p:?}");
                }
            }
            r.world.entities.set_position(enemy, pad);
            advance(r, rx, 1);
            assert!(!r.visible[0].contains(&id));
            r.world.entities.set_position(enemy, lane);
            assert!(grants(&advance(r, rx, 1)).is_empty());
            assert!(r.visible[0].contains(&id));
        });
    }
}

#[tokio::test]
async fn malene_reconciles_both_hidden_form_shifts_on_aral_sight_reveal() {
    use halcyon_protocol::BuffDefinition;

    aral_with_opponent(
        EntityTemplate::Gwen,
        Some(EntityTemplate::Malene),
        |r, rx| {
            let enemy = 1;
            let id = r.world.entities[enemy].id;
            let actor = u32::from(wire_id(id));
            let pad = r.world.aral_hero_pad(id).unwrap();
            let lane = r.world.entities.position(enemy);
            r.world.entities.set_ability_ranks(enemy, [1, 1, 1]);
            let overrides = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(|m| match m.fields().ok()? {
                        Fields::AbilityOverride {
                            actor: owner,
                            key,
                            replacement,
                            ..
                        } if owner == actor => Some((key, replacement)),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let grants = |batch: &[Message]| {
                batch
                    .iter()
                    .filter_map(grant)
                    .map(|b| b.prefix)
                    .filter(|p| {
                        p.target == actor && p.definition == BuffDefinition::MaleneDarkForm.as_raw()
                    })
                    .map(|p| p.instance)
                    .collect::<Vec<_>>()
            };
            let mut seen_dark = None;
            for form in [1, 0] {
                r.world.entities.set_position(enemy, pad);
                // Let the first empowered attack expire out of sight before C2.
                advance(r, rx, if form == 1 { 1 } else { 7 * TICK_HZ });
                assert!(!r.visible[0].contains(&id));
                r.world.practice_reset_cooldowns(id).unwrap();
                r.world
                    .command(
                        id,
                        Command::Cast {
                            slot: AbilitySlot::C,
                            target: CastTarget::SelfCast,
                        },
                    )
                    .unwrap();
                let hidden = advance(r, rx, TICK_HZ);
                assert_eq!(r.world.kit_form(id), form);
                assert!(overrides(&hidden).is_empty() && grants(&hidden).is_empty());
                assert_eq!(
                    r.scene_views[0].mirror.get(id).unwrap().malene_dark_form,
                    seen_dark
                );

                r.world.entities.set_position(enemy, lane);
                let reveal = advance(r, rx, 1);
                assert!(r.visible[0].contains(&id));
                let (joined, _peer) = take_scene(r, 2);
                if form == 1 {
                    let live = grants(&reveal);
                    assert_eq!(live.len(), 1);
                    seen_dark = Some(live[0]);
                    assert_eq!(grants(&joined), live);
                    assert_eq!(
                        overrides(&reveal),
                        [
                            (15, Some(7)),
                            (16, Some(7)),
                            (17, Some(7)),
                            (0, Some(1)),
                            (2, Some(3)),
                            (4, Some(5)),
                        ]
                    );
                    assert_eq!(overrides(&joined), overrides(&reveal));
                } else {
                    let old = seen_dark.take().unwrap();
                    assert_eq!(
                        reveal
                            .iter()
                            .filter(|m| m.is(Opcode::CancelBuff)
                                && m.buff_mutation()
                                    .is_some_and(|b| b.target == actor && b.instance == old))
                            .count(),
                        1
                    );
                    assert!(overrides(&reveal).ends_with(&[(0, None), (2, None), (4, None)]));
                    let light = [(15, Some(6)), (16, Some(6)), (17, Some(6))];
                    assert_eq!(overrides(&joined), light);
                    assert!(
                        overrides(&reveal)
                            .windows(light.len())
                            .any(|slots| slots == light)
                    );
                    assert!(grants(&joined).is_empty() && grants(&reveal).is_empty());
                }
                for seat in [0, 2] {
                    assert_eq!(
                        r.scene_views[seat].mirror.get(id).unwrap().malene_dark_form,
                        seen_dark
                    );
                }
            }

            // Death drops the source from the visible set on this very tick.
            r.world.entities.set_hp(enemy, 0.);
            let killer = r.world.entities[0].id;
            r.replicate(&[LifecycleEvent::Death { id, killer }.into()]);
            let death: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect();
            assert_eq!(
                overrides(&death),
                [(6, None), (15, None), (16, None), (17, None)]
            );
            assert!(
                r.scene_views[0]
                    .mirror
                    .get(id)
                    .unwrap()
                    .malene_attack
                    .is_none()
            );
        },
    );
}

fn replay_fields(hero: EntityTemplate, original: &str) -> (usize, usize) {
    let fixture: BTreeMap<_, _> = fixtures::indexed(original)
        .map(|(_, i, m)| (i, m))
        .collect();
    let mut count = (0, 0);
    for (&index, play) in &fixture {
        if !play.is(Opcode::PlayPointAbility) {
            continue;
        }
        let aim = PlayPointAbilityBody::read_exact_or_padded(&play.body).unwrap();
        let request = fixture
            .range(..index)
            .rev()
            .find(|(_, m)| m.is(Opcode::RequestPointAbility))
            .unwrap()
            .1;
        let anchor = PositionBody::read_body(&fixture[&(index + 1)].body).unwrap();
        let cost = fixture
            .range(..index)
            .rev()
            .find_map(|(_, m)| ResourceChange::read(m))
            .unwrap();
        let slot = if aim.selector == 0 { Slot::A } else { Slot::B };
        let rank = GameData::builtin()
            .ability_ranks_for_slot(hero, slot, AbilityParameter::EnergyCost.as_str())
            .unwrap()
            .iter()
            .position(|&x| x == -cost.value)
            .unwrap()
            + 1;
        let (&born, birth) = fixture
            .range(index..)
            .find(|(_, m)| m.is(Opcode::EntitySpawn))
            .unwrap();
        let expected = spawn(birth).unwrap();
        let shot = fixture.range(index..born).find_map(|(_, m)| shots(m));
        aral(hero, |r, rx| {
            let mut ranks = [0; 3];
            ranks[slot.ordinal()] = rank as u8;
            r.world.entities.set_ability_ranks(0, ranks);
            r.world.entities.set_position(
                0,
                Position {
                    x: anchor.x,
                    y: anchor.y,
                },
            );
            for i in 1..6 {
                r.world.entities.set_position(i, Position { x: 50., y: 0. });
            }
            assert_eq!(
                r.receive(0, 0, request.clone()).unwrap(),
                std::slice::from_ref(request),
                "#{index}"
            );
            let mut sent = advance(r, rx, TICK_HZ + 6);
            let animation = Message::ability_point_used(1500, aim.coordinates, aim.selector);
            let matching = sent
                .iter()
                .enumerate()
                .filter(|(_, m)| **m == animation)
                .map(|(n, _)| n)
                .collect::<Vec<_>>();
            assert_eq!(matching.len(), 1, "#{index}");
            let pos = matching[0];
            let debit = ResourceChange::read(&sent[pos - 1]).unwrap();
            assert_eq!(
                (debit.actor, debit.value, debit.index),
                (1500, cost.value, cost.index)
            );
            assert_eq!(
                sent[pos + 1],
                Message::position(1500, anchor.x, anchor.y),
                "#{index}"
            );
            if hero == EntityTemplate::Lorelai {
                let reveal = grant(&sent[pos + 2]).unwrap().prefix;
                let want = grant(&fixture[&(index + 2)]).unwrap().prefix;
                assert_eq!(
                    (reveal.definition, reveal.duration_bits),
                    (want.definition, want.duration_bits)
                );
            }
            let children = sent
                .iter()
                .enumerate()
                .filter_map(|(n, m)| Some((n, spawn(m)?)))
                .filter(|(_, d)| d.template == expected.template)
                .collect::<Vec<_>>();
            assert_eq!(children.len(), 1, "#{index}");
            let (arrival, got) = &children[0];
            assert!(*arrival > pos);
            assert!(
                crate::transport::recording::is_recordable_message(sent[*arrival].clone()),
                "#{index} {got:?}"
            );
            let mut pristine = expected.clone();
            pristine.visibility_required = pristine.visibility_required.map(|v| v & 1);
            pristine.set_owner_actor(Some(1500));
            pristine.visibility_mask.swap(1, 2);
            pristine.actor = got.actor;
            pristine.slot = got.slot;
            pristine.team_index = got.team_index;
            pristine.forward = got.forward;
            assert!(got.bit_eq(&pristine), "#{index} {got:?} {pristine:?}");
            assert_eq!(got.owner_actor(), Some(1500));
            assert_eq!(got.team_index, 1);
            assert_eq!(got.skin, expected.skin, "#{index}");
            assert_eq!(got.position, expected.position, "#{index}");
            for (x, y) in got.forward.iter().zip(expected.forward) {
                assert!(
                    // Two very short casts start within 0.0003 m of the 042E anchor.
                    (x - y).abs() < 0.0002,
                    "#{index} {:?} {:?}",
                    got.forward,
                    expected.forward
                );
            }
            let mut id = None;
            let actual = sent
                .iter()
                .enumerate()
                .filter_map(|(n, m)| Some((n, shots(m)?)))
                .collect::<Vec<_>>();
            if let Some(original) = shot {
                assert_eq!(actual.len(), 1, "#{index}");
                let (n, projected) = &actual[0];
                assert!(pos < *n && n < arrival);
                assert_eq!(projected.operand, original.operand);
                assert_eq!(projected.values, original.values);
                assert_eq!(projected.profile_word, original.profile_word);
                assert_eq!(projected.slots, [16, 16]);
                id = Some(projected.projectile);
                count.1 += 1;
            } else {
                assert!(actual.is_empty(), "#{index}");
                assert_eq!(
                    expected.template,
                    u32::from(Child::LorelaiFishFood.as_raw())
                );
            }
            let markers = if expected.template == u32::from(Child::LorelaiSplashdown.as_raw()) {
                1
            } else if hero == EntityTemplate::Lyra {
                3
            } else {
                2
            };
            for offset in 1..=markers {
                let actual = grant(&sent[arrival + offset]).unwrap().prefix;
                let want = grant(&fixture[&(born + offset)]).unwrap().prefix;
                let remap = |who| {
                    if who == expected.actor {
                        got.actor
                    } else {
                        assert_eq!(who, aim.actor);
                        1500
                    }
                };
                assert_eq!(
                    (actual.target, actual.source),
                    (remap(want.target), remap(want.source))
                );
                assert_eq!(
                    (actual.definition, actual.duration_bits),
                    (want.definition, want.duration_bits),
                    "#{index}"
                );
            }
            let mut restored = vec![];
            r.ability_wire
                .resume_children(&r.world, &r.scene_views[0], Some(0), &mut restored);
            let resumed = restored
                .iter()
                .filter_map(spawn)
                .filter(|x| x.actor == got.actor)
                .collect::<Vec<_>>();
            assert_eq!(resumed.len(), 1, "#{index}");
            assert_eq!(
                (resumed[0].position, resumed[0].slot),
                (got.position, got.slot)
            );
            assert!(!restored.iter().any(|m| shots(m).is_some()));
            count.0 += 1;
            if matches!(index, 10341 | 12271) {
                sent.extend(advance(r, rx, 13 * TICK_HZ));
                verify_pool_cleanup(&fixture, born, got.actor, &sent);
            }
            if let Some(projectile) = id {
                assert!(!sent.iter().any(|m| matches!(m.fields(),
                    Ok(Fields::Projectile(ProjectileAction::Detonate { projectile: p, .. })) if p==projectile)));
            }
        });
    }
    count
}

#[tokio::test]
async fn lorelai_replays_eleven_point_casts_and_only_splashdown_launches_a_shot() {
    assert_eq!(replay_fields(EntityTemplate::Lorelai, LORELAI), (11, 5));
}

#[tokio::test]
async fn lyra_replays_seventeen_point_casts_and_grants_recast_on_landing() {
    assert_eq!(replay_fields(EntityTemplate::Lyra, LYRA), (17, 17));
}

fn verify_pool_cleanup(
    fixture: &BTreeMap<usize, Message>,
    born: usize,
    actor: u32,
    sent: &[Message],
) {
    let lifecycle = if born == 10476 {
        [11512, 11561, 11574, 11575, 12114, 12128]
    } else {
        [13848, 13899, 13922, 13923, 14629, 14646]
    };
    verify_cleanup(fixture, &lifecycle, actor, sent);
}

fn verify_cleanup(
    fixture: &BTreeMap<usize, Message>,
    lifecycle: &[usize],
    actor: u32,
    sent: &[Message],
) {
    let transitions = sent
        .iter()
        .filter(|m| {
            grant(m).is_some_and(|g| {
                g.prefix.target == actor
                    && g.prefix.definition == halcyon_protocol::BuffDefinition::DelayedKill.as_raw()
            }) || ResourceChange::read(m).is_some_and(|c| c.actor == actor && c.value < 0.)
                || (matches!(
                    m.known_opcode(),
                    Some(Opcode::ActorDeath | Opcode::ActorDead | Opcode::DestroyEntity)
                ) && m.body.starts_with(&actor.to_be_bytes()))
        })
        .collect::<Vec<_>>();
    assert_eq!(transitions.len(), lifecycle.len() - 1);
    let reveal_index = lifecycle.len() - 3;
    for (m, i) in transitions
        .into_iter()
        .zip((0..lifecycle.len()).filter(|i| *i != reveal_index))
    {
        let original = &fixture[&lifecycle[i]];
        assert_eq!(m.opcode, original.opcode);
        if let Some(buff) = grant(m) {
            assert_eq!(
                buff.prefix.duration_bits,
                grant(original).unwrap().prefix.duration_bits
            );
        } else {
            let mut padded = m.clone();
            padded.pad_transport_body();
            assert_eq!(&padded.body[4..], &original.body[4..]);
        }
    }
    let reveal = grant(&fixture[&lifecycle[reveal_index]]).unwrap().prefix;
    let death = sent
        .iter()
        .position(|m| m.is(Opcode::ActorDeath) && m.body.starts_with(&actor.to_be_bytes()))
        .unwrap();
    let actual = sent[death + 1..]
        .iter()
        .filter_map(grant)
        .find(|g| g.prefix.target == actor)
        .unwrap()
        .prefix;
    assert_eq!(
        (
            actual.target,
            actual.source,
            actual.definition,
            actual.duration_bits
        ),
        (actor, actor, reveal.definition, reveal.duration_bits)
    );
}

#[tokio::test]
async fn lorelai_rejects_nonfinite_aim_before_reserving_a_cast() {
    aral(EntityTemplate::Lorelai, |r, rx| {
        r.world.entities.set_ability_ranks(0, [1, 1, 0]);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for selector in [0, 1] {
                for axis in 0..3 {
                    let mut coordinates = [2., 0., 4.];
                    coordinates[axis] = invalid;
                    let request = RequestPointAbilityBody {
                        coordinates,
                        selector,
                    }
                    .encode_padded();
                    assert!(r.receive(0, 0, request).unwrap().is_empty());
                    assert!(r.seats[0].native_abilities.cast.is_none());
                }
            }
        }
        assert!(
            !advance(r, rx, TICK_HZ)
                .iter()
                .any(|m| m.is(Opcode::PlayPointAbility))
        );
    });
}
