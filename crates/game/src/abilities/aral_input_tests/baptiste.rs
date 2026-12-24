//! Original ARAL 06. The fixture keeps transport padding. Scene handles
//! are allocated at runtime, and the client's facing and the aim ray
//! differ by 0.000017 radians. Compare both independently.
use super::*;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{
    EntitySpawnBody, Fields, PlayPointAbilityBody, PositionBody, ProjectileAction,
};
use std::collections::BTreeSet;

fn near<const N: usize>(actual: [f32; N], original: [f32; N]) {
    for (x, y) in actual.into_iter().zip(original) {
        assert!((x - y).abs() < 0.00005, "{actual:?} != {original:?}");
    }
}

fn verify(actual: &Message, original: &Message, ids: &mut BTreeSet<u32>) {
    assert_eq!(actual.opcode, original.opcode);
    assert!(is_recordable_message(actual.clone()), "{actual:?}");
    let mut m = actual.clone();
    m.pad_transport_body();
    assert_eq!(m.body.len(), original.body.len());
    match (m.fields(), original.fields()) {
        (Ok(Fields::BuffApplication(mut grant)), Ok(Fields::BuffApplication(expected))) => {
            assert!(ids.insert(grant.prefix.instance));
            grant.prefix.instance = expected.prefix.instance;
            if let (Some(a), Some(b)) = (&mut grant.extras, &expected.extras) {
                near(a.words.map(f32::from_bits), b.words.map(f32::from_bits));
                a.words = b.words;
            }
            assert_eq!(grant, expected);
        }
        (
            Ok(Fields::Projectile(ProjectileAction::FireDirected(mut shot))),
            Ok(Fields::Projectile(ProjectileAction::FireDirected(expected))),
        ) => {
            assert!(ids.insert(shot.projectile));
            shot.projectile = expected.projectile;
            near(shot.values, expected.values);
            shot.values = expected.values;
            assert_eq!(shot, expected);
        }
        _ if m.is(Opcode::EntitySpawn) => {
            let (mut got, pad) = EntitySpawnBody::read_padded(&m.body).unwrap();
            let (want, tail) = EntitySpawnBody::read_padded(&original.body).unwrap();
            near(got.position, want.position);
            near(got.forward, want.forward);
            got.actor = want.actor;
            got.slot = want.slot;
            got.position = want.position;
            got.forward = want.forward;
            assert!(got.bit_eq(&want), "{got:?} != {want:?}");
            assert_eq!(pad, tail);
        }
        _ if m.is(Opcode::AutoMoveTo) => {
            let mut got = m.forced_move().unwrap();
            let want = original.forced_move().unwrap();
            near(got.destination, want.destination);
            got.destination = want.destination;
            assert_eq!(got, want);
        }
        _ if m.is(Opcode::MoveToCorrection) => {
            let got = PositionBody::read_body(&m.body).unwrap();
            let want = PositionBody::read_body(&original.body).unwrap();
            assert_eq!(got.actor, want.actor);
            near([got.x, got.y], [want.x, want.y]);
        }
        _ => assert_eq!(m, *original),
    }
}

#[tokio::test]
async fn aral_fearsome_shade_hits_the_crystal_once_and_resumes_in_flight() {
    let records = crate::modes::aral::fixtures::indexed(include_str!(
        "../../modes/aral/fixtures/fearsome_shade.tsv"
    ))
    .map(|(_, packet, m)| (packet, m))
    .collect::<std::collections::BTreeMap<_, _>>();
    let aim = PlayPointAbilityBody::read_exact_or_padded(&records[&19657].body).unwrap();
    let pos = PositionBody::read_body(&records[&19658].body).unwrap();
    aral(EntityTemplate::Baptiste, |r, rx| {
        r.world
            .entities
            .set_position(0, Position { x: pos.x, y: pos.y });
        r.world.entities.set_ability_ranks(0, [0, 0, 1]);
        let mut crystal = None;
        for i in 0..r.world.entities.len() {
            let e = &r.world.entities[i];
            if e.team != 1 {
                continue;
            }
            if e.kind == Kind::Tower {
                r.world.entities.set_hp(i, 0.);
            } else if e.kind == Kind::Crystal {
                let m = EntitySpawnBody::new(e.type_id.into(), 0, wire_id(e.id).into(), 9, 2);
                r.scene_views[0].declarations(&[m.encode()]);
                r.visible[0].insert(e.id);
                crystal = Some(i);
            }
        }
        let crystal = crystal.unwrap();
        let actor = wire_id(r.world.entities[crystal].id);
        let reference = EntitySpawnBody::read_padded(&records[&19716].body)
            .unwrap()
            .0;
        r.scene_views[0].declarations(&[HeroSpawnBody::new(
            EntityTemplate::Baptiste.as_raw().into(),
            reference.skin,
            1500,
            0,
            16,
        )
        .encode()]);
        // Prime visibility just as for a seat already playing when the cast arrives.
        r.tick();
        while rx.try_recv().is_ok() {}
        let cast = RequestPointAbilityBody {
            coordinates: aim.coordinates,
            selector: aim.selector,
        }
        .encode_padded();
        assert_eq!(r.receive(0, 0, cast.clone()).unwrap(), [cast]);
        assert!(r.seats[0].native_abilities.catalog_cast.is_some());
        let mut sent = Vec::new();
        let mut snap = Vec::new();
        for i in 0..70 {
            r.tick();
            if i == 15 {
                assert!(
                    r.world
                        .active_actor_buffs(1)
                        .iter()
                        .any(|b| b.kind == halcyon_sim::SimBuffKind::Revealed
                            && b.remaining_seconds > 2.)
                );
            }
            if i == 30 {
                snap = r
                    .ability_wire
                    .reconnect_frames(&r.world, &r.scene_views[0], 0);
            }
            while let Ok(batch) = rx.try_recv() {
                sent.extend(batch.into_records().into_iter().map(|m| (i, m)));
            }
        }

        let mut ids = BTreeSet::new();
        let mut checked = 0;
        let matching = |tick, op| {
            sent.iter()
                .filter(move |(t, m)| *t == tick && m.opcode == op)
                .map(|(_, m)| m)
        };
        for packet in 19656..=19659 {
            let expected = &records[&packet];
            let actor = aim.actor.to_be_bytes();
            let candidates = matching(0, expected.opcode)
                .filter(|m| m.body.starts_with(&actor))
                .collect::<Vec<_>>();
            assert_eq!(candidates.len(), 1, "{packet}");
            verify(candidates[0], expected, &mut ids);
            checked += 1;
        }
        let shots = matching(10, records[&19714].opcode).collect::<Vec<_>>();
        assert_eq!(shots.len(), 2);
        for (i, m) in shots.iter().enumerate() {
            verify(m, &records[&(19714 + i)], &mut ids);
            checked += 1;
        }
        let births = matching(10, records[&19716].opcode)
            .filter(|m| EntitySpawnBody::read_body(&m.body).unwrap().template == reference.template)
            .collect::<Vec<_>>();
        assert_eq!(births.len(), 4);
        let mut slots = BTreeSet::new();
        let mut children = BTreeSet::new();
        for (i, birth) in births.into_iter().enumerate() {
            let original = &records[&(19716 + i * 7)];
            let child = EntitySpawnBody::read_body(&birth.body).unwrap();
            let old = EntitySpawnBody::read_padded(&original.body).unwrap().0;
            assert!(slots.insert(child.slot));
            assert!(children.insert(child.actor));
            verify(birth, original, &mut ids);
            checked += 1;
            let expected = records
                .iter()
                .filter(|(_, m)| m.body.starts_with(&old.actor.to_be_bytes()))
                .collect::<Vec<_>>();
            let actual = sent
                .iter()
                .filter(|(_, m)| m.body.starts_with(&child.actor.to_be_bytes()))
                .collect::<Vec<_>>();
            assert_eq!(actual.len(), expected.len(), "child {i}");
            for ((tick, m), (&packet, want)) in actual.iter().zip(expected) {
                // All updates, including self-cast effects, must name the
                // new actor. Only the scene handles are substituted.
                let mut replacement = want.clone();
                if let Ok(Fields::BuffApplication(mut buff)) = want.fields() {
                    buff.prefix.target = child.actor;
                    if buff.prefix.source == old.actor {
                        buff.prefix.source = child.actor;
                    }
                    replacement = buff.to_message().unwrap();
                } else {
                    const ACTOR: std::ops::Range<usize> = 0..size_of::<u32>();
                    replacement.body[ACTOR].copy_from_slice(&child.actor.to_be_bytes());
                }
                match packet {
                    19716..=19787 => assert_eq!(*tick, 10),
                    19792..=19795 => assert_eq!(*tick, 12),
                    20122..=20149 => assert_eq!(*tick, 55),
                    20183..=20198 => assert_eq!(*tick, 61),
                    20201..=20204 => assert_eq!(*tick, 63),
                    _ => {} // Losing sight depends on the positions of the other heroes.
                }
                verify(m, &replacement, &mut ids);
                checked += 1;
            }
            let restored = snap
                .iter()
                .filter(|m| m.is(Opcode::EntitySpawn))
                .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
                .find(|e| e.actor == child.actor)
                .unwrap();
            assert_eq!((restored.skin, restored.slot), (child.skin, child.slot));
            let move_to = snap
                .iter()
                .filter_map(|m| m.forced_move())
                .find(|m| m.actor == child.actor)
                .unwrap();
            let original_move = records[&(19720 + i * 7)].forced_move().unwrap();
            near(move_to.destination, original_move.destination);
            let traveled = (restored.position[0] - child.position[0])
                .hypot(restored.position[2] - child.position[2]);
            assert!((traveled - 9.).abs() < 0.0001);
        }
        // #19809. Reconciliation must not repeat the attack reveal.
        let reveals=sent.iter().filter(|(tick,m)| *tick==14 && matches!(m.fields(),
           Ok(Fields::BuffApplication(b)) if b.prefix.target==aim.actor && b.prefix.definition==halcyon_protocol::BuffDefinition::Revealed.as_raw())).count();
        assert_eq!(reveals, 1);
        let hits = sent
            .iter()
            .filter(|(t, m)| {
                *t == 14
                    && m.body.starts_with(&u32::from(actor).to_be_bytes())
                    && (19811..=19816).any(|id| records[&id].opcode == m.opcode)
            })
            .collect::<Vec<_>>();
        assert_eq!(hits.len(), 6);
        for (j, (_, m)) in hits.iter().enumerate() {
            verify(m, &records[&(19811 + j)], &mut ids);
            checked += 1;
        }
        assert_eq!(checked, records.len());
        assert!(!snap.iter().any(|m| m.opcode == records[&19714].opcode));
        assert_eq!(snap.iter().filter(|m| m.is(Opcode::EntitySpawn)).count(), 4);
        assert_eq!(snap.iter().filter(|m| m.is(Opcode::AutoMoveTo)).count(), 4);
        assert!(
            r.ability_wire
                .reconnect_frames(&r.world, &r.scene_views[0], 0)
                .iter()
                .all(|m| !m.is(Opcode::EntitySpawn))
        );
    });
}

fn effect(
    msg: &Message,
    def: halcyon_protocol::BuffDefinition,
) -> Option<halcyon_protocol::BuffApplication<'_>> {
    match msg.fields().ok()? {
        Fields::BuffApplication(b) if b.prefix.definition == def.as_raw() => Some(b),
        _ => None,
    }
}

#[tokio::test]
async fn late_openings_keep_bad_mojo_separate_from_ordained() {
    use halcyon_protocol::BuffDefinition as Def;
    use halcyon_sim::{AbilitySlot, CastTarget, Command};

    for ordained in [false, true] {
        aral(EntityTemplate::Baptiste, |r, rx| {
            r.world.entities.set_ability_ranks(0, [1, 1, 0]);
            r.world.entities.set_energy(0, 1000.);
            let mut live = Vec::new();
            let mut tick = |r: &mut Room| {
                r.tick();
                while let Ok(batch) = rx.try_recv() {
                    live.extend(batch.into_records());
                }
            };
            if ordained {
                r.world
                    .command(
                        1,
                        Command::Cast {
                            slot: AbilitySlot::B,
                            target: CastTarget::Entity(2),
                        },
                    )
                    .unwrap();
                for _ in 0..TICK_HZ {
                    tick(r);
                }
            }
            let aim = r.world.entities.position(1);
            r.world
                .command(
                    1,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(aim),
                    },
                )
                .unwrap();
            for _ in 0..TICK_HZ {
                tick(r);
            }
            assert_eq!(r.world.ordained_center(1, 2).is_some(), ordained);
            let grants = |batch: &[Message], def| {
                batch
                    .iter()
                    .filter_map(|m| effect(m, def))
                    .filter(|b| b.prefix.target == 1501)
                    .map(|b| (b.prefix.instance, b.extras.is_some()))
                    .collect::<Vec<_>>()
            };
            let slow = grants(&live, Def::BaptisteACc);
            let tether = grants(&live, Def::BaptisteBTetherTarget);
            assert_eq!(slow.len(), 1);
            assert!(!slow[0].1);
            assert_eq!(tether.len(), usize::from(ordained));
            for opening in late_openings(r) {
                assert_eq!(grants(&opening, Def::BaptisteACc), slow);
                assert_eq!(grants(&opening, Def::BaptisteBTetherTarget), tether);
                assert!(grants(&opening, Def::Slow).is_empty());
            }
        });
    }
}

#[tokio::test]
async fn aral_ordained_uses_the_impact_position_and_expires_without_a_second_hit() {
    use halcyon_protocol::{BuffDefinition as Def, ImpactBody, PlayTargetAbilityBody};
    let rows = crate::modes::aral::fixtures::indexed(include_str!(
        "../../modes/aral/fixtures/ordained.tsv"
    ))
    .map(|(_, ix, m)| (ix, m))
    .collect::<std::collections::BTreeMap<_, _>>();
    for (play, hit) in [(9104, 9223), (15312, 15379), (21804, 21862)] {
        aral(EntityTemplate::Baptiste, |r, rx| {
            let cast = PlayTargetAbilityBody::read_exact_or_padded(&rows[&play].body).unwrap();
            let seat = (cast.target - cast.actor) as usize;
            let victim = r.world.entities[seat].id;
            let reference = effect(&rows[&hit], Def::BaptisteBTetherTarget).unwrap();
            let [x, y, ..] = reference.extras.unwrap().words.map(f32::from_bits);
            r.world.entities.set_ability_ranks(0, [0, 2, 0]);
            r.world.entities.set_position(0, Position { x: x - 3., y });
            r.world
                .entities
                .set_position(seat, Position { x: x - 1., y });
            let decl = HeroSpawnBody::new(
                r.world.entities[seat].type_id.into(),
                0,
                cast.target,
                1,
                16 + seat as u8,
            );
            r.scene_views[0].declarations(&[decl.encode()]);
            r.visible[0].insert(victim);
            r.tick();
            while rx.try_recv().is_ok() {}
            r.receive(
                0,
                0,
                RequestTargetAbilityBody {
                    target: cast.target,
                    selector: cast.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            assert!(r.seats[0].native_abilities.catalog_cast.is_some());
            let mut seen = Vec::new();
            let mut snap = Vec::new();
            for i in 0..64 {
                if i == 6 {
                    r.world.entities.set_position(seat, Position { x, y });
                }
                if i == 15 {
                    r.world
                        .entities
                        .set_position(seat, Position { x: x + 0.8, y });
                }
                r.tick();
                if i == 30 {
                    snap = r
                        .ability_wire
                        .reconnect_frames(&r.world, &r.scene_views[0], 0);
                }
                while let Ok(d) = rx.try_recv() {
                    seen.extend(d.into_records().into_iter().map(|m| (i, m)));
                }
            }
            let index = seen
                .iter()
                .position(|(_, m)| {
                    m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_body(&m.body).unwrap() == cast
                })
                .unwrap();
            let mut ids = BTreeSet::new();
            let mut j = index - 1;
            for k in play - 1..=play + 2 {
                while !seen[j].1.is(rows[&k].known_opcode().unwrap())
                    || !seen[j].1.body.starts_with(&cast.actor.to_be_bytes())
                {
                    j += 1;
                }
                assert_eq!(seen[j].0, 0);
                verify(&seen[j].1, &rows[&k], &mut ids);
                j += 1;
            }
            let hits = seen
                .iter()
                .enumerate()
                .filter(|(_, (_, m))| effect(m, Def::BaptisteBTetherTarget).is_some())
                .collect::<Vec<_>>();
            assert_eq!(hits.len(), 1);
            let (start, (when, _)) = hits[0];
            assert_eq!(*when, 10);
            // The three recorded targets lost travel before Ordained.
            // Each fresh room here still has the opening stacks.
            check_opening_travel(std::slice::from_ref(&seen[start - 1].1), &[cast.target]);
            for i in 0..3 {
                verify(&seen[start + i].1, &rows[&(hit + i)], &mut ids);
            }
            assert!(
                seen[start + 3].1.is(Opcode::HealthImpact),
                "#{play} {:?}",
                &seen[start..start + 6]
            );
            let mut impact = ImpactBody::read_body(&seen[start + 3].1.body).unwrap();
            let expected = ImpactBody::read_body(&rows[&(hit + 3)].body).unwrap();
            assert!(impact.operand < 0.);
            // Hero level and equipment affect the post-mitigation amount.
            impact.operand = expected.operand;
            assert_eq!(impact, expected);
            let soul = seen[start+4..]
                .iter()
                .find(|(tick, m)| {
                    *tick == 10
                        && m.opcode == rows[&(hit + 5)].opcode
                        && matches!(
                            m.fields(),
                            Ok(Fields::Projectile(ProjectileAction::FireTracked(f)))
                            if f.operand==halcyon_sim::ProjectileDefinition::BaptisteSoulFragment as u16
                        )
                })
                .expect("the soul must follow the hit, even if a turret fires in the same tick");
            let shot = |m: &Message| {
                let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields() else {
                    panic!()
                };
                (f.profile_word, f.values, f.operand, f.slots)
            };
            assert_eq!(shot(&soul.1), shot(&rows[&(hit + 5)]));
            let recovered = snap
                .iter()
                .filter_map(|m| effect(m, Def::BaptisteBTetherTarget))
                .collect::<Vec<_>>();
            assert_eq!(recovered.len(), 1);
            let restored = recovered[0];
            let original = effect(&seen[start].1, Def::BaptisteBTetherTarget).unwrap();
            assert_eq!(restored.prefix.instance, original.prefix.instance);
            assert_eq!(restored.extras, reference.extras);
            assert_eq!(restored.prefix.duration(), 1.5);
            assert!(!seen.iter().any(|(_, m)| {
                m.is(Opcode::CreateZoneOfControl)
                    || m.buff_mutation()
                        .is_some_and(|b| b.instance == original.prefix.instance)
            }));
            assert!(r.world.ordained_center(1, victim).is_none());
        });
    }
}

// Original packet numbers for the sixteen throws in ARAL 06.
// Ranks are the observed costs, including the rank-4 upgrade at #21289.
#[derive(Clone, Copy)]
struct Bottle {
    play: usize,
    launch: usize,
    hit: usize,
    burst: usize,
    rank: u8,
}

fn bottles() -> impl Iterator<Item = Bottle> {
    [
        (5391, 5394, 5481, 5482, 2),
        (6593, 6596, 6633, 6634, 2),
        (7317, 7331, 7391, 7392, 2),
        (8601, 8669, 8842, 8847, 2),
        (9641, 9672, 9734, 9737, 3),
        (10617, 10623, 10697, 10700, 3),
        (12191, 12195, 12226, 12227, 3),
        (12775, 12792, 12827, 12828, 3),
        (14477, 14483, 14523, 14524, 3),
        (15536, 15555, 15612, 15615, 3),
        (17280, 17284, 17345, 17346, 3),
        (17908, 17911, 17945, 17946, 3),
        (20020, 20025, 20051, 20052, 3),
        (20653, 20666, 20711, 20712, 3),
        (21289, 21303, 21351, 21352, 4),
        (22099, 22104, 22150, 22153, 4),
    ]
    .into_iter()
    .map(|(play, launch, hit, burst, rank)| Bottle {
        play,
        launch,
        hit,
        burst,
        rank,
    })
}

fn empower(r: &mut Room) {
    use halcyon_sim::Command;
    r.world.entities.set_position(1, Position { x: 1., y: 4. });
    r.world.command(1, Command::Attack(2)).unwrap();
    for _ in 0..7 * TICK_HZ {
        r.world.entities.set_hp(1, 800.);
        r.world.step();
        if r.world.reap_empowerment(1).is_some() {
            r.world.command(1, Command::Stop).unwrap();
            return;
        }
    }
    panic!("four basic attacks must empower the next bottle");
}

#[tokio::test]
async fn aral_bad_mojo_contacts_and_explosions_follow_the_sixteen_recorded_throws() {
    use halcyon_protocol::{BuffDefinition as Def, ImpactBody};
    use halcyon_sim::ProjectileDefinition as Shot;
    let rows = crate::modes::aral::fixtures::indexed(include_str!(
        "../../modes/aral/fixtures/bad_mojo.tsv"
    ))
    .map(|(_, ix, m)| (ix, m))
    .collect::<std::collections::BTreeMap<_, _>>();
    let mut totals = [0; 4];
    for Bottle {
        play,
        launch,
        hit,
        burst,
        rank,
    } in bottles()
    {
        let read = |j: usize| rows[&j].fields().unwrap();
        let aim = PlayPointAbilityBody::read_exact_or_padded(&rows[&play].body).unwrap();
        let pos = PositionBody::read_body(&rows[&(play + 1)].body).unwrap();
        let origin = Position { x: pos.x, y: pos.y };
        let observed_target = effect(&rows[&hit], Def::BaptisteACc).unwrap().prefix.target;
        let Fields::Projectile(ProjectileAction::FirePoint(ref_shot)) = read(launch) else {
            panic!()
        };
        let Fields::Projectile(ProjectileAction::Detonate {
            position,
            projectile,
            flag,
            ..
        }) = read(burst)
        else {
            panic!()
        };
        assert_eq!(ref_shot.projectile, projectile);
        let end = Position {
            x: position[0],
            y: position[2],
        };
        let length = (origin.x - end.x).hypot(origin.y - end.y);
        let step = match play {
            8601 => 8,
            14477 => 6,
            _ => 4,
        };
        let enable = ref_shot.operand == Shot::BaptisteBadMojoEmpowered as u16;
        aral(EntityTemplate::Baptiste, |r, rx| {
            // Materialize an actual wave so minion armor, hitbox and the
            // slot assigned to the bystander exercise the normal room path.
            r.world.tick = 15 * TICK_HZ - 1;
            for _ in 0..3 {
                r.world.step();
            }
            r.world
                .set_named_talent(
                    1,
                    Some(("Talent_Baptiste_TheReaper", std::num::NonZeroU8::MIN)),
                    GameData::builtin(),
                )
                .unwrap();
            if enable {
                empower(r);
            }
            r.world.entities.set_ability_ranks(0, [rank, 0, 0]);
            r.world.entities.set_position(0, origin);
            let enemy = if observed_target == 4001 {
                r.world
                    .entities
                    .iter()
                    .position(|e| e.team == 1 && e.kind == Kind::Minion)
                    .unwrap()
            } else {
                r.world
                    .entities
                    .iter()
                    .position(|e| u32::from(wire_id(e.id)) == observed_target)
                    .unwrap()
            };
            let kind = r.world.entities[enemy].kind;
            if kind == Kind::Tower {
                // #7389 lands for the full 120 / 1.32 without a nearby wave.
                assert!(!r.world.turret_backdoor_active(enemy));
            }
            let hero = kind == Kind::Hero;
            let structure = matches!(kind, Kind::Tower | Kind::Crystal);
            totals[match kind {
                Kind::Hero => 0,
                Kind::Minion => 1,
                Kind::Tower => 2,
                Kind::Crystal => 3,
                _ => panic!(),
            }] += 1;
            for i in 1..r.world.entities.len() {
                if i != enemy
                    && r.world.entities[i].kind == Kind::Tower
                    && r.world.entities[i].team == 1
                {
                    r.world.entities.set_hp(i, 0.);
                }
                if r.world.entities[i].kind == Kind::Hero {
                    r.world
                        .entities
                        .set_position(i, Position { x: -60., y: 5. });
                }
            }
            if !structure {
                // Keep the victim stationary half a unit beyond contact.
                r.world.entities.set_position(
                    enemy,
                    Position {
                        x: end.x + 0.5 * (end.x - origin.x) / length,
                        y: end.y + 0.5 * (end.y - origin.y) / length,
                    },
                );
            }
            let slot = if hero {
                16 + enemy as u8
            } else if structure {
                (observed_target - 2000) as u8
            } else {
                30
            };
            declare_victim(r, enemy, slot);
            let bystander = (hit == 8842).then(|| {
                let i = r
                    .world
                    .entities
                    .iter()
                    .position(|e| e.team == 1 && e.kind == Kind::Minion)
                    .unwrap();
                r.world.entities.set_position(
                    i,
                    Position {
                        x: end.x,
                        y: end.y + 1.8,
                    },
                );
                declare_victim(r, i, 31);
                u32::from(wire_id(r.world.entities[i].id))
            });
            r.tick();
            while rx.try_recv().is_ok() {}
            r.receive(
                0,
                0,
                RequestPointAbilityBody {
                    coordinates: aim.coordinates,
                    selector: aim.selector,
                }
                .encode_padded(),
            )
            .unwrap();
            let mut sent = Vec::new();
            for tick in 0..16u64 {
                r.tick();
                while let Ok(d) = rx.try_recv() {
                    sent.extend(d.into_records().into_iter().map(|m| (tick, m)));
                }
            }

            let mut ids = BTreeSet::new();
            let (cast, _) = sent
                .iter()
                .enumerate()
                .find(|(_, (_, m))| m.is(Opcode::PlayPointAbility))
                .unwrap_or_else(|| panic!("missing cast #{play}"));
            for offset in 0..3 {
                verify(&sent[cast + offset].1, &rows[&(play + offset)], &mut ids);
            }
            let fires = sent
                .iter()
                .enumerate()
                .filter_map(|(i, (tick, m))| match m.fields().ok()? {
                    Fields::Projectile(ProjectileAction::FirePoint(s)) if s.slots[0] == 16 => {
                        Some((i, *tick, s))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(fires.len(), 1, "#{play}");
            let (index, when, actual) = &fires[0];
            assert!(*index > cast);
            assert_eq!(
                (actual.operand, actual.profile_word, actual.slots),
                (ref_shot.operand, ref_shot.profile_word, ref_shot.slots),
                "#{play}"
            );
            near(actual.values, ref_shot.values);
            let stops = sent
                .iter()
                .enumerate()
                .filter_map(|(i, (tick, m))| match m.fields().ok()? {
                    Fields::Projectile(ProjectileAction::Detonate {
                        projectile,
                        position,
                        flag,
                        ..
                    }) if projectile == actual.projectile => Some((i, *tick, position, flag)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(stops.len(), 1, "#{play}");
            let (last, arrived, at, b) = stops[0];
            assert_eq!((arrived - when, b), (step, flag), "#{play} {at:?}");
            // Original frames are 96..105 ms apart, with a small drift
            // from the simulation's fixed 100ms integration interval.
            assert!(
                (at[0] - end.x).hypot(at[2] - end.y) < 0.27 && (at[1] - position[1]).abs() < 0.002,
                "#{play} {at:?} {position:?}"
            );
            let victim = u32::from(wire_id(r.world.entities[enemy].id));
            let impacts = sent
                .iter()
                .enumerate()
                .filter_map(|(i, (_, m))| {
                    if !m.is(Opcode::HealthImpact) {
                        return None;
                    }
                    let body = ImpactBody::read_body(&m.body).unwrap();
                    (body.source == 1500 && body.target == victim).then_some((i, body))
                })
                .collect::<Vec<_>>();
            assert_eq!(impacts.len(), 1, "#{play} {impacts:?}");
            let (damage, mut impact) = impacts[0];
            let expected = rows
                .range(launch..hit)
                .find_map(|(_, m)| {
                    if !m.is(Opcode::HealthImpact) {
                        return None;
                    }
                    let b = ImpactBody::read_body(&m.body).unwrap();
                    (b.source == 1500 && b.target == observed_target).then_some(b)
                })
                .unwrap();
            assert!(impact.operand < 0.);
            if hero {
                // Opposing hero builds vary. Structure and minion damage is exact.
                impact.operand = expected.operand;
            } else {
                assert!(
                    (impact.operand - expected.operand).abs() < 0.002,
                    "#{play} {impact:?} != {expected:?}"
                );
                impact.operand = expected.operand;
            }
            impact.target = expected.target;
            assert_eq!(impact, expected, "#{play}");
            let grants = sent
                .iter()
                .enumerate()
                .filter_map(|(i, (_, m))| effect(m, Def::BaptisteACc).map(|app| (i, app)))
                .collect::<Vec<_>>();
            assert_eq!(grants.len(), 1, "#{play}");
            let (slow, app) = &grants[0];
            assert!(damage < *slow && *slow < last && sent[damage].0 == arrived);
            assert_eq!(app.prefix.target, victim);
            if kind == Kind::Minion {
                assert_eq!(
                    app.prefix.duration_bits,
                    effect(&rows[&hit], Def::BaptisteACc)
                        .unwrap()
                        .prefix
                        .duration_bits
                );
            } else {
                verify(&sent[*slow].1, &rows[&hit], &mut ids);
                let offset = if hero { 2 } else { 1 };
                let reveals = rows
                    .range(launch..hit)
                    .filter(|(_, m)| effect(m, Def::RevealToBestowersTeam).is_some())
                    .collect::<Vec<_>>();
                assert_eq!(reveals.len(), offset);
                for (i, (_, want)) in reveals.iter().enumerate() {
                    verify(&sent[damage - offset + i].1, want, &mut ids);
                }
            }
            if hero {
                verify(&sent[*slow + 1].1, &rows[&(hit + 1)], &mut ids);
                let Fields::Projectile(ProjectileAction::FireTracked(fragment)) =
                    sent[*slow + 2].1.fields().unwrap()
                else {
                    panic!("no soul #{play}")
                };
                let Fields::Projectile(ProjectileAction::FireTracked(ref_fragment)) = read(hit + 2)
                else {
                    panic!()
                };
                assert_eq!(
                    (
                        fragment.operand,
                        fragment.slots,
                        fragment.profile_word,
                        fragment.values
                    ),
                    (
                        ref_fragment.operand,
                        ref_fragment.slots,
                        ref_fragment.profile_word,
                        ref_fragment.values
                    )
                );
                assert!(*slow + 2 < last);
            }
            if let Some(actor) = bystander {
                let splashes = sent[*slow + 3..last]
                    .iter()
                    .filter_map(|(_, m)| {
                        if !m.is(Opcode::HealthImpact) {
                            return None;
                        }
                        let b = ImpactBody::read_body(&m.body).unwrap();
                        (b.target == actor && b.source == 1500).then_some(b)
                    })
                    .collect::<Vec<_>>();
                assert_eq!(splashes.len(), 1);
                let mut splash = splashes[0];
                splash.target = 4693;
                assert_eq!(splash, ImpactBody::read_body(&rows[&8845].body).unwrap());
            }
        });
    }
    assert_eq!(totals, [5, 1, 7, 3]);
}
