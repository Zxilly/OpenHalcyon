//! Rank-driven effects and overlapping deliveries at live and restored checkpoints.
use super::*;
use halcyon_sim::{Event, ItemEvent};

const ARAL_FLOOR: u32 = 0x3d19_2e1f;

pub(super) fn rank_two(queue: KnownQueue, hero: &str) -> Duel {
    let d = if queue == SoloBots {
        interruptions::rise(hero)
    } else {
        Duel::new(queue, hero, 2.)
    };
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);
    d
}

fn motion(m: &Message, actor: u32, mode: ForcedMoveMode, speed: f32, x: f32, height: u32) {
    assert!(m.is(Opcode::AutoMoveTo));
    assert_eq!(
        m.forced_move().unwrap(),
        ForcedMove {
            actor,
            mode,
            speed,
            destination: [x, f32::from_bits(height), 0.]
        }
    );
}

async fn suppressing_fire(path: Route) {
    // 36d93919 #20951..55. The match-local handles 0x23ae/0x23af
    // are allocated consecutively after the replay's shorter setup.
    const SOUND: u16 = 448;
    let (seat, start) = replay_client("aral_saw_suppressing_fire_20951");
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let b = batch(&d.seat, 14);
    delta(&b[0], ActorResource::Energy, -50.);
    point_play(&b[1], 2, [0x428c9df5, 0xb4cedac0, 0x40919031]);
    assert_eq!(
        b[2],
        Message::position(1500, f32::from_bits(0x429ac829), f32::from_bits(0x40208fc0))
    );
    assert_eq!(grant_at(b, Def::Revealed, OWNER, 30000, 0x4066), 3);
    let sound = BuffPrefix {
        target: OWNER,
        source: OWNER,
        instance: 30001,
        definition: SOUND,
        duration_bits: 0x4200,
    };
    assert!(b[4].is(Opcode::ApplyBuffCompact));
    assert_eq!(application(&b[4]), Some(sound));
    assert!(b[5].is(Opcode::FireDirectedProjectile));
    let Fields::Projectile(ProjectileAction::FireDirected(shot)) = b[5].fields().unwrap() else {
        unreachable!()
    };
    assert_eq!(
        (shot.projectile, shot.profile_word, shot.operand, shot.slots),
        (2200, 0x97210b3e, 101, [16, 16])
    );
    assert_eq!(
        shot.values.map(f32::to_bits),
        [
            0x429ac829, 0, 0x40208fc0, 0xbf75ff78, 0x3e8db7e3, 0xbf75ff78, 0x3e8db7e3, 0x41e00000
        ]
    );
    let sounds = |m: &Message| application(m).filter(|g| g.definition == SOUND);
    assert_eq!(
        records(&d.seat, start)
            .into_iter()
            .filter_map(sounds)
            .collect::<Vec<_>>(),
        [sound]
    );
    let (opening, model) = view(&mut d, path).await;
    let sounds_sent: Vec<_> = opening.iter().filter_map(sounds).collect();
    let playing: Vec<_> = model.actors[&OWNER]
        .buffs
        .values()
        .filter(|g| g.prefix.definition == SOUND)
        .map(|g| (g.prefix, g.wire_instance, g.expires))
        .collect();
    // Seek replays the residual grant. Fresh seats do not retrigger a cast sound.
    match path {
        Live => {
            assert_eq!(sounds_sent, [sound]);
            assert_eq!(playing, [(sound, 7106, Some(74))]);
        }
        Seek => {
            let remaining = BuffPrefix {
                duration_bits: 0x409a,
                ..sound
            };
            assert_eq!(sounds_sent, [remaining]);
            assert_eq!(playing, [(remaining, 30001, Some(75))]);
        }
        Reconnect | Observer => {
            assert!(sounds_sent.is_empty());
            assert!(playing.is_empty());
        }
    }
}

#[tokio::test]
async fn tripwire() {
    let mut d = rank_two(SoloBotsFold, "Silvernail");
    cast(&mut d, A, 3.);
    walk(&mut d, 12);
    cast(&mut d, A, 1.);
    walk(&mut d, 10);
    let stakes = [(702, 3f32, 40000, 1, 168.), (715, 1f32, 40001, 0, 133.)];
    for (tick, x, id, charges, energy) in stakes {
        let b = batch(&d.seat, tick);
        point_play(&b[0], 2, [x.to_bits(), FLOOR, 0]);
        assert!(b[1].is(Opcode::EntitySpawn));
        let (spawn, _) = EntitySpawnBody::read_padded(&b[1].body).unwrap();
        assert_eq!(
            (spawn.template, spawn.skin, spawn.actor, spawn.position),
            (433, 0xf4ecac3f, id, [x, f32::from_bits(0x3d75be29), 0.])
        );
        assert_eq!(
            b[2],
            halcyon_protocol::PlayPfxAtLocation {
                effect_key: 0xf5ad877e,
                actor: OWNER,
                position: [x, 0., 0.],
                unknown_word: 0,
                padding: None
            }
            .to_message()
        );
        cooldown(&b[3], 0x5f70e4bf, 0.5);
        assert_eq!(
            b[4],
            ModifyAbilityChargesBody {
                owner: OWNER,
                ability_slot: 2,
                operand: charges,
                mode: 1
            }
            .encode_padded()
        );
        let set = ResourceChange::read(&b[5]).unwrap();
        assert_eq!(
            (set.actor, set.resource(), set.set_mode, set.value),
            (OWNER, ActorResource::Energy, 1, energy)
        );
    }
    let b = batch(&d.seat, 723);
    assert_eq!(grant_at(b, Def::Slow, ENEMY, 4194822, 0x3c00), 7);
    assert_eq!(grant_at(b, Def::Silence, ENEMY, 4194823, 0x3e00), 8);
    assert_eq!(spell_hit(&d, 723, 0xc2c80000), 9);
    for (path, m) in openings(&mut d).await {
        for (_, x, id, _, _) in stakes {
            let stake = &m.actors[&id];
            assert_eq!(
                (stake.template, stake.position),
                (433, [x, f32::from_bits(0x3d75be29), 0.])
            );
        }
        timed(
            &m,
            path,
            ENEMY,
            Def::Slow,
            (4194822, 7018),
            (0x3c00, 743),
            (0x3b33, 743),
        );
        timed(
            &m,
            path,
            ENEMY,
            Def::Silence,
            (4194823, 7019),
            (0x3e00, 753),
            (0x3d9a, 754),
        );
        assert_eq!(m.actors[&OWNER].energy.to_bits(), 0x43075c29);
    }
}

// 8033dd36 +829 at 379.75 s. The handler preserves the filled fraction
// on each energy maximum change, so paying before the upgrade scales the cost.
#[tokio::test]
async fn harvest_before_valkyrie() {
    let mut d = buyer("Reim", &[472, 459]);
    let upgrade = {
        let mut r = d.seat.room.lock().unwrap();
        let buy = r.world.purchase(1, BasicItem::EveOfHarvest).unwrap();
        let energy = r.world.entities.energy(0);
        assert_eq!(energy, 586.);
        r.world.entities.set_energy(0, energy - 125.);
        Event::Item(ItemEvent::Purchase(buy))
    };
    publish(
        &mut d.seat,
        vec![
            upgrade,
            Event::Combat(CombatEvent::CastStarted {
                source: 1,
                slot: C,
                target: CastTarget::Point(Position::default()),
                windup_ticks: 0,
                energy_spent: Some(125.),
                selector_override: None,
                aim_height: None,
            }),
        ],
    );
    let b = batch(&d.seat, 4);
    delta(&b[0], ActorResource::SpendableGold, -2000.);
    for (index, stat, value) in [
        (1, NativeItemStat::Energy, -100.),
        (2, NativeItemStat::EnergyRegen, -1.5),
        (4, NativeItemStat::CrystalPower, -15.),
        (7, NativeItemStat::CrystalPower, 60.),
        (8, NativeItemStat::Energy, 300.),
        (9, NativeItemStat::EnergyRegen, 4.),
    ] {
        assert_eq!(
            b[index],
            AttributeChange {
                actor: OWNER,
                source: u32::MAX,
                index: stat.wire_index(),
                layer: 1,
                set_mode: 0,
                value
            }
            .message()
        );
    }
    for (i, instance) in [(3, 2002), (5, 2003)] {
        assert_eq!(
            b[i],
            ConsumeItemBody {
                actor: OWNER,
                instance,
                flags: 1
            }
            .encode()
        );
    }
    assert_eq!(
        b[6],
        ItemGrantBody {
            actor: OWNER,
            item: 511,
            instance: 2004
        }
        .encode()
    );
    assert_eq!(b.iter().filter(|m| m.is(Opcode::ItemGrant)).count(), 1);
    for (i, def, handle) in [
        (10, Def::ItemEveOfHarvestControl, 3150132),
        (12, Def::ItemHighVamp, 3150152),
        (13, Def::ItemUnifiedVampControl, 3150153),
    ] {
        assert_eq!(grant_at(b, def, OWNER, handle, 0xbc00), i);
    }
    // ff8a37e1 #62273: 307 is an extended grant carrying the maximum.
    // The following 0443 publishes the level-dependent balance.
    assert!(b[11].is(Opcode::ApplyBuffExtended));
    let Fields::BuffApplication(meter) = b[11].fields().unwrap() else {
        unreachable!()
    };
    assert_eq!(
        meter.prefix,
        BuffPrefix {
            target: OWNER,
            source: OWNER,
            instance: 3150131,
            definition: Def::ItemEveOfHarvest.as_raw(),
            duration_bits: 0xbc00
        }
    );
    assert_eq!(
        meter.extras,
        Some(BuffExtras {
            stacks: 800,
            words: [0; 4]
        })
    );
    assert!(b[14].is(Opcode::ModifyBuffStack));
    let stack = b[14].buff_stack().unwrap();
    assert_eq!(
        (stack.target, stack.instance, stack.count),
        (OWNER, 3150131, 509)
    );
    delta(&b[15], ActorResource::Energy, -125.);
    point_play(&b[16], 2, [0, ARAL_FLOOR, 0]);
    assert_eq!(b[17], Message::position(1500, -78.18, 0.88));
    assert_eq!(grant_at(b, Def::Revealed, OWNER, 30000, 0x4066), 18);
    for (path, m) in openings(&mut d).await {
        let a = &m.actors[&OWNER];
        assert_eq!(a.energy.to_bits(), 0x43e68000);
        let meter = active(&m, OWNER, Def::ItemEveOfHarvest).unwrap();
        assert_eq!(
            (meter.prefix.instance, meter.wire_instance),
            path.ids(3150131, 7056)
        );
        assert_eq!((meter.stacks, meter.expires), (509, None));
        assert_eq!(a.items[&2004].template, 511);
        assert!(!a.items.contains_key(&2002));
        assert!(!a.items.contains_key(&2003));
    }
}

fn aral_duel(roster: [&str; 6]) -> Duel {
    let (rooms, room) = aral_room_with_heroes(FIRST_SEED, roster);
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        for (i, x) in [0., 6., 16., 16., 16., 16.].into_iter().enumerate() {
            r.world.entities[i].bot = false;
            r.world.entities.set_position(i, Position { x, y: 0. });
            r.world.entities.set_ability_ranks(i, [2; 3]);
        }
    }
    let mut seat = Client::from_room(CasualAral, rooms, room);
    seat.step(&[]);
    Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    }
}

// 1106a106 +829. Wolf's Maw catches the first frame of the timed dash.
// Its pull ends well before Anka's original movement deadline.
async fn wolfs_maw(path: Route) {
    let mut d = aral_duel(["Yates", "Anka", "Ardan", "Lance", "Lyra", "Ringo"]);
    cast(&mut d, A, 9.);
    walk(&mut d, 3);
    d.seat.step(&[(
        d.victim,
        Command::Cast {
            slot: C,
            target: CastTarget::Point(Position { x: 2., y: 0. }),
        },
    )]);
    let launch = batch(&d.seat, 702);
    delta(&launch[0], ActorResource::Energy, -80.);
    point_play(&launch[1], 0, [9f32.to_bits(), ARAL_FLOOR, 0]);
    directed(&launch[2], 2200, 0xe0f71090, 185, 16, 0., 26.);
    motion(
        &batch(&d.seat, 706)[9],
        ENEMY,
        ForcedMoveMode::Dash,
        4. / 0.6,
        2.,
        ARAL_FLOOR,
    );
    walk(&mut d, 4);
    motion(
        &batch(&d.seat, 707)[7],
        ENEMY,
        ForcedMoveMode::Knockback,
        35.,
        1.2,
        ARAL_FLOOR,
    );
    for tick in 710..=722 {
        through(&mut d, tick);
        assert_eq!(
            d.seat.room.lock().unwrap().world.entities.position(1),
            Position { x: 1.2, y: 0. }
        );
    }
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(706, f32::from_bits(0xc342c9f1), 10, 1, 0)]
    );
    assert_eq!(
        impacts(&d.seat, ENEMY, OWNER),
        [(709, f32::from_bits(0xc2c9f6ff), 10, 1, 0)]
    );
    let (_, m) = view(&mut d, path).await;
    let a = &m.actors[&ENEMY];
    // Live tracks the forced move from the last absolute position.
    assert_eq!(
        (a.position, a.dashing),
        (
            [
                if path == Live { 6. } else { 1.2 },
                f32::from_bits(ARAL_FLOOR),
                0.
            ],
            path == Live
        )
    );
    assert_eq!(a.hp.to_bits(), 0x447609ad);
}

// 1106a106, 568.35..568.95. Three recipients see Leo again exactly
// when the first slow expires. Exercise both orders of initial reservation.
#[tokio::test]
async fn grenade_slow() {
    use crate::replication::wire_buffs::SharedWireBuffInstances;
    const LEO: u32 = 1504;
    const WARHAWK: u32 = 1505;
    let mut d = aral_duel(["Yates", "Anka", "Ardan", "Lance", "Leo", "Warhawk"]);
    for (_, opening) in openings(&mut d).await {
        assert_eq!(
            opening.actors[&LEO].template,
            u32::from(EntityTemplate::Leo.as_raw())
        );
        assert_eq!(
            opening.actors[&WARHAWK].template,
            u32::from(EntityTemplate::Warhawk.as_raw())
        );
        let grant = |instance| {
            BuffApplication {
                prefix: BuffPrefix {
                    target: LEO,
                    source: WARHAWK,
                    instance,
                    definition: Def::Slow.as_raw(),
                    duration_bits: 0x30cd,
                },
                extras: None,
                suffix: &[],
            }
            .to_message()
            .unwrap()
        };
        let cancel = |instance| {
            BuffMutation {
                target: LEO,
                instance,
                change: BuffChange::Cancel,
                padding: &[0; 6],
            }
            .to_message()
            .unwrap()
        };
        let key = periodic_instance(Def::Slow, 5);
        assert_eq!(Def::Slow.as_raw(), 35);
        let pulse = [cancel(key), grant(key)];
        for first in [0, 1] {
            let table = SharedWireBuffInstances::default();
            let mut seats: [_; 6] = std::array::from_fn(|_| opening.clone());
            for (tick, next) in [(11367, 7000), (11371, 7001), (11375, 7002), (11379, 7003)] {
                table.set_tick(tick);
                for offset in 0..6 {
                    let i = (first + offset) % 6;
                    let continuous = matches!(i, 1 | 2 | 4);
                    if tick == 11367 && !continuous {
                        continue;
                    }
                    let fresh = tick == 11367 || tick == 11371 && !continuous;
                    let rows = if fresh { &pulse[1..] } else { &pulse[..] };
                    let peer = Viewer::Peer(1500 + i as u64);
                    let wire = table
                        .reserve_for(peer, rows)
                        .rewritten(rows)
                        .unwrap()
                        .into_owned();
                    if fresh {
                        assert_eq!(wire, [grant(next)]);
                    } else {
                        assert_eq!(wire, [cancel(next - 1), grant(next)]);
                    }
                    let m = &mut seats[i];
                    m.ingest(&wire, tick);
                    let slows: Vec<_> = m.actors[&LEO]
                        .buffs
                        .values()
                        .filter(|g| g.prefix.definition == 35)
                        .map(|g| (g.prefix, g.wire_instance, g.expires))
                        .collect();
                    assert_eq!(
                        slows,
                        [(application(&grant(next)).unwrap(), next, Some(tick + 4))]
                    );
                }
            }
        }
    }
}

// Fold d0f36fff. Time the attack so that Kinetic's tracer
// arrives with the base tower's first shot on Joule.
#[tokio::test]
async fn shielded_tracer() {
    const TOWER: u32 = 2013;
    const JOULE: u32 = 1502;
    let (rooms, _, room, _, _) = confirm_seeded_solo_room(
        SoloBotsFold.as_str(),
        Some(["Grace", "Kinetic", "Joule", "Lance", "Lyra", "Ringo"]),
        None,
        Some(FIRST_SEED),
    );
    let pos = {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        // Supply the flask without changing Fold's projectile or turret rules.
        let mut starter = halcyon_sim::World::new(7, 6);
        starter.use_six_human_roster().unwrap();
        starter.use_aral_lane().unwrap();
        r.world.entities[2].aral_inventory = starter.entities[2].aral_inventory.take();
        for i in 0..6 {
            r.world.entities[i].bot = false;
            r.world.practice_add_levels(i as u32 + 1, 11).unwrap();
        }
        let e = &mut r.world.entities;
        let tower = e
            .iter()
            .position(|e| e.type_id == EntityTemplate::HfBaseTurret.as_raw() && e.team != 0)
            .unwrap();
        let mut p = e.position(tower);
        p.y += 4.;
        e.set_position(2, p);
        e.set_position(
            1,
            Position {
                x: p.x + 4.,
                y: p.y,
            },
        );
        e.set_ability_ranks(1, [1; 3]);
        e.set_position(0, Position::default());
        e.set_ability_ranks(0, [5, 1, 1]);
        e[0].item_stats.crystal = 54.545456;
        p
    };
    let mut d = Duel {
        seat: Client::from_room(SoloBotsFold, rooms, room),
        source: 1,
        victim: 2,
        enemy: 1,
    };
    d.seat.step(&[
        (3, Command::ActivateHealingFlask { instance: 2000 }),
        (
            2,
            Command::Cast {
                slot: A,
                target: CastTarget::Point(pos),
            },
        ),
    ]);
    walk(&mut d, 2);
    d.seat.step(&[(2, Command::Attack(3))]);
    walk(&mut d, 13);
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_position(2, Position::default());
        r.world.entities.set_position(0, pos);
    }
    walk(&mut d, 65);
    let b = batch(&d.seat, 701);
    play(&b[35], TOWER, JOULE, 1);
    assert_eq!(
        assert_grant(&b[39], Def::ItemHealingFlask, JOULE, JOULE, 5.),
        4195183
    );
    play(&batch(&d.seat, 704)[6], TOWER, JOULE, 0);
    tracked(&batch(&d.seat, 709)[0], 2202, 0x52913acf, 143, [18, 18, 19]);
    tracked(&batch(&d.seat, 710)[6], 2203, 0x1813fa9a, 112, [13, 13, 19]);
    let losses: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(ResourceChange::read)
                .filter(|r| r.actor == JOULE && r.resource() == ActorResource::Barrier)
                .map(move |r| (*t, r.value.to_bits(), r.set_mode))
        })
        .collect();
    assert_eq!(
        losses,
        [
            (701, 0x43fa0000, 0),
            (704, 0xc29d4074, 0),
            (709, 0xc241fd88, 0),
            (716, 0xc31efdf8, 0),
            (722, 0xc241fd84, 0)
        ]
    );
    let b = batch(&d.seat, 716);
    assert_eq!(
        ResourceChange::read(&b[1]).unwrap().value.to_bits(),
        0xc31efdf8
    );
    let Fields::Projectile(ProjectileAction::Detonate {
        projectile,
        position,
        flag,
        ..
    }) = b[2].fields().unwrap()
    else {
        panic!("missing tracer arrival")
    };
    assert_eq!((projectile, position, flag), (2202, [54., 0.5, 6.92], 1));
    assert!(impacts(&d.seat, TOWER, JOULE).is_empty());
    assert!(impacts(&d.seat, ENEMY, JOULE).is_empty());
    play(&batch(&d.seat, 721)[0], TOWER, OWNER, 1);
    for (tick, id) in [(730, 2206), (750, 2207), (770, 2208)] {
        play(&batch(&d.seat, tick - 6)[0], TOWER, OWNER, 0);
        tracked(&batch(&d.seat, tick)[6], id, 0x1813fa9a, 112, [13, 13, 17]);
    }
    let capped = f32::from_bits(0xc396a3e4);
    assert_eq!(
        impacts(&d.seat, TOWER, OWNER),
        [
            (736, f32::from_bits(0xc3599766), 5, 3, 0),
            (756, capped, 5, 3, 0),
            (776, capped, 5, 3, 0)
        ]
    );
    for (path, m) in openings(&mut d).await {
        let ally = &m.actors[&JOULE];
        assert_eq!(
            (ally.hp.to_bits(), ally.barrier.to_bits()),
            (0x451b70a4, 0x4325630b)
        );
        assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x44d35db2);
        let flask = active(&m, JOULE, Def::ItemHealingFlask).unwrap();
        assert_eq!(
            (flask.prefix.instance, flask.wire_instance),
            path.ids(4195183, 7001)
        );
        assert_eq!(
            (flask.prefix.duration_bits, flask.expires),
            if path == Live {
                (0x4500, Some(801))
            } else {
                (0x3b9a, Some(802))
            }
        );
    }
}

delivery_routes!(suppressing_fire, wolfs_maw);
