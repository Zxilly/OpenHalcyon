use super::*;
use crate::protocol_invariants_tests::confirm_solo_room;
use crate::replication::{
    aral_tests::{connect, room_with_six_seats},
    messages,
};
use crate::transport::{Delivery, recording};
use crate::{Opcode, Room};
use halcyon_protocol::{
    ActorResource, HeroSpawnBody, ImpactBody, ReplayReader, ReplayWriter, ResourceChange,
};
use halcyon_sim::{
    ActorDeltaBatch, CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Event,
    ImpactEffect, ItemEvent, ProjectileId,
};
use tokio::sync::mpsc;

fn state(barrier: f32, fortified_health: f32) -> ActorShieldState {
    ActorShieldState {
        barrier,
        fortified_health,
    }
}

/// The declaration and trailing rows a reconnect sends for hero index 0.
fn hero_opening(room: &Room) -> Batch {
    let hero = room.world.entities.view(0);
    let mut spawn = messages::hero_spawn_body(Some(&room.world), hero, &room.picks, None);
    spawn.slot = room.hero_slot(&room.world.entities[0]).unwrap();
    let mut opening = vec![spawn.encode()];
    messages::append_hero_snapshot(&mut opening, &room.world, hero);
    opening
}

/// `0x03F3` must hold both balances, with no Barrier or Fortified Health
/// `0x041D` after it.
fn assert_shields_only_in_spawn(batch: &Batch, expected: ActorShieldState) {
    let spawns: Vec<_> = batch
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .filter_map(|m| {
            let body = HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap();
            (body.actor == u32::from(messages::wire_id(1))).then_some((m, body))
        })
        .collect();
    let [(message, body)] = &spawns[..] else {
        panic!("expected one hero declaration, got {}", spawns.len());
    };
    assert_eq!(
        (body.barrier, body.max_barrier, body.fortified_health),
        (
            expected.barrier,
            expected.barrier,
            expected.fortified_health
        )
    );
    assert!(recording::is_recordable_message((*message).clone()));
    assert_eq!(shield_rows(batch), []);
}

#[test]
fn original_aral_barrier_and_fortification_are_signed_additions() {
    // ff8a37e1 Varya i=11046,11590. 8033dd36 Reim i=3587.
    let empty = ActorShieldState::default();
    let barrier = state(f32::from_bits(0x449f_602a), 0.);
    let fortified = state(0., f32::from_bits(0x414b_6667));
    let mut out = Vec::new();
    ShieldWrite::Delta.append(&mut out, 5, empty, barrier);
    ShieldWrite::Delta.append(&mut out, 5, barrier, empty);
    ShieldWrite::Delta.append(&mut out, 6, empty, fortified);
    ShieldWrite::Delta.append(&mut out, 6, fortified, fortified);
    let bodies = [
        [0, 0, 5, 0xe0, 0x44, 0x9f, 0x60, 0x2a, 4, 0, 1, 0, 0, 0],
        [0, 0, 5, 0xe0, 0xc4, 0x9f, 0x60, 0x2a, 4, 0, 1, 0, 0, 0],
        [0, 0, 5, 0xe1, 0x41, 0x4b, 0x66, 0x67, 5, 0, 1, 0, 0, 0],
    ];
    assert_eq!(out.len(), bodies.len());
    for (message, body) in out.iter().zip(bodies) {
        assert!(message.is(Opcode::ModifyActorResource));
        assert_eq!(message.body, body);
        assert!(recording::is_recordable_message(message.clone()));
    }
}

/// Both Barrier (res=4) and Fortified Health (res=5) emit signed deltas for
/// gains, decay, and expiry (Vainglory.exe 0x858230/0x858a70, libGameKindred.so
/// 0xc7fa78/0xc7f9ec). Retail 8033dd36 Reim had 0 negative rows only because
/// Talent_Reim_LongWinter (+30s delay) prevented decay before combat hits.
#[test]
fn fortified_health_deltas_report_both_gains_and_decay() {
    let empty = ActorShieldState::default();
    // #3587, #3654 and #44916.
    for (bits, body) in [
        (
            0x414b_6667,
            [0, 0, 5, 0xe1, 0x41, 0x4b, 0x66, 0x67, 5, 0, 1, 0, 0, 0],
        ),
        (
            0x4170_3d71,
            [0, 0, 5, 0xe1, 0x41, 0x70, 0x3d, 0x71, 5, 0, 1, 0, 0, 0],
        ),
        (
            0x3f80_0000,
            [0, 0, 5, 0xe1, 0x3f, 0x80, 0, 0, 5, 0, 1, 0, 0, 0],
        ),
    ] {
        let gain = f32::from_bits(bits);
        let full = state(0., gain);
        let half = state(0., gain * 0.5);
        let mut out = Vec::new();
        ShieldWrite::Delta.append(&mut out, 6, empty, full);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body, body);
        ShieldWrite::Delta.append(&mut out, 6, full, half);
        ShieldWrite::Delta.append(&mut out, 6, half, empty);
        assert_eq!(out.len(), 3);
        for (message, expected_delta) in [
            (&out[1], half.fortified_health - gain),
            (&out[2], -half.fortified_health),
        ] {
            let row = ResourceChange::read(message).unwrap();
            assert_eq!(
                (row.resource(), row.value, row.set_mode, row.flags),
                (ActorResource::FortifiedHealth, expected_delta, 0, [1, 0])
            );
        }
    }

    let both = state(90., 40.);
    let rows = |write: ShieldWrite| {
        let mut out = Vec::new();
        write.append(&mut out, 6, both, empty);
        out.iter()
            .map(|m| {
                let row = ResourceChange::read(m).unwrap();
                (row.resource(), row.value, row.set_mode, row.flags)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        rows(ShieldWrite::Delta),
        [
            (ActorResource::Barrier, -90., 0, [1, 0]),
            (ActorResource::FortifiedHealth, -40., 0, [1, 0]),
        ]
    );
    assert_eq!(
        rows(ShieldWrite::Set),
        [
            (ActorResource::Barrier, 0., 1, [0, 0]),
            (ActorResource::FortifiedHealth, 0., 1, [0, 0]),
        ]
    );
}

#[tokio::test]
async fn casual_aral_keeps_the_fortified_balance_after_decay_or_death() {
    use halcyon_sim::LifecycleEvent;
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let mut spawn = messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        None,
    );
    spawn.slot = room.hero_slot(&room.world.entities[0]).unwrap();
    room.scene_views[0].declarations(&[spawn.encode()]);
    room.visible[0].insert(1);
    let mut rx = connect(&mut room, 0);
    // Decay and expiry emit signed negative deltas; later gains measure from the decayed balance.
    for (current, expected) in [
        (
            state(90., 40.),
            &[
                (ActorResource::Barrier, 90.),
                (ActorResource::FortifiedHealth, 40.),
            ][..],
        ),
        (state(90., 15.), &[(ActorResource::FortifiedHealth, -25.)]),
        (
            state(0., 0.),
            &[
                (ActorResource::Barrier, -90.),
                (ActorResource::FortifiedHealth, -15.),
            ],
        ),
        (state(0., 25.), &[(ActorResource::FortifiedHealth, 25.)]),
    ] {
        replicate(&mut room, current, &[]);
        let rows: Vec<_> = collect(&mut rx)
            .iter()
            .filter_map(ResourceChange::read)
            .map(|row| {
                assert_eq!((row.set_mode, row.flags), (0, [1, 0]));
                (row.resource(), row.value)
            })
            .collect();
        assert_eq!(rows, expected);
        assert_eq!(room.scene_views[0].mirror.get(1).unwrap().shields, current);
    }
    assert_shields_only_in_spawn(&hero_opening(&room), state(0., 25.));

    room.world.entities.set_hp(0, 0.);
    replicate(
        &mut room,
        state(0., 0.),
        &[LifecycleEvent::Death { id: 1, killer: 4 }.into()],
    );
    assert!(
        !collect(&mut rx)
            .iter()
            .filter_map(ResourceChange::read)
            .any(|row| row.resource() == ActorResource::FortifiedHealth)
    );
}

fn damage(source: u32, before: ActorShieldState, after: ActorShieldState, hp_loss: f32) -> Event {
    Event::Combat(CombatEvent::Damage {
        source,
        target: 1,
        projectile: None,
        effect: ImpactEffect::Standard,
        amount: hp_loss,
        hp: 600. - hp_loss,
        presentation: Some(DamagePresentation {
            origin: DamageOrigin::BasicAttack,
            school: DamageSchool::Weapon,
            source_kind: Some(Kind::Hero),
            basic_projectile_release_tick: None,
            critical: false,
            unclamped_hp_damage: hp_loss,
            absorbed: (before.barrier - after.barrier).max(0.)
                + (before.fortified_health - after.fortified_health).max(0.),
            shield_before: before,
            shield_after: after,
        }),
    })
}

fn projectile_hit(mut hit: Event, projectile: ProjectileId, release_tick: u64) -> Event {
    let Event::Combat(CombatEvent::Damage {
        projectile: id,
        presentation: Some(p),
        ..
    }) = &mut hit
    else {
        unreachable!()
    };
    *id = Some(projectile);
    p.basic_projectile_release_tick = Some(release_tick);
    hit
}

fn replicate(room: &mut Room, current: ActorShieldState, events: &[Event]) {
    room.world.tick += 1;
    room.world.entities.set_shield_state(0, current);
    let mut delta = ActorDeltaBatch::default();
    delta.shield_changed.push(1);
    room.replicate_with_camps(events, &delta, &[vec![], vec![]]);
}

fn collect(rx: &mut mpsc::Receiver<Delivery>) -> Batch {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .filter(|m| {
            ResourceChange::read(m).is_some_and(|c| {
                c.actor == 1500
                    && matches!(
                        c.resource(),
                        ActorResource::Barrier | ActorResource::FortifiedHealth
                    )
            }) || m.is(Opcode::HealthImpact)
        })
        .collect()
}

#[tokio::test]
async fn rise_impacts_spend_shields_once_and_only_the_residual_expires() {
    let (_rooms, _, shared, mut rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    let first = state(90., 0.);
    let second = state(80.4, 0.);
    let third = state(70.8, 0.);
    let fourth = state(f32::from_bits(0x4274_ccce), 0.);
    replicate(
        &mut room,
        third,
        &[damage(2, first, second, 0.), damage(2, second, third, 0.)],
    );
    let mut batch = collect(&mut rx);
    assert_eq!(room.scene_views[0].mirror.get(1).unwrap().shields, third);
    // A reconnect starts with absolute balances. Replaying this opening
    // must not cause the next impact to grant that barrier again.
    let opening = hero_opening(&room);
    assert_shields_only_in_spawn(&opening, third);
    room.scene_views[0].declarations(&opening);
    assert_eq!(room.scene_views[0].mirror.get(1).unwrap().shields, third);
    replicate(&mut room, state(0., 0.), &[damage(2, third, fourth, 0.)]);
    batch.extend(collect(&mut rx));
    assert_eq!(batch.len(), 5);
    assert_eq!(ResourceChange::read(&batch[0]).unwrap().value, 90.);
    assert!(batch[1..4].iter().all(|m| m.is(Opcode::HealthImpact)));
    // c65272bb 51.172 s, same 041D body after the local actor ID.
    assert_eq!(
        &batch[4].body[4..],
        &[0xc2, 0x74, 0xcc, 0xce, 4, 0, 1, 0, 0, 0]
    );
    let mut writer = ReplayWriter::new(Vec::new());
    for message in batch {
        assert!(recording::is_recordable_message(message.clone()));
        writer.write_record(1., &message).unwrap();
    }
    let bytes = writer.into_inner();
    let mut replay = ReplayReader::new(bytes.as_slice());
    let mut barrier = 0.;
    while let Some(record) = replay.next_record().unwrap() {
        if let Some(change) = ResourceChange::read(&record.message) {
            assert_eq!((change.set_mode, change.flags), (0, [1, 0]));
            barrier += change.value;
        } else {
            barrier += ImpactBody::read_body(&record.message.body).unwrap().operand;
        }
        assert!(barrier >= 0.);
    }
    assert_eq!(barrier, 0.);
    assert_eq!(
        room.scene_views[0].mirror.get(1).unwrap().shields,
        state(0., 0.)
    );
}

#[tokio::test]
async fn rise_impact_cannot_credit_a_new_barrier_from_a_damage_callback() {
    let (_rooms, _, shared, mut rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    let hit = damage(2, state(0., 0.), state(90., 0.), 18.461538);
    replicate(&mut room, state(90., 0.), &[hit]);
    let batch = collect(&mut rx);
    assert_eq!(batch.len(), 2);
    assert!(batch[0].is(Opcode::HealthImpact));
    let grant = ResourceChange::read(&batch[1]).unwrap();
    assert_eq!((grant.index, grant.set_mode, grant.value), (4, 0, 90.));
    replicate(&mut room, state(90., 0.), &[]);
    assert!(collect(&mut rx).is_empty());

    // A hit may refresh a partially spent barrier. The client deducts the
    // impact from the old balance before applying the new grant.
    for (before, hit, refreshed, expected) in [(90., 120., 156., 156.), (156., 20., 180., 44.)] {
        let event = damage(2, state(before, 0.), state(refreshed, 0.), hit);
        replicate(&mut room, state(refreshed, 0.), &[event]);
        let batch = collect(&mut rx);
        assert_eq!(batch.len(), 2);
        let impact = ImpactBody::read_body(&batch[0].body).unwrap();
        let grant = ResourceChange::read(&batch[1]).unwrap();
        assert_eq!((grant.index, grant.set_mode, grant.value), (4, 0, expected));
        assert_eq!((before + impact.operand).max(0.) + grant.value, refreshed);
    }
}

#[tokio::test]
async fn aral_only_corrects_fortification_for_the_seat_that_missed_the_impact() {
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let mut witness = connect(&mut room, 0);
    let mut late = connect(&mut room, 1);
    let actor = room.world.entities.view(0);
    let mut spawn = messages::hero_spawn_body(Some(&room.world), actor, &room.picks, None);
    spawn.slot = room.hero_slot(&actor).unwrap();
    for seat in [0, 1] {
        room.scene_views[seat].declarations(&[spawn.encode()]);
    }
    room.visible[0].insert(1);
    let grant = state(0., 40.);
    replicate(&mut room, grant, &[]);
    for rx in [&mut witness, &mut late] {
        assert_eq!(ResourceChange::read(&collect(rx)[0]).unwrap().value, 40.);
    }

    let projectile = ProjectileId::Hero(90);
    room.scene_views[0].remember_projectile(projectile, 1);
    room.scene_views[1].remember_projectile(projectile, 0);
    room.world.entities.set_hp(3, 0.);
    // Witness receives pre-hit decay (-5), 0x041E (-10 absorbed), and post-hit
    // decay (-5); the late seat that missed the launch receives a single -20 delta.
    let hit = projectile_hit(
        damage(4, state(0., 35.), state(0., 25.), 10.),
        projectile,
        room.world.tick,
    );
    replicate(&mut room, state(0., 20.), &[hit]);
    let seen = collect(&mut witness);
    assert_eq!(seen.len(), 3);
    let pre = ResourceChange::read(&seen[0]).unwrap();
    assert_eq!(
        (pre.resource(), pre.value, pre.set_mode, pre.flags),
        (ActorResource::FortifiedHealth, -5., 0, [1, 0])
    );
    assert!(seen[1].is(Opcode::HealthImpact));
    let post = ResourceChange::read(&seen[2]).unwrap();
    assert_eq!(
        (post.resource(), post.value, post.set_mode, post.flags),
        (ActorResource::FortifiedHealth, -5., 0, [1, 0])
    );
    let missed = collect(&mut late);
    assert_eq!(missed.len(), 1);
    let row = ResourceChange::read(&missed[0]).unwrap();
    assert_eq!(row.resource(), ActorResource::FortifiedHealth);
    assert_eq!((row.value, row.set_mode, row.flags), (-20., 0, [1, 0]));
    for seat in [0, 1] {
        assert_eq!(
            room.scene_views[seat].mirror.get(1).unwrap().shields,
            state(0., 20.)
        );
    }

    replicate(&mut room, state(0., 23.), &[]);
    for rx in [&mut witness, &mut late] {
        let batch = collect(rx);
        assert_eq!(batch.len(), 1);
        assert_eq!(ResourceChange::read(&batch[0]).unwrap().value, 3.);
    }
    replicate(&mut room, state(0., 0.), &[]);
    for rx in [&mut witness, &mut late] {
        let batch = collect(rx);
        assert_eq!(batch.len(), 1);
        let row = ResourceChange::read(&batch[0]).unwrap();
        assert_eq!(
            (row.resource(), row.value, row.set_mode, row.flags),
            (ActorResource::FortifiedHealth, -23., 0, [1, 0])
        );
    }
}

#[tokio::test]
async fn aral_julias_gift_follows_the_same_private_impact_for_each_connection() {
    use halcyon_sim::{HeroAbilityEvent, TICK_HZ};
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.world.tick = 35 * TICK_HZ;
    room.world.entities[0].type_id = halcyon_data::EntityTemplate::Ardan.as_raw();
    let mut owner = connect(&mut room, 0);
    let mut teammate = connect(&mut room, 1);
    let mut opponent = connect(&mut room, 3);
    for index in [0, 3] {
        let actor = room.world.entities.view(index);
        let mut spawn = messages::hero_spawn_body(Some(&room.world), actor, &room.picks, None);
        spawn.slot = room.hero_slot(&actor).unwrap();
        room.scene_views[0].declarations(&[spawn.encode()]);
        if index == 0 {
            room.scene_views[1].declarations(&[spawn.encode()]);
        }
    }
    room.visible[0].insert(1);
    assert!(!room.world.visible_index(0, 3));
    let pair = |rx: &mut mpsc::Receiver<Delivery>| {
        collect(rx)
            .iter()
            .filter(|m| m.is(Opcode::HealthImpact))
            .map(|m| {
                let hit = ImpactBody::read_body(&m.body).unwrap();
                (hit.target, hit.source, hit.operand)
            })
            .collect::<Vec<_>>()
    };
    let first = state(100., 0.);
    let second = state(60., 0.);
    let gift = || {
        Event::HeroAbility(HeroAbilityEvent::JuliasGift {
            source: 1,
            attacker: 4,
            amount: 3.,
        })
    };
    replicate(&mut room, second, &[damage(4, first, second, 0.), gift()]);
    assert_eq!(pair(&mut owner), [(1500, 1503, -40.), (1500, 1503, 3.)]);
    assert_eq!(
        pair(&mut teammate),
        [(1500, u32::MAX, -40.), (1500, u32::MAX, 3.)]
    );
    assert!(pair(&mut opponent).is_empty());

    // A stale launch on a replaced socket must not authorize either half.
    let projectile = ProjectileId::Hero(90);
    room.scene_views[0].remember_projectile(projectile, 1);
    room.scene_views[1].remember_projectile(projectile, 0);
    room.world.entities.set_hp(3, 0.);
    let third = state(0., 0.);
    let hit = projectile_hit(
        damage(4, second, third, 25.),
        projectile,
        room.world.tick - 5,
    );
    replicate(&mut room, third, &[hit, gift()]);
    assert_eq!(pair(&mut owner), [(1500, 1503, -85.), (1500, 1503, 3.)]);
    assert!(pair(&mut teammate).is_empty());
    assert!(pair(&mut opponent).is_empty());
}

#[tokio::test]
async fn casual_aral_accounts_for_reflex_per_recipient_before_a_private_impact() {
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let mut spawn = messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        None,
    );
    spawn.slot = room.hero_slot(&room.world.entities[0]).unwrap();
    for seat in [0, 1, 3] {
        room.scene_views[seat].declarations(&[spawn.encode()]);
        assert!(room.scene_views[seat].knows(1));
    }
    room.visible[0].insert(1);
    let mut owner = connect(&mut room, 0);
    let mut enemy = connect(&mut room, 3);
    room.publish_aral_items(&[Event::Item(ItemEvent::ReflexActivated {
        actor: 1,
        item: 2000,
        first_effect: 91,
        barrier: 100.,
    })]);
    let mut late = connect(&mut room, 1);
    assert!(room.world.visible_index(0, 0));
    let impact = damage(999, state(100., 20.), state(0., 5.), 15.);
    replicate(&mut room, state(0., 5.), &[impact]);
    for rx in [&mut owner, &mut late] {
        let messages = collect(rx);
        let changes = messages
            .iter()
            .filter_map(ResourceChange::read)
            .map(|c| (c.index, c.set_mode, c.value))
            .collect::<Vec<_>>();
        assert_eq!(changes, [(4, 0, 100.), (5, 0, 20.)]);
        assert!(messages.last().unwrap().is(Opcode::HealthImpact));
        assert_eq!(
            ImpactBody::read_body(&messages.last().unwrap().body)
                .unwrap()
                .operand,
            -130.
        );
    }
    assert!(collect(&mut enemy).is_empty());
    replicate(&mut room, state(0., 7.), &[]);
    for rx in [&mut owner, &mut late] {
        let batch = collect(rx);
        assert_eq!(batch.len(), 1);
        let row = ResourceChange::read(&batch[0]).unwrap();
        assert_eq!((row.index, row.set_mode, row.value), (5, 0, 2.));
    }
    assert!(collect(&mut enemy).is_empty());
    let allied_position = room.world.entities.position(0);
    room.world.entities.set_position(3, allied_position);
    replicate(&mut room, state(10., 7.), &[]);
    let reveal = collect(&mut enemy);
    assert_eq!(
        reveal
            .iter()
            .filter_map(ResourceChange::read)
            .map(|c| (c.index, c.set_mode, c.value))
            .collect::<Vec<_>>(),
        [(4, 0, 10.), (5, 0, 7.)]
    );
    replicate(&mut room, state(8., 0.), &[]);
    let expire = collect(&mut enemy);
    assert_eq!(
        expire
            .iter()
            .filter_map(ResourceChange::read)
            .map(|c| (c.index, c.set_mode, c.value))
            .collect::<Vec<_>>(),
        [(4, 0, -2.), (5, 0, -7.)]
    );
}

fn shield_rows(batch: &Batch) -> Vec<(ActorResource, u8, f32)> {
    batch
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|row| {
            row.actor == u32::from(messages::wire_id(1))
                && matches!(
                    row.resource(),
                    ActorResource::Barrier | ActorResource::FortifiedHealth
                )
        })
        .map(|row| (row.resource(), row.set_mode, row.value))
        .collect()
}

#[tokio::test]
async fn solo_aral_credits_reflex_and_reim_once_before_the_final_delta() {
    let (_rooms, _, shared, mut rx, _) = confirm_solo_room("battle_royale_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    replicate(&mut room, state(0., 0.), &[]);
    collect(&mut rx);
    let events = [
        Event::Item(ItemEvent::ReflexActivated {
            actor: 1,
            item: 2000,
            first_effect: 91,
            barrier: 100.,
        }),
        Event::HeroAbility(halcyon_sim::HeroAbilityEvent::ReimFortified {
            source: 1,
            amount: 25.,
            after: 25.,
        }),
    ];
    room.publish_aral_items(&events);
    assert_eq!(
        shield_rows(&collect(&mut rx)),
        [(ActorResource::Barrier, 0, 100.)]
    );
    replicate(&mut room, state(100., 25.), &events);
    assert_eq!(
        shield_rows(&collect(&mut rx)),
        [(ActorResource::FortifiedHealth, 0, 25.)]
    );
    replicate(&mut room, state(0., 0.), &[]);
    assert_eq!(
        shield_rows(&collect(&mut rx)),
        [
            (ActorResource::Barrier, 0, -100.),
            (ActorResource::FortifiedHealth, 0, -25.),
        ]
    );
}

#[tokio::test]
async fn reflex_observer_receives_one_grant_and_one_expiry_even_on_purchase() {
    for on_purchase in [false, true] {
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        let mut witness = room.test_spectator(&[0]);
        let mut other = room.test_spectator(&[1]);
        let mut events = Vec::new();
        let item = if on_purchase {
            room.world.entities.set_gold(0, 50_000);
            let receipt = room
                .world
                .purchase(1, halcyon_sim::BasicItem::ReflexBlock)
                .unwrap();
            let item = receipt.granted.instance;
            events.push(Event::Item(ItemEvent::Purchase(receipt)));
            item
        } else {
            2000
        };
        events.push(Event::Item(ItemEvent::ReflexActivated {
            actor: 1,
            item,
            first_effect: 91,
            barrier: 100.,
        }));
        room.world.entities.set_shield_state(0, state(100., 0.));
        let pending = room.publish_aral_items(&events);
        room.tick_observers(&events);
        pending.append(&mut room, &mut []);
        room.world.tick += 1;
        room.world.entities.set_shield_state(0, state(0., 0.));
        let expiry = [Event::Item(ItemEvent::ReflexExpired {
            actor: 1,
            effect: 92,
        })];
        room.publish_aral_items(&expiry);
        room.tick_observers(&expiry);
        let drain = |rx: &mut mpsc::Receiver<Batch>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flatten()
                .collect::<Batch>()
        };
        let seen = drain(&mut witness);
        let expected = [
            (ActorResource::Barrier, 0, 100.),
            (ActorResource::Barrier, 0, -100.),
        ];
        assert_eq!(shield_rows(&seen), expected);
        // This connection missed the item stream, so its grant must
        // still be supplied by combat reconciliation.
        assert_eq!(shield_rows(&drain(&mut other)), expected);
        assert!(seen.iter().any(|m| m.is(Opcode::TimeoutBuff)));
    }
}

fn blitz_room() -> crate::host::manager::Shared {
    use halcyon_types::{MatchHost, Reservation};
    use uuid::Uuid;
    let rooms = crate::Rooms::new("127.0.0.1".parse().unwrap(), "127.0.0.1".into(), 1, None);
    let id = Uuid::new_v4();
    rooms
        .reserve(Reservation {
            match_id: id,
            mode: "blitz_pvp_pure".into(),
            players: (0..6).map(|_| Uuid::new_v4()).collect(),
            teams: vec![0, 0, 0, 1, 1, 1],
            difficulty: None,
            talent_levels: vec![],
        })
        .unwrap();
    let shared = rooms.room(id).unwrap();
    {
        let mut room = shared.lock().unwrap();
        room.world.use_blitz().unwrap();
        room.phase(crate::RoomPhase::Running);
        for seat in &mut room.seats {
            seat.locked = true;
        }
    }
    shared
}

fn attach_blitz(room: &mut Room, seat: usize) -> (mpsc::Receiver<Delivery>, Batch) {
    let (tx, rx) = mpsc::channel(64);
    let (_, channel, _, snapshot) = room
        .attach(room.players[seat], tx, tokio::sync::watch::channel(false).0)
        .unwrap();
    assert_eq!(channel, 1);
    (rx, snapshot)
}

#[tokio::test]
async fn reconnect_uses_snapshot_barrier_after_disconnected_ticks() {
    let shared = blitz_room();
    let mut room = shared.lock().unwrap();
    let (_rx, _) = attach_blitz(&mut room, 0);
    replicate(&mut room, state(0., 0.), &[]);
    let generation = room.seats[0].peers[1].as_ref().unwrap().generation;
    room.detach(0, 1, generation);
    replicate(&mut room, state(50., 0.), &[]);
    let (mut rx, snapshot) = attach_blitz(&mut room, 0);
    assert_shields_only_in_spawn(&snapshot, state(50., 0.));
    assert!(room.scene_views[0].knows(1));
    assert_eq!(
        room.scene_views[0].mirror.get(1).unwrap().shields,
        state(50., 0.)
    );
    replicate(&mut room, state(60., 0.), &[]);
    assert_eq!(
        shield_rows(&collect(&mut rx)),
        [(ActorResource::Barrier, 0, 10.)]
    );
}

#[tokio::test]
async fn reconnect_seeds_both_balances_from_the_hero_declaration() {
    let shared = blitz_room();
    let mut room = shared.lock().unwrap();
    let (_rx, _) = attach_blitz(&mut room, 0);
    let generation = room.seats[0].peers[1].as_ref().unwrap().generation;
    room.detach(0, 1, generation);
    let held = state(90., 40.);
    replicate(&mut room, held, &[]);
    let (mut rx, snapshot) = attach_blitz(&mut room, 0);
    assert_shields_only_in_spawn(&snapshot, held);
    assert_eq!(room.scene_views[0].mirror.get(1).unwrap().shields, held);
    // An unchanged balance is not granted a second time.
    replicate(&mut room, held, &[]);
    assert_eq!(shield_rows(&collect(&mut rx)), []);
    replicate(&mut room, state(75., 45.), &[]);
    assert_eq!(
        shield_rows(&collect(&mut rx)),
        [
            (ActorResource::Barrier, 0, -15.),
            (ActorResource::FortifiedHealth, 0, 5.),
        ]
    );
}

#[tokio::test]
async fn partial_declaration_keeps_expired_fortification_at_zero() {
    let shared = blitz_room();
    let mut room = shared.lock().unwrap();
    let (mut existing, _) = attach_blitz(&mut room, 0);
    let (mut late, _) = attach_blitz(&mut room, 1);
    replicate(&mut room, state(0., 40.), &[]);
    assert_eq!(
        shield_rows(&collect(&mut existing)),
        [(ActorResource::FortifiedHealth, 0, 40.)]
    );
    collect(&mut late);
    room.scene_views[1] = Default::default();
    replicate(&mut room, state(0., 0.), &[]);
    assert!(room.scene_views[1].knows(1));
    assert!(shield_rows(&collect(&mut late)).is_empty());
    assert_eq!(
        room.scene_views[1].mirror.get(1).unwrap().shields,
        state(0., 0.)
    );
    assert_eq!(
        shield_rows(&collect(&mut existing)),
        [(ActorResource::FortifiedHealth, 0, -40.)]
    );
}

#[tokio::test]
async fn blitz_and_solo_aral_use_signed_additions() {
    for mode in ["blitz_bots_solo", "battle_royale_bots_solo"] {
        let (_rooms, _, shared, mut rx, _) = confirm_solo_room(mode, None, None);
        let mut room = shared.lock().unwrap();
        let mut step = |value| {
            replicate(&mut room, state(value, value), &[]);
            collect(&mut rx)
                .iter()
                .filter_map(ResourceChange::read)
                .map(|row| (row.resource(), row.value, row.set_mode, row.flags))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            step(90.),
            [
                (ActorResource::Barrier, 90., 0, [1, 0]),
                (ActorResource::FortifiedHealth, 90., 0, [1, 0]),
            ],
            "{mode}"
        );
        for (value, change) in [(50., -40.), (0., -50.)] {
            assert_eq!(
                step(value),
                [
                    (ActorResource::Barrier, change, 0, [1, 0]),
                    (ActorResource::FortifiedHealth, change, 0, [1, 0]),
                ],
                "{mode}"
            );
        }
    }
}

#[tokio::test]
async fn solo_turret_barrier_uses_recorded_additions_and_spends_impacts() {
    const TURRET: u32 = 2009;
    let (_rooms, _, shared, mut rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    let id = TURRET - 1499;
    let index = room.world.entities.gameplay_index(id).unwrap();
    let mut step = |barrier: f32, events: &[Event]| {
        room.world.tick += 1;
        room.world
            .entities
            .set_shield_state(index, state(barrier, 0.));
        let mut delta = ActorDeltaBatch::default();
        delta.shield_changed.push(id);
        room.replicate_with_camps(events, &delta, &[vec![], vec![]]);
        std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| {
                ResourceChange::read(m).is_some_and(|c| c.actor == TURRET)
                    || m.is(Opcode::HealthImpact)
            })
            .collect::<Batch>()
    };
    // The turret enters sight unprotected, as in the recording.
    step(0., &[]);
    // c65272bb: the first +150 on turret 2009, then its -1500 removal.
    let grant = step(150., &[]);
    assert_eq!(grant.len(), 1);
    assert_eq!(
        grant[0].body,
        [0, 0, 7, 0xd9, 0x43, 0x16, 0, 0, 4, 0, 1, 0, 0, 0]
    );
    step(1_500., &[]);
    let mut hit = damage(1, state(1_500., 0.), state(1_400., 0.), 0.);
    if let Event::Combat(CombatEvent::Damage { target, .. }) = &mut hit {
        *target = id;
    }
    let impact = step(1_400., &[hit]);
    assert_eq!(impact.len(), 1);
    assert_eq!(
        ImpactBody::read_body(&impact[0].body).unwrap().operand,
        -100.
    );
    step(1_500., &[]);
    let removal = step(0., &[]);
    assert_eq!(removal.len(), 1);
    assert_eq!(
        removal[0].body,
        [0, 0, 7, 0xd9, 0xc4, 0xbb, 0x80, 0, 4, 0, 1, 0, 0, 0]
    );
    assert!(recording::is_recordable_message(removal[0].clone()));
}

#[tokio::test]
async fn sight_entry_restores_fortification_spent_by_a_hidden_hit() {
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let mut rx = connect(&mut room, 3);
    let actor = room.world.entities.view(0);
    let mut spawn = messages::hero_spawn_body(Some(&room.world), actor, &room.picks, None);
    spawn.slot = room.hero_slot(&actor).unwrap();
    room.scene_views[3].declarations(&[spawn.encode()]);
    let seen = room.world.entities.position(3);
    let hidden = room.world.entities.position(0);
    room.world.entities.set_position(0, seen);
    let before = state(12., 40.);
    let after = state(0., 25.);
    replicate(&mut room, before, &[]);
    assert!(room.visible[1].contains(&1));
    collect(&mut rx);
    room.world.entities.set_position(0, hidden);
    replicate(&mut room, after, &[damage(2, before, after, 15.)]);
    assert!(!room.visible[1].contains(&1));
    assert!(collect(&mut rx).is_empty());
    room.world.entities.set_position(0, seen);
    replicate(&mut room, after, &[]);
    let rows: Vec<_> = collect(&mut rx)
        .iter()
        .filter_map(ResourceChange::read)
        .map(|row| (row.resource(), row.value, row.set_mode))
        .collect();
    assert_eq!(
        rows,
        [
            (ActorResource::Barrier, -12., 0),
            (ActorResource::FortifiedHealth, -15., 0),
        ]
    );
    assert_eq!(room.scene_views[3].mirror.get(1).unwrap().shields, after);
    replicate(&mut room, after, &[]);
    assert!(collect(&mut rx).is_empty());
}

#[tokio::test]
async fn entering_sight_uses_signed_delta_for_barrier() {
    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    let mut spawn = messages::hero_spawn_body(
        Some(&room.world),
        room.world.entities.view(0),
        &room.picks,
        None,
    );
    spawn.slot = room.hero_slot(&room.world.entities[0]).unwrap();
    room.scene_views[0].declarations(&[spawn.encode()]);
    room.visible[0].insert(1);
    let mut rx = connect(&mut room, 0);
    replicate(&mut room, state(90., 0.), &[]);
    collect(&mut rx);
    // b98d3255 at 370.55s: the barrier ran out while the hero was in fog.
    for (current, expected) in [
        (state(0., 0.), Some(-90.)),
        (state(0., 0.), None),
        (state(60., 0.), Some(60.)),
    ] {
        room.visible[0].remove(&1);
        replicate(&mut room, current, &[]);
        assert!(room.visible[0].contains(&1));
        let rows: Vec<_> = collect(&mut rx)
            .iter()
            .filter_map(ResourceChange::read)
            .map(|row| (row.resource(), row.value, row.set_mode, row.flags))
            .collect();
        let expected: Vec<_> = expected
            .map(|value| (ActorResource::Barrier, value, 0, [1, 0]))
            .into_iter()
            .collect();
        assert_eq!(rows, expected);
        assert_eq!(room.scene_views[0].mirror.get(1).unwrap().shields, current);
    }
    assert_shields_only_in_spawn(&hero_opening(&room), state(60., 0.));
}

#[tokio::test]
async fn rise_tony_barrier_break_and_same_hit_reproc_emits_full_impact_then_new_barrier() {
    use crate::protocol_invariants_tests::confirm_solo_roster;
    use halcyon_types::BotDifficulty;
    const ROSTER: [&str; 10] = [
        "Tony", "Skye", "Inara", "Alpha", "Ardan", "Amael", "Tony", "Idris", "Varya", "Baron",
    ];
    let (_rooms, _id, shared, mut rx, _opening) = confirm_solo_roster(
        "5v5_bots_solo",
        Some(&ROSTER),
        Some(BotDifficulty::Medium),
        Some(20261124),
    );
    let mut room = shared.lock().unwrap();
    // Seed mirror with Tony's residual 18.0 live barrier (from an earlier perk proc).
    replicate(&mut room, state(18.0, 0.0), &[]);
    let _ = collect(&mut rx);

    // Next tick: an incoming hit breaks the live 18.0 barrier and deals 30.9053 HP
    // damage, triggering Tony's perk to re-proc a fresh 134.0 barrier on the same hit.
    // Mitigation snapshots shield_after = 0.0 and absorbed = 18.0 before the re-proc.
    let hp_loss = 30.9053_f32;
    let absorbed = 18.0_f32;
    let hit = Event::Combat(CombatEvent::Damage {
        source: 2,
        target: 1,
        projectile: None,
        effect: ImpactEffect::Standard,
        amount: hp_loss,
        hp: 1116.4985,
        presentation: Some(DamagePresentation {
            origin: DamageOrigin::BasicAttack,
            school: DamageSchool::Weapon,
            source_kind: Some(Kind::Hero),
            basic_projectile_release_tick: None,
            critical: false,
            unclamped_hp_damage: hp_loss,
            absorbed,
            shield_before: state(absorbed, 0.0),
            shield_after: state(0.0, 0.0),
        }),
    });
    replicate(&mut room, state(134.0, 0.0), &[hit]);
    let batch = collect(&mut rx);
    assert_eq!(batch.len(), 2, "expected 0x041E followed by 0x041D +134.0");
    let impact = ImpactBody::read_body(&batch[0].body).unwrap();
    assert!((impact.operand - -(hp_loss + absorbed)).abs() < 1e-4);
    let grant = ResourceChange::read(&batch[1]).unwrap();
    assert_eq!(
        (grant.resource(), grant.set_mode, grant.value),
        (ActorResource::Barrier, 0, 134.0)
    );

    // Client replay simulation: barrier absorbs 18.0, HP loses exactly 30.9053,
    // then +134.0 restores barrier to 134.0.
    let mut client_hp = 1147.4038_f32;
    let mut client_barrier = 18.0_f32;
    let dmg = -impact.operand;
    let blocked = client_barrier.min(dmg);
    client_barrier -= blocked;
    client_hp -= dmg - blocked;
    client_barrier += grant.value;
    assert!((client_hp - (1147.4038 - hp_loss)).abs() < 1e-4);
    assert!((client_barrier - 134.0).abs() < 1e-4);
    assert_eq!(
        room.scene_views[0].mirror.get(1).unwrap().shields,
        state(134.0, 0.0)
    );
}

#[tokio::test]
async fn rise_barrier_expiry_before_same_tick_impact_and_reproc_emits_negative_delta_first() {
    let (_rooms, _, shared, mut rx, _) = confirm_solo_room("5v5_bots_solo", None, None);
    let mut room = shared.lock().unwrap();
    // Seed mirror with an existing 18.0 barrier.
    replicate(&mut room, state(18.0, 0.0), &[]);
    let _ = collect(&mut rx);

    // Same tick: an unrelated shared impact happens first, then Tony's 18.0 barrier
    // expires before a 0x041E -30.9053 hit that re-procs a +134.0 barrier.
    let unrelated = Event::Combat(CombatEvent::Damage {
        source: 1,
        target: 2,
        projectile: None,
        effect: ImpactEffect::Standard,
        amount: 25.0,
        hp: 500.0,
        presentation: Some(DamagePresentation {
            origin: DamageOrigin::BasicAttack,
            school: DamageSchool::Weapon,
            source_kind: Some(Kind::Hero),
            basic_projectile_release_tick: None,
            critical: false,
            unclamped_hp_damage: 25.0,
            absorbed: 0.0,
            shield_before: state(0.0, 0.0),
            shield_after: state(0.0, 0.0),
        }),
    });
    let hit = damage(2, state(0.0, 0.0), state(0.0, 0.0), 30.9053);
    replicate(&mut room, state(134.0, 0.0), &[unrelated, hit]);

    let tony_records: Vec<_> = collect(&mut rx)
        .into_iter()
        .filter(|m| {
            ResourceChange::read(m).is_some_and(|c| c.actor == 1500)
                || (m.is(Opcode::HealthImpact)
                    && ImpactBody::read_body(&m.body).is_ok_and(|b| b.target == 1500))
        })
        .collect();
    assert_eq!(
        tony_records.len(),
        3,
        "expected -18.0 expiry, then 0x041E -30.9053, then +134.0 grant"
    );
    let expiry = ResourceChange::read(&tony_records[0]).unwrap();
    assert_eq!(
        (expiry.resource(), expiry.set_mode, expiry.value),
        (ActorResource::Barrier, 0, -18.0)
    );
    let impact = ImpactBody::read_body(&tony_records[1].body).unwrap();
    assert!((impact.operand - -30.9053).abs() < 1e-4);
    let grant = ResourceChange::read(&tony_records[2]).unwrap();
    assert_eq!(
        (grant.resource(), grant.set_mode, grant.value),
        (ActorResource::Barrier, 0, 134.0)
    );

    // Client replay simulation: -18.0 expires barrier to 0 before 0x041E so
    // the full 30.9053 hits HP, then +134.0 sets barrier to 134.0.
    let mut client_hp = 600.0_f32;
    let mut client_barrier = 18.0_f32;
    client_barrier = (client_barrier + expiry.value).max(0.0);
    let dmg = -impact.operand;
    let blocked = client_barrier.min(dmg);
    client_barrier -= blocked;
    client_hp -= dmg - blocked;
    client_barrier += grant.value;
    assert!((client_hp - (600.0 - 30.9053)).abs() < 1e-4);
    assert!((client_barrier - 134.0).abs() < 1e-4);
}
