//! ARAL receipts and public shop declarations across delivery boundaries.
use super::*;
use halcyon_protocol::BuyItemBody;

fn opening_duel() -> Duel {
    let (rooms, room) = aral_room_with_heroes(
        FIRST_SEED,
        ["Idris", "Alpha", "Lyra", "Lorelai", "Varya", "Lance"],
    );
    let seat = Client::from_room(CasualAral, rooms, room);
    Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    }
}

fn request(c: &mut Client, msg: Message) -> Vec<Message> {
    let mut r = c.room.lock().unwrap();
    let b = r.receive(0, 1, msg).unwrap();
    let tick = r.world.tick;
    let wire = r
        .wire_buff_instances
        .reserve_for(Viewer::Peer(c.generation), &b)
        .rewritten(&b)
        .unwrap()
        .into_owned();
    drop(r);
    c.model.ingest_delivery(&b, &wire, tick);
    c.history.push((tick, b));
    c.step(&[]);
    wire
}

fn infused() -> Duel {
    let mut d = opening_duel();
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_gold(0, 50000);
    for item in [477, 459, 459, 459, 459, 494, 512] {
        request(&mut d.seat, BuyItemBody { actor: OWNER, item }.encode());
    }
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(1, 1)
        .unwrap();
    request(
        &mut d.seat,
        ItemAction::Activate {
            instance: 2007,
            suffix: &[],
        }
        .to_message()
        .unwrap(),
    );
    d
}

const PATH: Def = Def::IdrisPerkCrystalPath;
const CURRENT: Def = Def::ItemCanAlternatingCurrent;

fn path_views(models: &[WireClientModel; 4], wire: u32) {
    for (i, m) in models.iter().enumerate() {
        let b = active(m, OWNER, PATH).unwrap();
        assert_eq!(
            (
                b.prefix.source,
                b.prefix.target,
                b.prefix.duration_bits,
                b.expires,
                b.extras.is_none()
            ),
            (OWNER, OWNER, 0xbc00, None, true)
        );
        assert_eq!(
            (b.prefix.instance, b.wire_instance),
            [
                (3150647, wire),
                (3150647, 3150647),
                (wire, wire),
                (3150647, wire)
            ][i]
        );
        assert!(active(m, OWNER, Def::IdrisPerkHybridPath).is_none());
    }
}

fn current_inventory(m: &WireClientModel) {
    let held: Vec<_> = m.actors[&OWNER]
        .items
        .iter()
        .map(|(&id, s)| (id, s.template))
        .collect();
    assert_eq!(
        held,
        [
            (2000, 457),
            (2001, 526),
            (2002, 477),
            (2004, 459),
            (2005, 459),
            (2006, 459),
            (2009, 509)
        ]
    );
}

fn level_seven(d: &Duel) {
    let mut room = d.seat.room.lock().unwrap();
    room.world.practice_add_levels(1, 2).unwrap();
    assert_eq!(room.world.entities.level(0), 7);
}

// ff8a37e1 #29589..29601. The correction between the request and payment
// belongs to Lance. The receipt delivered to Idris contains twelve records.
fn upgrade(d: &mut Duel) -> Vec<Message> {
    let before = active(&d.seat.model, OWNER, PATH).unwrap().wire_instance;
    let b = request(
        &mut d.seat,
        BuyItemBody {
            actor: OWNER,
            item: 509,
        }
        .encode(),
    );
    assert_eq!(b.len(), 12);
    assert_eq!(
        b[0],
        BuyItemBody {
            actor: OWNER,
            item: 509
        }
        .encode()
    );
    let gold = ResourceChange::read(&b[1]).unwrap();
    assert_eq!(
        (gold.actor, gold.index, gold.set_mode, gold.value.to_bits()),
        (OWNER, ActorResource::SpendableGold.raw(), 0, 0xc4da_c000)
    );
    for (i, attr, bits) in [
        (2, 5, 0xc234_0000),
        (4, 16, 0xc073_3333),
        (7, 5, 0x4234_0000),
        (9, 16, 0x4073_3333),
        (10, 15, 0x3ecc_cccd),
    ] {
        let a = AttributeChange::read(&b[i]).unwrap();
        assert_eq!(
            (
                a.actor,
                a.source,
                a.index,
                a.layer,
                a.set_mode,
                a.value.to_bits()
            ),
            (OWNER, u32::MAX, attr, 1, 0, bits)
        );
    }
    assert!(b[3].is(Opcode::CancelBuff));
    let end = b[3].buff_mutation().unwrap();
    assert_eq!(
        (end.target, end.instance, end.change),
        (OWNER, before, BuffChange::Cancel)
    );
    assert_eq!(
        b[5],
        ConsumeItemBody {
            actor: OWNER,
            instance: 2008,
            flags: 1
        }
        .encode()
    );
    assert_eq!(
        b[6],
        ItemGrantBody {
            actor: OWNER,
            instance: 2009,
            item: 509
        }
        .encode()
    );
    assert!(b[8].is(Opcode::ApplyBuffCompact) && b[11].is(Opcode::ApplyBuffCompact));
    let new = assert_grant(&b[8], PATH, OWNER, OWNER, -1.);
    let controller = assert_grant(&b[11], CURRENT, OWNER, OWNER, -1.);
    assert_ne!(new, before);
    assert_eq!(controller, new + 1);
    assert_eq!(
        active(&d.seat.model, OWNER, PATH).unwrap().wire_instance,
        new
    );
    current_inventory(&d.seat.model);
    b
}

#[tokio::test]
async fn infusion_crosses_the_path_threshold_before_the_prism_is_consumed() {
    let mut d = infused();
    let models = snapshots(&mut d).await;
    path_views(&models, 7060);
    for m in models {
        let items = &m.actors[&OWNER].items;
        assert_eq!(items.get(&2008).unwrap().template, 512);
        assert!(!items.contains_key(&2007));
        assert!(active(&m, OWNER, CURRENT).is_none());
    }
}

#[tokio::test]
async fn current_after_rejoin_preserves_the_new_path_and_the_controller() {
    let mut d = infused();
    path_views(&snapshots(&mut d).await, 7060);
    level_seven(&d);
    upgrade(&mut d);
    let models = snapshots(&mut d).await;
    path_views(&models, 7069);
    for (i, m) in models.iter().enumerate() {
        current_inventory(m);
        let c = active(m, OWNER, CURRENT).unwrap();
        assert_eq!(
            (
                c.prefix.source,
                c.prefix.instance,
                c.prefix.duration_bits,
                c.expires
            ),
            (OWNER, if i == 2 { 7070 } else { 3150120 }, 0xbc00, None)
        );
    }
}

#[tokio::test]
async fn seeking_past_the_upgrade_restores_exactly_one_range_extension() {
    let mut d = infused();
    level_seven(&d);
    upgrade(&mut d);
    let b = seek(&d, d.tick());
    let path: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            application(m)
                .filter(|g| g.target == OWNER && g.definition == PATH.as_raw())
                .map(|g| (i, g.instance))
        })
        .collect();
    let [(at, 3150647)] = path.as_slice() else {
        panic!("{path:?}")
    };
    assert!(b[*at].is(Opcode::ApplyBuffCompact));
    let ranges: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            AttributeChange::read(m)
                .filter(|a| a.actor == OWNER && a.index == 16)
                .map(|a| (i, a.source, a.layer, a.set_mode, a.value.to_bits()))
        })
        .collect();
    assert_eq!(ranges, [(at + 1, u32::MAX, 1, 0, 0x4073_3333)]);
}

#[tokio::test]
async fn current_settles_without_a_second_range_delta_or_grant() {
    let mut d = infused();
    level_seven(&d);
    let start = d.seat.history.len();
    let receipt = upgrade(&mut d);
    walk(&mut d, 5);
    let changes: Vec<_> = records(&d.seat, start + 1)
        .into_iter()
        .filter(|m| {
            AttributeChange::read(m)
                .is_some_and(|a| a.actor == OWNER && matches!(a.index, 5 | 15 | 16))
                || application(m)
                    .is_some_and(|g| g.target == OWNER && matches!(g.definition, 823 | 296))
                || m.buff_mutation().is_some_and(|e| e.instance == 3150647)
        })
        .collect();
    assert!(changes.is_empty(), "{changes:?}");
    path_views(
        &snapshots(&mut d).await,
        application(&receipt[8]).unwrap().instance,
    );
}

fn fallen() -> Duel {
    let mut d = infused();
    level_seven(&d);
    let ev = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(1, 100000.);
    publish(&mut d.seat, ev);
    let b = batch(&d.seat, 9);
    assert_eq!(b[1], Message::actor_death(OWNER, u32::MAX));
    assert_eq!(d.seat.model.actors[&OWNER].life, ClientLifeState::Dying);
    d
}

#[tokio::test]
async fn a_dead_purchase_still_retires_the_original_path_before_consumption() {
    let mut d = fallen();
    let b = upgrade(&mut d);
    assert_eq!(b[3].buff_mutation().unwrap().instance, 7060);
    assert_eq!(application(&b[8]).unwrap().instance, 7064);
    assert_eq!(d.seat.model.actors[&OWNER].hp.to_bits(), 0);
}

#[tokio::test]
async fn dead_purchase_restores_exact_inventory_and_zero_health_in_every_opening() {
    let mut d = fallen();
    upgrade(&mut d);
    for (i, m) in snapshots(&mut d).await.iter().enumerate() {
        current_inventory(m);
        let hero = &m.actors[&OWNER];
        assert_eq!(
            (hero.life, hero.hp.to_bits()),
            (
                if i < 2 {
                    ClientLifeState::Dying
                } else {
                    ClientLifeState::Dead
                },
                0
            )
        );
    }
}

// Wave 32 CX1: after fallen() and upgrade() at tick 9, a tick 10 seek
// restores item 509/2009 and controller 296 but omits 823 and its range
// while dead. The buyer, late observer and reconnect retain 823/7064.
// Compare ff8a37e1 #29593..99 against the dead roster visibility filter.
#[tokio::test]
async fn observers_and_returning_dead_buyers_keep_both_fresh_handles() {
    let mut d = fallen();
    upgrade(&mut d);
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    for m in [&observer, &d.seat.model] {
        for (def, wire) in [(PATH, 7064), (CURRENT, 7065)] {
            let g = active(m, OWNER, def).unwrap();
            assert_eq!(
                (
                    g.wire_instance,
                    g.prefix.source,
                    g.prefix.duration_bits,
                    g.expires
                ),
                (wire, OWNER, 0xbc00, None)
            );
        }
    }
}

#[tokio::test]
async fn an_attached_ally_gets_the_buyers_exact_receipt_including_both_path_handles() {
    let mut d = infused();
    let mut peer = crate::transport::micro_trace_tests::Observer::join_wire(&d.seat, 2);
    peer.drain();
    level_seven(&d);
    let b = upgrade(&mut d);
    let received = peer.drain();
    let start = received.iter().position(|m| m.is(Opcode::BuyItem)).unwrap();
    assert_eq!(&received[start..start + 12], b);
}

// ff8a37e1 #633..685. Each row is target, source, logical slot and
// the compact wire handle reserved by this seeded room.
// Wave 32 CX1: at tick 200 opening_duel().observer() has zero of the
// six public 043F icons. RespawnIcons::capture only collects respawn visits.
// The two keeper sources are 2000 and 2008. Preserve them on late attach.
const ICONS: [(u32, u32, u32, u32); 6] = [
    (1500, 1500, 3149997, 7056),
    (1501, 1501, 3154093, 7045),
    (1502, 2000, 3158189, 7032),
    (1503, 1503, 3162285, 7026),
    (1504, 1504, 3166381, 7017),
    (1505, 2008, 3170477, 7005),
];

fn seek(d: &Duel, at: u64) -> Batch {
    let r = d.seat.room.lock().unwrap();
    keyframe::Snapshot::capture(&r, 0, at).render_timeline(&d.seat.history)
}

fn icon_rows(b: &[Message]) -> Vec<(usize, BuffPrefix)> {
    b.iter()
        .enumerate()
        .filter_map(|(i, m)| {
            application(m)
                .filter(|g| g.definition == Def::ShopCanShopIcon.as_raw())
                .map(|g| (i, g))
        })
        .collect()
}

fn opening_icons(b: &[Message]) {
    let rows = icon_rows(b);
    assert_eq!(rows.len(), 6);
    for (target, source, id, _) in ICONS {
        let &(i, g) = rows.iter().find(|(_, g)| g.target == target).unwrap();
        assert_eq!(
            (g.source, g.instance, g.duration_bits),
            (source, id, 0xbc00)
        );
        assert!(b[i].is(Opcode::ApplyBuffExtended));
        let Fields::BuffApplication(app) = b[i].fields().unwrap() else {
            unreachable!()
        };
        let extras = app.extras.unwrap();
        assert_eq!((extras.stacks, extras.words), (1, [0; 4]));
    }
}

#[tokio::test]
async fn all_six_public_opening_icons_survive_the_pre_tick_ten_second_seek() {
    let mut d = opening_duel();
    through(&mut d, 199);
    opening_icons(&d.seat.history[0].1);
    opening_icons(&seek(&d, 200));
}

#[tokio::test]
async fn both_keepers_are_declared_before_their_permanent_opening_grants() {
    let mut d = opening_duel();
    through(&mut d, 199);
    let b = seek(&d, 200);
    let keepers: Vec<_> = icon_rows(&b)
        .into_iter()
        .filter(|(_, g)| g.source != g.target)
        .collect();
    assert_eq!(keepers.len(), 2);
    for (i, g) in keepers {
        assert!(matches!(
            (g.target, g.source, g.instance),
            (1502, 2000, 3158189) | (1505, 2008, 3170477)
        ));
        assert!(b[..i].iter().any(|m| m.is(Opcode::EntitySpawn)
            && EntitySpawnBody::read_body(&m.body).is_ok_and(|a| a.actor == g.source)));
    }
}

#[tokio::test]
async fn enemy_shop_grants_survive_without_revealing_the_three_hidden_heroes() {
    let mut d = opening_duel();
    through(&mut d, 200);
    let (live, frame) = d.seat.keyframe_models();
    for (a, source, id, wire) in ICONS {
        let g = active(&live, a, Def::ShopCanShopIcon).unwrap();
        let k = active(&frame, a, Def::ShopCanShopIcon).unwrap();
        assert_eq!(
            (
                g.wire_instance,
                k.prefix.instance,
                k.prefix.source,
                k.prefix.duration_bits
            ),
            (wire, id, source, 0xbc00)
        );
        assert_eq!(
            d.seat.room.lock().unwrap().scene_views[0]
                .mirror
                .get(a - 1499)
                .unwrap()
                .visible,
            a % 2 == 0
        );
    }
}

#[tokio::test]
async fn reconnect_at_countdown_preserves_keeper_sources_and_six_reserved_handles() {
    let mut d = opening_duel();
    through(&mut d, 200);
    let start = d.seat.history.len();
    d.seat.disconnect();
    d.seat.connect();
    opening_icons(&d.seat.history[start].1);
    for (a, source, id, wire) in ICONS {
        let g = active(&d.seat.model, a, Def::ShopCanShopIcon).unwrap();
        assert_eq!(
            (
                g.prefix.instance,
                g.prefix.source,
                g.wire_instance,
                g.expires
            ),
            (id, source, wire, None)
        );
    }
}

fn adjacent(d: &Duel) {
    let b = seek(d, d.tick());
    let rows = icon_rows(&b);
    let [(i, g)] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    let prior = &b[i - 1];
    assert!(prior.is(Opcode::HeroSpawn));
    assert_eq!(
        HeroSpawnBody::read_unpadded_or_padded(&prior.body)
            .unwrap()
            .actor,
        ENEMY
    );
    assert!(b[*i].is(Opcode::ApplyBuffCompact));
    assert_eq!(
        (g.target, g.source, g.instance, g.duration_bits),
        (ENEMY, ENEMY, 100010, 0xbc00)
    );
}

#[tokio::test]
async fn first_fogged_respawn_keeps_the_compact_icon_next_to_lance() {
    let mut d = restoration::visit();
    adjacent(&d);
    shop_views(&mut d, true).await;
}

#[tokio::test]
async fn seventh_pulse_still_places_the_compact_grant_before_the_next_hero() {
    let mut d = seventh_pulse();
    adjacent(&d);
    shop_views(&mut d, true).await;
}

#[tokio::test]
async fn a_second_seek_after_reconnect_does_not_defer_the_respawn_icon() {
    let mut d = restoration::visit();
    through(&mut d, 966);
    shop_views(&mut d, true).await;
    through(&mut d, 970);
    adjacent(&d);
    shop_views(&mut d, true).await;
}
