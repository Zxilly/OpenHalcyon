//! Two basic attacks and a Foesplitter recast during a witnessed knockback.
//! Timings are rounded to the nearest server tick. Original targets and
//! selectors come from the trace. Simulated event inputs are reconstructed.
use super::*;
use crate::abilities::hero_wire::contacts;
use crate::modes::aral::fixtures;
use crate::replication::{AttackReleaseEffects, AttackReveal, Batch, aral_tests};
use crate::transport::Delivery;
use halcyon_protocol::{
    Fields, HeroSpawnBody, Opcode, PlayTargetAbilityBody, PositionBody, ProjectileAction,
};
use halcyon_sim::{
    AbilitySlot, CastTarget, DisplacementLock, ForcedMoveKind, Position, ProjectileId, TICK_HZ,
};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

struct Case {
    game: u8,
    launch: usize,
    play: usize,
    fire: Option<usize>,
    ticks: u64,
    champion: EntityTemplate,
}

fn point(m: &Message) -> Position {
    assert!(m.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&m.body).unwrap();
    Position { x: p.x, y: p.y }
}

fn prefix(m: &Message) -> halcyon_protocol::BuffPrefix {
    let Fields::BuffApplication(b) = m.fields().unwrap() else {
        panic!("expected buff")
    };
    b.prefix
}

impl Case {
    fn check(&self) {
        let f: BTreeMap<_, _> = [
            include_str!("../../modes/aral/fixtures/lance_wall.tsv"),
            include_str!("../../modes/aral/fixtures/ardan_strike.tsv"),
            include_str!("../../modes/aral/fixtures/rona_second_hit.tsv"),
            include_str!("../../modes/aral/fixtures/displaced_releases.tsv"),
        ]
        .into_iter()
        .flat_map(fixtures::indexed)
        .filter_map(|(g, i, m)| (g == self.game).then_some((i, m)))
        .collect();
        let play = PlayTargetAbilityBody::read_exact_or_padded(&f[&self.play].body).unwrap();
        let original = f[&self.launch].forced_move().unwrap();
        let status = prefix(
            &f[&if self.game == 0 {
                self.launch - 1
            } else {
                self.launch + 2
            }],
        );
        assert_eq!(
            (original.actor, status.target, status.definition),
            (play.actor, play.actor, 34)
        );
        let origin = point(&f[&(self.launch + 1)]);
        let [x, _, y] = original.destination;
        let destination = Position { x, y };
        let recorded = point(&f[&(self.play + 1)]);
        let step = self.ticks as f32 * original.speed / TICK_HZ as f32;
        let dx = x - origin.x;
        let dy = y - origin.y;
        let t = step / dx.hypot(dy);
        let predicted = Position {
            x: origin.x + dx * t,
            y: origin.y + dy * t,
        };
        // 00 #26862 is 3.0147 units from the launch. 04 #6926 is
        // 6.1253 units from its launch. Quantize the elapsed time only.
        let along = (recorded.x - origin.x).hypot(recorded.y - origin.y);
        assert_eq!(
            (along * TICK_HZ as f32 / original.speed).round() as u64,
            self.ticks
        );
        assert!(((recorded.x - origin.x) * dy - (recorded.y - origin.y) * dx).abs() < 0.00005);
        assert!((recorded.x - origin.x) * dx + (recorded.y - origin.y) * dy >= 0.);
        let actor = play.actor - u32::from(wire_id(0));
        let target = play.target - u32::from(wire_id(0));
        let source = status.source - u32::from(wire_id(0));
        let seat = (actor - 1) as usize;
        let shared = aral_tests::room_with_six_seats();
        let r = &mut *shared.lock().unwrap();
        r.world.use_aral_lane().unwrap();
        r.phase(crate::RoomPhase::Running);
        r.world.tick = 30 * TICK_HZ;
        r.world.entities[seat].type_id = self.champion.as_raw();
        r.world.entities[(source - 1) as usize].type_id = if self.game == 0 {
            EntityTemplate::Lance
        } else {
            EntityTemplate::Ardan
        }
        .as_raw();
        r.world.entities.set_position(seat, origin);
        for i in 0..6 {
            if i != seat {
                r.world.entities.set_position(
                    i,
                    Position {
                        x: origin.x + 1.,
                        ..origin
                    },
                );
            }
            let mut spawn = HeroSpawnBody::new(
                r.world.entities[i].type_id.into(),
                0,
                u32::from(wire_id(r.world.entities[i].id)),
                u32::from(r.world.entities[i].team + 1),
                16 + i as u8,
            );
            let p = r.world.entities.position(i);
            spawn.position = [p.x, 0., p.y];
            spawn.hp = r.world.entities.hp(i);
            spawn.max_hp = r.world.entities.max_hp(i);
            r.scene_views[seat].declarations_at(&[spawn.encode()], r.world.tick);
            for known in &mut r.visible {
                known.insert(r.world.entities[i].id);
            }
        }
        let mut rx = aral_tests::connect(r, seat);
        let members: Vec<_> = (0..6).collect();
        let mut witness = r.test_spectator(&members);
        let mut hidden = r.test_spectator(&[seat]);
        let drain = |rx: &mut mpsc::Receiver<Batch>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flatten()
                .collect::<Batch>()
        };
        let take = |rx: &mut mpsc::Receiver<Delivery>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Batch>()
        };
        let push = Event::Combat(CombatEvent::ForcedMove {
            actor,
            source,
            kind: ForcedMoveKind::Knockback,
            origin,
            destination,
            speed: original.speed,
            height: 0.,
            duration_seconds: status.duration(),
            lock: (self.game == 4).then_some(DisplacementLock {
                instance: status.instance,
                stun: None,
            }),
        });
        r.world.entities.set_position(seat, destination);
        if self.ticks > 0 {
            r.replicate(std::slice::from_ref(&push));
            r.tick_observers(std::slice::from_ref(&push));
            for seen in [take(&mut rx), drain(&mut witness)] {
                assert!(
                    seen.iter()
                        .filter_map(Message::forced_move)
                        .any(|m| m.actor == play.actor && m.speed == original.speed)
                );
            }
            drain(&mut hidden);
            r.world.tick += self.ticks;
            let active = r.scene_views[seat].mirror.get(actor).unwrap();
            assert!(!active.dead);
            assert_eq!(active.slide_position(r.world.tick), Some(predicted));
            assert_eq!(
                active.knockback_position(r.world.tick, destination),
                Some(predicted)
            );
        }
        if self.champion == EntityTemplate::Rona {
            let slot = AbilitySlot::B;
            let target = CastTarget::Entity(target);
            let source = actor;
            crate::abilities::publish_before_impacts(
                r,
                &[
                    CombatEvent::CastReleased {
                        source,
                        slot,
                        target,
                        energy_spent: None,
                    }
                    .into(),
                    CombatEvent::Cast {
                        source,
                        slot,
                        target,
                        projectiles: vec![],
                    }
                    .into(),
                    CombatEvent::AbilityOverrideChanged {
                        source,
                        slot,
                        stage: 0,
                        remaining_seconds: 0.,
                    }
                    .into(),
                ],
            );
        } else {
            let mut events = vec![];
            if self.ticks == 0 {
                events.push(push);
            }
            events.push(
                CombatEvent::Attack {
                    source: actor,
                    target,
                    projectile: Some(ProjectileId::Hero(7)),
                }
                .into(),
            );
            // #66622 is the alternate swing in an ongoing attack sequence.
            if self.champion == EntityTemplate::Ringo {
                r.next_attack_parities(&events);
            }
            let parities = r.next_attack_parities(&events);
            let reveals = [AttackReveal {
                actor,
                instance: 200_000,
                release: Some(AttackReleaseEffects {
                    event: events.len() - 1,
                    global: Some(200_001),
                    baron_charge: None,
                }),
            }];
            let plan = contacts::Plan::prepare(r, &events);
            let notes = r.aral_announcements.prepare(&r.world, &events);
            let releases = Releases::prepare(r, &plan, &parities, &reveals);
            let observers = r.prepare_observers(&plan, &releases, &notes).unwrap();
            let mut frames = r.project_replication_frames(
                &plan,
                &Default::default(),
                &[vec![], vec![]],
                &releases,
            );
            r.publish_observer_frame(observers, None);
            crate::replication::npc_projectile::collect_into_frames(
                r,
                &events,
                &parities,
                &mut frames,
            );
            r.flush_seat_frames(frames);
        }
        let releases = |m: &Message| {
            m.is(Opcode::PlayTargetAbility)
                && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|p| p.actor == play.actor)
        };
        let mut ids = None;
        for (viewer, batch) in [("seat", take(&mut rx)), ("observer", drain(&mut witness))] {
            let at = batch
                .iter()
                .position(releases)
                .unwrap_or_else(|| panic!("{} #{}, no attack", viewer, self.play));
            let mut actual = batch[at].clone();
            actual.pad_transport_body();
            assert_eq!(actual, f[&self.play], "{viewer}");
            if self.ticks == 0 {
                let launch = batch
                    .iter()
                    .position(|m| m.forced_move().is_some_and(|b| b.actor == play.actor))
                    .unwrap();
                assert!(
                    launch < at,
                    "{viewer} must deliver the displacement before the attack"
                );
                assert_eq!(point(&batch[launch + 1]), origin);
                assert_eq!(prefix(&batch[launch + 2]), status);
            }
            assert!(
                batch[at + 1].is(Opcode::MoveToCorrection),
                "{viewer} {:?}",
                batch[at + 1].known_opcode()
            );
            assert_eq!(
                point(&batch[at + 1]),
                predicted,
                "{viewer} #{}",
                self.play + 1
            );
            let grants = [2, 3].map(|offset| {
                let live = prefix(&batch[at + offset]);
                let mut native = prefix(&f[&(self.play + offset)]);
                native.instance = live.instance;
                assert_eq!(live, native);
                live.instance
            });
            assert_eq!(*ids.get_or_insert(grants), grants);
            assert!(!batch.iter().any(|m| matches!(m.fields(),
                Ok(Fields::Projectile(ProjectileAction::FireTracked(p))) if p.slots[0] == 16 + seat as u8)));
        }
        let mirror = r.scene_views[seat].mirror.get(actor).unwrap();
        assert_eq!(mirror.slide_position(r.world.tick), Some(predicted));
        assert!(!mirror.pending_release_position);
        if let Some(fire) = self.fire {
            let timestamps: BTreeMap<_, _> =
                include_str!("../../modes/aral/fixtures/basic_launch.tsv")
                    .lines()
                    .filter(|s| !s.starts_with('#'))
                    .filter_map(|s| {
                        let mut columns = s.split_whitespace();
                        let game = columns.next()?.parse::<u8>().ok()?;
                        let index = columns.next()?.parse::<usize>().ok()?;
                        let time = columns.next()?.parse::<f64>().ok()?;
                        (game == self.game).then_some((index, time))
                    })
                    .collect();
            let ticks =
                ((timestamps[&fire] - timestamps[&self.play]) * TICK_HZ as f64).round() as u64;
            assert!(ticks > 0);
            let event = CombatEvent::BasicProjectile {
                source: actor,
                target,
                projectile: ProjectileId::Hero(7),
                release_tick: r.world.tick,
                secondary: None,
            }
            .into();
            r.world.tick += ticks;
            crate::replication::npc_projectile::publish(r, &[event], &[]);
            let mut missile = None;
            for (viewer, batch) in [("seat", take(&mut rx)), ("observer", drain(&mut witness))] {
                let shot = batch
                    .iter()
                    .find_map(|m| match m.fields() {
                        Ok(Fields::Projectile(ProjectileAction::FireTracked(p)))
                            if p.slots[0] == 16 + seat as u8 =>
                        {
                            Some(p)
                        }
                        _ => None,
                    })
                    .expect("missing tracked attack");
                let Ok(Fields::Projectile(ProjectileAction::FireTracked(mut original))) =
                    f[&fire].fields()
                else {
                    panic!("original projectile")
                };
                original.projectile = *missile.get_or_insert(shot.projectile);
                assert_eq!(shot, original, "{viewer} #{fire}");
            }
        }
        let omitted = drain(&mut hidden);
        assert!(!omitted.iter().any(releases));
        assert!(!omitted.iter().any(|m| matches!(
            m.fields(),
            Ok(Fields::Projectile(ProjectileAction::FireTracked(_)))
        )));
        assert!(
            !omitted
                .iter()
                .any(|m| m.is(Opcode::MoveToCorrection) && point(m) == predicted)
        );
    }
}

#[tokio::test]
async fn idris_releases_partway_through_a_wall_push() {
    Case {
        game: 0,
        launch: 26823,
        play: 26861,
        fire: Some(26909),
        ticks: 4,
        champion: EntityTemplate::Idris,
    }
    .check()
}

#[tokio::test]
async fn rona_recasts_just_before_the_end_of_the_punch() {
    Case {
        game: 4,
        launch: 6883,
        play: 6925,
        fire: None,
        ticks: 6,
        champion: EntityTemplate::Rona,
    }
    .check()
}

#[tokio::test]
async fn ringo_shoots_at_the_punch_origin_on_the_launch_tick() {
    Case {
        game: 4,
        launch: 66615,
        play: 66622,
        fire: Some(66636),
        ticks: 0,
        champion: EntityTemplate::Ringo,
    }
    .check()
}

// Reverse order is a synthetic control. The sim has already moved the
// shooter when the host prepares the tick, even for an earlier attack.
#[tokio::test]
async fn a_release_before_a_same_tick_hit_keeps_its_departure() {
    let shared = aral_tests::room_with_six_seats();
    let r = &mut *shared.lock().unwrap();
    r.world.use_aral_lane().unwrap();
    r.phase(crate::RoomPhase::Running);
    r.world.tick = 500;
    let origin = Position { x: 1., y: 2. };
    let destination = Position { x: 5., y: 2. };
    let seat = 0;
    let mut rx = aral_tests::connect(r, seat);
    r.world.entities[seat].type_id = EntityTemplate::Ringo.as_raw();
    r.world.entities[3].type_id = EntityTemplate::Ardan.as_raw();
    for i in 0..6 {
        r.world.entities.set_position(i, origin);
        let e = r.world.entities.view(i);
        let mut spawn = crate::replication::messages::hero_spawn_body(Some(&r.world), e, &[], None);
        spawn.slot = 16 + i as u8;
        r.scene_views[seat].declarations_at(&[spawn.encode()], r.world.tick);
        for known in &mut r.visible {
            known.insert(e.id);
        }
    }
    let mut obs = r.test_spectator(&[0, 3]);
    r.world.entities.set_position(seat, destination);
    let events = [
        CombatEvent::Attack {
            source: 1,
            target: 4,
            projectile: Some(ProjectileId::Hero(7)),
        }
        .into(),
        CombatEvent::ForcedMove {
            actor: 1,
            source: 4,
            kind: ForcedMoveKind::Knockback,
            origin,
            destination,
            speed: 20.,
            height: 0.,
            duration_seconds: 0.2,
            lock: Some(DisplacementLock {
                instance: 5000,
                stun: None,
            }),
        }
        .into(),
    ];
    r.replicate(&events);
    r.tick_observers(&events);
    let played = |m: &Message| actors(m) == Some((1, 4));
    let player: Batch = std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect();
    let spectator: Batch = std::iter::from_fn(|| obs.try_recv().ok())
        .flatten()
        .collect();
    for batch in [player, spectator] {
        let attack = batch.iter().position(played).unwrap();
        let push = batch
            .iter()
            .position(|m| m.forced_move().is_some())
            .unwrap();
        assert!(attack + 1 < push);
        assert_eq!(point(&batch[attack + 1]), origin);
        assert_eq!(point(&batch[push + 1]), origin);
    }
    assert_eq!(
        r.scene_views[seat]
            .mirror
            .get(1)
            .unwrap()
            .slide_position(r.world.tick + 1),
        Some(Position { x: 2., y: 2. })
    );
}

#[tokio::test]
async fn observer_can_use_a_slot_declared_earlier_in_the_same_frame() {
    for first in [true, false] {
        let shared = aral_tests::room_with_six_seats();
        let r = &mut *shared.lock().unwrap();
        r.world.use_aral_lane().unwrap();
        r.phase(crate::RoomPhase::Running);
        r.world.tick = 523;
        r.world.entities[0].type_id = EntityTemplate::Ringo.as_raw();
        let mut obs = r.test_spectator(&[0]);
        let attack = CombatEvent::Attack {
            source: 1,
            target: 4,
            projectile: Some(ProjectileId::Hero(7)),
        }
        .into();
        let spawn = halcyon_sim::LifecycleEvent::Spawn { id: 4 }.into();
        let events = if first {
            [spawn, attack]
        } else {
            [attack, spawn]
        };
        r.tick_observers(&events);
        let out: Batch = std::iter::from_fn(|| obs.try_recv().ok())
            .flatten()
            .collect();
        let declaration = out
            .iter()
            .position(|m| {
                m.is(Opcode::HeroSpawn)
                    && HeroSpawnBody::read_unpadded_or_padded(&m.body)
                        .is_ok_and(|s| s.actor == 1503)
            })
            .expect("new target slot");
        let played = out.iter().position(|m| actors(m) == Some((1, 4)));
        assert_eq!(played.is_some(), first);
        if let Some(i) = played {
            assert!(i > declaration);
            assert!(out[i + 1].is(Opcode::MoveToCorrection));
        }
    }
}
