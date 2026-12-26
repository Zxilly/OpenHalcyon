//! Interrupt real room deliveries at the boundary between play, release and contact.
use super::*;
use crate::transport::micro_trace_tests::{replay_client_until, replay_observer};
use halcyon_protocol::ForcedMoveMode;
use halcyon_sim::{ActiveSimBuff, SimBuffKind, sim_buff_instance};

const MOJO: &str = "aral_baptiste_mojo_flask";
const ARC: &str = "aral_varya_early_arc_wave";

fn reconnect(c: &mut Client) {
    c.disconnect();
    c.connect();
}

fn movement(m: &Message, actor: u32) -> Option<ForcedMove> {
    m.is(Opcode::AutoMoveTo)
        .then(|| ForcedMove::read_body(&m.body).unwrap())
        .filter(|f| f.actor == actor)
}

fn correction(m: &Message, actor: u32, x: f32) {
    assert!(m.is(Opcode::MoveToCorrection));
    let p = PositionBody::read_body(&m.body).unwrap();
    assert_eq!((p.actor, p.x, p.y), (actor, x, 0.));
}

#[tokio::test]
async fn bad_mojo_stays_pending_across_flask_and_launches_at_100_ms() {
    let (mut c, start) = replay_client_until(MOJO, 1, &[]);
    let first = c.history[start].0;
    let batch = records(&c, start);
    let i = batch
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    delta(batch[i - 1], ActorResource::Energy, -50.);
    let cast = PlayPointAbilityBody::read_exact_or_padded(&batch[i].body).unwrap();
    assert_eq!(
        (cast.actor, cast.selector, cast.coordinates),
        (OWNER, 0, [4., f32::from_bits(0xb49569cc), 0.])
    );
    correction(batch[i + 1], OWNER, 0.);
    assert_grant(batch[i + 2], Def::Revealed, OWNER, OWNER, 2.2);
    assert_eq!(c.history.last().unwrap().0, first + 1);
    assert!(!batch.iter().any(|m| m.is(Opcode::FirePointProjectile)));
    let handle = active(&c.model, OWNER, Def::ItemHealingFlask).unwrap();
    let seek = c.keyframe_models().1;
    reconnect(&mut c);
    for model in [&seek, &c.model] {
        assert_eq!(model.actors[&OWNER].barrier, 255.);
        assert_eq!(
            active(model, OWNER, Def::ItemHealingFlask)
                .unwrap()
                .prefix
                .instance,
            handle.prefix.instance
        );
    }
    c.step(&[]);
    let (tick, b) = c.history.last().unwrap();
    assert_eq!(*tick, first + TICK_HZ / 10);
    let shots: Vec<_> = b
        .iter()
        .filter(|m| m.is(Opcode::FirePointProjectile))
        .collect();
    let [m] = shots[..] else {
        panic!("expected one Bad Mojo")
    };
    let Some(ProjectileAction::FirePoint(f)) =
        ProjectileAction::read_body(Opcode::FirePointProjectile, &m.body)
    else {
        panic!()
    };
    assert_eq!(
        (f.operand, f.slots, f.values),
        (6, [16, 16], [4., f32::from_bits(0xb49569cc), 0., 0.])
    );
    assert_eq!(c.model.projectiles[&f.projectile].operand, 6);
}

#[tokio::test]
async fn flask_broadcast_orders_activation_grant_and_barrier_before_mojo() {
    let b = replay_observer(MOJO);
    let i = b.iter().position(|m| m.is(Opcode::ItemActivated)).unwrap();
    let Fields::Live(halcyon_protocol::LiveFields::Item(ItemAction::Activation {
        instance, ..
    })) = b[i].fields().unwrap()
    else {
        panic!()
    };
    assert_eq!(instance, 2000);
    assert!(b[i + 1].is(Opcode::ApplyBuffCompact));
    let handle = assert_grant(&b[i + 1], Def::ItemHealingFlask, OWNER, OWNER, 5.);
    delta(&b[i + 2], ActorResource::Barrier, 255.);
    let launches: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(j, m)| {
            let ProjectileAction::FirePoint(f) =
                ProjectileAction::read_body(m.known_opcode()?, &m.body)?
            else {
                return None;
            };
            (f.operand == 6).then_some(j)
        })
        .collect();
    assert!(matches!(&launches[..],[j] if *j>i+2));
    let mut model = declared_hero();
    model.ingest(&b[i..=i + 2], 1);
    assert_eq!(model.actors[&OWNER].barrier, 255.);
    assert_eq!(model.actors[&OWNER].buffs[&handle].expires, Some(101));
}

#[tokio::test]
async fn mojo_contact_sends_the_soul_back_before_flask_healing() {
    let (c, start) = replay_client(MOJO);
    let b = records(&c, start);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap();
    let h = hit(b[i]).unwrap();
    assert_eq!((h.operand, h.word), (-123.508255, 10));
    let vamp = hit(b[i + 1]).unwrap();
    assert_eq!(
        (vamp.source, vamp.target, vamp.operand, vamp.word),
        (u32::MAX, OWNER, 6.1754127, 5)
    );
    let slow = assert_grant(b[i + 2], Def::BaptisteACc, OWNER, ENEMY, 0.8);
    let sender = assert_grant(b[i + 3], Def::BaptistePerkSoulSender, OWNER, ENEMY, 0.1);
    assert_ne!(slow, sender);
    let Some(ProjectileAction::FireTracked(f)) =
        ProjectileAction::read_body(b[i + 4].known_opcode().unwrap(), &b[i + 4].body)
    else {
        panic!()
    };
    assert_eq!((f.operand, f.slots), (5, [16, 17, 16]));
    let heals: Vec<_> = c.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(|h| h.source == OWNER && h.target == OWNER)
                .map(move |h| (*t, h.operand, h.word))
        })
        .collect();
    let t = c.history[start].0;
    assert_eq!(
        heals,
        [
            (t + 6, 18., 5),
            (t + 12, 18., 5),
            (t + 18, 18., 5),
            (t + 20, 35.64, 5),
            (t + 24, 18., 5)
        ]
    );
}

#[tokio::test]
async fn early_arc_dispatches_both_selectors_and_moves_before_charge_cancels() {
    let (c, start) = replay_client(ARC);
    let b = records(&c, start);
    let i = b.iter().position(|m| movement(m, OWNER).is_some()).unwrap();
    let dash = movement(b[i], OWNER).unwrap();
    assert_eq!(
        (dash.speed.to_bits(), dash.destination, dash.mode),
        (
            0x41b40197,
            [4.5, f32::from_bits(0x3d192e1f), 0.],
            ForcedMoveMode::Dash
        )
    );
    for (offset, selector) in [(6, 5), (3, 6)] {
        assert!(b[i - offset].is(Opcode::PlayPointAbility));
        let p = PlayPointAbilityBody::read_exact_or_padded(&b[i - offset].body).unwrap();
        assert_eq!(
            (p.actor, p.selector, p.coordinates),
            (OWNER, selector, [3., f32::from_bits(0x3d192e1f), 0.])
        );
        correction(b[i - offset + 1], OWNER, 0.);
        assert_grant(b[i - offset + 2], Def::Revealed, OWNER, OWNER, 2.2);
    }
    for (index, def, seconds) in [
        (i + 1, Def::VaryaBChargingFx, 1.1),
        (i + 2, Def::VaryaBMoveAvailable, 3.),
    ] {
        let grant = b[..i]
            .iter()
            .find(|m| application(m).is_some_and(|g| g.definition == def.as_raw()))
            .unwrap();
        let handle = assert_grant(grant, def, OWNER, OWNER, seconds);
        let end = b[index].buff_mutation().unwrap();
        assert_eq!(
            (end.target, end.instance, end.change),
            (OWNER, handle, BuffChange::Cancel)
        );
        assert!(active(&c.model, OWNER, def).is_none());
    }
    assert_grant(b[i + 3], Def::VaryaQuickSpearAvailable, OWNER, OWNER, 2.5);
    assert_grant(b[i + 4], Def::VaryaBControl, OWNER, OWNER, 1.8);
}

#[tokio::test]
async fn early_arc_pays_each_link_and_keeps_two_barrier_handles() {
    let (mut c, start) = replay_client(ARC);
    let b = records(&c, start);
    let hits: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| hit(m).filter(|h| h.source == OWNER).map(|h| (i, h)))
        .collect();
    let [(i, first), (j, second)] = hits[..] else {
        panic!("{hits:?}")
    };
    assert_eq!((first.target, second.target), (2087, 2085));
    let mut handles = BTreeSet::new();
    for (k, h) in hits {
        assert_eq!((h.operand, h.word), (-48.5, 74));
        delta(b[k + 1], ActorResource::Energy, 57.5);
        assert!(handles.insert(assert_grant(b[k + 2], Def::VaryaBBarrier, OWNER, OWNER, 2.)));
        delta(b[k + 3], ActorResource::Barrier, 35.46);
    }
    delta(b[i + 4], ActorResource::Barrier, 35.46);
    assert_eq!(j, i + 6);
    let beams = [(i, first.target), (j, second.target)].map(|(at, victim)| {
        assert!(b[at - 1].is(Opcode::ApplyBuffExtended));
        assert_grant(b[at - 1], Def::VaryaBDamageBeam, OWNER, victim, 0.3)
    });
    assert_ne!(beams[0], beams[1]);
    let (live, seek) = c.keyframe_models();
    let end = c.history[start].0 + 10 + 2 * TICK_HZ;
    reconnect(&mut c);
    for model in [&live, &seek, &c.model] {
        let a = &model.actors[&OWNER];
        assert_eq!(a.barrier, 106.38);
        for id in &handles {
            let g = a.buffs[id];
            assert_eq!(
                (g.prefix.definition, g.prefix.source, g.expires),
                (Def::VaryaBBarrier.as_raw(), OWNER, Some(end))
            );
            assert_eq!(g.prefix.instance, *id);
        }
    }
    for id in handles {
        assert_eq!(
            c.model.actors[&OWNER].buffs[&id].wire_instance,
            live.actors[&OWNER].buffs[&id].wire_instance
        );
    }
}

#[tokio::test]
async fn capped_arc_refunds_only_the_missing_energy_on_first_contact() {
    let (mut c, _) = replay_client_until(ARC, 4, &[]);
    {
        let mut r = c.room.lock().unwrap();
        assert_eq!(r.world.entities.max_energy(0), 1150.);
        r.world.entities.set_energy(0, 1135.);
    }
    reconnect(&mut c);
    assert_eq!(c.model.actors[&OWNER].energy, 1135.);
    c.step(&[]);
    let b = &c.history.last().unwrap().1;
    let changes: Vec<_> = b
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| {
            r.actor == OWNER
                && matches!(r.resource(), ActorResource::Energy | ActorResource::Barrier)
        })
        .map(|r| (r.resource(), r.value, r.set_mode))
        .collect();
    assert_eq!(
        changes,
        [
            (ActorResource::Energy, 15., 0),
            (ActorResource::Barrier, 35.46, 0),
            (ActorResource::Barrier, 70.92, 0)
        ]
    );
    let (live, seek) = c.keyframe_models();
    reconnect(&mut c);
    for model in [&live, &seek, &c.model] {
        let a = &model.actors[&OWNER];
        assert_eq!((a.energy, a.barrier), (1150., 106.38));
    }
}

fn overload(missing: f32) -> (Client, usize) {
    // Buy Heavy Steel (+45 WP) before leaving the shop. Pause two ticks before the basic connects.
    let (mut c, _) = replay_client_until("rise_solo_alpha_overload_refresh", 37, &[505]);
    {
        let mut r = c.room.lock().unwrap();
        assert_eq!(r.world.entities.max_hp(0), 761.);
        r.world.entities.set_hp(0, 761. - missing);
    }
    reconnect(&mut c);
    assert_eq!(c.model.actors[&OWNER].hp, 761. - missing);
    let start = c.history.len();
    c.step(&[]);
    c.step(&[]);
    (c, start)
}

#[tokio::test]
async fn overload_uses_bonus_weapon_before_the_lane_reduction() {
    let (c, start) = overload(50.);
    let b = records(&c, start);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == OWNER))
        .unwrap();
    let strike = hit(b[i - 2]).unwrap();
    assert_eq!(
        (strike.source, strike.operand, strike.word),
        (OWNER, -128., 5)
    );
    assert!(b[i - 1].is(Opcode::ModifyCooldown));
    let cd = ModifyCooldownBody::read_exact_or_padded(&b[i - 1].body).unwrap();
    assert_eq!(
        (cd.owner, cd.key, cd.value, cd.mode),
        (OWNER, 0xb4dc2957, -1., 0)
    );
    let h = hit(b[i]).unwrap();
    // The packet carries the binary32 change in the HP bar.
    let restored = (711_f32 + (7. + 0.03 * 45.) * 0.25) - 711.;
    assert_eq!((h.operand, h.word), (restored, 5));
    delta(b[i + 1], ActorResource::Hp, 4.1400146);
}

#[tokio::test]
async fn overload_rejoins_with_restored_hp_and_renewed_pair() {
    let (mut c, start) = overload(50.);
    let t = c.history[start].0 + 1;
    let (live, seek) = c.keyframe_models();
    reconnect(&mut c);
    for model in [&live, &seek, &c.model] {
        assert_eq!(model.actors[&OWNER].hp, 711_f32 + 2.0875 + 4.1400146);
    }
    for def in [
        Def::AlphaCoreOverloadStacksBuff,
        Def::AlphaCoreOverloadStacksDebuff,
    ] {
        let before = active(&live, OWNER, def).unwrap();
        for model in [&live, &seek, &c.model] {
            let g = active(model, OWNER, def).unwrap();
            assert_eq!(g.expires, Some(t + 8 * TICK_HZ));
            assert_eq!(g.prefix.instance, before.prefix.instance);
        }
        assert_eq!(
            active(&c.model, OWNER, def).unwrap().wire_instance,
            before.wire_instance
        );
    }
}

#[tokio::test]
async fn overload_clips_to_one_missing_hp_without_a_second_credit() {
    let (mut c, start) = overload(1.);
    let b = records(&c, start);
    let heals: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.target == OWNER)
        .map(|h| (h.source, h.operand, h.word))
        .collect();
    assert_eq!(heals, [(OWNER, 1., 5)]);
    assert!(
        !b.iter()
            .filter_map(|m| ResourceChange::read(m))
            .any(|r| r.actor == OWNER && r.resource() == ActorResource::Hp)
    );
    let (live, seek) = c.keyframe_models();
    reconnect(&mut c);
    for m in [&live, &seek, &c.model] {
        assert_eq!(m.actors[&OWNER].hp, 761.);
    }
}

#[tokio::test]
async fn a_fully_shielded_turret_contact_still_publishes_both_ramp_layers() {
    // ff8a37e1 #9572, #9637..9640. Use a Flask to isolate full absorption.
    let mut d = Duel::new(CasualAral, "Lance", 4.);
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.practice_add_levels(d.source, 8).unwrap();
        r.world
            .entities
            .set_position(0, Position { x: 15.06, y: 1.93 });
    }
    reconnect(&mut d.seat);
    let mut observer = {
        let mut room = d.seat.room.lock().unwrap();
        let tower = room
            .world
            .entities
            .iter()
            .position(|e| wire_id(e.id) == 2015)
            .unwrap();
        Spectator::open(&mut room, &[0, 1, 2, 3, 4, 5, tower], true)
    };
    let start = d.seat.history.len();
    d.order(Command::ActivateHealingFlask { instance: 2000 });
    observer.drain(d.tick());
    for _ in 0..15 {
        d.seat.step(&[]);
        observer.drain(d.tick());
    }
    let b = records(&d.seat, start);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == 2015 && h.target == OWNER))
        .unwrap();
    let h = hit(b[i]).unwrap();
    assert_eq!((h.operand, h.word), (-208.68985, 0));
    let amp = assert_grant(b[i + 1], Def::TurretDamageAmp, 2015, 2015, 4.);
    assert_eq!(amp, 2086);
    for (k, index) in [(i + 2, 13), (i + 3, 14)] {
        let a = AttributeChange::read(b[k]).unwrap();
        assert_eq!(
            (a.actor, a.source, a.index, a.layer, a.value, a.set_mode),
            (2015, u32::MAX, index, 1, 0.625, 0)
        );
    }
    let (live, seek) = d.seat.keyframe_models();
    reconnect(&mut d.seat);
    for model in [&live, &seek, &d.seat.model, &observer.model] {
        let a = &model.actors[&OWNER];
        assert_eq!((a.hp, a.barrier), (2609.04, 500. - 208.68985));
        let ramp = active(model, 2015, Def::TurretDamageAmp).unwrap();
        assert_eq!(
            (ramp.prefix.instance, ramp.stacks, ramp.expires),
            (amp, 1, Some(d.tick() + 80))
        );
    }
}

#[tokio::test]
async fn fold_magnus_releases_a_single_reserved_shot_after_rejoin() {
    let mut d = Duel::new(SoloBotsFold, "Magnus", 3.);
    let start = d.seat.history.len();
    d.order(Command::Attack(d.victim));
    let t = d.tick();
    let play = d.seat.model.actors[&OWNER].active_cast.unwrap();
    assert_eq!(
        (play.selector, play.target, play.started_at),
        (8, Some(ENEMY), t)
    );
    for _ in 0..3 {
        d.seat.step(&[]);
    }
    assert!(
        !records(&d.seat, start)
            .iter()
            .any(|m| m.is(Opcode::FireProjectile))
    );
    reconnect(&mut d.seat);
    for _ in 0..7 {
        d.seat.step(&[]);
    }
    let mut shots = vec![];
    let mut hits = vec![];
    for (tick, b) in &d.seat.history[start..] {
        for m in b {
            if let Some(ProjectileAction::FireTracked(f)) = m
                .known_opcode()
                .and_then(|op| ProjectileAction::read_body(op, &m.body))
                && f.slots[0] == 17
            {
                shots.push((tick - t, f.operand, f.slots));
            }
            if let Some(h) = hit(m).filter(|h| h.source == OWNER) {
                hits.push((tick - t, h.target, h.operand, h.word));
            }
        }
    }
    assert_eq!(shots, [(6, 135, [17, 17, 18])]);
    assert_eq!(hits, [(10, ENEMY, -61.53846, 5)]);
    let (live, seek) = d.seat.keyframe_models();
    assert_eq!(live.actors[&ENEMY].hp, seek.actors[&ENEMY].hp);
}

#[tokio::test]
async fn fold_pursuit_anchors_one_walk_step_at_release() {
    use crate::replication::mirror::ClientActorMirror;
    let mut d = Duel::new(SoloBotsFold, "Kestrel", 3.);
    let mut mirror = ClientActorMirror::default();
    let spawn = records(&d.seat, 0)
        .into_iter()
        .find(|m| {
            m.is(Opcode::HeroSpawn) && HeroSpawnBody::read_body(&m.body).unwrap().actor == OWNER
        })
        .unwrap();
    mirror.observe_declaration(spawn, 0, true);
    mirror.observe_sent(&Message::position(OWNER as u16, 0., 0.), d.tick());
    d.order(Command::Attack(d.victim));
    for _ in 0..6 {
        d.seat.step(&[]);
    }
    let shots: Vec<_> = d
        .seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter_map(|m| ProjectileAction::read_body(m.known_opcode()?, &m.body))
        .collect();
    let [ProjectileAction::FireTracked(f)] = shots.as_slice() else {
        panic!("{shots:?}")
    };
    assert_eq!((f.operand, f.slots), (50, [17, 17, 18]));
    // A pursuit waypoint just beyond the first walk step after the release.
    let goal = Position { x: 0.7, y: 0. };
    d.order(Command::MoveTo(goal));
    let tick = d.tick();
    mirror.record_move_issued(d.source, goal, Some(d.victim), 3.6, tick);
    let order = ServerMoveBody {
        selector: 17,
        values: [goal.x, 0., goal.y],
        flag: 0,
    }
    .encode();
    let mut batch = vec![order.clone()];
    {
        let r = d.seat.room.lock().unwrap();
        assert_eq!(
            r.world.entities.walked_position(0, tick),
            Some(Position {
                x: 0.17999999,
                y: 0.
            })
        );
        mirror.anchor_fold_departures(&r.world, &mut batch);
    }
    assert_eq!(batch.len(), 2);
    correction(&batch[1], OWNER, 0.17999999);
    d.seat.model.ingest(&batch, tick);
    assert_eq!(d.seat.model.actors[&OWNER].fixed_at, tick);
    d.seat.step(&[]);
    let mut next = vec![order.clone()];
    mirror.anchor_fold_departures(&d.seat.room.lock().unwrap().world, &mut next);
    assert_eq!(next, [order]);
}

#[tokio::test]
async fn shimmer_detaches_at_the_orbit_center_before_the_resume_dash() {
    let (mut c, start) = replay_client("aral_idris_c_shimmer_strike_orbit");
    let mut model = WireClientModel::default();
    let t = c.history[start].0;
    for (tick, b) in &c.history {
        model.ingest(b, *tick);
        if *tick == t + 4 {
            let a = &model.actors[&OWNER];
            assert_eq!(a.orbit.unwrap().anchor, WireOrbitAnchor::Actor(1502));
            assert!(!a.settled);
        }
        if *tick == t + 16 {
            assert_eq!(
                b.iter().filter(|m| m.is(Opcode::CancelAutoOrbit)).count(),
                1
            );
            let a = &model.actors[&OWNER];
            assert_eq!(a.orbit, None);
            assert_eq!(a.position, [2., f32::from_bits(0x3d192e1f), 0.]);
        }
    }
    let moves: Vec<_> = c.history[start..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter_map(|m| movement(m, OWNER))
                .map(move |f| (tick - t, f.destination[0], f.mode))
        })
        .collect();
    assert_eq!(moves, [(20, 5.5, ForcedMoveMode::Dash)]);
    let (_, seek) = c.keyframe_models();
    reconnect(&mut c);
    for m in [&seek, &c.model] {
        let a = &m.actors[&OWNER];
        assert_eq!((a.orbit, a.position[0]), (None, 5.5));
    }
}

#[tokio::test]
async fn afterburn_stops_at_the_old_walk_before_launch_and_seeks_at_landing() {
    let (mut c, start) = replay_client("aral_dash_glaive_a_afterburn");
    let b = records(&c, start);
    let i = b.iter().position(|m| m.is(Opcode::StopActor)).unwrap();
    delta(b[i - 1], ActorResource::Energy, -110.);
    let stop = StopActorBody::read_exact_or_padded(&b[i].body).unwrap();
    assert_eq!(
        (stop.actor, stop.flag, stop.values),
        (OWNER, 0, [-5.5815, f32::from_bits(0x3d192e1f), 0.])
    );
    assert!(b[i + 1].is(Opcode::PlayPointAbility));
    correction(b[i + 2], OWNER, -5.5815);
    let j = b.iter().position(|m| movement(m, OWNER).is_some()).unwrap();
    assert!(b[j - 1].is(Opcode::FireProjectile));
    let dash = movement(b[j], OWNER).unwrap();
    assert_eq!(
        (dash.mode, dash.speed, dash.destination[0]),
        (ForcedMoveMode::Dash, 30., 2.4185)
    );
    correction(b[j + 1], OWNER, -5.5815);
    let (_, seek) = c.keyframe_models();
    reconnect(&mut c);
    for m in [&seek, &c.model] {
        assert_eq!(m.actors[&OWNER].position, dash.destination);
        assert_eq!(
            active(m, OWNER, Def::GlaiveAfterburnKnockbackWindUp)
                .unwrap()
                .expires,
            Some(c.history[start].0 + 107)
        );
    }
}

#[tokio::test]
async fn banishing_kick_preserves_two_distinct_launch_origins() {
    let (mut c, start) = replay_client("aral_cast_inara_b_banishing_kick");
    let b = records(&c, start);
    let moves: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.forced_move().map(|f| (i, f)))
        .collect();
    let [(i, push), (j, jump)] = moves[..] else {
        panic!("{moves:?}")
    };
    assert_eq!(
        (push.actor, push.mode, push.speed, push.destination[0]),
        (ENEMY, ForcedMoveMode::Knockback, 30., 6.)
    );
    correction(b[i + 1], ENEMY, 1.09);
    assert_eq!(
        (jump.actor, jump.mode, jump.destination[0]),
        (OWNER, ForcedMoveMode::Dash, -4.5)
    );
    correction(b[j + 1], OWNER, 0.);
    let (_, seek) = c.keyframe_models();
    reconnect(&mut c);
    for m in [&seek, &c.model] {
        assert_eq!(m.actors[&OWNER].position, jump.destination);
        assert_eq!(m.actors[&ENEMY].position, push.destination);
    }
}

#[tokio::test]
async fn aral_kick_holds_a_queued_walk_until_the_slide_lands() {
    let (mut c, start) = replay_client_until("aral_cast_inara_b_banishing_kick", 1, &[]);
    let b = records(&c, start);
    let lock = b
        .iter()
        .find(|m| application(m).is_some_and(|g| g.definition == Def::DisplacementLock.as_raw()))
        .unwrap();
    assert_grant(lock, Def::DisplacementLock, OWNER, ENEMY, (6. - 1.09) / 30.);
    let t = c.history[start].0;
    c.step(&[(2, Command::MoveTo(Position { x: 0., y: 0. }))]);
    for (tick, x) in [
        (1, 6.),
        (2, 6.),
        (3, 6.),
        (4, 5.609),
        (5, 5.2185),
        (6, 4.8235),
    ] {
        let r = c.room.lock().unwrap();
        assert_eq!(
            (r.world.tick - t, r.world.entities.position(1)),
            (tick, Position { x, y: 0. })
        );
        drop(r);
        if tick != 6 {
            c.step(&[]);
        }
    }
    let (_, seek) = c.keyframe_models();
    reconnect(&mut c);
    for model in [&seek, &c.model] {
        assert_eq!(model.actors[&ENEMY].position[0], 4.8235);
    }
}

fn status(kind: SimBuffKind, seconds: f32) -> halcyon_sim::Event {
    CombatEvent::BuffApplied {
        projectile: None,
        buff: ActiveSimBuff {
            target: 2,
            source: 2,
            instance: sim_buff_instance(2, kind),
            kind,
            remaining_seconds: seconds,
            stacks: 1,
        },
    }
    .into()
}

#[tokio::test]
async fn witnessed_root_is_retimed_before_the_hide_record() {
    let mut d = opponents("Viola");
    publish(&mut d.seat, vec![status(SimBuffKind::Root, 6.)]);
    let g = active(&d.seat.model, ENEMY, Def::Rooted).unwrap();
    let instance = sim_buff_instance(2, SimBuffKind::Root);
    assert_eq!(
        (g.prefix.instance, g.expires),
        (instance, Some(d.tick() + 120))
    );
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.tick += 50;
        r.replicate(&[CombatEvent::BuffUpdated {
            target: 2,
            instance,
            remaining_seconds: Some(6.),
            stacks: None,
        }
        .into()]);
    }
    hide(&mut d);
    let b = &d.seat.history.last().unwrap().1;
    let i = b
        .iter()
        .position(|m| m.buff_mutation().is_some_and(|u| u.instance == instance))
        .unwrap();
    assert!(b[i].is(Opcode::ModifyBuffDuration));
    assert_eq!(
        b[i].buff_mutation().unwrap().change,
        BuffChange::Duration(5.95)
    );
    let j = b
        .iter()
        .position(|m| {
            m.is(Opcode::ModifyVisibility)
                && ModifyVisibilityBody::read_body(&m.body).unwrap().actor == ENEMY
        })
        .unwrap();
    assert!(i < j);
    let root = active(&d.seat.model, ENEMY, Def::Rooted).unwrap();
    assert_eq!(
        (root.prefix.instance, root.expires),
        (instance, Some(d.tick() + 119))
    );
    // A hidden seek cannot disclose an ordinary root to a fresh viewer.
    assert!(active(&d.seat.keyframe_models().1, ENEMY, Def::Rooted).is_none());
}

#[tokio::test]
async fn viola_cancels_only_the_song_witnessed_before_fog() {
    let mut d = opponents("Viola");
    let kind = SimBuffKind::ViolaDissonanzaReady;
    publish(&mut d.seat, vec![status(kind, -1.)]);
    let g = active(&d.seat.model, ENEMY, Def::ViolaGrantDissonanza).unwrap();
    assert_eq!(
        (g.prefix.source, g.prefix.instance, g.expires),
        (ENEMY, sim_buff_instance(2, kind), None)
    );
    hide(&mut d);
    let start = d.seat.history.len();
    publish(
        &mut d.seat,
        [SimBuffKind::ViolaTempestaReady, kind]
            .map(|k| {
                CombatEvent::BuffRemoved {
                    target: 2,
                    instance: sim_buff_instance(2, k),
                    timed_out: false,
                }
                .into()
            })
            .into(),
    );
    let ends: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(Message::buff_mutation)
        .filter(|m| m.target == ENEMY)
        .map(|m| (m.instance, m.change))
        .collect();
    assert_eq!(ends, [(g.prefix.instance, BuffChange::Cancel)]);
    let (live, seek) = d.seat.keyframe_models();
    reconnect(&mut d.seat);
    for m in [&live, &seek, &d.seat.model] {
        assert!(active(m, ENEMY, Def::ViolaGrantDissonanza).is_none());
    }
}

#[tokio::test]
async fn hidden_bulwark_seeks_only_from_a_witnessed_grant_until_four_seconds() {
    let mut d = opponents("Gwen");
    let t = d.tick();
    let grant = crate::abilities::hero_wire::packets::apply_buff(
        ENEMY,
        OWNER,
        9188,
        Def::LyraBulwarkImmunity,
        4.,
    )
    .unwrap();
    assert_grant(&grant, Def::LyraBulwarkImmunity, OWNER, ENEMY, 4.);
    d.seat.model.ingest(std::slice::from_ref(&grant), t);
    d.seat.history.push((t, vec![grant]));
    hide(&mut d);
    while d.tick() < t + TICK_HZ {
        d.seat.step(&[]);
    }
    let (_, seek) = d.seat.keyframe_models();
    let g = active(&seek, ENEMY, Def::LyraBulwarkImmunity).unwrap();
    assert_eq!(
        (
            g.prefix.source,
            g.prefix.instance,
            g.prefix.duration(),
            g.expires
        ),
        (OWNER, 9188, 3., Some(t + 80))
    );
    let mut r = d.seat.room.lock().unwrap();
    let empty = keyframe::Snapshot::capture(&r, 0, r.world.tick).render_timeline(&[]);
    assert!(
        !empty
            .iter()
            .filter_map(application)
            .any(|g| g.instance == 9188)
    );
    r.world.tick = t + 80;
    drop(r);
    assert!(active(&d.seat.keyframe_models().1, ENEMY, Def::LyraBulwarkImmunity).is_none());
}

#[tokio::test]
async fn fractional_ace_delta_goes_only_to_the_visible_bar() {
    let mut d = opponents("Viola");
    hide(&mut d);
    let start = d.seat.history.len();
    publish(
        &mut d.seat,
        [1, 2]
            .map(|target| {
                CombatEvent::Heal {
                    source: target,
                    target,
                    kind: halcyon_sim::HealKind::Ace,
                    amount: 0.3425293,
                    hp: 100.,
                }
                .into()
            })
            .into(),
    );
    let hp: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(ResourceChange::read)
        .filter(|v| v.resource() == ActorResource::Hp)
        .collect();
    let [change] = hp[..] else { panic!("{hp:?}") };
    assert_eq!(
        (change.actor, change.value.to_bits(), change.set_mode),
        (OWNER, 0.3425293_f32.to_bits(), 0)
    );
    let mut model = declared_hero();
    model.actors.get_mut(&OWNER).unwrap().hp = 90.;
    model.ingest(&[change.message()], 1);
    assert_eq!(model.actors[&OWNER].hp, 90.34253);
}

#[tokio::test]
async fn fan_the_flames_keeps_both_minion_timers_through_the_first_two_pulses() {
    let (c, start) = replay_client("aral_skaarf_pierce_burn");
    let t = c.history[start].0;
    let pulses: Vec<_> = c.history[start..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter_map(hit)
                .filter(|h| h.source == OWNER && h.word == 16)
                .map(move |h| (tick - t, h.target, h.operand))
        })
        .collect();
    assert_eq!(
        pulses,
        [
            (16, 2085, -16.625),
            (16, 2087, -16.625),
            (26, 2085, -16.625),
            (26, 2087, -16.625)
        ]
    );
    let (live, seek) = c.keyframe_models();
    for actor in [2085, 2087] {
        let g = active(&live, actor, Def::SkaarfBurn).unwrap();
        assert_eq!(
            (g.prefix.source, g.prefix.duration(), g.expires),
            (OWNER, 4., Some(t + 86))
        );
        let after = active(&seek, actor, Def::SkaarfBurn).unwrap();
        assert_eq!(
            (after.prefix.instance, after.expires),
            (g.prefix.instance, g.expires)
        );
    }
}

#[tokio::test]
async fn posthumous_goop_refreshes_the_timer_without_restarting_the_pulse() {
    let (mut c, _) = replay_client("aral_skaarf_spawn_interrupt");
    let before = active(&c.model, ENEMY, Def::SkaarfBurn).unwrap();
    let seek = c.keyframe_models().1;
    let restored = active(&seek, ENEMY, Def::SkaarfBurn).unwrap();
    assert_eq!(
        (restored.prefix.instance, restored.expires),
        (before.prefix.instance, before.expires)
    );
    let mut observer = Spectator::open(&mut c.room.lock().unwrap(), &[0, 1, 2, 3, 4, 5], true);
    // Keep the victim visible to the recording team after Skaarf falls.
    c.room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(2, Position { x: 6., y: 0. });
    let death = c.room.lock().unwrap().world.apply_true_damage(1, 100000.);
    publish(&mut c, death);
    let t = c.history.last().unwrap().0;
    observer.drain(t);
    let start = c.history.len();
    for _ in 0..12 {
        c.step(&[]);
        observer.drain(c.history.last().unwrap().0);
    }
    let mut contacts = vec![];
    let mut refresh = vec![];
    for (tick, b) in &c.history[start..] {
        for m in b {
            if let Some(h) = hit(m).filter(|h| h.source == OWNER && h.target == ENEMY) {
                contacts.push((tick - t, h.word, h.operand));
            }
            if application(m).is_some_and(|g| g.definition == Def::SkaarfBurn.as_raw()) {
                refresh.push((tick - t, assert_grant(m, Def::SkaarfBurn, OWNER, ENEMY, 4.)));
            }
        }
    }
    assert_eq!(
        contacts,
        [
            (2, 16, -9.961686),
            (4, 10, -6.130268),
            (8, 10, -6.130268),
            (12, 16, -9.961686),
            (12, 10, -6.130268)
        ]
    );
    assert_eq!(
        (before.prefix.instance, before.expires),
        (30013, Some(t + 76))
    );
    assert_eq!(refresh, [(4, 30017), (8, 30019), (12, 30021)]);
    let seek = c.keyframe_models().1;
    let live = c.model.clone();
    reconnect(&mut c);
    for (client, m) in [
        ("live", &live),
        ("seek", &seek),
        ("observer", &observer.model),
        ("rejoin", &c.model),
    ] {
        assert!(!m.actors[&OWNER].life.is_alive());
        let g = active(m, ENEMY, Def::SkaarfBurn).expect(client);
        assert_eq!(
            (g.prefix.instance, g.expires),
            (30021, Some(t + 12 + 4 * TICK_HZ))
        );
    }
}

#[tokio::test]
async fn overlapping_stun_does_not_move_the_kick_launch_anchor() {
    let (mut c, start) = replay_client_until("aral_cast_inara_b_banishing_kick", 1, &[]);
    let tick = c.history[start].0;
    let b = records(&c, start);
    let i = b.iter().position(|m| movement(m, ENEMY).is_some()).unwrap();
    correction(b[i + 1], ENEMY, 1.09);
    let lock = active(&c.model, ENEMY, Def::DisplacementLock).unwrap();
    assert_eq!(lock.expires, Some(tick + 4));
    let instance = 0x126e;
    publish(
        &mut c,
        vec![
            CombatEvent::BuffApplied {
                projectile: None,
                buff: ActiveSimBuff {
                    source: 1,
                    target: 2,
                    kind: SimBuffKind::Stun,
                    instance,
                    remaining_seconds: 0.5,
                    stacks: 1,
                },
            }
            .into(),
        ],
    );
    let (t, b) = c.history.last().unwrap();
    assert_eq!(*t, tick + 1);

    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.instance == instance))
        .unwrap();
    assert_eq!(
        assert_grant(&b[i], Def::Stunned, OWNER, ENEMY, 0.5),
        instance
    );
    correction(&b[i + 1], ENEMY, 2.5900002);
    let sweep: Vec<_> = b[i + 2..]
        .iter()
        .take_while(|m| m.is(Opcode::CancelAbility))
        .map(|m| {
            let cancel = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
            (
                cancel.actor,
                cancel.reference,
                cancel.cancel_shared,
                cancel.is_item,
            )
        })
        .collect();
    let expected: Vec<_> = (0..=10)
        .map(|slot| (ENEMY, slot, 0, 0))
        .chain([(ENEMY, 2000, 0, 1), (ENEMY, 2001, 0, 1)])
        .collect();
    assert_eq!(sweep, expected);
    let a = &c.model.actors[&ENEMY];
    assert_eq!(a.buffs[&instance].expires, Some(tick + 11));
    assert_eq!(a.buffs[&lock.prefix.instance].expires, Some(tick + 4));
    assert!(!b.iter().any(|m| movement(m, ENEMY).is_some()));
}
