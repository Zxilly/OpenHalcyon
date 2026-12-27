//! Mid-arc ownership changes and the c65272bb resource operands.
use super::*;
use halcyon_sim::BasicItem;

fn jump_duel(queue: KnownQueue) -> Duel {
    let roster = ["Baron", "Inara", "Ardan", "Lance", "Lyra", "Ringo"];
    let (rooms, room) = if queue == CasualAral {
        aral_room_with_heroes(FIRST_SEED, roster)
    } else {
        let (rooms, _, room, _, _) = confirm_seeded_solo_room(
            queue.as_str(),
            (queue != SoloBots).then_some(roster),
            None,
            Some(FIRST_SEED),
        );
        (rooms, room)
    };
    let enemy = if queue == SoloBots { 5 } else { 1 };
    {
        let mut r = room.lock().unwrap();
        if queue == SoloBots {
            for (seat, hero) in [(0, "Baron"), (enemy, "Inara")] {
                r.world
                    .select_hero(seat, hero, GameData::builtin())
                    .unwrap();
                r.picks[seat].name = hero.into();
            }
        }
        r.world.tick = 700;
        for i in heroes(&r).collect::<Vec<_>>() {
            r.world.entities[i].bot = false;
            if queue == CasualAral {
                r.world.entities.set_position(i, Position { x: 9., y: 0. });
            }
        }
        let e = &mut r.world.entities;
        e.set_ability_ranks(0, [1; 3]);
        e.set_ability_ranks(enemy, [1; 3]);
        e.set_position(0, Position::default());
        e.set_position(enemy, Position { x: -1., y: 0. });
    }
    let mut seat = Client::from_room(queue, rooms, room);
    seat.step(&[]);
    Duel {
        seat,
        source: 1,
        victim: enemy as u32 + 1,
        enemy,
    }
}

async fn jump(path: Route, queue: KnownQueue) {
    let mut d = jump_duel(queue);
    let (launch, amount, hp, energy) = match queue {
        CasualAral => (710, 0xc23775a8, 0x447d6bd9, 0x43a9c354),
        BlitzBotsSolo => (708, 0xc301a238, 0x44c52086, 0x440d7a3d),
        SoloBotsFold | SoloBots => (711, 0xc2e41963, 0x440e4f63, 0x4345ab85),
        _ => unreachable!(),
    };
    let aral = queue == CasualAral;
    let ground = f32::from_bits(elevation(queue));
    let pushed = if aral { 5. } else { 8.6 };
    cast(&mut d, B, 8.);
    while d.tick() < launch + 3 {
        d.seat.step(&[]);
    }
    let b = batch(&d.seat, launch);
    let i = if aral { 2 } else { 0 };
    assert!(b[i].is(Opcode::AutoActorBounce));
    assert_eq!(
        ActorBounceBody::read_exact_or_padded(&b[i].body).unwrap(),
        ActorBounceBody {
            actor: OWNER,
            height: 3.5,
            duration: f32::from_bits(0x3f1d89d9),
            enabled: 1
        }
    );
    assert_eq!(
        b[i + 1].forced_move().unwrap(),
        ForcedMove {
            actor: OWNER,
            mode: ForcedMoveMode::Knockback,
            speed: 13.,
            destination: [8., ground, 0.]
        }
    );
    if !aral {
        cooldown(&b[2], 0x855ebf2f, 20.);
    }
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: B,
            target: CastTarget::Point(Position { x: 4., y: 0. }),
        },
    )]);
    let kick = launch + 4;
    let landing = launch + 13;
    loop {
        {
            let w = &d.seat.room.lock().unwrap().world;
            assert_eq!(w.entities.position(0), Position { x: pushed, y: 0. });
            assert_eq!(
                w.baron_quick_attack_charges(1),
                if d.tick() < landing { 0 } else { 2 }
            );
        }
        if d.tick() == landing + 3 {
            break;
        }
        d.seat.step(&[]);
    }
    let attacker = u32::from(wire_id(d.victim));
    assert_eq!(
        impacts(&d.seat, attacker, OWNER),
        [(
            kick,
            f32::from_bits(amount),
            if aral { 74 } else { 10 },
            1,
            0
        )]
    );
    let b = batch(&d.seat, kick);
    let moves: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.forced_move().map(|movement| (i, movement)))
        .collect();
    assert_eq!(moves.len(), 2);
    let (index, movement) = moves[0];
    assert_eq!(
        movement,
        ForcedMove {
            actor: OWNER,
            mode: ForcedMoveMode::Knockback,
            speed: if aral {
                30.
            } else {
                f32::from_bits(0x41c00001)
            },
            destination: [pushed, ground, 0.]
        }
    );
    let hit_index = b
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.target == OWNER && h.source == attacker))
        .unwrap();
    if aral {
        assert_eq!(hit_index + 1, index);
        assert_eq!(b[index + 1], Message::position(1500, 2.6, 0.));
        assert!(b[index + 2].is(Opcode::AutoActorBounce));
        assert_eq!(
            ActorBounceBody::read_exact_or_padded(&b[index + 2].body).unwrap(),
            ActorBounceBody {
                actor: OWNER,
                height: 10.,
                duration: f32::from_bits(0x3f4cccce),
                enabled: 1
            }
        );
    } else {
        assert_eq!(
            hit_index - index,
            if queue == SoloBotsFold { 9 } else { 10 }
        );
    }
    assert_eq!(
        moves[1].1,
        ForcedMove {
            actor: attacker,
            mode: if aral {
                ForcedMoveMode::Dash
            } else {
                ForcedMoveMode::Knockback
            },
            speed: if aral {
                f32::from_bits(0x41b40197)
            } else {
                22.5
            },
            destination: [-5.5, ground, 0.]
        }
    );
    assert_eq!(
        grant_at(
            batch(&d.seat, landing),
            Def::BaronBQuickAttackAvailable,
            OWNER,
            0x40011f,
            0x4033
        ),
        if queue == SoloBots { 2 } else { 1 }
    );
    let (_, model) = view(&mut d, path).await;
    let a = &model.actors[&OWNER];
    let x = if path == Live {
        if aral { 2.6 } else { 0. }
    } else {
        pushed
    };
    // At landing + 3, encoding the remaining logical time directly gives
    // 0x3fcd. Seek subtracts elapsed time from the witnessed half (0x4033),
    // giving 0x3fcc. Keep the exact decoded deadline for each opening.
    let wire = match queue {
        CasualAral => 7034,
        BlitzBotsSolo => 7096,
        SoloBots => 7062,
        SoloBotsFold => 7022,
        _ => unreachable!(),
    };
    let restored = if path == Seek {
        (0x3fcc, landing + 42)
    } else {
        (0x3fcd, landing + 43)
    };
    timed(
        &model,
        path,
        OWNER,
        Def::BaronBQuickAttackAvailable,
        (0x40011f, wire),
        (0x4033, landing + 42),
        restored,
    );
    assert_eq!(
        active(&model, OWNER, Def::BaronBQuickAttackAvailable)
            .unwrap()
            .stacks,
        2
    );
    assert_eq!(a.position, [x, ground, 0.]);
    assert_eq!((a.hp.to_bits(), a.energy.to_bits()), (hp, energy));
}
async fn aral_kick(path: Route) {
    jump(path, CasualAral).await;
}
async fn blitz_kick(path: Route) {
    jump(path, BlitzBotsSolo).await;
}
async fn fold_kick(path: Route) {
    jump(path, SoloBotsFold).await;
}
async fn rise_kick(path: Route) {
    jump(path, SoloBots).await;
}

async fn pulse(path: Route, hero: &str, count: u64, hp: u32, energy: u32) {
    let mut d = interruptions::rise(hero);
    let split = hero == "Varya";
    let growth = hero == "Inara";
    {
        let mut r = d.seat.room.lock().unwrap();
        let w = &mut r.world;
        let home = w.entities.position(2);
        w.entities.set_position(0, home);
        w.entities.set_gold(0, 5000);
        if split {
            for _ in 0..2 {
                w.purchase(1, BasicItem::CrystalBit).unwrap();
            }
        }
        if growth {
            w.purchase(1, BasicItem::StormguardBanner).unwrap();
            w.entities.set_xp(0, 68.);
        }
        w.entities.set_gold(0, 1000);
        w.entities.set_hp(0, 300.);
        w.entities.set_energy(0, 50.);
        w.entities.set_position(0, Position::default());
        w.tick = 798;
    }
    d.seat.disconnect();
    d.seat.connect();
    let bits = match hero {
        "Baron" => [0x408947ae, 0x40400000, 0x3f19999a, 0x40f570a4],
        "Varya" => [0x3e8fdf3b, 0x3e99999a, 0x3d75c290, 0x40666667],
        "Inara" => [0x40700000, 0x40400000, 0x3f19999a, 0x4021eb85],
        _ => unreachable!(),
    };
    let mut expected: Vec<_> = [
        ActorResource::Hp,
        ActorResource::SpendableGold,
        ActorResource::Experience,
        ActorResource::Energy,
    ]
    .into_iter()
    .zip(bits)
    .map(|(kind, bits)| {
        ResourceChange {
            actor: OWNER,
            index: kind.raw(),
            value: f32::from_bits(bits),
            set_mode: 0,
            flags: if kind == ActorResource::SpendableGold {
                [0, 0]
            } else {
                [1, 0]
            },
        }
        .message()
    })
    .collect();
    if growth {
        expected.push(
            LevelUpBody {
                actor: OWNER,
                operand: 1,
            }
            .encode_padded(),
        );
        expected.push(
            AttributeChange {
                actor: OWNER,
                source: u32::MAX,
                value: 84.,
                index: 39,
                layer: 0,
                set_mode: 1,
            }
            .message(),
        );
    }
    for tick in 799..=800 + 2 * (count - 1) {
        d.seat.step(&[]);
        assert_eq!(d.tick(), tick);
        let b = batch(&d.seat, tick);
        let credits: Vec<_> = b
            .iter()
            .filter(|m| {
                m.body.starts_with(&OWNER.to_be_bytes())
                    && matches!(
                        m.known_opcode(),
                        Some(
                            Opcode::ModifyActorResource
                                | Opcode::LevelUp
                                | Opcode::ModifyActorAttribute
                        )
                    )
            })
            .cloned()
            .collect();
        if tick % 2 == 1 {
            assert!(credits.is_empty());
        } else {
            assert_eq!(credits, expected);
            assert!(b.windows(expected.len()).any(|group| group == expected));
        }
    }
    assert_eq!(d.seat.room.lock().unwrap().world.entities.gold(0), 1003);
    let (_, model) = view(&mut d, path).await;
    let a = &model.actors[&OWNER];
    assert_eq!(
        (a.hp.to_bits(), a.energy.to_bits(), a.level),
        (hp, energy, if growth { 2. } else { 1. })
    );
}
async fn baron_10579(path: Route) {
    pulse(path, "Baron", 1, 0x4398251f, 0x4266ae14).await;
}
async fn varya_10342_tick_802(path: Route) {
    pulse(path, "Varya", 2, 0x439647f0, 0x4264cccc).await;
}
async fn varya_ten_pulses(path: Route) {
    pulse(path, "Varya", 10, 0x439767b0, 0x42abfffe).await;
}
async fn inara_24514(path: Route) {
    pulse(path, "Inara", 1, 0x43ada98d, 0x4263e42f).await;
}
delivery_routes!(
    aral_kick,
    blitz_kick,
    fold_kick,
    rise_kick,
    baron_10579,
    varya_10342_tick_802,
    varya_ten_pulses,
    inara_24514
);
