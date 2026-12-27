//! Delivery at the active payout, landing, replacement and growth boundaries.
use super::*;
use crate::transport::micro_trace_tests::{Observer as Pilot, replay_client_until};
use halcyon_data::CombatChildTemplate;
use halcyon_protocol::{DestroyEntityBody, StatisticsWireBody, TeleportToBody};
use halcyon_sim::{ActiveSimBuff, SimBuffKind};
use rank_delivery::rank_two;

fn captured_duel(id: &str, ticks: u64) -> (Duel, usize) {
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

fn resource(actor: u32, kind: ActorResource, value: f32, mode: u8, flags: [u8; 2]) -> Message {
    ResourceChange {
        actor,
        index: kind.raw(),
        value,
        set_mode: mode,
        flags,
    }
    .message()
}

fn ambient(m: &Message, actor: u32, def: Def, id: u32, bits: u16, stacks: u16, coins: f32) {
    assert!(m.is(Opcode::ApplyBuffExtended));
    let Fields::BuffApplication(g) = m.fields().unwrap() else {
        unreachable!()
    };
    assert_eq!(
        g.prefix,
        BuffPrefix {
            target: actor,
            source: actor,
            instance: id,
            definition: def.as_raw(),
            duration_bits: bits
        }
    );
    assert_eq!(
        g.extras,
        Some(BuffExtras {
            stacks,
            words: [coins.to_bits(), 0, 0, 0]
        })
    );
}

#[derive(Clone, Copy)]
struct Share {
    tick: u64,
    handle: u32,
    nominal: f32,
    stacks: u16,
}

async fn overlapping_income(
    path: Route,
    id: &str,
    ticks: u64,
    actor: u32,
    shares: &[Share],
    total: f32,
) {
    let (mut d, start) = captured_duel(id, ticks);
    let first = shares[0];
    let credit = resource(
        actor,
        ActorResource::SpendableGold,
        first.nominal,
        0,
        [1, 0],
    );
    let mut amounts = Vec::new();
    for (tick, b) in &d.seat.history[start..] {
        for (i, m) in b.iter().enumerate() {
            if ResourceChange::read(m)
                .is_some_and(|r| r.actor == actor && r.resource() == ActorResource::SpendableGold)
            {
                let share = shares[amounts.len()];
                assert_eq!(*tick, share.tick);
                ambient(
                    &b[i - 1],
                    actor,
                    Def::AmbientGoldPayout,
                    share.handle,
                    0x3400,
                    1,
                    share.nominal,
                );
                assert_eq!(*m, credit);
                ambient(
                    &b[i + 1],
                    actor,
                    Def::AmbientGoldStacks,
                    share.handle + 1,
                    0xbc00,
                    share.stacks,
                    0.,
                );
                amounts.push(share.nominal);
            }
        }
    }
    assert_eq!(amounts.len(), shares.len());
    assert_eq!(amounts.iter().sum::<f32>().to_bits(), total.to_bits());
    let credited = first.nominal * shares.len() as f32;
    assert_eq!(d.seat.model.actors[&actor].gold, credited);
    let tick = d.tick();
    let (opening, model) = view(&mut d, path).await;
    let a = &model.actors[&actor];
    let grants: Vec<_> = opening
        .iter()
        .filter(|m| {
            application(m).is_some_and(|g| {
                g.target == actor
                    && [
                        Def::AmbientGoldPayout.as_raw(),
                        Def::AmbientGoldStacks.as_raw(),
                    ]
                    .contains(&g.definition)
            })
        })
        .collect();
    let stacks = shares.iter().map(|s| s.stacks).sum::<u16>();
    if path == Live {
        assert_eq!(grants.len(), shares.len() * 2);
        assert_eq!(a.earned_gold, credited);
    } else {
        // The non-owning seat gets residual grants without replaying any wallet delta.
        assert!(!opening.iter().filter_map(ResourceChange::read).any(|r| {
            r.actor == actor && r.resource() == ActorResource::SpendableGold && r.set_mode == 0
        }));
        assert_eq!((a.gold, a.earned_gold), (0., 0.));
        assert_eq!(grants.len(), shares.len() + 1);
        ambient(
            grants[shares.len()],
            actor,
            Def::AmbientGoldStacks,
            first.handle + 1,
            0xbc00,
            stacks,
            0.,
        );
    }
    for (i, s) in shares.iter().enumerate() {
        let bits = if path == Live || s.tick == tick {
            0x3400
        } else {
            0x2a66
        };
        ambient(
            grants[if path == Live { 2 * i } else { i }],
            actor,
            Def::AmbientGoldPayout,
            s.handle,
            bits,
            1,
            s.nominal,
        );
        let g = &a.buffs[&s.handle];
        assert_eq!(
            (g.wire_instance, g.expires, g.extras.unwrap().words),
            (s.handle, Some(s.tick + 5), [s.nominal.to_bits(), 0, 0, 0])
        );
    }
    let counter = &a.buffs[&(first.handle + 1)];
    assert_eq!(
        (counter.wire_instance, counter.expires, counter.stacks),
        (
            first.handle + 1,
            None,
            u32::from(if path == Live { first.stacks } else { stacks })
        )
    );
    // Serialize the end-of-match statistics from the same room after each delivery.
    let room = d.seat.room.lock().unwrap();
    let report = crate::replication::result_frames::statistics_snapshot(&room.world).unwrap();
    assert!(report.is(Opcode::PostMatchStats));
    let stats = StatisticsWireBody::read_exact_or_padded(&report.body).unwrap();
    let seat = (actor - OWNER) as usize;
    assert_eq!(stats.players[seat], actor);
    assert_eq!(stats.ambient_gold_input[seat].to_bits(), total.to_bits());
}

// 8033dd36 #37919..29 then #37968..78, one tick left on Celeste's first award.
async fn celeste_overlap(path: Route) {
    overlapping_income(
        path,
        "aral_caine_celeste_overlap_37968",
        6,
        1502,
        &[
            Share {
                tick: 367,
                handle: 2103,
                nominal: 52.5,
                stacks: 53,
            },
            Share {
                tick: 371,
                handle: 2108,
                nominal: 120.,
                stacks: 120,
            },
        ],
        172.5,
    )
    .await;
}

// ff8a37e1 #86489..86522, Lance gets three credits on one chain.
async fn lance_overlap(path: Route) {
    overlapping_income(
        path,
        "aral_varya_lance_overlap_86489",
        10,
        1504,
        &[
            Share {
                tick: 404,
                handle: 2096,
                nominal: 120.,
                stacks: 120,
            },
            Share {
                tick: 404,
                handle: 2099,
                nominal: 52.5,
                stacks: 53,
            },
            Share {
                tick: 404,
                handle: 2102,
                nominal: 52.5,
                stacks: 53,
            },
        ],
        225.,
    )
    .await;
}

async fn shroudstep_landing(path: Route) {
    let (mut d, start) = captured_duel("aral_idris_shroudstep_27551", 20);
    let (tick, b) = &d.seat.history[start];
    assert_eq!(*tick, 13);
    let cost = resource(OWNER, ActorResource::SecondaryResource, -70., 0, [1, 0]);
    let at = b.iter().position(|m| m == &cost).unwrap();
    let owned: Vec<_> = b[at..]
        .iter()
        .filter(|m| m.body.starts_with(&OWNER.to_be_bytes()))
        .cloned()
        .collect();
    let b = &owned[..];
    let aim = [0xbf750a0a, 0x3c690174, 0x40634ad5];
    let origin = [0xc08b761a, 0x3d192e1f, 0x40cff06c];
    let landing = [0xbf750716, 0x3d192e1f, 0x40634a30];
    for (index, selector, handle) in [(1, 0, 30000), (8, 1, 30001)] {
        point_play(&b[index], selector, aim);
        assert_eq!(
            b[index + 1],
            Message::position(1500, f32::from_bits(origin[0]), f32::from_bits(origin[2]))
        );
        assert_eq!(grant_at(b, Def::Revealed, OWNER, handle, 0x4066), index + 2);
    }
    for (i, def, id, duration) in [
        (4, Def::IdrisAEmpoweredAttackAvailable, 30002, 0x4400),
        (5, Def::IdrisRangedEmpoweredAttackAvailable, 4194583, 0x4400),
        (6, Def::IdrisDontCatch, 30003, 0x38cc),
        (7, Def::IdrisStaminaPaused, 30004, 0x4066),
    ] {
        assert_eq!(grant_at(b, def, OWNER, id, duration), i);
    }
    let motion = b[11].forced_move().unwrap();
    assert_eq!(
        (
            motion.actor,
            motion.mode,
            motion.speed.to_bits(),
            motion.destination.map(f32::to_bits)
        ),
        (OWNER, ForcedMoveMode::Dash, 0x41100146, landing)
    );
    let (opening, m) = view(&mut d, path).await;
    let flights: Vec<_> = opening
        .iter()
        .filter_map(Message::forced_move)
        .filter(|f| f.actor == OWNER)
        .collect();
    let a = &m.actors[&OWNER];
    if path == Live {
        assert_eq!(flights, [motion]);
        assert_eq!(a.position.map(f32::to_bits), origin);
        assert!(a.dashing);
    } else {
        assert!(flights.is_empty());
        assert_eq!(a.position.map(f32::to_bits), landing);
        assert!(!a.dashing);
    }
    timed(
        &m,
        path,
        OWNER,
        Def::IdrisAEmpoweredAttackAvailable,
        (30002, 7107),
        (0x4400, 93),
        (0x421a, 94),
    );
    timed(
        &m,
        path,
        OWNER,
        Def::IdrisRangedEmpoweredAttackAvailable,
        (4194583, 7108),
        (0x4400, 93),
        (0x421a, 94),
    );
}

// Jump Jets starts outside the recording seat's sight. The pilot must be
// connected so that the room has the original airborne motion to resume.
async fn jump_jets_sight_entry(path: Route) {
    let mut d = opponents("Baron");
    let mut pilot = Pilot::join_wire(&d.seat, 1);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 40., y: 0. });
    walk(&mut d, 2);
    let start = d.seat.history.len();
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: B,
            target: CastTarget::Point(Position { x: 35., y: 0. }),
        },
    )]);
    walk(&mut d, 6);
    assert_eq!(d.tick(), 710);
    let motion = ForcedMove {
        actor: ENEMY,
        mode: ForcedMoveMode::Knockback,
        speed: 13.,
        destination: [0x420c0000, 0x3d192e1f, 0xbf9d0125].map(f32::from_bits),
    };
    let sent = pilot.drain();
    assert_eq!(
        sent.iter()
            .filter_map(Message::forced_move)
            .filter(|f| f.actor == ENEMY)
            .collect::<Vec<_>>(),
        [motion]
    );
    walk(&mut d, 2);
    let bounce = |m: &Message| {
        m.is(Opcode::AutoActorBounce) && ActorBounceBody::read_body(&m.body).unwrap().actor == ENEMY
    };
    assert!(
        !records(&d.seat, start)
            .iter()
            .any(|m| bounce(m) || m.forced_move() == Some(motion))
    );
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(0, Position { x: 38., y: 0. });
    walk(&mut d, 2);
    let b = batch(&d.seat, 713);
    let anchor = Message::position(1501, f32::from_bits(0x42186cb4), f32::from_bits(0xbeeddfac));
    let i = b.iter().position(|m| *m == anchor).unwrap();
    assert!(b[i + 1].is(Opcode::ModifyVisibility));
    assert_eq!(b[i + 2], motion.encode_padded());
    let (opening, m) = view(&mut d, path).await;
    let a = &m.actors[&ENEMY];
    assert!(!opening.iter().any(bounce));
    assert!(a.bounce.is_none());
    let expected = if path == Live {
        [0x42186cb4, 0x3fe381c2, 0xbeeddfac]
    } else {
        [0x4215e645, 0x3fe381c2, 0xbf1e951d]
    };
    assert_eq!(a.position.map(f32::to_bits), expected);
    let slides: Vec<_> = opening
        .iter()
        .filter_map(Message::forced_move)
        .filter(|f| f.actor == ENEMY)
        .collect();
    match path {
        Live | Seek => {
            assert_eq!(slides, [motion]);
            assert!(a.dashing);
        }
        Observer | Reconnect => {
            assert!(slides.is_empty());
            assert!(!a.dashing);
        }
    }
}

fn cancelled(m: &Message, target: u32, id: u32) {
    assert!(m.is(Opcode::CancelBuff));
    let end = m.buff_mutation().unwrap();
    assert_eq!((end.target, end.instance), (target, id));
}

async fn lethal_war_treads(path: Route) {
    let mut d = Duel::new(BlitzBotsSolo, "Gwen", 2.);
    const SLOT: u32 = 4194665;
    let grant = |source| {
        CombatEvent::BuffApplied {
            projectile: None,
            buff: ActiveSimBuff {
                source,
                target: 1,
                instance: halcyon_sim::sim_buff_instance(1, SimBuffKind::WarTreadsSpeed),
                kind: SimBuffKind::WarTreadsSpeed,
                stacks: 1,
                remaining_seconds: 3.,
            },
        }
        .into()
    };
    publish(&mut d.seat, vec![grant(3)]);
    let first = active(&d.seat.model, OWNER, Def::ItemWarTreadsSpeed).unwrap();
    assert_eq!(
        (
            first.prefix.source,
            first.prefix.instance,
            first.wire_instance,
            first.expires
        ),
        (1502, SLOT, 7087, Some(762))
    );
    let mut events = vec![grant(5)];
    events.extend(
        d.seat
            .room
            .lock()
            .unwrap()
            .world
            .apply_true_damage(1, 100000.),
    );
    publish(&mut d.seat, events);
    let b = &duel_packets(&d, 703);
    let i = grant_at_source(b, Def::ItemWarTreadsSpeed, 1504, OWNER, SLOT, 0x4200);
    cancelled(&b[i - 1], OWNER, SLOT);
    assert_eq!(
        b[i + 1],
        Message::health_impact(OWNER, u32::MAX, -100000., 5, 2, 0)
    );
    assert!(b[i + 2].is(Opcode::ActorDeath));
    let death = DeathBody::read_body(&b[i + 2].body).unwrap();
    assert_eq!((death.victim, death.source), (OWNER, u32::MAX));
    assert_eq!(
        b.iter()
            .filter(|m| m.is(Opcode::CancelBuff) && m.buff_mutation().unwrap().instance == SLOT)
            .count(),
        1
    );
    let (opening, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!(
        (a.life, a.hp.to_bits(), a.respawn_ends_at),
        (path.dead(), 0, Some(942))
    );
    assert!(active(&m, OWNER, Def::ItemWarTreadsSpeed).is_none());
    let wearers: Vec<_> = opening
        .iter()
        .filter_map(application)
        .filter(|g| g.target == OWNER && g.definition == Def::ItemWarTreadsSpeed.as_raw())
        .map(|g| g.source)
        .collect();
    if path == Live {
        assert_eq!(wearers, [1502, 1504]);
    } else {
        assert!(wearers.is_empty());
    }
}

async fn damage_before_income(path: Route) {
    let mut d = interruptions::rise("Inara");
    // Start empty to isolate the exact +2.53 pulse from subtraction rounding.
    d.seat.room.lock().unwrap().world.entities.set_energy(0, 0.);
    d.seat.disconnect();
    d.seat.connect();
    let hp = {
        let mut room = d.seat.room.lock().unwrap();
        room.world.tick = 799;
        let e = &mut room.world.entities;
        e.set_xp(0, 68.);
        let hp = e.hp(0) - 100.;
        e.set_hp(0, hp);
        hp
    };
    publish(
        &mut d.seat,
        vec![
            CombatEvent::Damage {
                source: d.victim,
                target: d.source,
                amount: 100.,
                hp,
                presentation: None,
                effect: Default::default(),
                projectile: None,
            }
            .into(),
        ],
    );
    let b: Vec<_> = batch(&d.seat, 800)
        .iter()
        .filter(|m| m.body.starts_with(&OWNER.to_be_bytes()))
        .cloned()
        .collect();
    let i = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.target == OWNER))
        .unwrap();
    assert_eq!(
        b[i],
        Message::health_impact(OWNER, RISE_ENEMY, -100., 5, 0, 0)
    );
    for (offset, kind, bits, flags) in [
        (1, ActorResource::Hp, 0x40700000, [1, 0]),
        (2, ActorResource::SpendableGold, 0x40400000, [0, 0]),
        (3, ActorResource::Experience, 0x3f19999a, [1, 0]),
        (4, ActorResource::Energy, 0x4021eb85, [1, 0]),
    ] {
        assert_eq!(
            b[i + offset],
            resource(OWNER, kind, f32::from_bits(bits), 0, flags)
        );
    }
    assert_eq!(
        b[i + 5],
        LevelUpBody {
            actor: OWNER,
            operand: 1
        }
        .encode_padded()
    );
    assert_eq!(
        b[i + 6],
        AttributeChange {
            actor: OWNER,
            source: u32::MAX,
            value: 84.,
            index: 39,
            layer: 0,
            set_mode: 1
        }
        .message()
    );
    let (_, model) = view(&mut d, path).await;
    let a = &model.actors[&OWNER];
    assert_eq!(
        (a.hp.to_bits(), a.energy.to_bits(), a.level),
        (0x444f57a7, 0x402f9d5f, 2.)
    );
}

fn grant_at_source(b: &[Message], def: Def, source: u32, target: u32, id: u32, bits: u16) -> usize {
    let wanted = BuffPrefix {
        target,
        source,
        instance: id,
        definition: def.as_raw(),
        duration_bits: bits,
    };
    let matches: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            (m.is(Opcode::ApplyBuffCompact) && application(m) == Some(wanted)).then_some(i)
        })
        .collect();
    assert_eq!(matches.len(), 1, "{wanted:?}");
    matches[0]
}

fn duel_packets(d: &Duel, tick: u64) -> Vec<Message> {
    batch(&d.seat, tick)
        .iter()
        .filter(|m| {
            [OWNER, ENEMY]
                .iter()
                .any(|id| m.body.starts_with(&id.to_be_bytes()))
        })
        .cloned()
        .collect()
}

fn on_enemy(d: &mut Duel, slot: AbilitySlot) {
    d.order(Command::Cast {
        slot,
        target: CastTarget::Entity(d.victim),
    });
}

fn child(m: &Message, template: CombatChildTemplate, actor: u32, position: [u32; 3]) {
    assert!(m.is(Opcode::EntitySpawn));
    let spawn = EntitySpawnBody::read_padded(&m.body).unwrap().0;
    assert_eq!(
        (
            spawn.template,
            spawn.actor,
            spawn.position.map(f32::to_bits),
            spawn.word112
        ),
        (u32::from(template.as_raw()), actor, position, OWNER)
    );
}

async fn anka_blink(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Anka");
    cast(&mut d, A, 3.);
    walk(&mut d, 8);
    on_enemy(&mut d, A);
    walk(&mut d, 5);
    let b = batch(&d.seat, 702);
    let i = point(b, 0, 3., FLOOR);
    cooldown(&b[i + 1], 0x232a20b9, 12.);
    grant_at(
        batch(&d.seat, 703),
        Def::AnkaADaggerMark,
        ENEMY,
        4194860,
        0x419a,
    );
    let b = &duel_packets(&d, 711);
    let i = point(b, 1, 2., FLOOR);
    let dest = [0x40000000, FLOOR, 0];
    assert_eq!(
        b[i - 2],
        TeleportToBody {
            actor: OWNER,
            position: dest.map(f32::from_bits),
            flag: 1
        }
        .encode_padded()
    );
    cooldown(&b[i + 2], 0x232a20b9, f32::from_bits(0x4138cccd));
    assert_eq!(
        grant_at(b, Def::AnkaABlinkedSpeedBoost, OWNER, 4194579, 0x4000),
        i + 4
    );
    assert!(hit(&b[i + 5]).is_some());
    cancelled(&b[i + 6], ENEMY, 4194860);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [
            (703, f32::from_bits(0xc226aaab), 10, 1, 0),
            (711, f32::from_bits(0xc28daaab), 10, 1, 0)
        ]
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::AnkaABlinkedSpeedBoost,
        (4194579, 7012),
        (0x4000, 751),
        (0x3f00, 751),
    );
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), dest);
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x441ca000);
    assert!(active(&m, ENEMY, Def::AnkaADaggerMark).is_none());
}

async fn baron_cannon(path: Route) {
    let mut d = rank_two(SoloBots, "Baron");
    cast(&mut d, C, 3.);
    walk(&mut d, 60);
    let b = batch(&d.seat, 702);
    let i = point(b, 3, 3., 0);
    assert_eq!(
        b[i - 1],
        resource(OWNER, ActorResource::Energy, -125., 0, [1, 0])
    );
    child(
        &b[i + 1],
        CombatChildTemplate::BaronCWarning,
        40000,
        [0x40400000, 0x3d75be29, 0],
    );
    assert_eq!(
        grant_at(b, Def::BaronCWarningAlliesOnly, 40000, 30000, 0x3d33),
        i + 2
    );
    cooldown(&b[i + 3], 0x845ebd9c, 70.);
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_ENEMY),
        [(762, f32::from_bits(0xc41c4000), 10, 1, 0)]
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), 0x42ce0000);
    assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x435a028f);
}

fn stack(m: &Message, target: u32, instance: u32, count: u32) {
    assert!(m.is(Opcode::ModifyBuffStack));
    let g = m.buff_stack().unwrap();
    assert_eq!((g.target, g.instance, g.count), (target, instance, count));
}

async fn fortress_bleed(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Fortress");
    d.seat.room.lock().unwrap().world.entities[0]
        .item_stats
        .attack_speed = 1.5;
    on_enemy(&mut d, B);
    walk(&mut d, 1);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 67);
    let b = batch(&d.seat, 702);
    let i = grant_at(b, Def::FortressSlow, ENEMY, 4194822, 0x4100);
    play(&b[i - 3], OWNER, ENEMY, 1);
    cooldown(&b[i - 2], 0xd70096eb, 9.5);
    grant_at(
        batch(&d.seat, 707),
        Def::FortressBleeding,
        ENEMY,
        4194865,
        0x4500,
    );
    let b = &duel_packets(&d, 757);
    let i = grant_at(b, Def::MortalWound, ENEMY, 4194827, 0x4500);
    assert!(hit(&b[i + 1]).is_some() && hit(&b[i + 2]).is_some());
    stack(&b[i + 3], ENEMY, 4194865, 6);
    cancelled(&b[i + 4], ENEMY, 4194865);
    let mut expected = vec![(702, f32::from_bits(0xc286244a), 10, 1, 0)];
    for t in (707..=767).step_by(10) {
        expected.push((t, f32::from_bits(0xc29d6969), 5, 0, 0));
        if t == 757 {
            expected.push((t, f32::from_bits(0xc2fda97c), 10, 1, 0));
        }
    }
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), expected);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        ENEMY,
        Def::MortalWound,
        (4194827, 7116),
        (0x4500, 857),
        (0x444d, 858),
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x4498d8da);
    assert!(active(&m, ENEMY, Def::FortressBleeding).is_none());
}

async fn rona_refund(path: Route) {
    let mut d = rank_two(CasualAral, "Hero016");
    let start = d.seat.history.len();
    on_enemy(&mut d, B);
    walk(&mut d, 8);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 84);
    play(&batch(&d.seat, 703)[0], OWNER, ENEMY, 1);
    grant_at(
        batch(&d.seat, 705),
        Def::RonaSecondHitAvailable,
        OWNER,
        4194651,
        0x4200,
    );
    let basic = f32::from_bits(0xc274cccd);
    let mut expected = vec![
        (705, basic, 15, 0, 0),
        (705, f32::from_bits(0xc17470de), 3, 1, 0),
    ];
    expected.extend([718, 735, 752, 769, 786].map(|t| (t, basic, 5, 0, 0)));
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), expected);
    let mut refunds = Vec::new();
    for (t, b) in &d.seat.history[start..] {
        for (i, m) in b
            .iter()
            .enumerate()
            .filter(|(_, m)| m.is(Opcode::ModifyCooldown))
        {
            let cd = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
            if cd.owner == OWNER && cd.mode == 0 {
                assert_eq!((cd.key, cd.value.to_bits()), (0xf4ad306f, 0xbf800000));
                assert_eq!(
                    b[i - 1],
                    resource(OWNER, ActorResource::SecondaryResource, 8., 0, [1, 0])
                );
                assert!(hit(&b[i - 2]).is_some());
                refunds.push(*t);
            }
        }
    }
    assert_eq!(refunds, [769, 786]);
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x44495213);
    assert!(active(&m, OWNER, Def::RonaSecondHitAvailable).is_none());
}

async fn sanfeng_counter(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Sanfeng");
    d.order(Command::Cast {
        slot: A,
        target: CastTarget::SelfCast,
    });
    d.seat.step(&[(d.victim, Command::Attack(d.source))]);
    walk(&mut d, 14);
    play(&batch(&d.seat, 702)[0], OWNER, u32::MAX, 0);
    let b = &duel_packets(&d, 703);
    let i = grant_at(b, Def::SanfengAInCounterStance, OWNER, 4194594, 0x3b33);
    cooldown(&b[i - 1], 0xf4d7b676, 10.);
    assert_eq!(
        b[i + 1],
        resource(OWNER, ActorResource::FortifiedHealth, 75., 0, [1, 0])
    );
    let b = &duel_packets(&d, 707);
    let i = grant_at(b, Def::Stunned, ENEMY, 4194820, 0x399a);
    assert_eq!(
        b[i + 1],
        Message::health_impact(ENEMY, OWNER, f32::from_bits(0xc33f89d9), 5, 0, 0)
    );
    assert_eq!(
        b[i + 2],
        Message::health_impact(OWNER, ENEMY, -30., 5, 0, 0)
    );
    assert_eq!(
        grant_at(b, Def::SanfengASuccessfulCounter, OWNER, 4194649, 0x4000),
        i + 5
    );
    cancelled(&b[i + 6], OWNER, 4194594);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::SanfengASuccessfulCounter,
        (4194649, 7006),
        (0x4000, 747),
        (0x3e00, 747),
    );
    assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x44498000);
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x440ddd8a);
    assert!(active(&m, OWNER, Def::SanfengAInCounterStance).is_none());
}

async fn saw_channel(path: Route) {
    let mut d = rank_two(SoloBots, "SAW");
    let start = d.seat.history.len();
    cast(&mut d, B, 3.);
    walk(&mut d, 41);
    let b = batch(&d.seat, 702);
    let i = point(b, 2, 3., 0);
    assert_eq!(
        b[i - 1],
        resource(OWNER, ActorResource::Energy, -50., 0, [1, 0])
    );
    let b = batch(&d.seat, 707);
    let i = grant_at(b, Def::SawHeroicPerkSpinUp, OWNER, 4194602, 0x4480);
    cooldown(&b[i - 1], 0xc2bc7f74, 15.);
    stack(&b[i + 1], OWNER, 4194602, 12);
    let mut shots = Vec::new();
    for (t, b) in &d.seat.history[start..] {
        for m in b.iter().filter(|m| m.is(Opcode::FireDirectedProjectile)) {
            let Fields::Projectile(ProjectileAction::FireDirected(s)) = m.fields().unwrap() else {
                unreachable!()
            };
            assert_eq!(
                (s.profile_word, s.operand, s.slots),
                (0x97210b3e, 101, [14, 14])
            );
            assert_eq!(
                s.values.map(f32::to_bits),
                [0, 0, 0, 0x3f800000, 0, 0x3f800000, 0, 0x41e00000]
            );
            shots.push((*t, s.projectile));
        }
    }
    assert_eq!(
        shots,
        [
            (707, 2200),
            (708, 2201),
            (714, 2202),
            (721, 2203),
            (728, 2204),
            (734, 2205),
            (741, 2206)
        ]
    );
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_ENEMY),
        [708, 714, 721, 728, 734, 741].map(|t| (t, f32::from_bits(0xc24271c7), 10, 1, 0))
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::SawHeroicPerkSpinUp,
        (4194602, 7035),
        (0x4480, 797),
        (0x4166, 797),
    );
    assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), 0x43dd5115);
    assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x42d00000);
}

async fn tony_jawbreaker(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Tony");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: 3.5, y: 0. });
    on_enemy(&mut d, A);
    walk(&mut d, 1);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 20);
    let b = batch(&d.seat, 702);
    let i = point(b, 0, 3.5, FLOOR);
    cooldown(&b[i + 1], 0x8a6cc9b4, 12.);
    assert_eq!(
        grant_at(b, Def::TonyAChargedAttack1, OWNER, 4194656, 0x4400),
        i + 3
    );
    let b = &duel_packets(&d, 707);
    let dash = ForcedMove {
        actor: OWNER,
        mode: ForcedMoveMode::Dash,
        speed: 20.,
        destination: [0x3fd33333, FLOOR, 0].map(f32::from_bits),
    };
    let i = b
        .iter()
        .position(|m| m.forced_move() == Some(dash))
        .unwrap();
    assert!(hit(&b[i + 2]).is_some());
    for (t, def, id, remaining) in [
        (707, Def::TonyAChargedAttack2, 4194657, 0x40700000),
        (720, Def::TonyAChargedAttack3, 4194658, 0x40466666),
    ] {
        let b = &duel_packets(&d, t);
        let i = grant_at(b, def, OWNER, id, 0x4400);
        cancelled(&b[i - 8], OWNER, id - 1);
        let duration = b[i + 7].buff_mutation().unwrap();
        assert_eq!(
            (duration.target, duration.instance, duration.change),
            (OWNER, id, BuffChange::Duration(f32::from_bits(remaining)))
        );
    }
    let expected: Vec<_> = [707, 720]
        .into_iter()
        .flat_map(|t| [0xc2ade1e2, 0xc2913f3f].map(|bits| (t, f32::from_bits(bits), 5, 0, 0)))
        .collect();
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), expected);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::TonyAChargedAttack3,
        (4194658, 7098),
        (0x4400, 782),
        (0x41cd, 783),
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x44c7ad24);
}

async fn ylva_mine(path: Route) {
    let mut d = rank_two(CasualAral, "Ylva");
    const FIRST: u32 = 2084;
    const SECOND: u32 = 2107;
    const HEIGHT: u32 = 0x3d192e1f;
    cast(&mut d, C, -4.);
    walk(&mut d, 402);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(0, Position::default());
    cast(&mut d, C, -3.);
    walk(&mut d, 6);
    let first_armed = batch(&d.seat, 742);
    let i = grant_at(first_armed, Def::YlvaTrapArmed, FIRST, 30002, 0xbc00);
    assert_eq!(
        first_armed[i - 1],
        resource(FIRST, ActorResource::Hp, -1., 0, [1, 0])
    );
    for (tick, actor, x, id) in [(702, FIRST, -4., 30000), (1105, SECOND, -3., 30003)] {
        let b = batch(&d.seat, tick);
        let i = point(b, 3, x, HEIGHT);
        assert_eq!(
            b[i - 1],
            resource(OWNER, ActorResource::Energy, -60., 0, [1, 0])
        );
        let j = grant_at(b, Def::YlvaTrap, actor, id, 0xbc00);
        child(
            &b[j - 1],
            CombatChildTemplate::YlvaTrap,
            actor,
            [x.to_bits(), HEIGHT, 0],
        );
        assert_eq!(
            grant_at(b, Def::YlvaTrapArming, actor, id + 1, 0x4000),
            j + 1
        );
        if actor == SECOND {
            assert_eq!(b[j + 3], DestroyEntityBody { actor: FIRST }.encode_padded());
        }
    }
    let (_, m) = view(&mut d, path).await;
    assert!(!m.actors.contains_key(&FIRST));
    assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x437e0000);
    let mine = &m.actors[&SECOND];
    assert_eq!(mine.position.map(f32::to_bits), [0xc0400000, HEIGHT, 0]);
    assert_eq!(mine.buffs.len(), 2, "{:?}", mine.buffs);
    let g = active(&m, SECOND, Def::YlvaTrap).unwrap();
    assert_eq!(
        (g.prefix.source, g.prefix.duration_bits, g.expires),
        (OWNER, 0xbc00, None)
    );
    assert_eq!((g.prefix.instance, g.wire_instance), path.ids(30003, 7063));
    timed(
        &m,
        path,
        SECOND,
        Def::YlvaTrapArming,
        (30004, 7064),
        (0x4000, 1145),
        (0x3ecd, 1146),
    );
}
delivery_routes!(
    celeste_overlap,
    lance_overlap,
    shroudstep_landing,
    jump_jets_sight_entry,
    lethal_war_treads,
    damage_before_income,
    anka_blink,
    baron_cannon,
    fortress_bleed,
    rona_refund,
    sanfeng_counter,
    saw_channel,
    tony_jawbreaker,
    ylva_mine
);
