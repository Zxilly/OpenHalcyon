//! Rank-two releases and same-tick ARAL deliveries through each client entry point.
use super::*;
use crate::transport::micro_trace_tests::replay_client_until;
use AbilitySlot::{A, B, C};
use halcyon_protocol::ForcedMoveMode;

const BLITZ_HEIGHT: u32 = 0x3be7_a8f8;

fn release_case(hero: &str, slot: AbilitySlot) -> Duel {
    let mut d = if hero == "Kensei" {
        interruptions::rise(hero)
    } else {
        Duel::new(BlitzBotsSolo, hero, 3.)
    };
    {
        let mut room = d.seat.room.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [2; 3]);
    }
    let target = match hero {
        "Grumpjaw" | "Hero009" | "Sayoc" => CastTarget::Entity(d.victim),
        "Leo" | "Kensei" => CastTarget::Point(Position { x: 12., y: 0. }),
        "Shin" => CastTarget::Point(Position { x: 7., y: 0. }),
        _ => CastTarget::Point(Position { x: 3., y: 0. }),
    };
    d.order(Command::Cast { slot, target });
    walk(&mut d, 16);
    assert_eq!(d.tick(), 718);
    d
}

fn movement(m: &Message, actor: u32, mode: ForcedMoveMode, speed: u32, destination: [u32; 3]) {
    assert!(m.is(Opcode::AutoMoveTo));
    let f = m.forced_move().unwrap();
    assert_eq!(
        (
            f.actor,
            f.mode,
            f.speed.to_bits(),
            f.destination.map(f32::to_bits)
        ),
        (actor, mode, speed, destination)
    );
}

fn dash(m: &Message, x: f32) {
    movement(
        m,
        OWNER,
        ForcedMoveMode::Dash,
        16_f32.to_bits(),
        [x.to_bits(), BLITZ_HEIGHT, 0],
    );
}

fn impact(d: &Duel, tick: u64, index: usize, bits: u32, word: u16, byte: u8) {
    let target = u32::from(wire_id(d.victim));
    assert_eq!(
        impacts(&d.seat, OWNER, target),
        [(tick, f32::from_bits(bits), word, byte, 0)]
    );
    let h = hit(&batch(&d.seat, tick)[index]).unwrap();
    assert_eq!(
        (
            h.source,
            h.target,
            h.operand.to_bits(),
            h.word,
            h.byte,
            h.flag
        ),
        (OWNER, target, bits, word, byte, 0)
    );
}

fn speed(m: &Message, bits: u32) {
    assert!(m.is(Opcode::ModifyActorAttribute));
    let a = AttributeChange::read(m).unwrap();
    assert_eq!(
        (
            a.actor,
            a.source,
            a.index,
            a.layer,
            a.set_mode,
            a.value.to_bits()
        ),
        (OWNER, u32::MAX, 18, 1, 0, bits)
    );
}

async fn grumpjaw(path: Route) {
    let mut d = release_case("Grumpjaw", C);
    play(&batch(&d.seat, 702)[0], OWNER, ENEMY, 3);
    let b = batch(&d.seat, 711);
    cooldown(&b[9], 0x105f_6a39, 60.);
    assert_eq!(grant_at(b, Def::GrumpjawEating, OWNER, 4194635, 0x4200), 11);
    assert_eq!(grant_at(b, Def::GrumpjawEaten, ENEMY, 4194892, 0x4200), 12);
    impact(&d, 711, 14, 0xc3b8_71e6, 10, 1);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::GrumpjawEating,
        (4194635, 7088),
        (0x4200, 771),
        (0x414d, 772),
    );
    timed(
        &m,
        path,
        ENEMY,
        Def::GrumpjawEaten,
        (4194892, 7089),
        (0x4200, 771),
        (0x414d, 772),
    );
    assert_eq!(m.actors[&ENEMY].position, m.actors[&OWNER].position);
}

async fn kensei(path: Route) {
    let mut d = release_case("Kensei", A);
    let b = batch(&d.seat, 702);
    movement(
        &b[7],
        OWNER,
        ForcedMoveMode::Dash,
        0x4180_0000,
        [0x4046_6666, 0x3d75_be29, 0],
    );
    delta(&b[9], ActorResource::Energy, -25.);
    point_play(&b[10], 0, [12_f32.to_bits(), 0, 0]);
    cooldown(&b[11], 0x7349_5d6f, 11.);
    impact(&d, 702, 13, 0xc291_1eb8, 5, 0);
    let (_, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    assert_eq!(
        (owner.position[0].to_bits(), owner.dashing),
        if path == Live {
            (0, true)
        } else {
            (0x4046_6666, false)
        }
    );
    let lock = active(&m, 1505, Def::RiverCombatLockout).unwrap();
    assert_eq!(
        (lock.prefix.instance, lock.wire_instance),
        path.ids(5308416, 7035)
    );
    assert_eq!(
        (lock.prefix.source, lock.prefix.duration_bits, lock.expires),
        (
            u32::MAX,
            if path == Live { 0x4500 } else { 0x4433 },
            Some(802)
        )
    );
}

async fn krul(path: Route) {
    let mut d = release_case("Hero009", A);
    let b = batch(&d.seat, 702);
    dash(&b[7], 3.);
    play(&b[9], OWNER, ENEMY, 0);
    cooldown(&b[10], 0xec35_bb90, 9.5);
    assert_eq!(
        grant_at(b, Def::KrulDeadMansRushBarrier, OWNER, 4194580, 0x4000),
        12
    );
    impact(&d, 702, 15, 0xc2cf_8788, 5, 0);
    assert_eq!(resource_at(b, ActorResource::Barrier, 0x4348_0000), 16);
    assert_eq!(
        grant_at(b, Def::KrulSpectralSmiteDebuff, ENEMY, 4194863, 0x4400),
        18
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].barrier.to_bits(), 0x4348_0000);
    timed(
        &m,
        path,
        OWNER,
        Def::KrulDeadMansRushBarrier,
        (4194580, 7088),
        (0x4000, 742),
        (0x3ccd, 743),
    );
    timed(
        &m,
        path,
        ENEMY,
        Def::KrulSpectralSmiteDebuff,
        (4194863, 7089),
        (0x4400, 782),
        (0x4266, 782),
    );
}

async fn leo(path: Route) {
    let mut d = release_case("Leo", B);
    point_play(
        &batch(&d.seat, 702)[0],
        1,
        [12_f32.to_bits(), BLITZ_HEIGHT, 0],
    );
    let b = batch(&d.seat, 713);
    speed(&b[0], 0x3f00_0000);
    dash(&b[1], 8.);
    cooldown(&b[2], 0x578d_4647, 9.5);
    assert_eq!(
        grant_at(b, Def::LeoPerkSpeedBoost, OWNER, 4194639, 0x4200),
        6
    );
    let (opening, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    assert_eq!(
        (owner.position[0], owner.dashing),
        match path {
            Live => (0., true),
            Seek => (4., true),
            Observer | Reconnect => (8., false),
        }
    );
    if path == Seek {
        dash(
            opening
                .iter()
                .find(|m| m.forced_move().is_some_and(|f| f.actor == OWNER))
                .unwrap(),
            8.,
        );
    }
    timed(
        &m,
        path,
        OWNER,
        Def::LeoPerkSpeedBoost,
        (4194639, 7088),
        (0x4200, 773),
        (0x4180, 773),
    );
}

async fn shin(path: Route) {
    let mut d = release_case("Shin", C);
    let b = batch(&d.seat, 702);
    speed(&b[0], 0x3f33_3333);
    dash(&b[1], 7.);
    point_play(&b[2], 2, [7_f32.to_bits(), BLITZ_HEIGHT, 0]);
    cooldown(&b[3], 0x3678_7d2e, 50.);
    assert_eq!(grant_at(b, Def::FlatSpeedBoost, OWNER, 4194579, 0x4400), 5);
    let (_, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    assert_eq!(
        (owner.position[0], owner.dashing),
        if path == Live {
            (0., true)
        } else {
            (7., false)
        }
    );
    timed(
        &m,
        path,
        OWNER,
        Def::FlatSpeedBoost,
        (4194579, 7087),
        (0x4400, 782),
        (0x4266, 782),
    );
}

async fn reza(path: Route) {
    let mut d = release_case("Reza", C);
    point_play(
        &batch(&d.seat, 702)[0],
        2,
        [3_f32.to_bits(), BLITZ_HEIGHT, 0],
    );
    let b = batch(&d.seat, 705);
    speed(&b[6], 0x3f7f_ffff);
    dash(&b[8], 3.);
    cooldown(&b[12], 0xae1b_db5a, 70.);
    assert_eq!(grant_at(b, Def::FlatSpeedBoost, OWNER, 4194579, 0x4600), 15);
    assert_eq!(
        grant_at(b, Def::RezaCNetherform, OWNER, 4194581, 0x4600),
        16
    );
    impact(&d, 705, 21, 0xc349_366f, 10, 1);
    assert_eq!(
        resource_at(b, ActorResource::FortifiedHealth, 0x42c8_0000),
        22
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].fortified.to_bits(), 0x42c8_0000);
    timed(
        &m,
        path,
        OWNER,
        Def::FlatSpeedBoost,
        (4194579, 7087),
        (0x4600, 825),
        (0x455a, 826),
    );
    timed(
        &m,
        path,
        OWNER,
        Def::RezaCNetherform,
        (4194581, 7088),
        (0x4600, 825),
        (0x455a, 826),
    );
}

async fn taka(path: Route) {
    let mut d = release_case("Sayoc", C);
    play(&batch(&d.seat, 702)[0], OWNER, ENEMY, 2);
    let b = batch(&d.seat, 711);
    movement(
        &b[8],
        OWNER,
        ForcedMoveMode::Dash,
        0x42a0_0000,
        [3_f32.to_bits(), BLITZ_HEIGHT, 0],
    );
    cooldown(&b[10], 0xf1cf_7d9f, 17.5);
    assert_eq!(
        grant_at(b, Def::TakaHeroicPerkKi, OWNER, 4194588, 0x4600),
        12
    );
    let stack = b[13].buff_stack().unwrap();
    assert_eq!(
        (stack.target, stack.instance, stack.count),
        (OWNER, 4194588, 2)
    );
    assert_eq!(grant_at(b, Def::MortalWound, ENEMY, 4194827, 0x4200), 14);
    impact(&d, 711, 16, 0xc38a_7cea, 5, 1);
    assert_eq!(
        grant_at(b, Def::TakaMortalWound, ENEMY, 4194846, 0x4200),
        18
    );
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::TakaHeroicPerkKi,
        (4194588, 7089),
        (0x4600, 831),
        (0x45a6, 831),
    );
    assert_eq!(active(&m, OWNER, Def::TakaHeroicPerkKi).unwrap().stacks, 2);
    timed(
        &m,
        path,
        ENEMY,
        Def::MortalWound,
        (4194827, 7090),
        (0x4200, 771),
        (0x414d, 772),
    );
    timed(
        &m,
        path,
        ENEMY,
        Def::TakaMortalWound,
        (4194846, 7091),
        (0x4200, 771),
        (0x414d, 772),
    );
}

async fn lance(path: Route) {
    let mut d = release_case("Lance", B);
    point_play(
        &batch(&d.seat, 702)[0],
        1,
        [3_f32.to_bits(), BLITZ_HEIGHT, 0],
    );
    let b = batch(&d.seat, 705);
    movement(
        &b[7],
        ENEMY,
        ForcedMoveMode::Knockback,
        0x4170_0000,
        [0x40e6_6666, BLITZ_HEIGHT, 0],
    );
    cooldown(&b[9], 0x1cae_290e, 8.5);
    assert_eq!(grant_at(b, Def::LanceGuard, OWNER, 4194676, 0x4000), 10);
    impact(&d, 705, 13, 0xc2f3_4b4b, 5, 0);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::LanceGuard,
        (4194676, 7087),
        (0x4000, 745),
        (0x3d66, 745),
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

fn cast_anchor(b: &[&Message], selector: u8, aim: [u32; 3], origin: [u32; 2], handle: u32) {
    point_play(b[0], selector, aim);
    assert_eq!(
        *b[1],
        Message::position(
            wire_id(1),
            f32::from_bits(origin[0]),
            f32::from_bits(origin[1])
        )
    );
    assert!(b[2].is(Opcode::ApplyBuffCompact));
    assert_eq!(assert_grant(b[2], Def::Revealed, OWNER, OWNER, 2.2), handle);
}

async fn idris(path: Route) {
    // ff8a37e1 #27551..61. The second play repeats the original aim and
    // departure even though the simulation already moved the actor.
    let (mut d, start) = captured("aral_idris_shroudstep_27551", 1);
    assert_eq!(d.tick(), 13);
    let b = records(&d.seat, start);
    let aim = [0xbf75_0a0a, 0x3c69_0174, 0x4063_4ad5];
    let origin = [0xc08b_761a, 0x40cf_f06c];
    delta(b[0], ActorResource::SecondaryResource, -70.);
    cast_anchor(&b[1..], 0, aim, origin, 30000);
    cast_anchor(&b[9..], 1, aim, origin, 30001);
    // The local dash is computed from the accepted point. Its endpoint
    // differs from #27562 by two ULPs in X and Z (see extractor notes).
    // The reconnect must replay this exact live launch.
    let destination = [0xbf75_0714, 0x3d19_2e1f, 0x4063_4a32];
    movement(b[12], OWNER, ForcedMoveMode::Dash, 0x4110_0146, destination);
    let launch = b[12].clone();
    let (opening, m) = view(&mut d, path).await;
    let owner = &m.actors[&OWNER];
    assert_eq!(owner.barrier.to_bits(), 0);
    assert!(active(&m, OWNER, Def::IdrisABarrier).is_none());
    timed(
        &m,
        path,
        OWNER,
        Def::IdrisAEmpoweredAttackAvailable,
        (30002, 7107),
        (0x4400, 93),
        (0x4400, 93),
    );
    timed(
        &m,
        path,
        OWNER,
        Def::IdrisRangedEmpoweredAttackAvailable,
        (4194583, 7108),
        (0x4400, 93),
        (0x4400, 93),
    );
    timed(
        &m,
        path,
        OWNER,
        Def::IdrisStaminaPaused,
        (30004, 7110),
        (0x4066, 57),
        (0x4066, 57),
    );
    let launches: Vec<_> = opening
        .iter()
        .filter(|m| m.forced_move().is_some_and(|f| f.actor == OWNER))
        .collect();
    if path == Observer {
        assert!(launches.is_empty());
        assert!(!owner.dashing);
        assert_eq!(owner.position.map(f32::to_bits), destination);
    } else {
        assert_eq!(launches, [&launch]);
        assert!(owner.dashing);
        assert_eq!(
            [owner.position[0].to_bits(), owner.position[2].to_bits()],
            origin
        );
        if path == Reconnect {
            assert!(opening.windows(2).any(|pair| pair[0]
                == Message::position(
                    wire_id(1),
                    f32::from_bits(origin[0]),
                    f32::from_bits(origin[1])
                )
                && pair[1] == launch));
        }
    }
}

async fn ringo(path: Route) {
    let mut d = buyer("Ringo", &[472, 500, 458, 460, 517]);
    let g = active(&d.seat.model, OWNER, Def::ItemMinionsFoot).unwrap();
    assert_eq!(
        (
            g.prefix.target,
            g.prefix.source,
            g.prefix.instance,
            g.prefix.duration_bits
        ),
        (OWNER, OWNER, 0x0030_1130, 0xbc00)
    );
    assert_eq!(d.seat.model.actors[&OWNER].items[&2006].template, 517);
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.tick = 40 * TICK_HZ;
        let home = r.world.entities.position(0);
        r.world.entities.set_position(
            1,
            Position {
                x: home.x + 1.,
                y: home.y,
            },
        );
    }
    d.order(Command::Attack(2));
    walk(&mut d, 15);
    d.order(Command::Stop);
    let b = batch(&d.seat, 807);
    assert!(b[2].is(Opcode::CancelBuff));
    let spent = b[2].buff_mutation().unwrap();
    assert_eq!((spent.target, spent.instance), (OWNER, g.prefix.instance));
    let h = hit(&b[3]).unwrap();
    assert_eq!(
        (
            h.source,
            h.target,
            h.operand.to_bits(),
            h.word,
            h.byte,
            h.flag
        ),
        (OWNER, ENEMY, 0xc2fa_6fb7, 5, 0, 1)
    );
    assert!(active(&d.seat.model, OWNER, Def::ItemMinionsFoot).is_none());
    assert_eq!(d.seat.model.actors[&OWNER].items[&2006].template, 517);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(1, 3)
        .unwrap();
    for item in [464, 463, 478, 474, 490] {
        request(&mut d.seat, BuyItemBody { actor: OWNER, item }.encode());
    }
    let receipt = request(
        &mut d.seat,
        BuyItemBody {
            actor: OWNER,
            item: 508,
        }
        .encode(),
    );
    crate::transport::micro_trace_tests::assert_lucky_strike(receipt);
    assert_eq!(
        records(&d.seat, 0)
            .iter()
            .filter(|m| m.is(Opcode::CancelBuff)
                && m.buff_mutation()
                    .is_some_and(|b| b.target == OWNER && b.instance == g.prefix.instance))
            .count(),
        1
    );
    let (_, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!(
        a.inventory(),
        BTreeMap::from([
            (457, 1),
            (463, 1),
            (464, 1),
            (490, 1),
            (500, 1),
            (508, 1),
            (526, 1)
        ])
    );
    assert!(!a.items.contains_key(&2006));
    assert_eq!((a.items[&2012].template, a.items[&2012].count), (508, 1));
    assert!(active(&m, OWNER, Def::ItemMinionsFoot).is_none());
}

async fn saw(path: Route) {
    // 36d93919 #20951..54. The teleport correction at tick 9 cannot
    // serve as the post-play correction on the release tick.
    let (mut d, start) = captured("aral_saw_suppressing_fire_20951", 6);
    assert_eq!(d.tick(), 14);
    let b = records(&d.seat, start);
    let i = b
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    let origin = [0x429a_c829, 0x4020_8fc0];
    delta(b[i - 1], ActorResource::Energy, -50.);
    cast_anchor(
        &b[i..],
        2,
        [0x428c_9df5, 0xb4ce_dac0, 0x4091_9031],
        origin,
        30000,
    );
    let (opening, m) = view(&mut d, path).await;
    let a = &m.actors[&OWNER];
    assert_eq!([a.position[0].to_bits(), a.position[2].to_bits()], origin);
    assert!(!a.dashing);
    if matches!(path, Live | Seek) {
        timed(
            &m,
            path,
            OWNER,
            Def::Revealed,
            (30000, 7105),
            (0x4066, 58),
            (0x4066, 58),
        );
    } else {
        assert!(active(&m, OWNER, Def::Revealed).is_none());
    }
    assert_eq!(
        opening
            .iter()
            .filter(|m| m.is(Opcode::PlayPointAbility))
            .count(),
        usize::from(path == Live)
    );
}

async fn tony(path: Route) {
    let mut d = release_case("Tony", B);
    play(&batch(&d.seat, 702)[0], OWNER, u32::MAX, 4);
    let b = batch(&d.seat, 717);
    dash(&b[14], 3.);
    play(&b[15], ENEMY, OWNER, 10);
    cooldown(&b[20], 0x8d6c_ce6d, 18.);
    assert_eq!(
        grant_at(b, Def::TonyBDamageReduction, OWNER, 4194582, 0x3a66),
        22
    );
    assert_eq!(grant_at(b, Def::Taunt, ENEMY, 4194826, 0x3ccd), 23);
    impact(&d, 717, 25, 0xc271_7485, 10, 1);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        OWNER,
        Def::TonyBDamageReduction,
        (4194582, 7090),
        (0x3a66, 733),
        (0x3a00, 733),
    );
    timed(
        &m,
        path,
        ENEMY,
        Def::Taunt,
        (4194826, 7091),
        (0x3ccd, 742),
        (0x3c9a, 742),
    );
}

async fn tony_capped(path: Route) {
    let mut d = Duel::with_setup(BlitzBotsSolo, "Tony", 3., |world| {
        world.entities.set_gold(0, 50000);
        for _ in 0..2 {
            world.purchase(1, BasicItem::Sorrowblade).unwrap();
        }
    })
    .0;
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);
    d.order(point(B, 3.));
    walk(&mut d, 16);
    let b = batch(&d.seat, 717);
    let i = grant_at(b, Def::TonyBDamageReduction, OWNER, 4194582, 0x3a66);
    assert_eq!(grant_at(b, Def::Taunt, ENEMY, 4194826, 0x4000), i + 1);
    let (_, m) = view(&mut d, path).await;
    timed(
        &m,
        path,
        ENEMY,
        Def::Taunt,
        (4194826, 7091),
        (0x4000, 757),
        (0x3fcd, 758),
    );
}

macro_rules! release_routes {
    ($module:ident, $path:ident, $($case:ident),+ $(,)?) => {
        mod $module {
            use super::*;
            $(
                #[tokio::test]
                async fn $case() {
                    super::$case($path).await;
                }
            )+
        }
    };
    ($module:ident, $path:ident) => {
        release_routes!(
            $module, $path, grumpjaw, kensei, krul, leo, shin, tony,
            tony_capped, reza, taka, lance, idris, saw, ringo
        );
    };
}

release_routes!(live, Live);
release_routes!(keyframe_seek, Seek);
release_routes!(late_observer, Observer);
release_routes!(reconnect, Reconnect);
