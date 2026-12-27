//! Rank-two casts through the room, the client handler and each restored opening.
use super::*;
use rank_delivery::rank_two;

fn target_cast(d: &mut Duel, slot: AbilitySlot) {
    d.order(Command::Cast {
        slot,
        target: CastTarget::Entity(d.victim),
    });
}

fn owner_resource(m: &Message, kind: ActorResource, value: f32, mode: u8) {
    assert_eq!(
        m,
        &ResourceChange {
            actor: OWNER,
            index: kind.raw(),
            value,
            set_mode: mode,
            flags: [1, 0]
        }
        .message()
    );
}

fn stack_update(m: &Message, target: u32, instance: u32, count: u32) {
    assert_eq!(
        m,
        &halcyon_protocol::BuffStack {
            target,
            instance,
            count,
            suffix: &[]
        }
        .to_message()
        .unwrap()
    );
}

async fn feint_heartthrob(path: Route) {
    let mut d = rank_two(SoloBots, "Blackfeather");
    target_cast(&mut d, A);
    walk(&mut d, 14);
    play(&batch(&d.seat, 702)[0], OWNER, RISE_ENEMY, 0);
    let b = batch(&d.seat, 705);
    cooldown(&b[10], 0xc23a943a, 8.5);
    assert_eq!(
        grant_at(b, Def::BlackfeatherSpeedBoost, OWNER, 4194579, 0x4200),
        11
    );
    owner_resource(&b[12], ActorResource::SecondaryResource, 40., 1);
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_ENEMY),
        [(705, f32::from_bits(0xc314cccd), 5, 0, 0)]
    );
    assert_eq!(
        grant_at(b, Def::BlackfeatherHeartThrob, RISE_ENEMY, 4195881, 0x4400),
        15
    );
    stack_update(&b[16], RISE_ENEMY, 4195881, 2);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        RISE_ENEMY,
        Def::BlackfeatherHeartThrob,
        (4195881, 7037),
        (0x4400, 785),
        (0x42e6, 785),
    );
    assert_eq!(
        active(&m, RISE_ENEMY, Def::BlackfeatherHeartThrob)
            .unwrap()
            .stacks,
        2
    );
    assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), 0x4410cccd);
}

async fn spectral_smite(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Hero009");
    d.seat.room.lock().unwrap().world.entities.set_hp(0, 300.);
    target_cast(&mut d, B);
    walk(&mut d, 12);
    let b = batch(&d.seat, 702);
    play(&b[7], OWNER, ENEMY, 1);
    cooldown(&b[8], 0xef35c049, 10.);
    owner_resource(&b[9], ActorResource::Energy, 170., 1);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(702, -100., 10, 1, 0)]);
    assert_eq!(impacts(&d.seat, OWNER, OWNER), [(702, 60., 5, 0, 0)]);
    assert_eq!(hit(&b[12]).unwrap().target, ENEMY);
    assert_eq!(hit(&b[13]).unwrap().target, OWNER);
    let (_, m) = view(&mut d, path).await;
    assert_eq!((m.actors[&OWNER].hp, m.actors[&OWNER].energy), (360., 170.));
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x441fc000);
}

// Keep armor, level and wire identity fixed across the two targets. The
// temporary minion classification is only used to select the native multiplier.
async fn grumpy_charge(path: Route) {
    for (kind, damage, hp) in [
        (Kind::Hero, 0xc2d05555, 0x4443c000),
        (Kind::Minion, 0xc2505555, 0x4435a666),
    ] {
        let mut d = rank_two(SoloBotsFold, "Grumpjaw");
        d.seat.room.lock().unwrap().world.entities[d.enemy].kind = kind;
        cast(&mut d, A, 3.);
        walk(&mut d, 15);
        point_play(&batch(&d.seat, 702)[0], 1, [3f32.to_bits(), FLOOR, 0]);
        let b = batch(&d.seat, 711);
        assert_eq!(dash_to(b, 3., FLOOR), 6);
        cooldown(&b[8], 0x0e5f6713, 11.);
        owner_resource(&b[9], ActorResource::Energy, 174., 1);
        assert_eq!(
            grant_at(b, Def::GrumpjawABiteSlow, ENEMY, 4194822, 0x3d33),
            10
        );
        assert_eq!(
            impacts(&d.seat, OWNER, ENEMY),
            [(711, f32::from_bits(damage), 10, 1, 0)]
        );
        assert_eq!(hit(&b[12]).unwrap().operand.to_bits(), damage);
        let (_, m) = view(&mut d, path).await;
        assert_eq!(
            (m.actors[&OWNER].hp.to_bits(), m.actors[&OWNER].energy),
            (hp, 174.)
        );
        if kind == Kind::Hero {
            timed(
                &m,
                path,
                ENEMY,
                Def::GrumpjawABiteSlow,
                (4194822, 7010),
                (0x3d33, 737),
                (0x3c00, 737),
            );
            assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x441eb555);
        }
    }
}

async fn three_ring_circus(path: Route) {
    // The 0.3 nonhero coefficient applies to healing, not the swing.
    for (kind, play_at, hit_at, heal, hp) in [
        (Kind::Hero, 0, 14, 0x424a53c8, 0x43af4a79),
        (Kind::Minion, 8, 13, 0x4172cb00, 0x43672cb0),
    ] {
        let mut d = rank_two(BlitzBotsSolo, "Ozo");
        {
            let mut r = d.seat.room.lock().unwrap();
            r.world.entities.set_hp(0, 300.);
            r.world.entities[d.enemy].kind = kind;
        }
        target_cast(&mut d, A);
        walk(&mut d, 10);
        play(&batch(&d.seat, 702)[play_at], OWNER, ENEMY, 0);
        let b = batch(&d.seat, 704);
        cooldown(&b[hit_at - 4], 0x9642af03, 7.5);
        owner_resource(
            &b[hit_at - 3],
            ActorResource::Energy,
            f32::from_bits(0x44004f5c),
            1,
        );
        assert_eq!(
            impacts(&d.seat, OWNER, ENEMY),
            [(704, f32::from_bits(0xc2125a5a), 5, 0, 0)]
        );
        assert_eq!(
            impacts(&d.seat, OWNER, OWNER),
            [(704, f32::from_bits(heal), 5, 0, 0)]
        );
        assert_eq!(hit(&b[hit_at]).unwrap().target, ENEMY);
        assert_eq!(hit(&b[hit_at + 1]).unwrap().target, OWNER);
        let (_, m) = view(&mut d, path).await;
        assert_eq!(
            (
                m.actors[&OWNER].hp.to_bits(),
                m.actors[&OWNER].energy.to_bits()
            ),
            (hp, 0x44004f5c)
        );
    }
}

async fn acrobounce_final_hop(path: Route) {
    let mut d = rank_two(CasualAral, "Ozo");
    for n in [7, 7, 12] {
        target_cast(&mut d, B);
        walk(&mut d, n);
    }
    let b = batch(&d.seat, 704);
    owner_resource(&b[0], ActorResource::Energy, -100., 0);
    play(&b[1], OWNER, ENEMY, 3);
    owner_resource(
        &b[21],
        ActorResource::FortifiedHealth,
        f32::from_bits(0x42711745),
        0,
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [
            (704, f32::from_bits(0xc2b754a6), 10, 1, 0),
            (710, f32::from_bits(0xc2b754a6), 10, 1, 0),
            (718, f32::from_bits(0xc2f470de), 10, 1, 0)
        ]
    );
    let b = batch(&d.seat, 718);
    assert_eq!(grant_at(b, Def::FlatSpeedBoost, OWNER, 4194579, 0x4080), 2);
    assert_eq!(hit(&b[4]).unwrap().operand.to_bits(), 0xc2f470de);
    assert!(b[5].is(Opcode::ClearAbilityOverride));
    assert_eq!(grant_at(b, Def::OzoBounceSpeed, OWNER, 4194632, 0x4080), 6);
    let (_, m) = view(&mut d, path).await;
    for (def, id, wire) in [
        (Def::FlatSpeedBoost, 4194579, 7030),
        (Def::OzoBounceSpeed, 4194632, 7031),
    ] {
        timed(
            &m,
            path,
            OWNER,
            def,
            (id, wire),
            (0x4080, 763),
            (0x3e9a, 764),
        );
    }
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x445968e4);
}

async fn shroudstep_followup(path: Route) {
    let mut d = rank_two(SoloBots, "Idris");
    cast(&mut d, A, 2.);
    walk(&mut d, 5);
    d.order(Command::Attack(d.victim));
    walk(&mut d, 14);
    let b = batch(&d.seat, 702);
    point_play(&b[0], 0, [2f32.to_bits(), 0, 0]);
    assert_eq!(grant_at(b, Def::IdrisABarrier, OWNER, 4194580, 0x4000), 2);
    assert_eq!(
        grant_at(
            b,
            Def::IdrisAEmpoweredAttackAvailable,
            OWNER,
            4194583,
            0x4400
        ),
        3
    );
    point_play(&b[6], 1, [2f32.to_bits(), 0, 0]);
    owner_resource(&b[10], ActorResource::SecondaryResource, -70., 0);
    owner_resource(
        &b[11],
        ActorResource::Barrier,
        f32::from_bits(0x435e6666),
        0,
    );
    play(&batch(&d.seat, 708)[7], OWNER, RISE_ENEMY, 13);
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_ENEMY),
        [
            (712, f32::from_bits(0xc2766666), 5, 0, 0),
            (712, f32::from_bits(0xc193d70a), 5, 0, 0)
        ]
    );
    let b = batch(&d.seat, 712);
    assert_eq!(hit(&b[9]).unwrap().operand.to_bits(), 0xc193d70a);
    assert!(b[10].is(Opcode::CancelBuff));
    assert_eq!(b[10].buff_mutation().unwrap().instance, 4194583);
    cooldown(&b[11], 0x5fb5ebfd, 12.);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::IdrisABarrier,
        (4194580, 7037),
        (0x4000, 742),
        (0x3c00, 742),
    );
    assert!(active(&m, OWNER, Def::IdrisAEmpoweredAttackAvailable).is_none());
    assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), 0x4422c47c);
}

async fn troublemaker(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Reza");
    cast(&mut d, B, 6.);
    walk(&mut d, 12);
    point_play(&batch(&d.seat, 702)[0], 1, [6f32.to_bits(), FLOOR, 0]);
    let b = batch(&d.seat, 703);
    assert_eq!(
        b[6].forced_move().unwrap(),
        ForcedMove {
            actor: OWNER,
            mode: ForcedMoveMode::Dash,
            speed: 30.,
            destination: [6., f32::from_bits(FLOOR), 0.]
        }
    );
    cooldown(&b[8], 0xaf1bdced, 0.5);
    charges(&b[9], 1, 1);
    owner_resource(&b[10], ActorResource::Energy, 305., 1);
    assert_eq!(
        grant_at(b, Def::RezaBEmpoweredAttack, OWNER, 4194583, 0x4200),
        11
    );
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(703, f32::from_bits(0xc2b75555), 10, 1, 0)]
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::RezaBEmpoweredAttack,
        (4194583, 7002),
        (0x4200, 763),
        (0x40e6, 763),
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x4421d555);
}

async fn bad_mojo(path: Route) {
    for (kind, at, damage, hp) in [
        (Kind::Hero, 9, -100., 0x4438c000),
        (Kind::Minion, 7, -50., 0x4429c000),
    ] {
        let mut d = rank_two(SoloBotsFold, "Baptiste");
        d.seat.room.lock().unwrap().world.entities[d.enemy].kind = kind;
        cast(&mut d, A, 4.);
        walk(&mut d, 16);
        let b = batch(&d.seat, 702);
        assert!(b[0].is(Opcode::FirePointProjectile));
        point_play(&b[1], 0, [4f32.to_bits(), FLOOR, 0]);
        assert_eq!(b[2], Message::position(1500, 0., 0.));
        cooldown(&b[4], 0x7511f55e, 3.8);
        owner_resource(&b[5], ActorResource::Energy, 228., 1);
        let b = batch(&d.seat, 704);
        assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(704, damage, 10, 1, 0)]);
        assert_eq!(hit(&b[at]).unwrap().operand, damage);
        assert_eq!(grant_at(b, Def::BaptisteACc, ENEMY, 2098, 0x3a66), at + 1);
        if kind == Kind::Hero {
            let b = batch(&d.seat, 711);
            assert_eq!(
                grant_at(b, Def::BaptistePerkSoulStacks, OWNER, 2100, 0xbc00),
                0
            );
            assert_eq!(impacts(&d.seat, OWNER, OWNER), [(711, 20., 5, 0, 0)]);
        } else {
            assert!(impacts(&d.seat, OWNER, OWNER).is_empty());
        }
        let (_, m) = view(&mut d, path).await;
        assert_eq!(
            (m.actors[&OWNER].hp.to_bits(), m.actors[&OWNER].energy),
            (hp, 228.)
        );
        if kind == Kind::Hero {
            let bits = if path == Seek { 0x2e63 } else { 0x2e66 };
            timed(
                &m,
                path,
                ENEMY,
                Def::BaptisteACc,
                (2098, 2098),
                (0x3a66, 720),
                (bits, 720),
            );
        }
    }
}

async fn forward_barrage(path: Route) {
    let mut d = rank_two(SoloBots, "Skye");
    cast(&mut d, A, 6.);
    walk(&mut d, 66);
    let b = batch(&d.seat, 702);
    owner_resource(&b[0], ActorResource::Energy, -50., 0);
    point_play(&b[1], 0, [6f32.to_bits(), 0, 0]);
    let Fields::BuffApplication(channel) = b[3].fields().unwrap() else {
        unreachable!()
    };
    assert_eq!(
        channel.prefix,
        BuffPrefix {
            target: OWNER,
            source: OWNER,
            instance: 30001,
            definition: Def::SkyeForwardBarrage.as_raw(),
            duration_bits: 0x4200
        }
    );
    assert_eq!(
        channel.extras,
        Some(BuffExtras {
            stacks: 1,
            words: [0; 4]
        })
    );
    let shots: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter(|m| m.is(Opcode::FireDirectedProjectile))
                .map(|m| {
                    let Fields::Projectile(ProjectileAction::FireDirected(shot)) =
                        m.fields().unwrap()
                    else {
                        unreachable!()
                    };
                    assert_eq!(
                        (shot.profile_word, shot.operand, shot.slots),
                        (0x259fd523, 110, [14, 14])
                    );
                    (*tick, shot.projectile)
                })
        })
        .collect();
    assert_eq!(
        shots,
        (0..30u32)
            .map(|n| (702 + 2 * u64::from(n), 2200 + n))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_ENEMY),
        (0..30)
            .map(|n| (703 + 2 * n, -15., 10, 1, 0))
            .collect::<Vec<_>>()
    );
    cooldown(&batch(&d.seat, 762)[0], 0x43a890d8, 6.);
    let (_, m) = view(&mut d, path).await;
    assert!(active(&m, OWNER, Def::SkyeForwardBarrage).is_none());
    assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x43aa4b85);
    assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), 0x438fb99a);
}

async fn bloodsong_swings(path: Route) {
    let mut d = rank_two(BlitzBotsSolo, "Glaive");
    d.order(Command::Cast {
        slot: C,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 18);
    play(&batch(&d.seat, 702)[0], OWNER, u32::MAX, 3);
    let b = batch(&d.seat, 705);
    cooldown(&b[8], 0x1fcee4d6, 16.);
    owner_resource(&b[9], ActorResource::Energy, 370., 1);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [
            (705, f32::from_bits(0xc2bbcc68), 10, 1, 0),
            (709, f32::from_bits(0xc1d6a076), 10, 1, 0),
            (711, f32::from_bits(0xc156a076), 10, 1, 0)
        ]
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x44deccbf);
    assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x43bac148);
}

async fn gauntlet_reset(path: Route) {
    let mut d = rank_two(SoloBotsFold, "Ardan");
    cast(&mut d, C, 3.);
    walk(&mut d, 28);
    let b = batch(&d.seat, 702);
    assert_eq!(
        b[2].forced_move().unwrap(),
        ForcedMove {
            actor: OWNER,
            mode: ForcedMoveMode::Dash,
            speed: f32::from_bits(0x40400023),
            destination: [3., f32::from_bits(FLOOR), 0.]
        }
    );
    point_play(&b[3], 2, [3f32.to_bits(), FLOOR, 0]);
    cooldown(&b[12], 0xd775fc96, 105.);
    owner_resource(
        &b[13],
        ActorResource::SecondaryResource,
        f32::from_bits(0x4249999a),
        1,
    );
    let b = batch(&d.seat, 724);
    owner_resource(&b[0], ActorResource::SecondaryResource, 100., 1);
    cooldown(&b[3], 0xd875fe29, 0.);
    let (_, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    // The live handler flags the dash and retains the last absolute
    // origin. Every restored spawn gives the authoritative landing.
    assert_eq!(owner.dashing, path == Live);
    assert_eq!(
        [owner.position[0], owner.position[2]],
        if path == Live { [0., 0.] } else { [3., 0.] }
    );
    assert_eq!(owner.hp.to_bits(), 0x44518000);
}

async fn red_mist_pulses(path: Route) {
    let mut d = rank_two(CasualAral, "Hero016");
    d.order(Command::Attack(d.victim));
    for _ in 0..300 {
        walk(&mut d, 1);
        if d.seat.room.lock().unwrap().world.kit_resource(d.source) >= 60. {
            break;
        }
    }
    d.order(Command::Stop);
    d.order(Command::Cast {
        slot: C,
        target: CastTarget::SelfCast,
    });
    walk(&mut d, 22);
    let b = batch(&d.seat, 828);
    play(&b[0], OWNER, u32::MAX, 2);
    cooldown(&b[3], 0x1a1a5c73, 1.);
    let fort = Def::RonaWhirlwindFortification;
    assert_eq!(grant_at(b, fort, OWNER, 30002, 0xbc00), 4);
    stack_update(&b[9], OWNER, 30002, 2);
    for (tick, index) in [(828, 11), (838, 8), (848, 2)] {
        owner_resource(
            &batch(&d.seat, tick)[index],
            ActorResource::SecondaryResource,
            -12.5,
            0,
        );
    }
    let b = batch(&d.seat, 848);
    stack_update(&b[0], OWNER, 30002, 3);
    owner_resource(&b[1], ActorResource::FortifiedHealth, 100., 0);
    let pulses: Vec<_> = impacts(&d.seat, OWNER, ENEMY)
        .into_iter()
        .filter(|h| h.0 >= 828)
        .collect();
    assert_eq!(
        pulses,
        [838, 848].map(|t| (t, f32::from_bits(0xc2f1611a), 74, 0, 0))
    );
    let (_, m) = view(&mut d, path).await;
    let g = active(&m, OWNER, fort).unwrap();
    assert_eq!((g.prefix.instance, g.wire_instance), path.ids(30002, 7062));
    assert_eq!(
        (g.stacks, g.expires, g.prefix.duration_bits),
        (3, None, 0xbc00)
    );
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0x43eaace4);
}

delivery_routes!(
    feint_heartthrob,
    spectral_smite,
    grumpy_charge,
    three_ring_circus,
    acrobounce_final_hop,
    shroudstep_followup,
    troublemaker,
    bad_mojo,
    forward_barrage,
    bloodsong_swings,
    gauntlet_reset,
    red_mist_pulses
);
