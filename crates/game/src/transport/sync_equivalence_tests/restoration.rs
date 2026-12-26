//! Continuity of replay health and seat-specific combat state.
use super::continuity_edges::{snapshots, walk};
use super::*;
use halcyon_sim::BasicItem;

fn damage(d: &mut Duel, id: u32, amount: f32) {
    let events = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(id, amount);
    publish(&mut d.seat, events);
}

fn cast(slot: AbilitySlot, x: f32) -> Command {
    Command::Cast {
        slot,
        target: CastTarget::Point(Position { x, y: 0. }),
    }
}

pub(super) fn visit() -> Duel {
    let mut d = opponents("Lance");
    damage(&mut d, 2, 100000.);
    hide(&mut d);
    while d.tick() < 950 {
        d.seat.step(&[]);
    }
    d
}

fn fold_mine() -> Duel {
    let (rooms, _, room, _, _) = confirm_seeded_solo_room(
        SoloBotsFold.as_str(),
        Some(["Caine", "Ylva", "Baptiste", "Leo", "Shin", "Malene"]),
        None,
        Some(17),
    );
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        for i in 0..6 {
            r.world.entities[i].bot = false;
        }
        r.world.entities.set_position(0, Position::default());
        r.world.entities.set_position(1, Position { x: 5., y: 0. });
        r.world.entities.set_ability_ranks(1, [1, 1, 1]);
    }
    let mut seat = Client::from_room(SoloBotsFold, rooms, room);
    seat.step(&[]);
    seat.step(&[(2, cast(AbilitySlot::C, 6.))]);
    Duel {
        seat,
        source: 1,
        victim: 2,
        enemy: 1,
    }
}

fn frame(d: &Duel, tick: u64) -> &[Message] {
    &d.seat.history.iter().find(|(t, _)| *t == tick).unwrap().1
}

fn hero_hits(d: &Duel, target: u32) -> Vec<(u64, u32, f32, u16, u8, u8)> {
    d.seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(hit)
                .filter(move |h| h.target == target)
                .map(move |h| (*t, h.source, h.operand, h.word, h.byte, h.flag))
        })
        .collect()
}

#[tokio::test]
async fn fogged_respawn_pays_seven_speed_pulses_and_four_shop_renewals() {
    let mut d = visit();
    walk(&mut d, 40);
    let grants: Vec<_> = d
        .seat
        .history
        .iter()
        .filter(|(t, _)| *t >= 950)
        .flat_map(|(t, b)| {
            b.iter()
                .filter_map(application)
                .filter(|g| {
                    g.source == ENEMY
                        && g.target == ENEMY
                        && matches!(g.definition, 251 | 253 | 173 | 174)
                })
                .map(move |g| (*t, g.definition, g.instance, g.duration_bits))
        })
        .collect();
    assert_eq!(
        grants,
        [
            (950, 251, 100008, 0x4000),
            (950, 174, 100009, 0x3e00),
            (950, 173, 100010, 0xbc00),
            (954, 253, 100011, 0x4500),
            (960, 174, 100014, 0x3e00),
            (961, 253, 100015, 0x4500),
            (967, 253, 100016, 0x4500),
            (970, 174, 100019, 0x3e00),
            (973, 253, 100020, 0x4500),
            (979, 253, 100021, 0x4500),
            (980, 174, 100024, 0x3e00),
            (985, 253, 100025, 0x4500),
            (990, 253, 100026, 0x4500),
            (990, 174, 100029, 0x3e00)
        ]
    );
    assert_eq!(d.seat.model.actors[&ENEMY].visibility[&1], (1, [0, 0]));
    assert_eq!(
        active(&d.seat.model, ENEMY, Def::ShopCanShopIcon)
            .unwrap()
            .expires,
        None
    );
}

#[tokio::test]
async fn hidden_shop_rejoin_reuses_the_live_compact_handle() {
    let mut d = visit();
    walk(&mut d, 40);
    let start = d.seat.history.len();
    let before = active(&d.seat.model, ENEMY, Def::ShopCanShopIcon).unwrap();
    d.seat.disconnect();
    d.seat.connect();
    let after = active(&d.seat.model, ENEMY, Def::ShopCanShopIcon).unwrap();
    for g in [before, after] {
        assert_eq!(
            (
                g.prefix.instance,
                g.wire_instance,
                g.prefix.source,
                g.prefix.duration_bits,
                g.expires
            ),
            (100010, 7045, ENEMY, 0xbc00, None)
        );
    }
    let rows: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter(|m| application(m).is_some_and(|g| g.target == ENEMY && g.definition == 173))
        .collect();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].is(Opcode::ApplyBuffCompact));
}

#[tokio::test]
async fn hidden_return_after_departure_cancels_only_the_witnessed_icon() {
    let mut d = visit();
    walk(&mut d, 40);
    let pad = d.seat.room.lock().unwrap().world.entities.position(1);
    hide(&mut d);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, pad);
    walk(&mut d, 28);
    assert_eq!(
        active(&d.seat.model, ENEMY, Def::ShopCanShopIcon)
            .unwrap()
            .prefix
            .instance,
        100010
    );
    walk(&mut d, 3);
    let changes: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                if *t > 990 {
                    assert!(!application(m).is_some_and(
                            |g| g.target == ENEMY && matches!(g.definition, 173 | 174)
                        ));
                }
                m.buff_mutation()
                    .filter(|a| a.instance == 100010)
                    .map(|a| (*t, m.known_opcode().unwrap(), a.target))
            })
        })
        .collect();
    assert_eq!(changes, [(1020, Opcode::CancelBuff, ENEMY)]);
    assert!(active(&d.seat.model, ENEMY, Def::ShopCanShopIcon).is_none());
}

const MINE: u32 = 40000;

fn mine_rows(d: &Duel) -> Vec<(u64, Opcode, u32, u16, u16)> {
    d.seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                let opcode = m.known_opcode()?;
                match opcode {
                    Opcode::EntitySpawn
                        if EntitySpawnBody::read_padded(&m.body).unwrap().0.actor == MINE =>
                    {
                        let body = EntitySpawnBody::read_padded(&m.body).unwrap().0;
                        assert_eq!(
                            body.template,
                            u32::from(halcyon_data::CombatChildTemplate::YlvaTrap.as_raw())
                        );
                        Some((*t, opcode, MINE, 0, 0))
                    }
                    Opcode::DestroyEntity
                        if DestroyEntityBody::read_with_padding(&m.body)
                            .unwrap()
                            .0
                            .actor
                            == MINE =>
                    {
                        Some((*t, opcode, MINE, 0, 0))
                    }
                    _ => application(m).filter(|g| g.target == MINE).map(|g| {
                        assert_eq!(g.source, ENEMY);
                        (*t, opcode, g.instance, g.definition, g.duration_bits)
                    }),
                }
            })
        })
        .collect()
}

#[tokio::test]
async fn fold_unarmed_mine_disappears_before_the_arm_tick() {
    let mut d = fold_mine();
    hide(&mut d);
    walk(&mut d, 41);
    assert_eq!(
        mine_rows(&d),
        [
            (702, Opcode::EntitySpawn, MINE, 0, 0),
            (702, Opcode::ApplyBuffCompact, 30000, 1051, 0xbc00),
            (702, Opcode::ApplyBuffCompact, 30001, 1052, 0x4000),
            (703, Opcode::DestroyEntity, MINE, 0, 0)
        ]
    );
    assert!(!d.seat.model.actors.contains_key(&MINE));
}

#[tokio::test]
async fn fold_armed_mine_retires_once_for_the_seat_but_remains_for_spectators() {
    let mut d = fold_mine();
    walk(&mut d, 55);
    hide(&mut d);
    walk(&mut d, 3);
    assert_eq!(
        &mine_rows(&d)[3..],
        [
            (742, Opcode::ApplyBuffCompact, 30002, 1053, 0xbc00),
            (758, Opcode::DestroyEntity, MINE, 0, 0)
        ]
    );
    let [live, seek, observer, rejoined] = snapshots(&mut d).await;
    for m in [&live, &seek, &rejoined] {
        assert!(!m.actors.contains_key(&MINE));
    }
    let g = active(&observer, MINE, Def::YlvaTrapArmed).unwrap();
    assert_eq!(
        (g.prefix.source, g.prefix.duration_bits, g.stacks, g.expires),
        (ENEMY, 0xbc00, 1, None)
    );
}

#[tokio::test]
async fn fold_revealed_mine_redeclares_armed_without_replaying_the_cast() {
    let mut d = fold_mine();
    walk(&mut d, 55);
    hide(&mut d);
    d.seat.disconnect();
    d.seat.connect();
    walk(&mut d, 3);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 5., y: 0. });
    walk(&mut d, 4);
    assert_eq!(
        &mine_rows(&d)[5..],
        [
            (762, Opcode::EntitySpawn, MINE, 0, 0),
            (762, Opcode::ApplyBuffCompact, 30000, 1051, 0xbc00),
            (762, Opcode::ApplyBuffCompact, 30002, 1053, 0xbc00)
        ]
    );
    assert!(
        !frame(&d, 762)
            .iter()
            .any(|m| m.is(Opcode::PlayPointAbility))
    );
    for (i, m) in snapshots(&mut d).await.iter().enumerate() {
        let g = active(m, MINE, Def::YlvaTrapArmed).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.instance,
                g.prefix.duration_bits,
                g.expires
            ),
            (ENEMY, if i == 2 { 7035 } else { 30002 }, 0xbc00, None)
        );
        assert!(active(m, MINE, Def::YlvaTrapArming).is_none());
    }
}

fn two_victims() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Ylva", 3.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(3, Position { x: 3.5, y: 0. });
    d.order(cast(AbilitySlot::C, 3.));
    walk(&mut d, 54);
    d
}

#[tokio::test]
async fn binding_mine_roots_both_enemies_before_either_impact() {
    let d = two_victims();
    let rows: Vec<_> = frame(&d, 756)
        .iter()
        .filter_map(|m| {
            if let Some(g) = application(m).filter(|g| g.definition == Def::Rooted.as_raw()) {
                assert_eq!((g.duration_bits, g.source), (0x3e66, OWNER));
                return Some((m.known_opcode().unwrap(), g.target, g.instance));
            }
            hit(m).filter(|h| h.source == OWNER).map(|h| {
                assert_eq!((h.word, h.byte, h.flag), (10, 1, 0));
                (Opcode::HealthImpact, h.target, h.operand.to_bits())
            })
        })
        .collect();
    assert_eq!(
        rows,
        [
            (Opcode::ApplyBuffCompact, 1501, 4194821),
            (Opcode::ApplyBuffCompact, 1503, 4195333),
            (Opcode::HealthImpact, 1501, (-250f32).to_bits()),
            (Opcode::HealthImpact, 1503, (-240f32).to_bits())
        ]
    );
}

#[tokio::test]
async fn detonated_mine_is_gone_for_the_whole_damage_delay() {
    let mut d = two_victims();
    let ends: Vec<_> = d
        .seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter()
                .filter(|m| {
                    m.is(Opcode::DestroyEntity)
                        && DestroyEntityBody::read_with_padding(&m.body)
                            .unwrap()
                            .0
                            .actor
                            == MINE
                })
                .map(move |_| *t)
        })
        .collect();
    assert_eq!(ends, [742]);
    assert_eq!(hero_hits(&d, ENEMY), [(756, OWNER, -250., 10, 1, 0)]);
    for m in snapshots(&mut d).await {
        assert!(!m.actors.contains_key(&MINE));
    }
}

fn alpha_spawn(hp: f32, alt: f32, max: f32) -> Message {
    let mut spawn = HeroSpawnBody::new(EntityTemplate::Alpha.as_raw().into(), 0, OWNER, 1, 9);
    (spawn.hp, spawn.max_hp, spawn.alt_hp, spawn.max_alt_hp) = (hp, 2687.06, alt, max);
    spawn.encode()
}

fn undead() -> Message {
    halcyon_protocol::ActorUndeadBody { actor: OWNER }.encode()
}

#[test]
fn delayed_undead_selects_the_damaged_checkpoint_body() {
    let mut m = WireClientModel::default();
    m.ingest(&[alpha_spawn(1413.3663, 1413.3663, 2600.)], 900);
    m.ingest(&[undead()], 901);
    let a = &m.actors[&OWNER];
    assert!(a.rebooting);
    assert_eq!((a.hp, a.max_alt_hp), (1413.3663, 2600.));
}

#[test]
fn pre_reboot_lethal_hit_spends_only_primary_hp() {
    let mut m = WireClientModel::default();
    m.ingest(&[alpha_spawn(1681.2708, 2054.5454, 2054.5454)], 700);
    m.ingest(
        &[Message::health_impact(OWNER, ENEMY, -1800., 5, 0, 0)],
        701,
    );
    let a = &m.actors[&OWNER];
    assert_eq!((a.hp, a.alt_hp, a.rebooting), (0., 2054.5454, false));
    m.ingest(&[undead()], 701);
    assert_eq!(
        (m.actors[&OWNER].hp, m.actors[&OWNER].rebooting),
        (2054.5454, true)
    );
}

#[test]
fn second_undead_cannot_refill_a_damaged_body() {
    let mut m = WireClientModel::default();
    m.ingest(
        &[
            alpha_spawn(0., 1413.3663, 2600.),
            undead(),
            Message::health_impact(OWNER, ENEMY, -75., 5, 2, 0),
        ],
        900,
    );
    m.ingest(&[undead()], 901);
    assert_eq!(m.actors[&OWNER].hp, 1338.3663);
}

#[test]
fn primary_recovery_resets_the_next_reboot_reserve() {
    let mut m = WireClientModel::default();
    m.ingest(&[alpha_spawn(1413.3663, 1413.3663, 2600.), undead()], 900);
    let recovery = ResourceChange {
        actor: OWNER,
        value: 2450.,
        index: ActorResource::Hp.raw(),
        set_mode: 1,
        flags: [1, 0],
    }
    .message();
    m.ingest(&[recovery], 920);
    let a = &m.actors[&OWNER];
    assert_eq!((a.hp, a.alt_hp, a.rebooting), (2450., 2600., false));
    m.ingest(
        &[
            Message::health_impact(OWNER, ENEMY, -2500., 5, 0, 0),
            undead(),
        ],
        2700,
    );
    assert_eq!(m.actors[&OWNER].hp, 2600.);
}

fn primary_sets(b: &[Message]) -> Vec<f32> {
    b.iter()
        .filter_map(ResourceChange::read)
        .filter(|a| a.actor == OWNER && a.resource() == ActorResource::Hp && a.set_mode == 1)
        .map(|a| a.value)
        .collect()
}

async fn reboot_paths(q: KnownQueue, handle: u32, cap: f32) {
    use crate::transport::recording::health::ReplayHealth;
    let mut d = Duel::new(q, "Alpha", 3.);
    let mut health = ReplayHealth::default();
    let mut opening = d.seat.history[0].1.clone();
    health.append(&d.seat.room.lock().unwrap(), 0, &mut opening, true);
    for amount in [50000., 75.] {
        damage(&mut d, 1, amount);
        let mut delivery = d.seat.history.last().unwrap().1.clone();
        health.append(&d.seat.room.lock().unwrap(), 0, &mut delivery, false);
        assert!(primary_sets(&delivery).is_empty());
    }
    let entry = frame(&d, 702);
    let start = entry
        .iter()
        .position(|m| m.is(Opcode::ActorUndead))
        .unwrap();
    assert_eq!(
        assert_grant(&entry[start + 1], Def::Rebooting, OWNER, OWNER, 3.5),
        handle
    );
    let mut checkpoint = {
        let r = d.seat.room.lock().unwrap();
        keyframe::Snapshot::capture(&r, 0, 703).render_timeline(&d.seat.history)
    };
    health.append(&d.seat.room.lock().unwrap(), 0, &mut checkpoint, true);
    assert!(primary_sets(&checkpoint).is_empty());
    let mut recorded = WireClientModel::default();
    recorded.ingest(&checkpoint, 703);
    for (index, m) in snapshots(&mut d)
        .await
        .iter()
        .chain([&recorded])
        .enumerate()
    {
        let a = &m.actors[&OWNER];
        assert_eq!((a.hp, a.max_alt_hp, a.rebooting), (cap - 75., cap, true));
        let g = active(m, OWNER, Def::Rebooting).unwrap();
        assert_eq!(
            (g.prefix.source, g.prefix.instance, g.prefix.duration_bits),
            (OWNER, handle, if index == 0 { 0x4300 } else { 0x42cc })
        );
    }
}

#[tokio::test]
async fn fold_partial_reboot_recording_preserves_the_525_hp_body() {
    reboot_paths(SoloBotsFold, 2096, 600.).await;
}

#[tokio::test]
async fn blitz_partial_reboot_recording_never_sets_primary_hp() {
    reboot_paths(BlitzBotsSolo, 2099, 2054.5454).await;
}

#[tokio::test]
async fn aral_legacy_reboot_uses_the_hp_slot_without_an_overlay() {
    reboot_paths(CasualAral, 2084, 1145.4546).await;
}

fn fold_upgrade(hp: f32, after: f32, levels: u32) {
    use crate::replication::mirror::ClientActorMirror;
    let mut w = halcyon_sim::World::new(3, 6);
    w.use_six_human_roster().unwrap();
    w.use_halcyon_fold().unwrap();
    w.tick = 1;
    let template = u32::from(w.entities[0].type_id);
    let mut spawn = HeroSpawnBody::new(template, 0, OWNER, 1, 17);
    (spawn.hp, spawn.max_hp, spawn.level) = (hp, 1000., 1.);
    let mut m = WireClientModel::default();
    let mut mirror = ClientActorMirror::default();
    mirror.observe_declaration(&spawn.encode(), 0, true);
    m.ingest(&[spawn.encode()], 0);
    let gain = hero_growth(template).hp * levels as f32;
    assert!(gain > 0.);
    let cap = 1300. + gain;
    let expected = after + gain * (after / 1300.);
    w.entities.set_max_hp(0, cap);
    w.entities.set_hp(0, expected);
    let stat = NativeItemStat::Health;
    let upgrade = [-150., 450.].map(|value| {
        AttributeChange {
            actor: OWNER,
            source: u32::MAX,
            value,
            index: stat.wire_index(),
            layer: stat.layer(),
            set_mode: 0,
        }
        .message()
    });
    mirror.observe_batch_with_world(&upgrade, 1, &w);
    m.ingest(&upgrade, 1);
    assert_eq!(
        (m.actors[&OWNER].hp, mirror.get(1).unwrap().last_known_hp),
        (after, after)
    );
    let level = [LevelUpBody {
        actor: OWNER,
        operand: levels,
    }
    .encode_padded()];
    mirror.observe_frame(&level, 1, 0, Some(&w));
    m.ingest(&level, 1);
    let a = &m.actors[&OWNER];
    assert_eq!(
        (
            a.full().unwrap().hp,
            a.hp,
            mirror.get(1).unwrap().last_known_hp
        ),
        (cap, expected, expected)
    );
}

#[test]
fn fold_half_health_upgrade_grows_again_on_the_same_tick_level() {
    fold_upgrade(425., 650., 1);
}

#[test]
fn fold_full_health_clamps_on_component_loss_before_the_upgrade() {
    fold_upgrade(1000., 1300., 1);
}

#[test]
fn fold_quarter_health_upgrade_precedes_a_two_level_award() {
    fold_upgrade(212.5, 325., 2);
}

fn stormguard(amount: f32) -> Duel {
    let mut d = interruptions::rise("Catherine");
    d.order(Command::Cast {
        slot: AbilitySlot::B,
        target: CastTarget::SelfCast,
    });
    damage(&mut d, 1, amount);
    d
}

#[tokio::test]
async fn rise_stormguard_reflects_the_excess_before_the_capped_payment() {
    let d = stormguard(400.);
    let marker = frame(&d, 702)
        .iter()
        .find(|m| application(m).is_some_and(|g| g.definition == 373))
        .unwrap();
    assert_eq!(
        assert_grant(marker, Def::CatherineStormguard, OWNER, OWNER, 4.),
        4194641
    );
    let payments: Vec<_> = frame(&d, 703)
        .iter()
        .filter_map(hit)
        .map(|h| (h.source, h.target, h.operand, h.word, h.byte, h.flag))
        .collect();
    assert_eq!(
        payments,
        [
            (OWNER, 1505, -282.83334, 10, 1, 0),
            (u32::MAX, OWNER, -60.600002, 5, 2, 0)
        ]
    );
}

#[tokio::test]
async fn rise_stormguard_subthreshold_damage_does_not_reflect() {
    let mut d = stormguard(60.);
    walk(&mut d, 19);
    assert_eq!(hero_hits(&d, OWNER), [(703, u32::MAX, -60., 5, 2, 0)]);
    assert_eq!(
        hero_hits(&d, 1505),
        [
            (712, OWNER, -18.75, 10, 1, 0),
            (722, OWNER, -18.75, 10, 1, 0)
        ]
    );
}

fn final_volley() -> Duel {
    let mut d = Duel::with_setup(SoloBotsFold, "Skye", 3., |w| {
        w.entities.set_gold(0, 5000);
        w.purchase(1, BasicItem::Spellfire).unwrap();
    })
    .0;
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(2, Position { x: 2., y: 1. });
    d.order(cast(AbilitySlot::A, 4.));
    walk(&mut d, 12);
    damage(&mut d, 1, 50000.);
    d
}

#[tokio::test]
async fn fold_skye_death_ends_barrage_but_preserves_six_spellfire_payments() {
    let mut d = final_volley();
    walk(&mut d, 80);
    let mut expected: Vec<_> = [704, 706, 708, 710, 712, 714]
        .map(|t| (t, OWNER, -23.666666, 10, 1, 0))
        .into();
    expected.extend([724, 734, 744, 754, 764, 774].map(|t| (t, OWNER, -6.527778, 5, 1, 0)));
    assert_eq!(hero_hits(&d, ENEMY), expected);
    assert!(frame(&d, 715).iter().any(
        |m| m.is(Opcode::ActorDeath) && DeathBody::read_body(&m.body).unwrap().victim == OWNER
    ));
}

#[tokio::test]
async fn fold_reconnect_between_spellfire_ticks_keeps_the_last_volley_clock() {
    let mut d = final_volley();
    walk(&mut d, 10);
    let (_, mut seek) = d.seat.keyframe_models();
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    walk(&mut d, 60);
    let mut hits = vec![];
    for (tick, b) in &d.seat.history[start..] {
        seek.ingest(b, *tick);
        for h in b.iter().filter_map(hit).filter(|h| h.target == ENEMY) {
            hits.push((*tick, h.source, h.operand, h.word, h.byte, h.flag));
        }
    }
    assert_eq!(
        hits,
        [734, 744, 754, 764, 774].map(|t| (t, OWNER, -6.527778, 5, 1, 0))
    );
    assert_eq!(seek.actors[&ENEMY].hp, d.seat.model.actors[&ENEMY].hp);
}

fn carry(q: KnownQueue, damage: f32, x: [f32; 6]) {
    let mut d = Duel::new(q, "Grumpjaw", 2.);
    d.order(Command::Cast {
        slot: AbilitySlot::C,
        target: CastTarget::Entity(d.victim),
    });
    let eaten = d.until(ENEMY, Def::GrumpjawEaten);
    assert_eq!(
        (
            eaten.prefix.instance,
            eaten.prefix.source,
            eaten.prefix.duration_bits
        ),
        (4194892, OWNER, 0x4200)
    );
    assert_eq!(hero_hits(&d, ENEMY), [(711, OWNER, damage, 10, 1, 0)]);
    let (_, mut seek) = d.seat.keyframe_models();
    d.order(Command::MoveTo(Position { x: -6., y: 0. }));
    let mut steps = vec![];
    for _ in 0..21 {
        let b = &d.seat.history.last().unwrap().1;
        seek.ingest(b, d.tick());
        for p in b
            .iter()
            .filter(|m| m.is(Opcode::MoveToCorrection))
            .map(|m| PositionBody::read_body(&m.body).unwrap())
            .filter(|p| p.actor == ENEMY)
        {
            steps.push((d.tick(), p.x, p.y));
            for m in [&seek, &d.seat.model] {
                let pos = m.actors[&ENEMY].position;
                assert_eq!([pos[0], pos[2]], [p.x, p.y]);
                assert_eq!(
                    active(m, OWNER, Def::GrumpjawEating)
                        .unwrap()
                        .prefix
                        .instance,
                    4194635
                );
            }
        }
        d.seat.step(&[]);
    }
    assert_eq!(
        steps,
        std::array::from_fn::<_, 6, _>(|i| (715 + 3 * i as u64, x[i], 0.))
    );
}

#[tokio::test]
async fn fold_devour_corrections_follow_the_carrier_every_three_ticks() {
    carry(
        SoloBotsFold,
        -333.33334,
        [
            -0.58500004,
            -1.1700001,
            -1.7550002,
            -2.3400002,
            -2.925,
            -3.5099998,
        ],
    );
}

#[tokio::test]
async fn blitz_devour_seek_tracks_the_faster_carrier() {
    carry(
        BlitzBotsSolo,
        -268.2835,
        [
            -0.635, -1.2700001, -1.9050002, -2.54, -3.1749997, -3.8099995,
        ],
    );
}

fn pursuit() -> Duel {
    let mut d = interruptions::rise("Catherine");
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities[5].bot = true;
        r.world.entities.set_position(5, Position { x: 7., y: 0. });
    }
    d.seat.step(&[(6, Command::Attack(1))]);
    d.seat.step(&[]);
    d
}

fn second_pursuit(wait: usize) -> Duel {
    let mut d = pursuit();
    walk(&mut d, wait);
    // Issue a second chase with the AI paused, then give control back
    // to the bot at contact. The previous swing still owns its cooldown.
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities[5].bot = false;
        r.world.entities.set_position(5, Position { x: 10., y: 0. });
        r.world.entities.set_order(5, Command::Attack(1));
    }
    walk(&mut d, 3);
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities[5].bot = true;
        r.world.entities.set_position(5, Position { x: 5., y: 0. });
    }
    d.seat.step(&[(6, Command::Attack(1))]);
    d
}

fn assert_arrival(d: &Duel, tick: u64, x: f32, swing: Option<u8>) {
    let actions: Vec<_> = frame(d, tick)
        .iter()
        .filter_map(|m| match m.known_opcode()? {
            Opcode::StopActor
                if StopActorBody::read_exact_or_padded(&m.body).unwrap().actor == 1505 =>
            {
                Some(m)
            }
            Opcode::MoveAndFace
                if MoveAndFaceBody::read_exact_or_padded(&m.body)
                    .unwrap()
                    .actor
                    == 1505 =>
            {
                Some(m)
            }
            Opcode::PlayTargetAbility
                if PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                    .unwrap()
                    .actor
                    == 1505 =>
            {
                Some(m)
            }
            _ => None,
        })
        .collect();
    let values = [x, 0.059995804, 0.];
    assert_eq!(actions.len(), if swing.is_some() { 3 } else { 1 });
    assert_eq!(
        *actions[0],
        MoveAndFaceBody {
            actor: 1505,
            reference: OWNER,
            values
        }
        .encode_padded()
    );
    if let Some(selector) = swing {
        assert_eq!(
            *actions[1],
            StopActorBody {
                actor: 1505,
                values,
                flag: 0
            }
            .encode_padded()
        );
        assert!(actions[2].is(Opcode::PlayTargetAbility));
        assert_eq!(
            PlayTargetAbilityBody::read_exact_or_padded(&actions[2].body).unwrap(),
            PlayTargetAbilityBody {
                actor: 1505,
                target: OWNER,
                selector
            }
        );
    }
}

#[tokio::test]
async fn rise_attack_arrival_keeps_one_stop_between_facing_and_play() {
    assert_arrival(&pursuit(), 703, 6.82, Some(7));
}

#[tokio::test]
async fn rise_idle_arrival_faces_the_target_without_a_redundant_stop() {
    let d = second_pursuit(9);
    assert_arrival(&d, 716, 5., None);
    assert!(!d.seat.model.actors[&1505].settled);
}

#[tokio::test]
async fn rise_next_swing_restores_the_stop_and_alternates_the_selector() {
    assert_arrival(&second_pursuit(19), 726, 5., Some(8));
}

// The first grant expires on the reveal tick. Only the simulation saw
// the refresh in fog, so the live client still has a single stack.
fn hidden_bleed() -> Duel {
    use halcyon_sim::{ActiveSimBuff, SimBuffKind};
    let mut d = Duel::new(CasualAral, "Fortress", 3.);
    let g = ActiveSimBuff {
        source: 1,
        target: 2,
        instance: 18971,
        kind: SimBuffKind::FortressBleeding,
        remaining_seconds: 5.,
        stacks: 1,
    };
    publish(
        &mut d.seat,
        vec![
            CombatEvent::BuffApplied {
                projectile: None,
                buff: g,
            }
            .into(),
        ],
    );
    hide(&mut d);
    walk(&mut d, 8);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::BuffUpdated {
                target: 2,
                instance: 18971,
                remaining_seconds: Some(5.),
                stacks: Some(3),
            }
            .into(),
        ],
    );
    walk(&mut d, 89);
    let previous = active(&d.seat.model, ENEMY, Def::FortressBleeding).unwrap();
    assert_eq!(
        (
            previous.prefix.instance,
            previous.wire_instance,
            previous.prefix.duration_bits,
            previous.stacks,
            previous.expires
        ),
        (18971, 7023, 0x4500, 1, Some(802))
    );
    d
}

#[tokio::test]
async fn aral_bleed_reveal_retires_the_witness_before_restoring_three_stacks() {
    let mut d = hidden_bleed();
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 3., y: 0. });
    walk(&mut d, 1);
    let b = frame(&d, 802);
    let cancels: Vec<_> = b
        .iter()
        .enumerate()
        .filter(|(_, m)| m.buff_mutation().is_some_and(|g| g.instance == 18971))
        .collect();
    assert_eq!(cancels.len(), 1);
    let (i, cancel) = cancels[0];
    assert!(cancel.is(Opcode::CancelBuff));
    assert_eq!(cancel.buff_mutation().unwrap().target, ENEMY);
    assert_eq!(
        assert_grant(&b[i + 1], Def::FortressBleeding, OWNER, ENEMY, 0.5),
        18971
    );
    let stack = b[i + 2].buff_stack().unwrap();
    assert_eq!(
        (stack.target, stack.instance, stack.count),
        (ENEMY, 18971, 3)
    );
    let restored = active(&d.seat.model, ENEMY, Def::FortressBleeding).unwrap();
    assert_eq!(
        (
            restored.wire_instance,
            restored.stacks,
            restored.prefix.duration_bits
        ),
        (7031, 3, 0x3800)
    );
}

#[tokio::test]
async fn aral_hidden_bleed_expiry_never_publishes_the_unseen_stack_update() {
    let mut d = hidden_bleed();
    walk(&mut d, 16);
    for (t, b) in &d.seat.history {
        if *t <= 702 {
            continue;
        }
        for m in b {
            assert!(!m.buff_stack().is_some_and(|g| g.instance == 18971));
            assert!(!application(m).is_some_and(|g| g.instance == 18971));
        }
    }
    assert!(active(&d.seat.model, ENEMY, Def::FortressBleeding).is_none());
}
