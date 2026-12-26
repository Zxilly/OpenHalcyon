//! Packet groups spanning a partial tick, fresh seek or late spectator opening.
use super::*;
use crate::transport::micro_trace_tests::replay_client_until;
use halcyon_sim::{ActorShieldState, Event, HeroAbilityEvent, ItemEvent};

fn rejoin(c: &mut Client) {
    c.disconnect();
    c.connect();
}

pub(super) fn rise(hero: &str) -> Duel {
    let (rooms, _, room, _, _) =
        confirm_seeded_solo_room(SoloBots.as_str(), None, None, Some(FIRST_SEED));
    {
        let mut r = room.lock().unwrap();
        r.world.select_hero(0, hero, GameData::builtin()).unwrap();
        r.picks[0].name = hero.into();
        r.world.tick = 35 * TICK_HZ;
        for i in 0..10 {
            r.world.entities[i].bot = false;
        }
        let e = &mut r.world.entities;
        e.set_position(0, Position::default());
        e.set_position(5, Position { x: 2., y: 0. });
        e.set_ability_ranks(0, [5, 1, 1]);
    }
    let mut seat = Client::from_room(SoloBots, rooms, room);
    seat.step(&[]);
    Duel {
        seat,
        source: 1,
        victim: 6,
        enemy: 5,
    }
}

fn lyra(pulse_first: bool) -> Client {
    let mut d = rise("Lyra");
    {
        let mut r = d.seat.room.lock().unwrap();

        r.world.entities.set_max_energy(0, 608.);
        r.world.entities.set_energy(0, 608.);
    }
    rejoin(&mut d.seat);
    let mut events = vec![
        Event::Combat(CombatEvent::LyraProjectile {
            source: 1,
            target: 6,
            projectile: halcyon_sim::ProjectileId::Hero(10),
            heavy: Some(halcyon_sim::LyraHeavyRelease {
                energy_before: 608.,
                energy_spent: 17.7,
                cooldown_seconds: 1.,
            }),
        }),
        Event::Item(ItemEvent::FlaskPulse {
            actor: 1,
            energy: 7.5,
            heal: 0.,
            shields: None,
        }),
    ];
    if pulse_first {
        events.reverse();
    }
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_energy(0, 608. - 17.7 + if pulse_first { 0. } else { 7.5 });
    publish(&mut d.seat, events);
    d.seat
}

fn arc(before: f32) -> Client {
    let mut d = rise("Varya");
    let shield = |barrier| ActorShieldState {
        barrier,
        ..Default::default()
    };
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_shield_state(0, shield(before));
    rejoin(&mut d.seat);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_shield_state(0, shield(68.31 * 3.));
    publish(
        &mut d.seat,
        vec![
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target: 6,
                projectile: None,
                effect: halcyon_sim::ImpactEffect::VaryaArc,
                amount: 25.,
                hp: 600.,
                presentation: None,
            }),
            Event::HeroAbility(HeroAbilityEvent::VaryaArcHit {
                source: 1,
                target: 6,
                energy: 0.,
                barrier: 68.31,
                charges: 2,
            }),
        ],
    );
    d.seat
}

fn rally() -> Client {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Ringo", "Baptiste", "Inara", "Gwen", "Lyra", "Lance"],
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 35 * TICK_HZ;
        for i in 0..6 {
            r.world.entities[i].bot = false;
        }
        r.world.entities.set_position(0, Position::default());
        r.world.entities.set_position(2, Position { x: 1., y: 0. });
        r.world.entities.set_ability_ranks(2, [1, 1, 1]);
    }
    let mut c = Client::from_room(CasualAral, rooms, room);
    c.step(&[]);
    c.step(&[
        (
            3,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        ),
        (1, Command::MoveTo(Position { x: 53., y: 0. })),
    ]);
    for _ in 0..100 {
        c.step(&[]);
    }
    c
}
fn barrage(x: f32) -> Duel {
    let mut d = rise("Skye");
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_position(5, Position { x, y: 0. });
    }
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Point(Position { x: 6., y: 0. }),
    });
    for _ in 0..5 {
        d.seat.step(&[]);
    }
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities[0].bot = true;
        assert_eq!(r.world.skye_barrage_remaining_ticks(1), Some(55));
    }
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .command(1, Command::Attack(6))
        .unwrap();
    d.seat.step(&[]);
    for _ in 0..5 {
        d.seat.step(&[]);
    }
    d
}

fn seek_grants(c: &Client, def: Def) -> Vec<(u32, u32, u32, f32)> {
    let frame = {
        let r = c.room.lock().unwrap();
        keyframe::Snapshot::capture(&r, 0, r.world.tick).render_timeline(&c.history)
    };
    frame
        .iter()
        .filter_map(application)
        .filter(|g| g.definition == def.as_raw())
        .map(|g| (g.target, g.source, g.instance, g.duration()))
        .collect()
}

#[tokio::test]
async fn dead_adagio_keeps_only_living_visible_recipients_until_the_deadline() {
    use crate::abilities::hero_wire::packets::apply_buff;
    let mut d = Duel::new(CasualAral, "Adagio", 2.);
    let t = d.tick();
    let def = Def::AdagioArcaneFire;
    let mut batch = vec![];
    for (actor, handle) in [(ENEMY, 901), (1503, 902), (1505, 903)] {
        batch.push(apply_buff(actor, OWNER, handle, def, 7.).unwrap());
    }
    batch.push(Message::actor_death(OWNER, ENEMY));
    batch.push(Message::actor_death(1503, OWNER));
    d.seat.history.push((t, batch));
    {
        let mut r = d.seat.room.lock().unwrap();
        for i in [0, 3] {
            r.world.entities.set_hp(i, 0.);
            r.world.entities.set_respawn(i, 10 * TICK_HZ);
        }
        r.world.entities.set_position(2, Position { x: 1., y: 0. });
        r.world.entities.set_position(5, Position { x: 60., y: 0. });
        r.world.tick += TICK_HZ;
    }
    assert_eq!(seek_grants(&d.seat, def), [(ENEMY, OWNER, 901, 6.)]);
    d.seat.room.lock().unwrap().world.tick = t + 7 * TICK_HZ;
    assert!(seek_grants(&d.seat, def).is_empty());
}

#[tokio::test]
async fn refreshed_goop_pays_only_eight_ticks_on_the_last_interval() {
    // The first flame lands at +10. The last pool renewal at +108
    // leaves eight unpaid ticks after the last full interval.
    let (mut c, start) = replay_client("aral_skaarf_spawn_interrupt");
    let cast = c.history[start].0;
    while c.history.last().unwrap().0 < cast + 187 {
        c.step(&[]);
        let r = c.room.lock().unwrap();
        // The respawned Caine retains platform immunity after preparation until +80.
        match r.world.tick - cast {
            60 => assert_eq!(r.world.aral_platform_remaining_ticks(2), 20),
            70 => assert_eq!(r.world.aral_platform_remaining_ticks(2), 10),
            80 => assert_eq!(r.world.aral_platform_remaining_ticks(2), 0),
            _ => {}
        }
    }
    assert_eq!(
        seek_grants(&c, Def::SkaarfBurn),
        [(ENEMY, OWNER, 30055, 0.049987793)]
    );
    for _ in 0..11 {
        c.step(&[]);
    }
    let mut expected: Vec<_> = (20..=50)
        .step_by(10)
        .chain((80..=180).step_by(10))
        .map(|t| (t, -9.961686_f32))
        .collect();
    expected.push((188, -7.969349));
    assert_eq!(pulses(&c, start, ENEMY), expected);
    assert!(seek_grants(&c, Def::SkaarfBurn).is_empty());
}

fn pulses(c: &Client, start: usize, target: u32) -> Vec<(u64, f32)> {
    c.history[start..]
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(move |h| h.source == OWNER && h.target == target && h.word == 16)
                .map(move |h| {
                    assert_eq!((h.byte, h.flag), (1, 0));
                    (t - c.history[start].0, h.operand)
                })
        })
        .collect()
}

const TOWER: u32 = 2015;

fn ramp(stacks: u8) -> (Duel, u32) {
    let mut d = Duel::new(CasualAral, "Lance", 4.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(0, Position { x: 15.06, y: 1.93 });
    rejoin(&mut d.seat);
    let start = d.seat.history.len();
    for _ in 0..4 * TICK_HZ {
        d.seat.step(&[]);
        let ids: Vec<_> = records(&d.seat, start)
            .into_iter()
            .filter(|m| application(m).is_some_and(|p| p.target == TOWER && p.definition == 193))
            .map(|m| {
                assert!(m.is(Opcode::ApplyBuffCompact));
                assert_grant(m, Def::TurretDamageAmp, TOWER, TOWER, 4.)
            })
            .collect();
        if ids.len() == usize::from(stacks) {
            return (d, ids[0]);
        }
    }
    panic!("missing turret contacts");
}

async fn check_opening(d: &Duel, expected: Option<(u32, u16, f32)>) {
    let (id, tick) = {
        let mut r = d.seat.room.lock().unwrap();
        r.tutorial_paused = true;
        (r.id, r.world.tick)
    };
    let (_socket, history) = d.seat.rooms.attach_test_spectator(id).await;
    let h = history.lock().unwrap();
    let opening = &h.frames[0];
    assert_eq!(opening.tick, tick);
    let b = &opening.batch;
    let spawn = b
        .iter()
        .position(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_padded(&m.body).is_ok_and(|(p, _)| p.actor == TOWER)
        })
        .unwrap();
    let mut model = WireClientModel::default();
    model.ingest(b, tick);
    let grants: Vec<_> = b
        .iter()
        .enumerate()
        .filter(|(_, m)| application(m).is_some_and(|p| p.target == TOWER && p.definition == 193))
        .collect();
    let attrs: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| Some((i, AttributeChange::read(m)?)))
        .filter(|(_, a)| a.actor == TOWER && matches!(a.index, 13 | 14))
        .map(|(i, a)| (i, a.source, a.index, a.layer, a.set_mode, a.value))
        .collect();
    let Some((handle, stacks, seconds)) = expected else {
        assert!(grants.is_empty() && attrs.is_empty());
        assert!(active(&model, TOWER, Def::TurretDamageAmp).is_none());
        return;
    };
    assert_eq!(grants.len(), 1);
    let (i, m) = grants[0];
    assert!(spawn < i && m.is(Opcode::ApplyBuffExtended));
    assert_eq!(
        assert_grant(m, Def::TurretDamageAmp, TOWER, TOWER, seconds),
        handle
    );
    let g = active(&model, TOWER, Def::TurretDamageAmp).unwrap();
    assert_eq!(
        g.extras,
        Some(BuffExtras {
            stacks,
            words: [0; 4]
        })
    );
    assert_eq!(
        (g.prefix.instance, g.stacks, g.expires),
        (
            handle,
            u32::from(stacks),
            Some(tick + (seconds * TICK_HZ as f32) as u64)
        )
    );
    let amount = 0.625 * f32::from(stacks);
    assert_eq!(
        attrs,
        [
            (i + 1, u32::MAX, 13, 1, 0, amount),
            (i + 2, u32::MAX, 14, 1, 0, amount)
        ]
    );
}

#[tokio::test]
async fn late_tcp_ramp_uses_the_original_contact_and_both_damage_layers() {
    let (d, handle) = ramp(1);
    d.seat.room.lock().unwrap().world.tick += TICK_HZ;
    check_opening(&d, Some((handle, 1, 3.))).await;
}
#[tokio::test]
async fn second_tower_hit_extends_the_first_handle_for_late_tcp() {
    let (d, handle) = ramp(2);
    check_opening(&d, Some((handle, 2, 4.))).await;
}
#[tokio::test]
async fn late_tcp_at_the_ramp_deadline_has_no_additive_damage() {
    let (d, _) = ramp(1);
    d.seat.room.lock().unwrap().world.tick += 4 * TICK_HZ;
    check_opening(&d, None).await;
}
#[tokio::test]
async fn destroyed_tower_does_not_replay_an_unexpired_ramp() {
    let (d, _) = ramp(1);
    {
        let mut r = d.seat.room.lock().unwrap();
        let id = r
            .world
            .entities
            .iter()
            .find(|a| wire_id(a.id) as u32 == TOWER)
            .unwrap()
            .id;
        r.world.apply_true_damage(id, 100000.);
        assert_eq!(
            r.world
                .entities
                .hp(r.world.entities.gameplay_index(id).unwrap()),
            0.
        );
    }
    check_opening(&d, None).await;
}

#[tokio::test]
async fn level_seven_resamples_both_live_flames_without_moving_their_deadlines() {
    let (mut c, start) = replay_client("aral_skaarf_pierce_burn");
    let (level, _) = c
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(1, 1)
        .unwrap();
    assert_eq!(level, 7);
    publish(
        &mut c,
        vec![halcyon_sim::ProgressionEvent::Level { id: 1, level }.into()],
    );
    let end = c.history[start].0 + 86;
    for (target, handle) in [(2085, 30001), (2087, 30002)] {
        let g = active(&c.model, target, Def::SkaarfBurn).unwrap();
        assert_eq!(
            (g.prefix.instance, g.prefix.source, g.expires),
            (handle, OWNER, Some(end))
        );
    }
    while c.history.last().unwrap().0 <= end {
        c.step(&[]);
    }
    for target in [2085, 2087] {
        assert_eq!(
            pulses(&c, start, target),
            [
                (16, -16.625),
                (26, -16.625),
                (36, -17.625),
                (46, -17.625),
                (56, -17.625),
                (66, -17.625),
                (76, -17.625),
                (86, -17.625)
            ]
        );
    }
    assert!(seek_grants(&c, Def::SkaarfBurn).is_empty());
}

fn check_lyra(first: bool) {
    let mut c = lyra(first);
    let b: Vec<_> = c
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter(|m| {
            m.is(Opcode::FireProjectile)
                || ResourceChange::read(m)
                    .is_some_and(|a| a.actor == OWNER && a.resource() == ActorResource::Energy)
        })
        .collect();
    assert_eq!(b.len(), 3);
    let offset = usize::from(first);
    delta(b[offset], ActorResource::Energy, -17.7);
    delta(b[if first { 0 } else { 2 }], ActorResource::Energy, 7.5);
    let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = b[offset + 1].fields() else {
        panic!("missing heavy shot")
    };
    assert_eq!(
        (f.projectile, f.operand, f.slots, f.profile_word),
        (2200, 64, [14, 14, 21], 1243461846)
    );
    let expected = if first { 590.3_f32 } else { 597.8 };
    let (live, seek) = c.keyframe_models();
    rejoin(&mut c);
    for model in [&live, &seek, &c.model] {
        assert_eq!(model.actors[&OWNER].energy.to_bits(), expected.to_bits());
    }
}

#[tokio::test]
async fn lyra_heavy_debit_and_missile_precede_the_refill() {
    check_lyra(false);
}
#[tokio::test]
async fn lyra_earlier_pulse_caps_before_the_heavy_payment() {
    check_lyra(true);
}

fn check_arc(before: f32, expected: &[(usize, f32)]) {
    let mut c = arc(before);
    let b = &c.history.last().unwrap().1;
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == 1505))
        .unwrap();
    let h = hit(&b[i]).unwrap();
    assert_eq!((h.operand, h.word, h.byte, h.flag), (-25., 74, 0, 0));
    let mut handles = vec![];
    let mut deltas = vec![];
    for (j, m) in b.iter().enumerate() {
        if application(m).is_some_and(|g| g.definition == 975) {
            assert!(m.is(Opcode::ApplyBuffCompact));
            handles.push((j - i, assert_grant(m, Def::VaryaBBarrier, OWNER, OWNER, 2.)));
        }
        if let Some(change) = ResourceChange::read(m)
            .filter(|a| a.actor == OWNER && a.resource() == ActorResource::Barrier)
        {
            assert_eq!((change.set_mode, change.flags), (0, [1, 0]));
            deltas.push((j - i, change.value));
        }
    }
    assert_eq!(
        handles,
        [(1, 30003), (if before == 0. { 4 } else { 2 }, 30004)]
    );
    assert_eq!(deltas, expected);
    let (live, seek) = c.keyframe_models();
    rejoin(&mut c);
    for model in [&live, &seek, &c.model] {
        assert_eq!(model.actors[&OWNER].barrier, 204.93);
    }
}

#[tokio::test]
async fn arc_net_expiry_keeps_two_grants_and_one_signed_debit() {
    check_arc(410., &[(3, -205.07)]);
}
#[tokio::test]
async fn arc_without_expiry_places_the_extra_share_on_the_opening_grant() {
    check_arc(0., &[(2, 68.31), (3, 68.31), (5, 68.31)]);
}

#[tokio::test]
async fn rise_rank_five_fire_times_both_the_cast_and_the_simulation_grant() {
    let mut d = rise("Adagio");
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::SelfCast,
    });
    let b = &d.seat.history.last().unwrap().1;
    let fires: Vec<_> = b
        .iter()
        .filter(|m| application(m).is_some_and(|g| g.definition == 387))
        .map(|m| {
            assert!(m.is(Opcode::ApplyBuffCompact));
            assert_grant(m, Def::AdagioArcaneFire, OWNER, 1505, 7.)
        })
        .collect();
    assert_eq!(fires, [30000, 4195923]);
    for _ in 0..10 {
        d.seat.step(&[]);
    }
    let b = &d.seat.history.last().unwrap().1;
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == 1505))
        .unwrap();
    let h = hit(&b[i]).unwrap();
    assert_eq!((h.operand, h.word, h.byte, h.flag), (-25., 10, 1, 0));
    delta(&b[i + 1], ActorResource::Energy, 6.25);
}

#[tokio::test]
async fn ringo_boost_retains_the_last_rally_pulse_for_a_long_walk() {
    use crate::replication::mirror::ClientActorMirror;
    let c = rally();
    let start = c.history.len() - 101;
    let t = c.history[start].0;
    let grants: Vec<_> = c.history[start..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter(|m| {
                    application(m).is_some_and(|g| g.target == OWNER && g.definition == 1164)
                })
                .map(move |m| (tick - t, m))
        })
        .collect();
    assert_eq!(grants.len(), 12);
    let r = c.room.lock().unwrap();
    let mut mirror = ClientActorMirror::default();
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Ringo.as_raw().into(), 0, OWNER, 2, 21);
    spawn.hp = 1000.;
    spawn.move_speed = 3.5;
    mirror.observe_declaration(&spawn.encode(), t, true);
    mirror.observe_sent(&Message::position(1500, 0., 0.), t);
    mirror.record_move_issued(1, Position { x: 53., y: 0. }, None, 6., t + 1);
    let mut b = Batch::new();
    mirror.anchor_aral_pursuits(&r.world, &mut b);
    assert!(b.is_empty());
    for (i, (offset, m)) in grants.into_iter().enumerate() {
        assert_eq!(offset, 2 + 4 * i as u64);
        assert_eq!(
            assert_grant(m, Def::InaraCSpeedBoost, 1502, OWNER, 7.),
            30004 + 2 * i as u32
        );
        mirror.observe_sent(m, t + offset);
    }
    mirror.anchor_aral_pursuits(&r.world, &mut b);
    mirror.anchor_aral_pursuits(&r.world, &mut b);
    assert_eq!(b, [Message::position(1500, 30.20051, -1.0901477)]);
}

#[tokio::test]
async fn rise_barrage_keeps_firing_inside_the_chase_margin() {
    let d = barrage(7.1);
    let start = d.seat.history.len() - 12;
    let b = records(&d.seat, start);
    let g = active(&d.seat.model, OWNER, Def::SkyeForwardBarrage).unwrap();
    assert_eq!(
        (g.prefix.instance, g.prefix.duration(), g.expires),
        (30001, 3., Some(d.tick() + 49))
    );
    let hits: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.word, h.operand, h.byte, h.flag))
        .collect();
    assert_eq!(hits, [(1505, 10, -28.333334, 1, 0); 3]);
    assert_eq!(
        d.seat.room.lock().unwrap().world.entities.position(0),
        Position::default()
    );
    assert!(!b.iter().any(|m| m.is(Opcode::StopActor)));
}

#[tokio::test]
async fn rise_barrage_closes_the_larger_gap_before_the_next_contact() {
    let d = barrage(8.);
    let b = records(&d.seat, d.seat.history.len() - 12);
    let stops: Vec<_> = b
        .iter()
        .filter(|m| m.is(Opcode::StopActor))
        .map(|m| StopActorBody::read_exact_or_padded(&m.body).unwrap())
        .map(|s| (s.actor, s.values, s.flag))
        .collect();
    assert_eq!(stops, [(OWNER, [0.37, 0.059995804, 0.], 0)]);
    assert_eq!(
        d.seat.model.actors[&OWNER].position,
        [0.37, 0.059995804, 0.]
    );
}

fn captured(id: &str, ticks: u64) -> (Duel, usize) {
    let (seat, start) = replay_client_until(id, ticks, &[]);
    (
        Duel {
            seat,
            source: 1,
            victim: 2,
            enemy: 1,
        },
        start,
    )
}

#[tokio::test]
async fn moving_feint_repeats_the_same_origin_then_seeks_at_the_dash_endpoint() {
    let (mut d, start) = captured("aral_blackfeather_moving_feint", 8);
    let b = records(&d.seat, start);
    let anchors: Vec<_> = b
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::MoveToCorrection))
        .map(|(i, m)| (i, *m))
        .collect();
    let origin = Message::position(1500, 0.42050004, 4.);
    assert_eq!(anchors, [(3, &origin), (7, &origin)]);
    let dash = b[6].forced_move().unwrap();
    assert_eq!(
        (dash.actor, dash.speed, dash.destination),
        (OWNER, 30., [2.2, 0.0373975, 4.])
    );
    let (live, seek) = d.seat.keyframe_models();
    let obs = d.observer().await;
    rejoin(&mut d.seat);
    let mark = Def::BlackfeatherHeartThrob;
    let handle = active(&live, ENEMY, mark).unwrap().wire_instance;
    for (model, is_seek) in [
        (&live, false),
        (&seek, true),
        (&obs, false),
        (&d.seat.model, false),
    ] {
        let g = active(model, ENEMY, mark).unwrap();
        assert_eq!(
            (g.prefix.source, g.stacks, g.expires),
            (OWNER, 3, Some(154))
        );
        if is_seek {
            assert_eq!(g.prefix.instance, 4194857);
        } else {
            assert_eq!(g.wire_instance, handle);
        }
    }
    for model in [&seek, &obs, &d.seat.model] {
        let a = &model.actors[&OWNER];
        assert_eq!(a.position, dash.destination);
        assert!(!a.dashing);
    }
}

#[tokio::test]
async fn rejoining_before_feint_contact_never_repeats_the_cost_or_dash() {
    let (mut d, _) = captured("aral_blackfeather_moving_feint", 1);
    assert!(d.seat.model.actors[&OWNER].dashing);
    rejoin(&mut d.seat);
    let start = d.seat.history.len();
    for _ in 0..6 {
        d.seat.step(&[]);
    }
    let b = records(&d.seat, start);
    let hits: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.operand.to_bits(), h.word, h.byte, h.flag))
        .collect();
    assert_eq!(hits, [(ENEMY, 0xc3542350, 15, 0, 0)]);
    let amounts: Vec<_> = b
        .iter()
        .filter_map(|m| ResourceChange::read(m))
        .filter(|a| a.actor == OWNER && a.resource() == ActorResource::SecondaryResource)
        .map(|a| (a.value, a.set_mode))
        .collect();
    assert_eq!(amounts, [(10., 0), (1., 0), (1., 0), (1., 0)]);
    assert!(!b.iter().any(|m| m.is(Opcode::AutoMoveTo)));
}

#[tokio::test]
async fn gust_in_flight_rejoins_without_a_second_charge_or_mistral() {
    let (mut d, start) = captured("aral_karas_running_gust_wave", 6);
    let t = d.seat.history[start].0;
    let speed = Def::KarasMistralSpeed;
    let g = active(&d.seat.model, OWNER, speed).unwrap();
    assert_eq!((g.prefix.instance, g.expires), (30001, Some(t + 100)));
    delta(records(&d.seat, start)[0], ActorResource::Energy, -65.);
    rejoin(&mut d.seat);
    let resume = d.seat.history.len();
    for _ in 0..12 {
        d.seat.step(&[]);
    }
    let b = records(&d.seat, resume);
    assert!(!b.iter().any(|m| m.is(Opcode::PlayPointAbility)
        || application(m).is_some_and(|p| p.definition == 1346)
        || ResourceChange::read(m).is_some_and(|a| a.actor == OWNER
            && a.resource() == ActorResource::Energy
            && a.value < 0.)));
    let hits: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.operand, h.word, h.byte, h.flag))
        .collect();
    assert_eq!(hits, [(2085, -194., 10, 1, 0), (2087, -194., 10, 1, 0)]);
    assert_eq!(
        active(&d.seat.model, OWNER, speed).unwrap().expires,
        g.expires
    );
}

#[tokio::test]
async fn rank_three_gust_has_one_launch_after_the_moving_cast() {
    let (mut d, start) = captured("aral_karas_rank_three_wave", 1);
    let b = records(&d.seat, start);
    delta(b[0], ActorResource::Energy, -70.);
    assert!(b[1].is(Opcode::StopActor) && b[2].is(Opcode::PlayPointAbility));
    let cast = PlayPointAbilityBody::read_exact_or_padded(&b[2].body).unwrap();
    assert_eq!((cast.actor, cast.selector), (OWNER, 0));
    assert_eq!(assert_grant(b[4], Def::Revealed, OWNER, OWNER, 2.2), 30000);
    rejoin(&mut d.seat);
    let resume = d.seat.history.len();
    for _ in 0..20 {
        d.seat.step(&[]);
    }
    let b = records(&d.seat, resume);
    let launches: Vec<_> = b
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::Projectile(ProjectileAction::FireDirected(f)) => Some(f.operand),
            _ => None,
        })
        .collect();
    assert_eq!(launches, [226]);
    let hits: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.operand, h.word, h.byte, h.flag))
        .collect();
    assert_eq!(hits, [(2085, -224., 10, 1, 0), (2087, -224., 10, 1, 0)]);
}

#[tokio::test]
async fn fish_food_rejoin_during_delay_stuns_each_minion_before_both_pulses() {
    let (mut d, start) = captured("aral_lorelai_fish_food_wave", 12);
    let t = d.seat.history[start].0;
    let delay = Def::LorelaiFishFoodDelay;
    let g = active(&d.seat.model, 40000, delay).unwrap();
    assert_eq!((g.prefix.instance, g.expires), (30001, Some(t + 16)));
    rejoin(&mut d.seat);
    let resume = d.seat.history.len();
    for _ in 0..14 {
        d.seat.step(&[]);
    }
    let mut stuns = vec![];
    let mut impacts = vec![];
    for (tick, b) in &d.seat.history[resume..] {
        for m in b {
            if let Some(g) = application(m).filter(|g| g.definition == 22) {
                stuns.push((
                    tick - t,
                    g.target,
                    assert_grant(m, Def::Stunned, OWNER, g.target, 0.5),
                ));
            }
            if let Some(h) = hit(m).filter(|h| h.source == OWNER) {
                assert_eq!((h.word, h.byte, h.flag), (458, 1, 0));
                impacts.push((tick - t, h.target, h.operand));
            }
        }
    }
    assert_eq!(stuns, [(16, 2085, 589), (16, 2087, 590)]);
    let mut expected = vec![];
    for (offset, amount) in [(16, -37.5), (16, -9.5), (20, -9.5), (24, -9.5)] {
        for target in [2085, 2087] {
            expected.push((offset, target, amount));
        }
    }
    assert_eq!(impacts, expected);
}

#[tokio::test]
async fn fish_food_rejoins_after_six_damage_pulses_with_the_same_child() {
    let (mut d, start) = captured("aral_lorelai_fish_food_wave", 40);
    let t = d.seat.history[start].0;
    let (live, seek) = d.seat.keyframe_models();
    let obs = d.observer().await;
    rejoin(&mut d.seat);
    let def = Def::LorelaiFishFoodDamagePerSecond;
    let handle = active(&live, 40000, def).unwrap().wire_instance;
    for model in [&live, &obs, &d.seat.model] {
        let a = &model.actors[&40000];
        assert_eq!(a.position, [4., 0.0373975, 0.]);
        let g = active(model, 40000, def).unwrap();
        assert_eq!(
            (g.prefix.source, g.wire_instance, g.expires),
            (OWNER, handle, Some(t + 176))
        );
        assert!(active(model, 40000, Def::LorelaiFishFoodDelay).is_none());
    }
    let g = active(&seek, 40000, def).unwrap();
    // At t + 39 the remaining 137 ticks encode as 6.8515625 s in binary16.
    // The handler rounds that up to 138 ticks on a fresh seek.
    assert_eq!(g.prefix.duration(), 6.8515625);
    assert_eq!(
        (g.prefix.instance, g.prefix.source, g.expires),
        (30003, OWNER, Some(t + 177))
    );
}

async fn takedown(id: &str, offset: u64, deadline: u64, split: bool) {
    use ActorResource::{AssistStreak, Assists, DeathStreak, KillStreak, SpendableGold as Gold};
    let (mut d, start) = captured(id, 24);
    let t = d.seat.history[start].0;
    let mut payments = vec![];
    let mut deaths = vec![];
    for (tick, b) in &d.seat.history[start..] {
        for m in b {
            if m.is(Opcode::ActorDeath) {
                let death = DeathBody::read_body(&m.body).unwrap();
                deaths.push((tick - t, death.victim, death.source));
            }
            if let Some(a) = ResourceChange::read(m).filter(|a| {
                matches!(
                    a.resource(),
                    Gold | DeathStreak | KillStreak | Assists | AssistStreak
                )
            }) {
                assert_eq!((tick - t, a.set_mode), (offset, 0));
                payments.push((a.actor, a.resource(), a.value));
            }
        }
    }
    assert_eq!(deaths, [(offset, ENEMY, OWNER)]);
    let mut expected = vec![
        (ENEMY, DeathStreak, 1.),
        (OWNER, Gold, 380.),
        (OWNER, KillStreak, 1.),
    ];
    let helpers: &[u32] = if split { &[1502, 1504] } else { &[1502] };
    for &actor in helpers {
        expected.extend([
            (actor, Gold, 190. / helpers.len() as f32),
            (actor, Assists, 1.),
            (actor, AssistStreak, 1. / helpers.len() as f32),
        ]);
    }
    assert_eq!(payments, expected);
    let (live, seek) = d.seat.keyframe_models();
    let obs = d.observer().await;
    rejoin(&mut d.seat);
    for (model, state) in [
        (&live, ClientLifeState::Dying),
        (&seek, ClientLifeState::Dying),
        (&obs, ClientLifeState::Dead),
        (&d.seat.model, ClientLifeState::Dead),
    ] {
        let a = &model.actors[&ENEMY];
        assert_eq!(
            (a.life, a.hp, a.respawn_ends_at),
            (state, 0., Some(deadline))
        );
    }
}

#[tokio::test]
async fn first_blood_splits_the_streak_between_both_contributors() {
    takedown("aral_baptiste_first_blood_saw", 4, 550, true).await;
}

#[tokio::test]
async fn caine_pays_the_only_contributor_and_preserves_ylvas_respawn_timer() {
    takedown("aral_caine_first_blood_ylva", 6, 546, false).await;
}

async fn guard_fall(id: &str, source: u32, offset: u64, remaining: u32) {
    let (mut d, start) = captured(id, 24);
    let t = d.seat.history[start].0;
    let mut deaths = vec![];
    let mut gold = vec![];
    for (tick, b) in &d.seat.history[start..] {
        for m in b {
            if m.is(Opcode::ActorDeath) {
                let death = DeathBody::read_body(&m.body).unwrap();
                deaths.push((tick - t, death.victim, death.source));
            }
            if let Some(a) =
                ResourceChange::read(m).filter(|a| a.resource() == ActorResource::SpendableGold)
            {
                gold.push((tick - t, a.actor, a.value, a.set_mode));
            }
        }
    }
    assert_eq!(deaths, [(offset, 2011, source)]);
    assert_eq!(
        gold,
        [1504, 1502, 1500].map(|actor| (offset, actor, 100., 0))
    );
    let obs = d.observer().await;
    assert_eq!(
        active(&obs, 2009, Def::TurretInvulnerable).map(|g| (
            g.prefix.instance,
            g.stacks,
            g.expires
        )),
        (remaining > 0).then_some((2056, remaining, None))
    );
    let seek = d.seat.keyframe_models().1;
    rejoin(&mut d.seat);
    for model in [&obs, &seek, &d.seat.model] {
        assert_eq!(model.actors[&2011].hp, 0.);
        assert!(active(model, 2011, Def::TurretDamageAmp).is_none());
    }
}

#[tokio::test]
async fn first_guard_pays_every_seat_and_leaves_one_crystal_lock() {
    guard_fall("aral_baptiste_crystal_guard", OWNER, 3, 1).await;
}
#[tokio::test]
async fn last_guard_removes_the_crystal_lock_from_the_observer_opening() {
    guard_fall("aral_vox_last_guard", 1504, 7, 0).await;
}
