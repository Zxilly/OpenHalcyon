//! Rank-two releases and controller lifetimes at each delivery boundary.
use super::*;
use halcyon_protocol::{BuffMutation, ForcedMoveMode};

const FLOOR: u32 = 0x3be7_a8f8;
const RISE_ENEMY: u32 = 1505;

fn cast(d: &mut Duel, slot: AbilitySlot, x: f32) {
    d.order(Command::Cast {
        slot,
        target: CastTarget::Point(Position { x, y: 0. }),
    });
}

fn point(b: &[Message], selector: u8, x: f32, height: u32) -> usize {
    let i = b
        .iter()
        .position(|m| m.is(Opcode::PlayPointAbility))
        .unwrap();
    point_play(&b[i], selector, [x.to_bits(), height, 0]);
    i
}

fn dash_to(b: &[Message], x: f32, height: u32) -> usize {
    let i = b.iter().position(|m| m.is(Opcode::AutoMoveTo)).unwrap();
    let f = b[i].forced_move().unwrap();
    assert_eq!(
        (
            f.actor,
            f.mode,
            f.speed.to_bits(),
            f.destination.map(f32::to_bits)
        ),
        (
            OWNER,
            ForcedMoveMode::Dash,
            16f32.to_bits(),
            [x.to_bits(), height, 0]
        )
    );
    i
}

#[tokio::test]
async fn super_kick() {
    let mut d = Duel::new(BlitzBotsSolo, "Amael", 3.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_ability_ranks(0, [2; 3]);
    cast(&mut d, C, 7.);
    walk(&mut d, 12);
    let b = batch(&d.seat, 702);
    let i = dash_to(b, 7., FLOOR);
    play(&b[i + 1], OWNER, ENEMY, 2);
    assert_eq!(grant_at(b, Def::Revealed, OWNER, 30000, 0x4066), i + 2);
    cooldown(&b[i + 3], 0x5e4827e0, 65.);
    for (path, m) in openings(&mut d).await {
        let a = &m.actors[&OWNER];
        assert_eq!(
            a.position,
            [
                if path == Live { 0. } else { 7. },
                f32::from_bits(FLOOR),
                0.
            ]
        );
        assert_eq!(a.energy.to_bits(), 0x43be0000);
    }
}

fn growth() -> Duel {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Idris", "Varya", "Lyra", "Lance", "Alpha", "Gwen"],
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        for i in 0..6 {
            r.world.entities[i].bot = false;
        }
        r.world.practice_add_levels(2, 3).unwrap();
        let e = &mut r.world.entities;
        // Sixteen 0.18 pulses cross 150 XP. The next one levels Varya on detach.
        e.set_xp(1, 147.2);
        e.set_position(0, Position::default());
        e.set_position(1, Position { x: 3., y: 0. });
        e.set_ability_ranks(0, [2; 3]);
    }
    let seat = Client::from_room(CasualAral, rooms, room);
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    d.seat.step(&[]);
    d.order(Command::Cast {
        slot: C,
        target: CastTarget::Entity(2),
    });
    walk(&mut d, 31);
    assert_eq!(d.tick(), 733);
    assert_eq!(d.seat.room.lock().unwrap().world.entities.level(1), 7);
    d.seat.step(&[]);
    d
}

#[tokio::test]
async fn growth_before_detach() {
    let mut d = growth();
    let b = batch(&d.seat, 734);
    assert_eq!(b.len(), 18);
    for (i, resource, bits, flags) in [
        (0, ActorResource::Hp, 0x3eef1aa0, [1, 0]),
        (1, ActorResource::SpendableGold, 0x3fc00000, [0, 0]),
        (2, ActorResource::Experience, 0x3e3851eb, [1, 0]),
    ] {
        assert_eq!(
            b[i],
            ResourceChange {
                actor: ENEMY,
                value: f32::from_bits(bits),
                index: resource.raw(),
                set_mode: 0,
                flags
            }
            .message()
        );
    }
    assert_eq!(
        b[3],
        LevelUpBody {
            actor: ENEMY,
            operand: 1
        }
        .encode_padded()
    );
    assert_eq!(
        b[4],
        AttributeChange {
            actor: ENEMY,
            source: u32::MAX,
            value: 160.,
            index: 39,
            layer: 0,
            set_mode: 1
        }
        .message()
    );
    assert_eq!(grant_at(b, Def::Revealed, OWNER, 100034, 0x4066), 5);
    for (i, actor, id) in [
        (6, OWNER, 30005),
        (8, OWNER, 30006),
        (10, OWNER, 30008),
        (11, OWNER, 30009),
        (12, OWNER, 30010),
        (13, ENEMY, 30004),
    ] {
        let end = b[i].buff_mutation().unwrap();
        assert_eq!(
            (end.target, end.instance, end.change),
            (actor, id, BuffChange::Cancel)
        );
    }
    cooldown(&b[7], 0x5db5e8d7, 90.);
    assert!(b[9].is(Opcode::CancelAutoOrbit));
    assert_eq!(
        assert_grant(&b[14], Def::RevealToBestowersTeam, ENEMY, OWNER, 1.5),
        30017
    );
    assert_eq!(
        grant_at(b, Def::RevealToBestowersTeam, ENEMY, 30018, 0x3e00),
        15
    );
    assert_eq!(
        b[16],
        Message::health_impact(ENEMY, OWNER, f32::from_bits(0xc2955c15), 10, 1, 0)
    );
    assert_eq!(
        grant_at(b, Def::IdrisStaminaPaused, OWNER, 30019, 0x4066),
        17
    );
    for (_, m) in openings(&mut d).await {
        let victim = &m.actors[&ENEMY];
        assert_eq!(
            (victim.level, victim.hp.to_bits(), victim.energy.to_bits()),
            (8., 0x449e5e81, 0x44a28000)
        );
    }
}

// 8033dd36 #23737..42. Ground reach accepts the raw height even
// though the three-dimensional distance exceeds seven units.
#[tokio::test]
async fn heliogenesis() {
    let (seat, start) = replay_client("aral_celeste_heliogenesis_23739");
    let mut d = Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    };
    let aim = [0x42263ed5, 0x3c2df482, 0x40fca1c4];
    let origin = [0x420a50bc, 0x40ecd455];
    let b = records(&d.seat, start);
    let plays: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.is(Opcode::PlayPointAbility).then_some(i))
        .collect();
    let [i] = plays[..] else {
        panic!("unexpected Heliogenesis plays {plays:?}")
    };
    assert_eq!(
        ResourceChange::read(b[i - 1]).unwrap(),
        ResourceChange {
            actor: OWNER,
            value: -40.,
            index: ActorResource::Energy.raw(),
            set_mode: 0,
            flags: [1, 0]
        }
    );
    point_play(b[i], 0, aim);
    let [x, z] = origin.map(f32::from_bits);
    assert_eq!(*b[i + 1], Message::position(1500, x, z));
    assert!(b[i + 2].is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(b[i + 2], Def::Revealed, OWNER, OWNER, 2.2),
        30000
    );
    // #23743..49 declares the star on the ground at the unchanged XZ.
    assert!(b[i + 3].is(Opcode::EntitySpawn));
    let star = EntitySpawnBody::read_padded(&b[i + 3].body).unwrap().0;
    let placed = [aim[0], 0x3d192e1f, aim[2]];
    assert_eq!(
        (star.actor, star.template, star.position.map(f32::to_bits)),
        (40000, 379, placed)
    );
    for (offset, source, definition, instance, bits) in [
        (4, OWNER, Def::CelesteStarSpawn, 30001, 0xbc00),
        (5, OWNER, Def::CelesteStar, 30002, 0x4900),
        (6, OWNER, Def::CelesteStarForming, 30003, 0x38cc),
        (7, star.actor, Def::Revealed, 30004, 0x4066),
    ] {
        let msg = b[i + offset];
        assert!(msg.is(Opcode::ApplyBuffCompact));
        assert_eq!(
            application(msg).unwrap(),
            BuffPrefix {
                target: star.actor,
                source,
                instance,
                definition: definition.as_raw(),
                duration_bits: bits
            }
        );
    }
    let costs: Vec<_> = b[i + 8..]
        .iter()
        .filter(|m| {
            m.is(Opcode::ModifyCooldown)
                && ModifyCooldownBody::read_exact_or_padded(&m.body)
                    .unwrap()
                    .owner
                    == OWNER
        })
        .collect();
    assert_eq!(costs.len(), 1);
    cooldown(costs[0], 0xd60c580b, f32::from_bits(0x3ea0ef1a));
    for (_, m) in openings(&mut d).await {
        assert_eq!(m.actors[&star.actor].position.map(f32::to_bits), placed);
        let p = m.actors[&OWNER].position;
        assert_eq!([p[0].to_bits(), p[2].to_bits()], origin);
        let ground = (x - f32::from_bits(aim[0])).hypot(z - f32::from_bits(aim[2]));
        assert!(ground <= 7. && ground.hypot(p[1] - f32::from_bits(aim[1])) > 7.);
    }
}

fn cancel(instance: u32) -> Message {
    BuffMutation {
        target: OWNER,
        instance,
        change: BuffChange::Cancel,
        padding: &[0; 6],
    }
    .to_message()
    .unwrap()
}

// 1104a104 +743: 166.90, 167.10 and 167.90. The middle replacement is
// private. Each receiving client must retire its own last visible timer.
async fn boomstick(path: Route) {
    use crate::replication::wire_buffs::SharedWireBuffInstances;
    for queue in [CasualAral, BlitzBotsSolo, SoloBotsFold, SoloBots] {
        let mut d = if queue == SoloBots {
            interruptions::rise("Gwen")
        } else {
            Duel::new(queue, "Gwen", 3.)
        };
        let (_, opening) = view(&mut d, path).await;
        let timer = Def::GwenPerkTimer;
        assert_eq!(timer.as_raw(), 808);
        let key = periodic_instance(timer, d.source);
        let pulse = |bits| grant_with_bits(key, bits);
        let mut viewers = [
            (Viewer::Peer(d.seat.generation), opening.clone()),
            (Viewer::Peer(d.seat.generation + 1), opening.clone()),
            (Viewer::Observer(Uuid::nil()), opening),
        ];
        // Isolate the timer stream from unrelated scene allocations. Use real
        // wire packets for ingestion, including any suppressed unseen end.
        let table = SharedWireBuffInstances::default();
        let deliver = |viewer, b: &[Message]| {
            table
                .reserve_for(viewer, b)
                .rewritten(b)
                .unwrap()
                .into_owned()
        };
        let start = 60 * TICK_HZ - 10;
        table.set_tick(start);
        for (viewer, m) in &mut viewers {
            let b = deliver(*viewer, &[pulse(0x3dcd)]);
            assert_eq!(b, [grant_with_bits(7000, 0x3dcd)]);
            m.ingest(&b, start);
            assert_eq!(active(m, OWNER, timer).unwrap().expires, Some(start + 30));
        }
        table.set_tick(start + 4);
        for index in [0, 2] {
            let (viewer, m) = &mut viewers[index];
            let b = deliver(*viewer, &[cancel(key), pulse(0x3d00)]);
            assert_eq!(b, [cancel(7000), grant_with_bits(7001, 0x3d00)]);
            m.ingest(&b, start + 4);
            assert_eq!(active(m, OWNER, timer).unwrap().expires, Some(start + 29));
        }
        table.set_tick(start + 20);
        let unseen = Viewer::Peer(d.seat.generation + 2);
        assert!(deliver(unseen, &[cancel(key)]).is_empty());
        for (index, old) in [(1, 7000), (2, 7001), (0, 7001)] {
            let (viewer, m) = &mut viewers[index];
            assert_eq!(active(m, OWNER, timer).unwrap().wire_instance, old);
            let b = deliver(*viewer, &[cancel(key), pulse(0x3733)]);
            assert_eq!(b, [cancel(old), grant_with_bits(7002, 0x3733)]);
            m.ingest(&b, start + 20);
            let new = active(m, OWNER, timer).unwrap();
            assert_eq!((new.wire_instance, new.expires), (7002, Some(start + 29)));
        }
        table.set_tick(start + 30);
        for (viewer, m) in &mut viewers {
            let b = deliver(*viewer, &[pulse(0x4200)]);
            assert_eq!(b, [grant_with_bits(7003, 0x4200)]);
            m.ingest(&b, start + 30);
            m.ingest(&[], start + 30 + EXPIRY_SLACK_TICKS);
            let fresh = active(m, OWNER, timer).unwrap();
            assert_eq!(
                (fresh.wire_instance, fresh.expires),
                (7003, Some(start + 90))
            );
            m.ingest(&[], start + 91 + EXPIRY_SLACK_TICKS);
            assert!(active(m, OWNER, timer).is_none());
        }
    }
}

fn grant_with_bits(instance: u32, duration_bits: u16) -> Message {
    BuffApplication {
        prefix: BuffPrefix {
            target: OWNER,
            source: OWNER,
            instance,
            definition: Def::GwenPerkTimer.as_raw(),
            duration_bits,
        },
        extras: None,
        suffix: &[],
    }
    .to_message()
    .unwrap()
}

// ff8a37e1 #29589..29601. Compare a viewer with the scene declaration
// against a scoreboard whose first sight of the path is the upgrade itself.
async fn unseen_prism_upgrade(path: Route) {
    let mut d = infused();
    let (opening, model) = view(&mut d, path).await;
    let slot = active(&model, OWNER, PATH).unwrap();
    assert_eq!(
        (slot.prefix.instance, slot.wire_instance),
        path.ids(3150647, 7060)
    );
    let pos = opening
        .iter()
        .position(|m| {
            application(m).is_some_and(|g| g.definition == PATH.as_raw() && g.target == OWNER)
        })
        .unwrap();
    let old = assert_grant(&opening[pos], PATH, OWNER, OWNER, -1.);
    assert_eq!(old, slot.prefix.instance);
    let range = AttributeChange::read(&opening[pos + 1]).unwrap();
    assert_eq!(
        (
            range.actor,
            range.source,
            range.index,
            range.layer,
            range.set_mode,
            range.value.to_bits()
        ),
        (OWNER, u32::MAX, 16, 1, 0, 0x40733333)
    );
    level_seven(&d);
    let index = d.seat.history.len();
    let owner = upgrade(&mut d);
    let raw = &d.seat.history[index].1;
    let table = crate::replication::wire_buffs::SharedWireBuffInstances::default();
    let visible = Viewer::Peer(d.seat.generation);
    let newcomer = Viewer::Observer(Uuid::nil());
    let send = |viewer, b: &[Message]| {
        table
            .reserve_for(viewer, b)
            .rewritten(b)
            .unwrap()
            .into_owned()
    };
    let pair = send(
        visible,
        &[grant(PATH, 3150647, -1.), opening[pos + 1].clone()],
    );
    assert_eq!(pair, [grant(PATH, 7000, -1.), opening[pos + 1].clone()]);
    table.set_tick(1);
    let seen = send(visible, raw);
    let late = send(newcomer, raw);
    assert_eq!(late[..2], pair);
    assert_eq!(late[2..], seen);
    assert_eq!(seen.len(), 12);
    assert_eq!(seen[3].buff_mutation().unwrap().instance, 7000);
    assert_eq!(assert_grant(&seen[8], PATH, OWNER, OWNER, -1.), 7001);
    assert_eq!(assert_grant(&seen[11], CURRENT, OWNER, OWNER, -1.), 7002);
    for i in [0, 1, 2, 4, 5, 6, 7, 9, 10] {
        assert_eq!(seen[i], owner[i]);
    }
    let mut fresh = WireClientModel::default();
    fresh.ingest(&opening[..pos], 0);
    fresh.ingest(&late, 1);
    assert!(!fresh.actors[&OWNER].buffs.contains_key(&7000));
    assert_eq!(active(&fresh, OWNER, PATH).unwrap().wire_instance, 7001);
    assert_eq!(active(&fresh, OWNER, CURRENT).unwrap().wire_instance, 7002);
}

delivery_routes!(boomstick, unseen_prism_upgrade);
#[path = "release_curves.rs"]
mod release_curves;

#[path = "rank_delivery.rs"]
mod rank_delivery;

#[path = "rank_contacts.rs"]
mod rank_contacts;
#[path = "seat_effects.rs"]
mod seat_effects;
#[path = "world_stacks.rs"]
mod world_stacks;

#[path = "witnessed_recharge.rs"]
mod witnessed_recharge;

#[path = "standalone_chunks.rs"]
mod standalone_chunks;

#[path = "native_motion.rs"]
mod native_motion;

#[path = "rise_contacts.rs"]
mod rise_contacts;

#[path = "scene_changes.rs"]
mod scene_changes;

#[path = "masked_timers.rs"]
mod masked_timers;

#[path = "rank_transitions.rs"]
mod rank_transitions;

#[path = "witnessed_motion.rs"]
mod witnessed_motion;

#[path = "aral_boundaries.rs"]
mod aral_boundaries;

#[path = "reach_delivery.rs"]
mod reach_delivery;

#[path = "enemy_releases.rs"]
mod enemy_releases;

#[path = "measurements.rs"]
mod measurements;

#[path = "lane_contacts.rs"]
mod lane_contacts;

#[path = "retail_boundaries.rs"]
mod retail_boundaries;

#[path = "curve_windows.rs"]
mod curve_windows;

#[path = "ranked_flights.rs"]
mod ranked_flights;

#[path = "checkpoint_lifetimes.rs"]
mod checkpoint_lifetimes;

#[path = "retail_restoration.rs"]
mod retail_restoration;

#[path = "native_casts.rs"]
mod native_casts;

#[path = "equipped_contacts.rs"]
mod equipped_contacts;

#[path = "charge_projection.rs"]
mod charge_projection;
