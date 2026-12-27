//! Capture-backed casts, controller upgrades and rank-two release checkpoints.
use super::*;
use AbilitySlot::{A, B, C};

fn buyer(hero: &str, items: &[u32]) -> Duel {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        [hero, "Gwen", "Ardan", "Alpha", "Lyra", "Malene"],
    );
    let mut seat = Client::from_room(CasualAral, rooms, room);
    seat.step(&[]);
    seat.room.lock().unwrap().world.entities.set_gold(0, 50000);
    for &item in items {
        request(&mut seat, BuyItemBody { actor: OWNER, item }.encode());
    }
    Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    }
}

fn shot(death_first: bool) -> Duel {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Caine", "Ylva", "Ardan", "Gwen", "Lyra", "Ringo"],
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        for i in 0..6 {
            r.world.entities[i].bot = false;
        }
        r.world.entities.set_position(0, Position::default());
        r.world.entities.set_position(1, Position { x: 3., y: 0. });
    }
    let mut seat = Client::from_room(CasualAral, rooms, room);
    seat.step(&[]);
    let projectile = halcyon_sim::ProjectileId::Hero(224);
    publish(
        &mut seat,
        vec![
            CombatEvent::Attack {
                source: 2,
                target: 1,
                projectile: Some(projectile),
            }
            .into(),
        ],
    );
    seat.step(&[]);
    let mut ev = seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(2, 100000.);
    let release = CombatEvent::BasicProjectile {
        source: 2,
        target: 1,
        projectile,
        release_tick: 702,
        secondary: None,
    }
    .into();
    if death_first {
        ev.push(release)
    } else {
        ev.insert(0, release)
    }
    publish(&mut seat, ev);
    if !death_first {
        seat.step(&[]);
        let hp = {
            let mut r = seat.room.lock().unwrap();
            let hp = r.world.entities.hp(0) - 50.;
            r.world.entities.set_hp(0, hp);
            hp
        };
        publish(
            &mut seat,
            vec![
                CombatEvent::Damage {
                    source: 2,
                    target: 1,
                    amount: 50.,
                    hp,
                    effect: halcyon_sim::ImpactEffect::Standard,
                    projectile: Some(projectile),
                    presentation: None,
                }
                .into(),
            ],
        );
    }
    Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    }
}

fn finishing(hp: f32) -> Duel {
    let mut d = Duel::new(CasualAral, "Reza", 1.);
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_position(2, Position::default());
        e.set_ability_ranks(0, [0; 3]);
        e.set_energy(0, 0.);
        // Give the declared target minion combat rules while retaining
        // its armor and stable wire ID for the lethal/nonlethal pair.
        e[1].kind = Kind::Minion;
        e.set_hp(1, hp);
    }
    d.seat.step(&[(3, Command::Attack(2))]);
    walk(&mut d, 3);
    d.seat.room.lock().unwrap().world.entities[0].bot = true;
    d.order(Command::Attack(2));
    walk(&mut d, 6);
    d
}

fn release(h: &str, slot: AbilitySlot) -> Duel {
    let mut d = match h {
        "Kensei" | "Idris" => interruptions::rise(h),
        "Grace" => Duel::new(SoloBotsFold, h, 3.),
        _ => Duel::new(BlitzBotsSolo, h, 3.),
    };
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_ability_ranks(0, [2; 3]);
        if h == "Grace" {
            r.world.entities[0].item_stats.crystal = 150.;
        }
    }
    let target = match (h, slot) {
        ("Grace", A) => CastTarget::Entity(d.victim),
        ("Phinn", _) => CastTarget::SelfCast,
        _ => CastTarget::Point(Position { x: 3., y: 0. }),
    };
    d.order(Command::Cast { slot, target });
    d
}

#[derive(Clone, Copy)]
enum Upgrade {
    Vamp,
    Fountain,
    Treads,
}

async fn upgrade_during_death(path: Route, upgrade: Upgrade) {
    use Def::*;
    let (hero, parts, item, cost, instance, health, controllers) = match upgrade {
        Upgrade::Vamp => (
            "Amael",
            &[499][..],
            500,
            -500.,
            2003,
            1286_f32,
            &[
                (ItemBookOfEulogiesControl, 7056, 4, 10),
                (ItemUnifiedVampControl, 7057, 5, 11),
            ][..],
        ),
        Upgrade::Fountain => (
            "Ardan",
            &[504, 501, 469][..],
            487,
            -700.,
            2005,
            1728.92,
            &[(ItemLifespring, 7055, 7, 13)][..],
        ),
        Upgrade::Treads => (
            "Ardan",
            &[478][..],
            497,
            -950.,
            2003,
            1728.92,
            &[(ItemTravelBoots, 7055, 3, 9), (ItemTravel, 7049, 4, 10)][..],
        ),
    };
    let mut d = buyer(hero, parts);
    let death = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(1, 100000.);
    for &(def, wire, _, _) in controllers {
        permanent(&d.seat.model, Live, def, periodic_instance(def, 1), wire);
    }
    publish(&mut d.seat, death);
    let buy = BuyItemBody { actor: OWNER, item }.encode();
    let b = request(&mut d.seat, buy.clone());
    assert_eq!(b[0], buy);
    assert!(b[1].is(Opcode::ModifyActorResource));
    delta(&b[1], ActorResource::SpendableGold, cost);
    let grant = if matches!(upgrade, Upgrade::Fountain) {
        9
    } else {
        7
    };
    assert_eq!(
        b[grant],
        ItemGrantBody {
            actor: OWNER,
            item,
            instance
        }
        .encode()
    );
    assert_eq!(
        b[grant - 1],
        ConsumeItemBody {
            actor: OWNER,
            instance: 2002,
            flags: 1
        }
        .encode()
    );
    assert_eq!(b.len(), controllers.last().unwrap().3 + 1);
    for &(def, wire, end, start) in controllers {
        assert!(b[end].is(Opcode::CancelBuff));
        let c = b[end].buff_mutation().unwrap();
        assert_eq!(
            (c.target, c.instance, c.change),
            (OWNER, wire, BuffChange::Cancel)
        );
        assert!(b[start].is(Opcode::ApplyBuffCompact));
        assert_eq!(assert_grant(&b[start], def, OWNER, OWNER, -1.), wire);
        // A still-live controller must never be renewed in place. There is
        // exactly one release followed by exactly one grant on this handle.
        let uses: Vec<_> = b
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                (application(m).is_some_and(|g| g.instance == wire)
                    || m.buff_mutation().is_some_and(|c| c.instance == wire))
                .then_some(i)
            })
            .collect();
        assert_eq!(uses, [end, start]);
    }
    for respawned in [false, true] {
        if respawned {
            walk(&mut d, 202);
        }
        let (_, m) = view(&mut d, path).await;
        let a = &m.actors[&OWNER];
        assert_eq!(
            a.life,
            if respawned {
                ClientLifeState::Alive
            } else {
                path.dead()
            }
        );
        assert_eq!(a.hp.to_bits(), if respawned { health.to_bits() } else { 0 });
        assert_eq!(a.items[&instance].template, item);
        for &(def, wire, _, _) in controllers {
            // Dead keyframes omit the intrinsic Travel declaration. Its
            // original logical slot must be present again on respawn.
            if path == Seek && !respawned && def == ItemTravel {
                assert!(active(&m, OWNER, def).is_none());
            } else {
                permanent(&m, path, def, periodic_instance(def, 1), wire);
            }
        }
    }
}

fn play(m: &Message, actor: u32, target: u32, selector: u8) {
    assert!(m.is(Opcode::PlayTargetAbility));
    let p = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
    assert_eq!((p.actor, p.target, p.selector), (actor, target, selector));
}

// 8033dd36 +701. The release and death belong to the same tick.
// The damage is published two ticks later against the reserved projectile.
async fn last_shot(path: Route) {
    let mut d = shot(false);
    let fire = batch(&d.seat, 702)
        .iter()
        .find(|m| m.is(Opcode::PlayTargetAbility))
        .unwrap();
    play(fire, ENEMY, OWNER, 11);
    let b = batch(&d.seat, 704);
    let sequence: Vec<_> = b
        .iter()
        .filter(|m| m.is(Opcode::FireProjectile) || m.is(Opcode::ActorDeath))
        .collect();
    assert_eq!(sequence.len(), 2);
    tracked(sequence[0], 2200, 0xe3a0_d5ba, 188, [17, 17, 16]);
    assert_eq!(*sequence[1], Message::actor_death(ENEMY, u32::MAX));
    assert_eq!(impacts(&d.seat, ENEMY, OWNER), [(706, -50., 5, 0, 0)]);
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].hp.to_bits(), 1054_f32.to_bits());
    assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0);
    assert!(!m.actors[&ENEMY].life.is_alive());
}

#[tokio::test]
async fn death_before_the_muzzle_does_not_reserve_a_shot() {
    let d = shot(true);
    let b = batch(&d.seat, 704);
    assert!(!b.iter().any(|m| m.is(Opcode::FireProjectile)));
    assert_eq!(
        b.iter()
            .filter(|m| m.is(Opcode::ActorDeath))
            .collect::<Vec<_>>(),
        [&Message::actor_death(ENEMY, u32::MAX)]
    );
    play(
        batch(&d.seat, 702)
            .iter()
            .find(|m| m.is(Opcode::PlayTargetAbility))
            .unwrap(),
        ENEMY,
        OWNER,
        11,
    );
}

#[tokio::test]
async fn reza_defers_only_the_lethal_allied_swing() {
    for lethal in [true, false] {
        let d = finishing(if lethal { 1. } else { 200. });
        let swing = batch(&d.seat, 702)
            .iter()
            .find(|m| m.is(Opcode::PlayTargetAbility))
            .unwrap();
        play(swing, 1502, ENEMY, 7);
        let b = batch(&d.seat, 706);
        let plays: Vec<_> = b
            .iter()
            .filter(|m| m.is(Opcode::PlayTargetAbility))
            .collect();
        assert_eq!(plays.len(), usize::from(!lethal));
        if !lethal {
            play(plays[0], OWNER, ENEMY, 8);
        }
        assert_eq!(
            impacts(&d.seat, 1502, ENEMY),
            [(706, f32::from_bits(0xc285_cb09), 5, 0, 0)]
        );
        let deaths: Vec<_> = b.iter().filter(|m| m.is(Opcode::ActorDeath)).collect();
        assert_eq!(deaths.len(), usize::from(lethal));
        if lethal {
            assert_eq!(*deaths[0], Message::actor_death(ENEMY, 1502));
        }
    }
}

fn timed(
    m: &WireClientModel,
    path: Route,
    actor: u32,
    definition: Def,
    ids: (u32, u32),
    live: (u16, u64),
    restored: (u16, u64),
) {
    let (logical, sent) = path.ids(ids.0, ids.1);
    let b = &m.actors[&actor].buffs[&logical];
    let (bits, end) = if path == Live { live } else { restored };
    assert_eq!(
        (
            b.prefix.target,
            b.prefix.source,
            b.prefix.definition,
            b.prefix.instance,
            b.wire_instance,
            b.prefix.duration_bits,
            b.expires
        ),
        (
            actor,
            OWNER,
            definition.as_raw(),
            logical,
            sent,
            bits,
            Some(end)
        ),
        "{path:?} {definition:?}"
    );
}

fn point_play(m: &Message, selector: u8, aim: [u32; 3]) {
    assert!(m.is(Opcode::PlayPointAbility));
    let play = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
    assert_eq!(
        (
            play.actor,
            play.selector,
            play.coordinates.map(f32::to_bits)
        ),
        (OWNER, selector, aim)
    );
}

async fn anchor(path: Route, id: &str, selector: u8, aim: [u32; 3], origin: [u32; 2], cost: f32) {
    let (seat, start) = replay_client(id);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let b = records(&d.seat, start);
    let i = b
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    assert_eq!(
        b.iter().filter(|m| m.is(Opcode::PlayPointAbility)).count(),
        1
    );
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    delta(b[i - 1], ActorResource::SecondaryResource, -cost);
    point_play(b[i], selector, aim);
    assert_eq!(
        *b[i + 1],
        Message::position(1500, f32::from_bits(origin[0]), f32::from_bits(origin[1]))
    );
    let lance = cost == 30.;
    assert!(b[i + 2].is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(b[i + 2], Def::Revealed, OWNER, OWNER, 2.2),
        if lance { 30000 } else { 100067 }
    );
    if !lance {
        assert!(b.iter().all(|m| hit(m).is_none_or(|h| h.source != OWNER)));
        assert!(b.iter().all(|m| {
            ResourceChange::read(m)
                .is_none_or(|r| r.actor != OWNER || r.resource() != ActorResource::Barrier)
        }));
    }
    let (_, m) = view(&mut d, path).await;
    if lance && selector == 0 {
        timed(
            &m,
            path,
            OWNER,
            Def::LanceStaminaPause,
            (4194675, 7062),
            (0x4033, 47),
            (0x3c99, 47),
        );
    } else {
        let p = m.actors[&OWNER].position;
        assert_eq!([p[0].to_bits(), p[2].to_bits()], origin);
        if lance {
            timed(
                &m,
                path,
                OWNER,
                Def::LanceGuard,
                (4194676, 7066),
                (0x4000, 49),
                (0x3ccd, 50),
            );
        } else {
            let end = if cost == 60. { 57 } else { 59 };
            let expected = match path {
                Live => (100067, 7107, 0x4066),
                Seek => (100067, 100067, 0x3e66),
                Observer => (7157, 7157, 0x3e66),
                Reconnect => (4194576, 7162, 0x3e66),
            };
            let g = active(&m, OWNER, Def::Revealed).unwrap();
            assert_eq!(
                (g.prefix.instance, g.wire_instance, g.prefix.duration_bits),
                expected
            );
            assert_eq!(
                (g.prefix.target, g.prefix.source, g.expires),
                (OWNER, OWNER, Some(end))
            );
            assert_eq!(m.actors[&OWNER].barrier.to_bits(), 0);
        }
    }
}

macro_rules! routes {
    ($name:ident,$path:ident) => {
        mod $name {
            use super::*;
            #[tokio::test]
            async fn book_and_unified_vamp() {
                upgrade_during_death($path, Upgrade::Vamp).await;
            }
            #[tokio::test]
            async fn lifespring_into_fountain() {
                upgrade_during_death($path, Upgrade::Fountain).await;
            }
            #[tokio::test]
            async fn travel_and_war_treads() {
                upgrade_during_death($path, Upgrade::Treads).await;
            }
            #[tokio::test]
            async fn stationary_wall() {
                anchor(
                    $path,
                    "aral_lance_wall_9517",
                    1,
                    [0xc1882c8a, 0x3b967388, 0x4024eb1a],
                    [0xc1761a55, 0xbf6b40f2],
                    30.,
                )
                .await;
            }
            #[tokio::test]
            async fn stationary_impale() {
                anchor(
                    $path,
                    "aral_lance_impale_14866",
                    0,
                    [0xc16c7888, 0x3ca5b243, 0x40a522e1],
                    [0xc134c68d, 0x4013c21f],
                    30.,
                )
                .await;
            }
            #[tokio::test]
            async fn missed_on_point() {
                anchor(
                    $path,
                    "aral_blackfeather_miss_9218",
                    1,
                    [0xc19364e8, 0xb503fe50, 0x3f97ff09],
                    [0xc15e056f, 0x40509001],
                    60.,
                )
                .await;
                anchor(
                    $path,
                    "aral_blackfeather_miss_39298",
                    1,
                    [0xc289d794, 0x30e38800, 0x41a3f2ee],
                    [0xc2860a49, 0x4190214c],
                    40.,
                )
                .await;
            }
            #[tokio::test]
            async fn ylva_last_shot_reaches_caine() {
                last_shot($path).await;
            }
        }
    };
}
routes!(live, Live);
routes!(seek, Seek);
routes!(observer, Observer);
routes!(reconnect, Reconnect);

async fn openings(d: &mut Duel) -> [(Route, WireClientModel); 4] {
    let [live, seek, observer, reconnect] = snapshots(d).await;
    [
        (Live, live),
        (Seek, seek),
        (Observer, observer),
        (Reconnect, reconnect),
    ]
}

fn grant_at(b: &[Message], def: Def, target: u32, id: u32, bits: u16) -> usize {
    let indexes: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            application(m)
                .filter(|g| g.target == target && g.instance == id)
                .map(|g| {
                    assert!(m.is(Opcode::ApplyBuffCompact));
                    assert_eq!(
                        (g.source, g.definition, g.duration_bits),
                        (OWNER, def.as_raw(), bits)
                    );
                    i
                })
        })
        .collect();
    let [index] = indexes.as_slice() else {
        panic!("{def:?}: {indexes:?}")
    };
    *index
}

fn resource_at(b: &[Message], resource: ActorResource, bits: u32) -> usize {
    let i = b
        .iter()
        .position(|m| {
            m.is(Opcode::ModifyActorResource)
                && ResourceChange::read(m).is_some_and(|r| {
                    r.actor == OWNER && r.resource() == resource && r.value.to_bits() == bits
                })
        })
        .unwrap();
    delta(&b[i], resource, f32::from_bits(bits));
    i
}

fn spell_hit(d: &Duel, tick: u64, bits: u32) -> usize {
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(tick, f32::from_bits(bits), 10, 1, 0)]
    );
    batch(&d.seat, tick)
        .iter()
        .position(|m| hit(m).is_some_and(|h| h.source == OWNER && h.target == ENEMY))
        .unwrap()
}

#[tokio::test]
async fn rise_shroudstep_separates_barrier_from_empowerment() {
    let mut d = release("Idris", A);
    let b = batch(&d.seat, 702);
    let i = grant_at(b, Def::IdrisABarrier, OWNER, 4194580, 0x4000);
    point_play(&b[i - 2], 0, [3_f32.to_bits(), 0, 0]);
    assert_eq!(
        grant_at(
            b,
            Def::IdrisAEmpoweredAttackAvailable,
            OWNER,
            4194583,
            0x4400
        ),
        i + 1
    );
    let pay = resource_at(b, ActorResource::SecondaryResource, 0xc28c_0000);
    assert!(pay > i + 1);
    assert_eq!(resource_at(b, ActorResource::Barrier, 0x435e_6666), pay + 1);
    walk(&mut d, 6);
    for (path, m) in openings(&mut d).await {
        assert_eq!(m.actors[&OWNER].barrier.to_bits(), 0x435e_6666);
        timed(
            &m,
            path,
            OWNER,
            Def::IdrisABarrier,
            (4194580, 7037),
            (0x4000, 742),
            (0x3ecd, 743),
        );
        timed(
            &m,
            path,
            OWNER,
            Def::IdrisAEmpoweredAttackAvailable,
            (4194583, 7038),
            (0x4400, 782),
            (0x4366, 782),
        );
    }
}

#[tokio::test]
async fn blitz_netherform_hides_briefly_and_fortifies_for_six_seconds() {
    let mut d = release("Reza", C);
    walk(&mut d, 6);
    let b = batch(&d.seat, 705);
    let i = grant_at(b, Def::Untargetable, OWNER, 4194573, 0x38cd);
    cooldown(&b[i - 2], 0xae1b_db5a, 70.);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(
        grant_at(b, Def::RezaCNetherform, OWNER, 4194581, 0x4600),
        i + 2
    );
    let hit = spell_hit(&d, 705, 0xc349_366f);
    assert_eq!(hit, i + 7);
    assert!(b[i + 6].is(Opcode::ModifyActorResource));
    assert_eq!(
        resource_at(b, ActorResource::FortifiedHealth, 0x42c8_0000),
        hit + 1
    );
    for (path, m) in openings(&mut d).await {
        assert_eq!(m.actors[&OWNER].fortified.to_bits(), 0x42c8_0000);
        let tail = if path == Seek {
            (0x3734, 718)
        } else {
            (0x3733, 717)
        };
        timed(
            &m,
            path,
            OWNER,
            Def::Untargetable,
            (4194573, 7086),
            (0x38cd, 718),
            tail,
        );
        timed(
            &m,
            path,
            OWNER,
            Def::RezaCNetherform,
            (4194581, 7088),
            (0x4600, 825),
            (0x45da, 826),
        );
    }
}

#[tokio::test]
async fn fold_merciless_pursuit_adds_one_unit_of_reach_during_empowerment() {
    let mut d = Duel::new(SoloBotsFold, "Catherine", 3.);
    let base = {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_ability_ranks(0, [2; 3]);
        r.world.entity_attack_range(0)
    };
    d.order(Command::Cast {
        slot: A,
        target: CastTarget::SelfCast,
    });
    let b = batch(&d.seat, 702);
    let i = grant_at(
        b,
        Def::CatherineMercilessPursuitStun,
        OWNER,
        4194583,
        0x3e00,
    );
    play(&b[i - 3], OWNER, u32::MAX, 1);
    cooldown(&b[i - 2], 0x72c2_bc67, 15.);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(
        grant_at(b, Def::TalentBonusDamageAttackSpeed, OWNER, 4194584, 0x3e00),
        i + 4
    );
    {
        let r = d.seat.room.lock().unwrap();
        assert_eq!(r.world.entity_attack_range(0), base + 1.);
    }
    walk(&mut d, 5);
    for (path, m) in openings(&mut d).await {
        timed(
            &m,
            path,
            OWNER,
            Def::CatherineMercilessPursuitStun,
            (4194583, 7001),
            (0x3e00, 732),
            (0x3d00, 732),
        );
    }
}

#[tokio::test]
async fn fold_benediction_applies_the_crystal_ratio_once() {
    let mut d = release("Grace", A);
    let b = batch(&d.seat, 702);
    let i = grant_at(b, Def::GraceAGuardOmni, OWNER, 4194645, 0x4200);
    assert_eq!(
        grant_at(b, Def::GraceAGuardOmni, OWNER, 4194582, 0x4200),
        i + 1
    );
    assert!(spell_hit(&d, 702, 0xc327_7555) > i + 1);
    walk(&mut d, 9);
    for (path, m) in openings(&mut d).await {
        for ids in [(4194645, 7002), (4194582, 7003)] {
            timed(
                &m,
                path,
                OWNER,
                Def::GraceAGuardOmni,
                ids,
                (0x4200, 762),
                (0x411a, 763),
            );
        }
    }
    // 150 crystal adds 0.075 to the passive portion alone.
    let mut combat = release("Grace", A);
    combat.seat.step(&[(combat.victim, Command::Attack(1))]);
    walk(&mut combat, 5);
    assert_eq!(
        impacts(&combat.seat, ENEMY, OWNER),
        [(707, f32::from_bits(0xc1cd_b05b), 5, 0, 0)]
    );
}

#[tokio::test]
async fn fold_intervention_releases_the_ally_heal_after_both_guards() {
    let mut d = Duel::new(SoloBotsFold, "Grace", 3.);
    {
        let mut r = d.seat.room.lock().unwrap();
        let e = &mut r.world.entities;
        e.set_position(2, Position { x: 1., y: 1. });
        e.set_hp(2, 100.);
        e.set_ability_ranks(0, [2; 3]);
        e[0].item_stats.crystal = 150.;
    }
    d.order(Command::Cast {
        slot: C,
        target: CastTarget::Entity(3),
    });
    walk(&mut d, 38);
    let start = batch(&d.seat, 702);
    let channel = grant_at(start, Def::GraceCSelfDuringChannel, OWNER, 4194646, 0x3f33);
    play(&start[channel - 1], OWNER, 1502, 2);
    let b = batch(&d.seat, 737);
    let i = grant_at(b, Def::GraceAGuardOmni, 1502, 30000, 0x3f33);
    cooldown(&b[i - 4], 0x2785_e368, 70.);
    cooldown(&b[i - 3], 0x2985_e68e, 0.);
    cooldown(&b[i - 2], 0x2885_e4fb, 0.);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(
        grant_at(b, Def::GraceAGuardOmni, OWNER, 4194582, 0x3f33),
        i + 1
    );
    assert!(b[i + 2].is(Opcode::ModifyActorResource));
    let heal = hit(&b[i + 3]).unwrap();
    assert_eq!(
        (
            heal.source,
            heal.target,
            heal.operand.to_bits(),
            heal.word,
            heal.byte,
            heal.flag
        ),
        (OWNER, 1502, 0x4437_670a, 5, 0, 0)
    );
    for (path, m) in openings(&mut d).await {
        let tail = if path == Seek {
            (0x3e99, 773)
        } else {
            (0x3e9a, 774)
        };
        timed(
            &m,
            path,
            OWNER,
            Def::GraceAGuardOmni,
            (4194582, 7024),
            (0x3f33, 773),
            tail,
        );
    }
}

#[tokio::test]
async fn blitz_polite_company_adds_health_and_defense_scaling() {
    let mut d = release("Phinn", B);
    walk(&mut d, 24);
    let b = batch(&d.seat, 717);
    let i = grant_at(
        b,
        Def::PhinnPoliteCompanyFortifiedHealth,
        OWNER,
        4194597,
        0x4000,
    );
    cooldown(&b[i - 2], 0x4e70_2312, 9.5);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(spell_hit(&d, 717, 0xc2a7_ad5c), i + 2);
    assert!(b[i + 1].is(Opcode::ModifyActorResource));
    assert_eq!(
        resource_at(b, ActorResource::FortifiedHealth, 0x4384_1306),
        i + 3
    );
    for (path, m) in openings(&mut d).await {
        assert_eq!(m.actors[&OWNER].fortified.to_bits(), 0x4384_1306);
        timed(
            &m,
            path,
            OWNER,
            Def::PhinnPoliteCompanyFortifiedHealth,
            (4194597, 7091),
            (0x4000, 757),
            (0x3e33, 757),
        );
    }
}

#[tokio::test]
async fn blitz_overwatch_lands_with_separate_barrier_and_slow_slots() {
    let mut d = release("Yates", C);
    walk(&mut d, 23);
    let b = batch(&d.seat, 721);
    let i = grant_at(b, Def::YatesCBarrier, OWNER, 4194648, 0x4200);
    cooldown(&b[i - 2], 0xd4ef_faca, 90.);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(grant_at(b, Def::Stunned, ENEMY, 4194820, 0x3a66), i + 1);
    assert_eq!(
        grant_at(b, Def::ItemProtectorContractBarrier, OWNER, 4194580, 0x4200),
        i + 2
    );
    assert_eq!(grant_at(b, Def::YatesCSlow, ENEMY, 4194822, 0x4200), i + 3);
    assert_eq!(spell_hit(&d, 721, 0xc3b0_0fa1), i + 5);
    assert!(b[i + 4].is(Opcode::ModifyActorResource));
    assert_eq!(resource_at(b, ActorResource::Barrier, 0x4409_4a3e), i + 6);
    for (path, m) in openings(&mut d).await {
        assert_eq!(m.actors[&OWNER].barrier.to_bits(), 0x4409_4a3e);
        for (actor, def, ids) in [
            (OWNER, Def::YatesCBarrier, (4194648, 7089)),
            (ENEMY, Def::YatesCSlow, (4194822, 7092)),
        ] {
            timed(&m, path, actor, def, ids, (0x4200, 781), (0x419a, 782));
        }
    }
}

#[tokio::test]
async fn blitz_grumpy_swipe_slows_before_the_crystal_hit() {
    let mut d = release("Grumpjaw", A);
    walk(&mut d, 15);
    let b = batch(&d.seat, 711);
    let i = grant_at(b, Def::GrumpjawABiteSlow, ENEMY, 4194822, 0x3d33);
    cooldown(&b[i - 2], 0x0e5f_6713, 11.);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(spell_hit(&d, 711, 0xc2a7_ad5c), i + 2);
    assert!(b[i + 1].is(Opcode::ModifyActorResource));
    for (path, m) in openings(&mut d).await {
        timed(
            &m,
            path,
            ENEMY,
            Def::GrumpjawABiteSlow,
            (4194822, 7088),
            (0x3d33, 737),
            (0x3c00, 737),
        );
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), 1807.1614_f32.to_bits());
    }
}

#[tokio::test]
async fn blitz_rocket_leap_inner_ring_stuns_before_full_damage() {
    let mut d = release("Joule", A);
    let b = batch(&d.seat, 702);
    let i = grant_at(b, Def::Stunned, ENEMY, 4194820, 0x3a66);
    point_play(&b[i - 5], 0, [0x4040_0000, 0x3be7_a8f8, 0]);
    assert!(b[i - 4].is(Opcode::EntitySpawn));
    assert!(b[i - 3].is(Opcode::ApplyBuffCompact));
    cooldown(&b[i - 2], 0x0e76_26a1, 14.);
    assert!(b[i - 1].is(Opcode::ModifyActorResource));
    assert_eq!(spell_hit(&d, 702, 0xc306_244a), i + 3);
    assert!(b[i + 1].is(Opcode::ModifyActorResource));
    assert!(b[i + 2].is(Opcode::ModifyActorResource));
    for (path, m) in openings(&mut d).await {
        timed(
            &m,
            path,
            ENEMY,
            Def::Stunned,
            (4194820, 7087),
            (0x3a66, 718),
            (0x3a66, 718),
        );
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), 1756.8583_f32.to_bits());
    }
}

#[tokio::test]
async fn rise_kensho_four_seconds_determine_capacity_and_deadline() {
    let mut d = release("Kensei", B);
    walk(&mut d, 12);
    let b = batch(&d.seat, 702);
    let i = resource_at(b, ActorResource::Energy, 0xc234_0000);
    play(&b[i + 1], OWNER, u32::MAX, 1);
    cooldown(&b[i + 2], 0x7449_5f02, 12.);
    assert_eq!(
        grant_at(b, Def::KenseiBFortifiedHealth, OWNER, 4194581, 0x4400),
        i + 4
    );
    assert!(resource_at(b, ActorResource::FortifiedHealth, 0x43b2_0000) > i + 4);
    assert_eq!(
        impacts(&d.seat, OWNER, 1505),
        [(702, f32::from_bits(0xc2b4_cccd), 5, 0, 0)]
    );
    for (path, m) in openings(&mut d).await {
        timed(
            &m,
            path,
            OWNER,
            Def::KenseiBFortifiedHealth,
            (4194581, 7036),
            (0x4400, 782),
            (0x42cd, 783),
        );
        assert_eq!(m.actors[&OWNER].fortified.to_bits(), 0x43b2_0000);
    }
}

// Re-run closure on the same frame. Each client must see one retirement
// even when both visibility reconciliation and combat observe the grant.
fn retirement(
    (queue, hero): (KnownQueue, &str),
    def: Def,
    id: u32,
    previous: (f32, u16, u64),
    replacement: (f32, u16, u64),
    elapsed: u64,
) {
    let d = Duel::new(queue, hero, 3.);
    let first = d.tick();
    let mut m = d.seat.model.clone();
    let mut room = d.seat.room.lock().unwrap();
    let mirror = &mut room.scene_views[0].mirror;
    let grant = |seconds| {
        BuffApplication {
            prefix: BuffPrefix::timed_self(OWNER, id, def, seconds),
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap()
    };
    let old = grant(previous.0);
    assert!(old.is(Opcode::ApplyBuffCompact));
    assert_eq!(application(&old).unwrap().duration_bits, previous.1);
    mirror.observe_sent(&old, first);
    m.ingest(&[old], first);
    assert_eq!(
        m.actors[&OWNER].buffs[&id].expires,
        Some(first + previous.2)
    );
    assert_eq!(mirror.get(1).unwrap().active_buffs[&id], first + previous.2);
    let at = first + elapsed;
    let mut frame = crate::replication::SeatTickFrame::default();
    let new = grant(replacement.0);
    frame.phase4_impacts_health.push(new.clone());
    for _ in 0..2 {
        mirror.close_replaced_grants(at, &mut frame, &[def]);
    }
    let b = frame.into_combined();
    let cancel = BuffMutation {
        target: OWNER,
        instance: id,
        change: BuffChange::Cancel,
        padding: &[0; 6],
    }
    .to_message()
    .unwrap();
    assert_eq!(b, [cancel, new]);
    assert!(b[0].is(Opcode::CancelBuff));
    assert_eq!(grant_at(&b, def, OWNER, id, replacement.1), 1);
    m.ingest(&b, at);
    let g = active(&m, OWNER, def).unwrap();
    assert_eq!(
        (
            g.prefix.source,
            g.prefix.instance,
            g.prefix.duration_bits,
            g.expires
        ),
        (OWNER, id, replacement.1, Some(at + replacement.2))
    );
}

#[tokio::test]
async fn blitz_wind_blur_retires_on_the_fractional_fourth_tick() {
    retirement(
        (BlitzBotsSolo, "Karas"),
        Def::KarasWindBlur,
        8977,
        (0.15, 0x30cd, 4),
        (0.15, 0x30cd, 4),
        4,
    );
}
#[tokio::test]
async fn fold_rose_offensive_retires_the_previous_defense_once() {
    retirement(
        (SoloBotsFold, "Blackfeather"),
        Def::BlackfeatherUltBonusDefense,
        28855,
        (0.4, 0x3666, 8),
        (0.9, 0x3b33, 18),
        6,
    );
}
#[tokio::test]
async fn fold_intervention_retires_the_remaining_benediction_guard() {
    retirement(
        (SoloBotsFold, "Grace"),
        Def::GraceAGuardOmni,
        24321,
        (3., 0x4200, 60),
        (1.8, 0x3f33, 36),
        55,
    );
}

#[path = "release_windows.rs"]
mod release_windows;

#[path = "cast_delivery.rs"]
mod cast_delivery;
