//! Handler state across interruptions, overlapping contacts and late openings.
use super::*;
use crate::modes::aral;
use crate::replication::{SeatTickFrame, mirror::ClientActorMirror, slots::point_move};
use crate::transport::micro_trace_tests::{replay_client_until, replay_observer};
use halcyon_protocol::{BuffMutation, ForcedMoveMode};

const FEINT: &str = "aral_blackfeather_moving_feint";

fn beam(rank: u8) -> (Duel, usize) {
    let mut d = Duel::new(CasualAral, "Joule", 8.);
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        let tower = e.iter().position(|a| wire_id(a.id) == 2015).unwrap();
        e.set_ability_ranks(0, [1, 1, rank]);
        for (i, x) in [(0, 0.), (tower, 4.), (d.enemy, 8.)] {
            e.set_position(i, Position { x, y: 30. });
            e.set_hp(i, 5000.);
        }
    }
    d.seat.step(&[]);
    let start = d.seat.history.len();
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::Point(Position { x: 12., y: 30. }),
    });
    for _ in 0..46 {
        d.seat.step(&[]);
    }
    (d, start)
}

fn check_hit(h: ImpactBody, target: u32, source: u32, amount: f32, word: u16, school: u8) {
    assert_eq!(
        (
            h.target,
            h.source,
            h.operand.to_bits(),
            h.word,
            h.byte,
            h.flag
        ),
        (target, source, amount.to_bits(), word, school, 0)
    );
}

#[tokio::test]
async fn moving_feint_pays_before_stopping_and_repeats_the_launch_origin() {
    let (c, start) = replay_client_until(FEINT, 1, &[]);
    let b = records(&c, start);
    delta(b[0], ActorResource::SecondaryResource, -50.);
    assert!(b[1].is(Opcode::StopActor));
    let stop = StopActorBody::read_exact_or_padded(&b[1].body).unwrap();
    assert_eq!(
        (stop.actor, stop.values, stop.flag),
        (OWNER, [0.42050004, 0.0373975, 4.], 0)
    );
    assert!(b[2].is(Opcode::PlayTargetAbility));
    let play = PlayTargetAbilityBody::read_exact_or_padded(&b[2].body).unwrap();
    assert_eq!((play.actor, play.target, play.selector), (OWNER, ENEMY, 0));
    assert_eq!(
        *b[3],
        Message::position(OWNER as u16, stop.values[0], stop.values[2])
    );
    let reveal = assert_grant(b[4], Def::Revealed, OWNER, OWNER, 2.2);
    let other = application(b[5]).unwrap();
    assert_eq!(
        (
            other.target,
            other.source,
            other.definition,
            other.duration_bits
        ),
        (OWNER, OWNER, 66, 0x4066)
    );
    assert_ne!(reveal, other.instance);
    assert!(b[6].is(Opcode::AutoMoveTo));
    let dash = b[6].forced_move().unwrap();
    assert_eq!(
        (dash.actor, dash.mode, dash.speed, dash.destination),
        (OWNER, ForcedMoveMode::Dash, 30., [2.2, 0.0373975, 4.])
    );
    assert_eq!(b[7], b[3]);
    assert!(c.model.actors[&OWNER].dashing);
}

#[tokio::test]
async fn feint_enemy_observes_one_focus_return_before_rage_and_vamp() {
    let b = replay_observer(FEINT);
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER))
        .unwrap();
    check_hit(
        hit(&b[i]).unwrap(),
        ENEMY,
        OWNER,
        f32::from_bits(0xc3542350),
        15,
        0,
    );
    delta(&b[i + 1], ActorResource::SecondaryResource, 10.);
    let rage = ResourceChange::read(&b[i + 2]).unwrap();
    assert_eq!(
        (
            rage.actor,
            rage.resource(),
            rage.value.to_bits(),
            rage.set_mode
        ),
        (ENEMY, ActorResource::SecondaryResource, 0x40f37fb9, 0)
    );
    check_hit(
        hit(&b[i + 3]).unwrap(),
        OWNER,
        u32::MAX,
        f32::from_bits(0x41a9b5da),
        5,
        0,
    );
    let payments: Vec<_> = b
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|r| {
            r.actor == OWNER && r.resource() == ActorResource::SecondaryResource && r.value != 1.
        })
        .map(|r| (r.value, r.set_mode))
        .collect();
    assert_eq!(payments, [(-50., 0), (10., 0)]);
}

#[tokio::test]
async fn feint_extended_mark_and_flash_have_independent_clocks() {
    let (c, start) = replay_client_until(FEINT, 2, &[]);
    let b = records(&c, start);
    let mut handles = Vec::new();
    for (def, bits) in [
        (Def::BlackfeatherHeartThrob, 0x4700),
        (Def::BlackfeatherAImpactEffect, 0x2e66),
    ] {
        let g = active(&c.model, ENEMY, def).unwrap();
        let grants: Vec<_> = b
            .iter()
            .filter(|m| application(m).is_some_and(|p| p.instance == g.prefix.instance))
            .collect();
        assert_eq!(grants.len(), 1);
        assert!(grants[0].is(Opcode::ApplyBuffExtended));
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.target,
                g.prefix.duration_bits,
                g.stacks
            ),
            (OWNER, ENEMY, bits, 3)
        );
        assert_eq!(
            g.extras,
            Some(BuffExtras {
                stacks: 3,
                words: [0; 4]
            })
        );
        assert!(!b.iter().any(|m| {
            m.buff_stack()
                .is_some_and(|s| s.instance == g.prefix.instance)
        }));
        handles.push(g.prefix.instance);
    }
    assert_ne!(handles[0], handles[1]);
    let speed = b
        .iter()
        .position(|m| application(m).is_some_and(|p| p.definition == 647))
        .unwrap();
    assert_grant(b[speed], Def::BlackfeatherSpeedBoost, OWNER, OWNER, 3.);
    assert!(b[speed + 1].is(Opcode::ModifyCooldown));
    let cd = ModifyCooldownBody::read_exact_or_padded(&b[speed + 1].body).unwrap();
    assert_eq!(
        (cd.key, cd.mode, cd.value.to_bits()),
        (0xd60c580b, 1, 0x3f290e7e)
    );
}

#[tokio::test]
async fn feint_rejoin_and_tcp_observer_preserve_the_three_stack_handle() {
    let (seat, _) = replay_client_until(FEINT, 7, &[]);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let mark = Def::BlackfeatherHeartThrob;
    let original = active(&d.seat.model, ENEMY, mark).unwrap();
    assert_eq!(original.expires, Some(d.tick() + 135));
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    for model in [&observer, &d.seat.model] {
        let g = active(model, ENEMY, mark).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.duration_bits,
                g.wire_instance,
                g.expires
            ),
            (OWNER, 0x46c0, original.wire_instance, original.expires)
        );
        assert_eq!(
            g.extras,
            Some(BuffExtras {
                stacks: 3,
                words: [0; 4]
            })
        );
        assert_eq!(g.stacks, 3);
        assert!(active(model, ENEMY, Def::BlackfeatherAImpactEffect).is_none());
    }
}

#[tokio::test]
async fn basic_attack_delivers_a_compact_single_heartthrob() {
    let mut d = Duel::new(CasualAral, "Blackfeather", 1.);
    let start = d.seat.history.len();
    d.order(Command::Attack(d.victim));
    let g = d.until(ENEMY, Def::BlackfeatherHeartThrob);
    assert_eq!(
        (g.stacks, g.extras, g.expires),
        (1, None, Some(d.tick() + 140))
    );
    let b = records(&d.seat, start);
    let i = b
        .iter()
        .position(|m| application(m) == Some(g.prefix))
        .unwrap();
    assert!(b[i].is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(b[i], Def::BlackfeatherHeartThrob, OWNER, ENEMY, 7.),
        g.prefix.instance
    );
    let impacts: Vec<_> = b[..i]
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER && h.target == ENEMY && h.byte == 0)
        .map(|h| (h.word, h.flag))
        .collect();
    assert_eq!(impacts, [(5, 0)]);
}

#[tokio::test]
async fn joule_releases_one_paid_beam_with_a_single_facing_effect() {
    let (d, start) = beam(1);
    let frames = &d.seat.history[start..];
    let (tick, cast) = frames
        .iter()
        .find(|(_, b)| b.iter().any(|m| m.is(Opcode::PlayPointAbility)))
        .unwrap();
    let requested = d.seat.history[start - 1].0;
    assert_eq!(*tick, requested + 12);
    let i = cast
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    delta(&cast[i - 1], ActorResource::Energy, -100.);
    let p = PlayPointAbilityBody::read_exact_or_padded(&cast[i].body).unwrap();
    assert_eq!(
        (p.actor, p.selector, p.coordinates),
        (OWNER, 2, [12., 0., 30.])
    );
    let effects: Vec<_> = frames
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(move |m| Some((*t, m.play_pfx_at_location()?)))
        })
        .filter(|(_, fx)| fx.effect_key == 0x3851ef78)
        .collect();
    let [(at, fx)] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(
        (*at, fx.actor, fx.position, fx.unknown_word),
        (tick + 1, OWNER, [0., 0.5, 30.], 0)
    );
    let b = &frames.iter().find(|(t, _)| t == at).unwrap().1;
    let index = b
        .iter()
        .position(|m| m.play_pfx_at_location() == Some(*fx))
        .unwrap();
    assert_grant(&b[index - 1], Def::Revealed, OWNER, OWNER, 2.2);
}

#[tokio::test]
async fn joule_nine_pulses_reduce_only_structure_damage_at_each_rank() {
    // A rank's native 100/150/200 is halved against the tower before
    // applying its 32 shield. Baptiste retains his own 30.911 shield.
    for (rank, raw) in [(1, 100_f32), (2, 150.), (3, 200.)] {
        let (d, start) = beam(rank);
        let frames = &d.seat.history[start..];
        let hits: Vec<_> = frames
            .iter()
            .flat_map(|(t, b)| b.iter().filter_map(move |m| Some((*t, hit(m)?))))
            .filter(|(_, h)| h.source == OWNER)
            .collect();
        assert_eq!(hits.len(), 18, "{rank} {hits:?}");
        let requested = d.seat.history[start - 1].0;
        for (pair, offset) in hits
            .as_chunks::<2>()
            .0
            .iter()
            .zip([0, 3, 6, 10, 13, 16, 20, 23, 26])
        {
            let expected = requested + 13 + offset;
            assert_eq!((pair[0].0, pair[1].0), (expected, expected));
            check_hit(
                pair[0].1,
                ENEMY,
                OWNER,
                (-f64::from(raw) * 100. / (100. + f64::from(30.911_f32))) as f32,
                10,
                1,
            );
            check_hit(pair[1].1, 2015, OWNER, -raw * 50. / 132., 10, 1);
        }
    }
}

#[tokio::test]
async fn koshka_stun_sweeps_the_witnessed_windup_and_items_only_once() {
    let mut d = Duel::new(CasualAral, "Koshka", 1.5);
    d.order(Command::Stop);
    d.seat.step(&[(d.victim, Command::Attack(d.source))]);
    let start = d.seat.history.len();
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::Entity(d.victim),
    });
    let stun = active(&d.seat.model, ENEMY, Def::Stunned).unwrap();
    d.seat.step(&[]);
    let b = records(&d.seat, start);
    let i = b
        .iter()
        .position(|m| application(m) == Some(stun.prefix))
        .unwrap();
    assert_grant(b[i], Def::Stunned, OWNER, ENEMY, 2.2);
    assert_eq!(*b[i + 1], Message::position(ENEMY as u16, 1.5, 0.));
    let cancels: Vec<_> = b
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::CancelAbility))
        .map(|(j, m)| {
            let c = CancelAbilityBody::read_exact_or_padded(&m.body).unwrap();
            (j, c.actor, c.reference, c.cancel_shared, c.is_item)
        })
        .collect();
    let expected: Vec<_> = (0..=12)
        .chain([2000, 2001])
        .enumerate()
        .map(|(k, id)| (i + 2 + k, ENEMY, id, 0, u8::from(id >= 2000)))
        .collect();
    assert_eq!(cancels, expected);
    assert!(d.seat.model.actors[&ENEMY].active_cast.is_none());
}

fn seek_actor(room: &Room, seat: usize, actor: u32) -> [f32; 3] {
    let frame = keyframe::Snapshot::capture(room, seat, room.world.tick).render_timeline(&[]);
    let mut model = WireClientModel::default();
    model.ingest(&frame, room.world.tick);
    model.actors[&actor].position
}

const RAMP: Position = Position {
    x: -81.30279,
    y: 6.088506,
};

#[tokio::test]
async fn aral_seek_distinguishes_the_authored_pad_from_the_shop_ramp() {
    let d = opponents("Ardan");
    let mut r = d.seat.room.lock().unwrap();
    let pad = r.world.aral_hero_pad(1).unwrap();
    let height = point_move::aral_pad_height(0);
    assert!(r.world.in_spawn_stage(0, RAMP));
    let ground = r.world.ground_height(RAMP).unwrap();
    assert_ne!(ground, height);
    for (pos, y) in [(RAMP, ground), (pad, height)] {
        r.world.entities.set_position(0, pos);
        assert_eq!(seek_actor(&r, 0, OWNER), [pos.x, y, pos.y]);
    }
}

#[tokio::test]
async fn hidden_ardan_seek_uses_the_height_of_the_last_public_stop() {
    let mut d = opponents("Ardan");
    hide(&mut d);
    let mut r = d.seat.room.lock().unwrap();
    let ramp = RAMP;
    let ground = r.world.ground_height(ramp).unwrap();
    let stop = point_move::stop(&r.world, 2, ramp);
    let tick = r.world.tick;
    r.scene_views[0].mirror.observe_sent(&stop, tick);
    let pad = r.world.aral_hero_pad(2).unwrap();
    r.world.entities.set_position(1, pad);
    assert!(!r.world.visible_index(0, 1));
    assert_ne!(ground, point_move::aral_pad_height(1));
    assert_eq!(seek_actor(&r, 0, ENEMY), [ramp.x, ground, ramp.y]);
}

fn ardan_slide(r: &mut Room) -> ForcedMove {
    let dash = ForcedMove {
        actor: ENEMY,
        speed: 16.,
        destination: [4., 0.0373975, 0.],
        mode: ForcedMoveMode::Dash,
    };
    let tick = r.world.tick;
    let sent = &mut r.scene_views[1].mirror;
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Ardan.as_raw().into(), 0, ENEMY, 2, 17);
    spawn.hp = 100.;
    sent.observe_declaration(&spawn.encode(), tick, true);
    sent.mark_forced_move(
        2,
        halcyon_sim::ForcedMoveKind::Dash,
        Position::default(),
        Position { x: 4., y: 0. },
        16.,
        0.25,
        tick,
    );
    sent.observe_flush(&[dash.encode_padded()], tick);
    r.world.tick += 1;
    dash
}

#[tokio::test]
async fn ardan_sight_entry_resumes_once_from_the_public_anchor() {
    let mut d = opponents("Ardan");
    let mut r = d.seat.room.lock().unwrap();
    let dash = ardan_slide(&mut r);
    let t = r.world.tick;
    let mut frame = SeatTickFrame::default();
    let anchor = Message::position(ENEMY as u16, 0.8, 0.);
    frame.phase1_declare_aoi.push(anchor.clone());
    r.scene_views[0].mirror.set_visible(2, false, t);
    aral::resume_visible_dashes(&mut r, std::slice::from_mut(&mut frame));
    assert!(frame.phase2_movement.is_empty());
    r.scene_views[0].mirror.set_visible(2, true, t);
    for _ in 0..2 {
        aral::resume_visible_dashes(&mut r, std::slice::from_mut(&mut frame));
    }
    let b = frame.into_combined();
    assert_eq!(b, [anchor, dash.encode_padded()]);
    d.seat.model.ingest(&b, t);
    let a = &d.seat.model.actors[&ENEMY];
    assert!(a.dashing);
    assert_eq!((a.position[0], a.position[2], a.fixed_at), (0.8, 0., t));
}

#[tokio::test]
async fn ardan_does_not_replay_a_hidden_segment_or_a_completed_slide() {
    let mut d = opponents("Ardan");
    let mut r = d.seat.room.lock().unwrap();
    ardan_slide(&mut r);
    let t = r.world.tick;
    r.scene_views[0].mirror.set_visible(2, true, t);
    for (tick, x) in [(t, -1.), (t + 4, 4.)] {
        r.world.tick = tick;
        let mut frame = SeatTickFrame::default();
        let anchor = Message::position(ENEMY as u16, x, 0.);
        frame.phase1_declare_aoi.push(anchor.clone());
        aral::resume_visible_dashes(&mut r, std::slice::from_mut(&mut frame));
        let b = frame.into_combined();
        assert_eq!(b, [anchor]);
        d.seat.model.ingest(&b, tick);
        let a = &d.seat.model.actors[&ENEMY];
        assert_eq!((a.position[0], a.dashing), (x, false));
    }
}

#[tokio::test]
async fn hidden_platform_pulse_appears_only_on_departure_with_its_remaining_clock() {
    use halcyon_sim::{ARAL_PREP_TICKS, ARAL_STAGE_PULSE_TICKS};
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Ardan", "Gwen", "Lyra", "Lance", "Karas", "Ringo"],
    );
    let mut c = Client::from_room(CasualAral, rooms, room);
    let mut r = c.room.lock().unwrap();
    let now = ARAL_PREP_TICKS + ARAL_STAGE_PULSE_TICKS - ARAL_PREP_TICKS % ARAL_STAGE_PULSE_TICKS;
    r.world.tick = now - 1;
    r.world.step();
    let def = Def::SpawnStageMatchStartSpeedBoost;
    let original = active(&c.model, OWNER, def).unwrap();
    let mut seen = vec![];
    for offset in [0, 1, TICK_HZ, TICK_HZ + 1] {
        let tick = now + offset;
        r.world.tick = tick;
        if offset == 0 {
            r.visible[0].remove(&1);
        } else {
            r.visible[0].insert(1);
        }
        if offset == TICK_HZ {
            r.world.entities.set_position(0, Position::default());
        }
        let mut frame = SeatTickFrame::default();
        aral::shop::collect(&mut r, std::slice::from_mut(&mut frame));
        let b = frame.into_combined();
        for m in &b {
            if application(m).is_some_and(|p| p.target == OWNER && p.definition == def.as_raw()) {
                assert!(m.is(Opcode::ApplyBuffExtended));
                seen.push((offset, assert_grant(m, def, OWNER, OWNER, 19.)));
            }
        }
        c.model.ingest(&b, tick);
    }
    let g = active(&c.model, OWNER, def).unwrap();
    let [(TICK_HZ, refreshed)] = seen[..] else {
        panic!("{seen:?}")
    };
    assert_ne!(refreshed, original.prefix.instance);
    assert_eq!(g.prefix.instance, original.prefix.instance);
    assert_eq!(
        (g.expires, g.extras),
        (
            Some(now + 20 * TICK_HZ),
            Some(BuffExtras {
                stacks: 1,
                words: [0; 4]
            })
        )
    );
}

fn slow_slot() -> (ClientActorMirror, WireClientModel, Message) {
    let mut mirror = ClientActorMirror::default();
    let spawn = HeroSpawnBody::new(EntityTemplate::Ardan.as_raw().into(), 0, OWNER, 1, 16).encode();
    mirror.observe_declaration(&spawn, 0, true);
    let pulse = BuffApplication {
        prefix: BuffPrefix {
            source: ENEMY,
            ..BuffPrefix::timed_self(OWNER, 20594, Def::Slow, 0.15)
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    assert_eq!(application(&pulse).unwrap().duration_bits, 0x30cd);
    let mut model = WireClientModel::default();
    model.ingest(&[spawn], 0);
    mirror.observe_sent(&pulse, 1);
    (mirror, model, pulse)
}

fn cancellation(instance: u32) -> Message {
    BuffMutation {
        target: OWNER,
        instance,
        change: BuffChange::Cancel,
        padding: &[0; 6],
    }
    .to_message()
    .unwrap()
}

#[test]
fn fractional_slow_retires_before_its_fourth_tick_replacement() {
    let (mirror, mut model, pulse) = slow_slot();
    model.ingest(std::slice::from_ref(&pulse), 1);
    assert_eq!(model.actors[&OWNER].buffs[&20594].expires, Some(5));
    let mut frame = SeatTickFrame::default();
    frame.phase4_impacts_health.push(pulse.clone());
    for _ in 0..2 {
        mirror.close_replaced_grants(5, &mut frame, &[Def::Slow]);
    }
    let b = frame.into_combined();
    assert_eq!(b, [cancellation(20594), pulse]);
    model.ingest(&b, 5);
    let g = active(&model, OWNER, Def::Slow).unwrap();
    assert_eq!(
        (g.prefix.instance, g.prefix.source, g.expires),
        (20594, ENEMY, Some(9))
    );
}

#[test]
fn sight_opening_does_not_cancel_the_slow_it_just_witnessed() {
    let (mirror, mut model, pulse) = slow_slot();
    let mut frame = SeatTickFrame::default();
    frame.phase1_declare_aoi.push(pulse.clone());
    mirror.close_replaced_grants(1, &mut frame, &[Def::Slow]);
    let b = frame.into_combined();
    assert_eq!(b, [pulse]);
    model.ingest(&b, 1);
    let g = active(&model, OWNER, Def::Slow).unwrap();
    assert_eq!(
        (g.prefix.instance, g.prefix.duration_bits, g.expires),
        (20594, 0x30cd, Some(5))
    );
}

#[tokio::test]
async fn fold_grumpjaw_final_carry_step_precedes_release_and_restores_throttling() {
    let d = Duel::new(SoloBotsFold, "Grumpjaw", 2.);
    let mut mirror = ClientActorMirror::default();
    let mut model = WireClientModel::default();
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Baptiste.as_raw().into(), 0, OWNER, 1, 16);
    spawn.position = [0.; 3];
    mirror.observe_declaration(&spawn.encode(), 0, true);
    model.ingest(&[spawn.encode()], 0);
    let taken = BuffApplication {
        prefix: BuffPrefix {
            source: ENEMY,
            ..BuffPrefix::timed_self(OWNER, 9123, Def::GrumpjawEaten, 3.)
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .unwrap();
    mirror.observe_frame(
        std::slice::from_ref(&taken),
        1,
        0,
        Some(&d.seat.room.lock().unwrap().world),
    );
    model.ingest(&[taken], 1);
    assert_eq!(model.actors[&OWNER].buffs[&9123].expires, Some(61));
    for (tick, x, update) in [
        (59, 0.49, false),
        (60, 0.5, true),
        (61, 1., true),
        (62, 1.75, false),
    ] {
        let mut b = vec![];
        assert_eq!(
            mirror.protective_position_sync(1, Position { x, y: 0. }, || panic!(), tick, &mut b),
            update
        );
        if update {
            assert_eq!(b, [Message::position(OWNER as u16, x, 0.)]);
        } else {
            assert!(b.is_empty());
        }
        if tick == 61 {
            b.push(cancellation(9123));
        }
        mirror.observe_flush(&b, tick);
        model.ingest(&b, tick);
    }
    let victim = &model.actors[&OWNER];
    assert_eq!((victim.position, victim.fixed_at), ([1., 0., 0.], 61));
    assert!(!victim.buffs.contains_key(&9123));
}

fn witnessed_timer(d: &Duel) -> u32 {
    let timer = periodic_instance(Def::GwenPerkTimer, d.source);
    let mut r = d.seat.room.lock().unwrap();
    let tick = r.world.tick;
    let unit = r.scene_views[0].mirror.get_mut(d.source).unwrap();
    unit.visible = false;
    unit.active_buffs.insert(timer, tick + TICK_HZ);
    timer
}

#[tokio::test]
async fn gwen_hidden_muzzle_retires_the_previous_timer_before_rebinding() {
    let mut d = Duel::new(BlitzBotsSolo, "Gwen", 3.);
    let def = Def::GwenPerkTimer;
    let timer = witnessed_timer(&d);
    let at = d.tick() + 1;
    d.seat.model.ingest(&[grant(def, timer, 1.)], at - 1);
    let fresh = grant(def, timer, 1.025);
    let mut frame = SeatTickFrame::default();
    frame.phase3_cast_launch.push(fresh.clone());
    for _ in 0..2 {
        aral::retire_boomstick_timer(
            &mut d.seat.room.lock().unwrap(),
            std::slice::from_mut(&mut frame),
        );
    }
    let b = frame.into_combined();
    assert_eq!(b, [cancellation(timer), fresh]);
    d.seat.model.ingest(&b, at);
    let g = active(&d.seat.model, OWNER, def).unwrap();
    assert_eq!(
        (g.prefix.instance, g.prefix.duration_bits, g.expires),
        (timer, 0x3c1a, Some(at + 21))
    );
}

#[tokio::test]
async fn gwen_ready_retires_only_a_witnessed_timer_without_timeout() {
    let mut d = Duel::new(CasualAral, "Gwen", 3.);
    let timer = witnessed_timer(&d);
    let at = d.tick();
    d.seat
        .model
        .ingest(&[grant(Def::GwenPerkTimer, timer, 1.)], at);
    let ready = grant(Def::GwenPerkReady, 9181, -1.);
    let mut frame = SeatTickFrame::default();
    frame.phase4_impacts_health.push(ready.clone());
    aral::retire_boomstick_timer(
        &mut d.seat.room.lock().unwrap(),
        std::slice::from_mut(&mut frame),
    );
    let b = frame.into_combined();
    assert_eq!(b, [cancellation(timer), ready.clone()]);
    d.seat.model.ingest(&b, at);
    assert!(active(&d.seat.model, OWNER, Def::GwenPerkTimer).is_none());
    assert_eq!(d.seat.model.actors[&OWNER].buffs[&9181].expires, None);
    let mut next = SeatTickFrame::default();
    next.phase1_declare_aoi.push(ready.clone());
    aral::retire_boomstick_timer(
        &mut d.seat.room.lock().unwrap(),
        std::slice::from_mut(&mut next),
    );
    assert_eq!(next.into_combined(), [ready]);
}

#[tokio::test]
async fn caine_reload_speed_follows_three_empty_clip_overrides_and_rejoins() {
    let (mut c, start) = replay_client_until("aral_perk_caine_out_of_ammo", 5, &[]);
    let b = records(&c, start);
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|p| p.definition == 1208))
        .unwrap();
    let reload = c.history[start..]
        .iter()
        .find(|(_, batch)| batch.contains(b[i]))
        .unwrap()
        .0;
    let empty = assert_grant(b[i], Def::CaineOutOfAmmo, OWNER, OWNER, 2.);
    for (j, key) in [8, 9, 10].into_iter().enumerate() {
        let m = b[i + 1 + j];
        assert!(m.is(Opcode::OverrideAbility));
        let a = OverrideAbilityBody::read_exact_or_padded(&m.body).unwrap();
        assert_eq!((a.actor, a.key, a.replacement, a.flag), (OWNER, key, 3, 0));
    }
    let speed = assert_grant(b[i + 4], Def::CaineSpeedBoost, OWNER, OWNER, 2.);
    let control = assert_grant(b[i + 5], Def::CaineAmmoControl, OWNER, OWNER, 2.);
    assert_eq!(BTreeSet::from([empty, speed, control]).len(), 3);
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for model in [&live, &seek, &c.model] {
        let a = &model.actors[&OWNER];
        assert_eq!(
            a.ability_overrides,
            BTreeMap::from([(8, 3), (9, 3), (10, 3)])
        );
        for handle in [empty, speed, control] {
            assert_eq!(
                (a.buffs[&handle].prefix.source, a.buffs[&handle].expires),
                (OWNER, Some(reload + 2 * TICK_HZ))
            );
        }
    }
}

#[tokio::test]
async fn gust_pierces_both_minions_without_refreshing_mistral() {
    let (mut c, start) = replay_client("aral_karas_rank_three_wave");
    let b = records(&c, start);
    let i = b
        .iter()
        .position(|m| application(m).is_some_and(|p| p.definition == 1346))
        .unwrap();
    let speed = assert_grant(b[i], Def::KarasMistralSpeed, OWNER, OWNER, 5.);
    let change = AttributeChange::read(b[i + 1]).unwrap();
    assert_eq!(
        (
            change.actor,
            change.index,
            change.layer,
            change.set_mode,
            change.value.to_bits()
        ),
        (OWNER, 18, 1, 0, 0x3ecccccc)
    );
    let hits: Vec<_> = b
        .iter()
        .filter_map(|m| hit(m))
        .filter(|h| h.source == OWNER)
        .collect();
    assert_eq!(hits.len(), 2);
    for (h, target) in hits.into_iter().zip([2085, 2087]) {
        check_hit(h, target, OWNER, -224., 10, 1);
    }
    let (live, seek) = c.keyframe_models();
    c.disconnect();
    c.connect();
    for model in [&live, &seek, &c.model] {
        let g = active(model, OWNER, Def::KarasMistralSpeed).unwrap();
        assert_eq!(
            (g.prefix.instance, g.expires),
            (speed, Some(c.history[start].0 + 5 * TICK_HZ))
        );
    }
}

#[tokio::test]
async fn fish_food_arms_after_sixteen_ticks_and_opens_both_pulse_trains() {
    let (c, start) = replay_client("aral_lorelai_fish_food_wave");
    let frames = &c.history[start..];
    let tick = frames[0].0;
    let b = records(&c, start);
    let delay = b
        .iter()
        .find(|m| application(m).is_some_and(|g| g.definition == 949))
        .unwrap();
    let child = application(delay).unwrap().target;
    let handle = assert_grant(delay, Def::LorelaiFishFoodDelay, OWNER, child, 0.8);
    let arm = &frames.iter().find(|(t, _)| *t == tick + 16).unwrap().1;
    let i = arm
        .iter()
        .position(|m| application(m).is_some_and(|g| g.definition == 950))
        .unwrap();
    assert_ne!(
        handle,
        assert_grant(
            &arm[i],
            Def::LorelaiFishFoodDamagePerSecond,
            OWNER,
            child,
            8.
        )
    );
    for (index, target) in [2085, 2087].into_iter().enumerate() {
        check_hit(
            hit(&arm[i - 2 + index]).unwrap(),
            target,
            OWNER,
            -37.5,
            458,
            1,
        );
        check_hit(
            hit(&arm[i + 1 + index]).unwrap(),
            target,
            OWNER,
            -9.5,
            458,
            1,
        );
        let times: Vec<_> = frames
            .iter()
            .flat_map(|(t, b)| b.iter().filter_map(move |m| Some((*t, hit(m)?))))
            .filter(|(_, h)| {
                h.source == OWNER
                    && h.target == target
                    && h.operand.to_bits() == (-9.5_f32).to_bits()
            })
            .map(|(t, _)| t - tick)
            .collect();
        assert_eq!(times, [16, 20, 24, 28, 32, 36]);
    }
}

#[tokio::test]
async fn vox_shockwave_uses_the_original_locator_after_reconnect() {
    let (mut c, start) = replay_client_until("aral_vox_wait_for_it", 14, &[]);
    let b = records(&c, start);
    let first = b
        .iter()
        .find(|m| m.is(Opcode::FireDirectedProjectile))
        .unwrap();
    let Fields::Projectile(ProjectileAction::FireDirected(shot)) = first.fields().unwrap() else {
        panic!()
    };
    assert_eq!((shot.operand, shot.slots), (120, [16, 16]));
    let marker = b
        .iter()
        .find(|m| application(m).is_some_and(|g| g.definition == 547))
        .unwrap();
    let Fields::BuffApplication(locator) = marker.fields().unwrap() else {
        panic!()
    };
    assert_eq!(
        locator.extras,
        Some(BuffExtras {
            stacks: 1,
            words: [8_f32.to_bits(), 0, 0, 0]
        })
    );
    let child = locator.prefix.target;
    let cast = c.history[start..]
        .iter()
        .find(|(_, b)| b.iter().any(|m| m.is(Opcode::PlayPointAbility)))
        .unwrap()
        .0;
    // 36d93919 #17796..17916. The second shot uses the locator's slot.
    let launch = &c.history[start..]
        .iter()
        .find(|(tick, _)| *tick == cast + 2)
        .unwrap()
        .1;
    let i = launch.iter().position(|m| m == *first).unwrap();
    assert!(launch[i + 1].is(Opcode::EntitySpawn));
    let (spawn, _) = EntitySpawnBody::read_padded(&launch[i + 1].body).unwrap();
    assert_eq!((spawn.template, spawn.actor, spawn.slot), (343, child, 150));
    assert_eq!(&launch[i + 2], *marker);
    let slot = spawn.slot;
    let original = active(&c.model, child, Def::VoxCWaitForIt).unwrap();
    assert_eq!(original.prefix, locator.prefix);
    assert_eq!(
        (
            original.prefix.source,
            original.prefix.duration_bits,
            original.expires
        ),
        (OWNER, 0xbc00, None)
    );
    assert_eq!(original.extras, locator.extras);
    c.disconnect();
    c.connect();
    assert_eq!(c.model.slots[&slot], child);
    let restored = active(&c.model, child, Def::VoxCWaitForIt).unwrap();
    assert_eq!(restored.prefix, original.prefix);
    assert_eq!(restored.wire_instance, original.wire_instance);
    assert_eq!(restored.extras, original.extras);
    assert_eq!(restored.expires, None);
    let start = c.history.len();
    for _ in 0..TICK_HZ {
        c.step(&[]);
    }
    let mut waves = Vec::new();
    for (tick, batch) in &c.history[start..] {
        for m in batch {
            if let Ok(Fields::Projectile(ProjectileAction::FirePoint(p))) = m.fields()
                && p.operand == 121
            {
                waves.push((*tick - cast, p.values, p.slots));
            }
        }
    }
    assert_eq!(waves, [(20, [8., 1.5, 0., 0.], [16, slot])]);
}

#[tokio::test]
async fn hidden_war_treads_grant_is_private_until_sight_returns() {
    use halcyon_sim::{BasicItem, ItemTarget};
    let (mut d, instance) = opponents_with_setup("Ardan", |world| {
        world.entities.set_gold(1, 5000);
        world
            .purchase(2, BasicItem::WarTreads)
            .unwrap()
            .granted
            .instance
    });
    hide(&mut d);
    let start = d.seat.history.len();
    d.seat.step(&[(
        d.victim,
        Command::ActivateItem {
            instance,
            target: ItemTarget::SelfCast,
        },
    )]);
    let end = d.tick() + 3 * TICK_HZ;
    let speed = Def::ItemWarTreadsSpeed;
    let grants = |m: &&Message| {
        application(m).is_some_and(|g| g.target == ENEMY && g.definition == speed.as_raw())
    };
    for _ in 0..9 {
        d.seat.step(&[]);
    }
    assert!(!records(&d.seat, start).into_iter().any(|m| grants(&m)));
    assert!(active(&d.seat.model, ENEMY, speed).is_none());
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: -18., y: 0. });
    d.seat.step(&[]);
    let grants: Vec<_> = records(&d.seat, start).into_iter().filter(grants).collect();
    assert_eq!(grants.len(), 1);
    let id = assert_grant(grants[0], speed, ENEMY, ENEMY, 2.5);
    let g = active(&d.seat.model, ENEMY, speed).unwrap();
    assert_eq!((g.prefix.instance, g.expires), (id, Some(end)));
}
