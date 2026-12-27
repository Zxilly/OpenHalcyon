//! Delivery boundaries for effects shared by multiple actors.
use super::*;
use halcyon_protocol::BuffMutation;

fn through(d: &mut Duel, tick: u64) {
    let steps = tick.checked_sub(d.tick()).unwrap();
    walk(d, steps as usize);
    assert_eq!(d.tick(), tick);
}

fn seventh_pulse() -> Duel {
    let mut d = restoration::visit();
    through(&mut d, 990);
    let grants: Vec<_> = batch(&d.seat, 990)
        .iter()
        .filter_map(application)
        .filter(|g| g.target == ENEMY && matches!(g.definition, 253 | 174))
        .map(|g| (g.source, g.definition, g.instance, g.duration_bits))
        .collect();
    assert_eq!(
        grants,
        [(ENEMY, 253, 100026, 0x4500), (ENEMY, 174, 100029, 0x3e00)]
    );
    d
}

// ff8a37e1 #19063..19411. The seat knows the original permanent
// application. A spectator first learns it under the compact wire id.
async fn shop_views(d: &mut Duel, present: bool) {
    for (model, (id, wire)) in snapshots(d).await.into_iter().zip([
        (100010, 7045),
        (100010, 100010),
        (7045, 7045),
        (100010, 7045),
    ]) {
        let icon = active(&model, ENEMY, Def::ShopCanShopIcon);
        assert_eq!(
            icon.map(|g| (
                g.prefix.target,
                g.prefix.source,
                g.prefix.instance,
                g.wire_instance,
                g.prefix.duration_bits,
                g.extras.is_none(),
                g.expires
            )),
            present.then_some((ENEMY, ENEMY, id, wire, 0xbc00, true, None))
        );
    }
}

fn icon_cancels(d: &Duel) -> Vec<u64> {
    d.seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                let change = m.buff_mutation()?;
                if change.instance != 100010 {
                    return None;
                }
                assert!(m.is(Opcode::CancelBuff));
                assert_eq!((change.target, change.change), (ENEMY, BuffChange::Cancel));
                Some(*t)
            })
        })
        .collect()
}

#[tokio::test]
async fn fogged_lance_still_has_one_permanent_icon_at_pulse_seven() {
    let mut d = seventh_pulse();
    assert_eq!(d.seat.model.actors[&ENEMY].visibility[&1], (1, [0, 0]));
    assert!(icon_cancels(&d).is_empty());
    shop_views(&mut d, true).await;
}

#[tokio::test]
async fn last_tick_off_pad_keeps_the_witnessed_shop_handle() {
    let mut d = seventh_pulse();
    hide(&mut d);
    through(&mut d, 1019);
    assert!(icon_cancels(&d).is_empty());
    shop_views(&mut d, true).await;
}

#[tokio::test]
async fn departure_cancels_the_same_icon_once_across_reconnect() {
    let mut d = seventh_pulse();
    hide(&mut d);
    through(&mut d, 1019);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 1020);
    assert_eq!(icon_cancels(&d), [1020]);
    shop_views(&mut d, false).await;
}

#[tokio::test]
async fn unseen_return_does_not_extend_an_expired_permission_on_seek() {
    let mut d = seventh_pulse();
    let pad = d.seat.room.lock().unwrap().world.entities.position(1);
    hide(&mut d);
    through(&mut d, 1015);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, pad);
    through(&mut d, 1021);
    assert_eq!(icon_cancels(&d), [1020]);
    shop_views(&mut d, false).await;
}

#[tokio::test]
async fn death_during_shop_grace_drops_the_icon_without_a_second_cancel() {
    let mut d = seventh_pulse();
    through(&mut d, 1090);
    hide(&mut d);
    assert_eq!(
        active(&d.seat.model, ENEMY, Def::ShopCanShopIcon)
            .unwrap()
            .prefix
            .instance,
        100010
    );
    let events = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(2, 100000.);
    publish(&mut d.seat, events);
    assert_eq!(d.tick(), 1092);
    assert_eq!(
        batch(&d.seat, 1092)
            .iter()
            .filter(|m| matches!(m.fields(), Ok(Fields::ActorDeath { victim: ENEMY, .. })))
            .count(),
        1
    );
    assert!(icon_cancels(&d).is_empty());
    assert!(active(&d.seat.model, ENEMY, Def::ShopCanShopIcon).is_none());
    shop_views(&mut d, false).await;
}

fn dust_or_chill(queue: KnownQueue, hero: &str) -> Duel {
    let mut d = Duel::new(queue, hero, 2.);
    if queue == BlitzBotsSolo {
        d.seat
            .room
            .lock()
            .unwrap()
            .world
            .entities
            .set_position(3, Position { x: 3., y: 0. });
    }
    d.order(Command::Cast {
        slot: AbilitySlot::B,
        target: CastTarget::SelfCast,
    });
    d
}

fn reim() -> Duel {
    let d = dust_or_chill(CasualAral, "Reim");
    assert_eq!(fortified(&d), [(702, 9f32.to_bits())]);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(702, -45.83267, 74, 1, 0)]);
    d
}

fn fortified(d: &Duel) -> Vec<(u64, u32)> {
    d.seat
        .history
        .iter()
        .flat_map(|(t, b)| {
            b.iter().filter_map(move |m| {
                let v = ResourceChange::read(m)?;
                if v.actor != OWNER || v.resource() != ActorResource::FortifiedHealth {
                    return None;
                }
                assert_eq!(v.set_mode, 0);
                Some((*t, v.value.to_bits()))
            })
        })
        .collect()
}

async fn frost_views(d: &mut Duel, amount: f32) {
    for (m, id) in snapshots(d)
        .await
        .into_iter()
        .zip([3150476, 3150476, 7019, 3150476])
    {
        assert_eq!(m.actors[&OWNER].fortified.to_bits(), amount.to_bits());
        let g = active(&m, OWNER, Def::ReimPerkFrost).unwrap();
        assert_eq!(
            (
                g.prefix.instance,
                g.prefix.source,
                g.prefix.duration_bits,
                g.stacks,
                g.expires
            ),
            (id, OWNER, 0xbc00, 1, None)
        );
    }
}

fn frost_attack(tick: u64) -> Duel {
    let mut d = reim();
    through(&mut d, tick - 1);
    d.order(Command::Attack(d.victim));
    d
}

#[tokio::test]
async fn frostguard_retains_chill_winds_through_the_last_pre_expiry_tick() {
    let mut d = frost_attack(748);
    through(&mut d, 751);
    assert_eq!(fortified(&d), [(702, 9f32.to_bits())]);
    frost_views(&mut d, 9.).await;
}

#[tokio::test]
async fn unrenewed_frostguard_loses_exactly_the_whole_pool_once() {
    let mut d = reim();
    through(&mut d, 753);
    assert_eq!(
        fortified(&d),
        [(702, 9f32.to_bits()), (752, (-9f32).to_bits())]
    );
    frost_views(&mut d, 0.).await;
}

#[tokio::test]
async fn a_swing_one_tick_early_extends_frostguard_without_losing_the_first_grant() {
    let mut d = frost_attack(747);
    through(&mut d, 752);
    assert_eq!(
        fortified(&d),
        [(702, 9f32.to_bits()), (751, 15.015f32.to_bits())]
    );
    frost_views(&mut d, 9. + 15.015).await;
}

fn assert_regrant(d: &Duel, start: usize) {
    let b = &batch(&d.seat, 752)[start..];
    assert_eq!(
        assert_grant(&b[0], Def::Revealed, OWNER, OWNER, 2.2),
        100004
    );
    delta(&b[1], ActorResource::FortifiedHealth, -9.);
    delta(&b[2], ActorResource::FortifiedHealth, 15.015);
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
        (OWNER, ENEMY, (-69.034485f32).to_bits(), 5, 0, 0)
    );
    for (m, def, id, bits) in [(&b[4], 657, 591, 0x4400), (&b[5], 656, 592, 0x38cc)] {
        let g = application(m).unwrap();
        assert_eq!(
            (
                g.source,
                g.target,
                g.definition,
                g.instance,
                g.duration_bits
            ),
            (OWNER, ENEMY, def, id, bits)
        );
    }
}
#[tokio::test]
async fn frostguard_publishes_loss_before_the_same_tick_basic_regrant() {
    let mut d = frost_attack(748);
    through(&mut d, 753);
    assert_eq!(
        fortified(&d),
        [
            (702, 9f32.to_bits()),
            (752, (-9f32).to_bits()),
            (752, 15.015f32.to_bits())
        ]
    );
    assert_regrant(&d, 0);
    frost_views(&mut d, 15.015).await;
}

#[tokio::test]
async fn rejoin_during_reim_windup_preserves_the_expiry_and_both_frost_markers() {
    let mut d = frost_attack(748);
    through(&mut d, 751);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 752);
    assert_regrant(&d, 8);
    frost_views(&mut d, 15.015).await;
}

const DUST: [(u32, u32); 2] = [(ENEMY, 4194822), (1503, 4195334)];

fn flicker(tick: u64) -> Duel {
    let mut d = dust_or_chill(BlitzBotsSolo, "Flicker");
    through(&mut d, tick);
    d
}

fn check_dust(d: &Duel, tick: u64, replaced: bool) {
    let b = batch(&d.seat, tick);
    let mut index = 0;
    let rows: Vec<_> = b
        .iter()
        .filter(|m| {
            application(m).is_some_and(|g| g.definition == Def::FlickerBSlow.as_raw())
                || m.buff_mutation()
                    .is_some_and(|c| DUST.iter().any(|&(_, id)| id == c.instance))
        })
        .collect();
    for (actor, id) in DUST {
        if replaced {
            let end = rows[index];
            assert!(end.is(Opcode::CancelBuff));
            let c = end.buff_mutation().unwrap();
            assert_eq!(
                (c.target, c.instance, c.change),
                (actor, id, BuffChange::Cancel)
            );
            index += 1;
        }
        let m = rows[index];
        assert!(m.is(Opcode::ApplyBuffCompact));
        let g = application(m).unwrap();
        assert_eq!(
            (g.source, g.target, g.instance, g.duration_bits),
            (OWNER, actor, id, 0x30cd)
        );
        index += 1;
    }
    assert_eq!(index, rows.len());
}

async fn dust_views(d: &mut Duel, tick: u64, first_wire: u32) {
    for (i, m) in snapshots(d).await.into_iter().enumerate() {
        for ((actor, id), wire) in DUST.into_iter().zip([first_wire, first_wire + 1]) {
            let g = active(&m, actor, Def::FlickerBSlow).unwrap();
            assert_eq!(
                (
                    g.prefix.source,
                    g.prefix.instance,
                    g.prefix.duration_bits,
                    g.expires
                ),
                (
                    OWNER,
                    if i == 2 { wire } else { id },
                    0x30cd,
                    Some(tick + 4)
                )
            );
        }
    }
}

#[tokio::test]
async fn blitz_dust_first_pulse_declares_two_distinct_short_slows() {
    let mut d = flicker(712);
    check_dust(&d, 712, false);
    dust_views(&mut d, 712, 7087).await;
}

fn extend_dust(d: &mut Duel, actor: u32, id: u32) {
    // Model the 0441 witnessed on the third step, before the room
    // publishes its next field pulse. The old deadline is now tick 717.
    assert_eq!(d.tick(), 715);
    let extension = BuffMutation {
        target: actor,
        instance: id,
        change: BuffChange::Duration(0.1),
        padding: &[],
    }
    .to_message()
    .unwrap();
    assert!(extension.is(Opcode::ModifyBuffDuration));
    d.seat.room.lock().unwrap().scene_views[0]
        .mirror
        .observe_sent(&extension, 715);
    d.seat.model.ingest(&[extension], 715);
    assert_eq!(
        active(&d.seat.model, actor, Def::FlickerBSlow)
            .unwrap()
            .expires,
        Some(717)
    );
}

#[tokio::test]
async fn blitz_retires_an_extended_slow_before_reusing_its_handle() {
    let mut d = flicker(715);
    extend_dust(&mut d, ENEMY, 4194822);
    through(&mut d, 716);
    check_dust(&d, 716, true);
    dust_views(&mut d, 716, 7089).await;
}

#[tokio::test]
async fn blitz_two_extended_slows_cancel_in_pulse_order_not_refresh_order() {
    let mut d = flicker(715);
    for (actor, id) in DUST.into_iter().rev() {
        extend_dust(&mut d, actor, id);
    }
    through(&mut d, 720);
    check_dust(&d, 716, true);
    check_dust(&d, 720, true);
    dust_views(&mut d, 720, 7093).await;
}

#[tokio::test]
async fn blitz_rejoin_between_pulses_keeps_one_cancel_per_victim() {
    let mut d = flicker(724);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 728);
    check_dust(&d, 728, true);
    dust_views(&mut d, 728, 7099).await;
}

#[tokio::test]
async fn blitz_damage_pulses_remain_independent_of_slow_renewals() {
    let mut d = flicker(732);
    for (actor, amount, hp) in [
        (ENEMY, -6.7070875, 1877.5859f32),
        (1503, -6.197016, 2114.726),
    ] {
        assert_eq!(
            impacts(&d.seat, OWNER, actor),
            [(721, amount, 10, 1, 0), (731, amount, 10, 1, 0)]
        );
        assert_eq!(d.seat.model.actors[&actor].hp.to_bits(), hp.to_bits());
    }
    check_dust(&d, 732, true);
    dust_views(&mut d, 732, 7103).await;
}

fn tracked(m: &Message, id: u32, profile: u32, operand: u16, slots: [u8; 3]) {
    assert!(m.is(Opcode::FireProjectile));
    let Fields::Projectile(ProjectileAction::FireTracked(p)) = m.fields().unwrap() else {
        panic!("missing basic")
    };
    assert_eq!(
        (p.projectile, p.profile_word, p.operand, p.slots, p.values),
        (id, profile, operand, slots, [0.])
    );
}

fn directed(m: &Message, id: u32, profile: u32, operand: u16, slot: u8, height: f32, speed: f32) {
    assert!(m.is(Opcode::FireDirectedProjectile));
    let Fields::Projectile(ProjectileAction::FireDirected(p)) = m.fields().unwrap() else {
        panic!("missing spell")
    };
    assert_eq!(
        (p.projectile, p.profile_word, p.operand, p.slots),
        (id, profile, operand, [slot, slot])
    );
    assert_eq!(
        p.values.map(f32::to_bits),
        [0., height, 0., 1., 0., 1., 0., speed].map(f32::to_bits)
    );
}

fn gust_basic() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Karas", 2.);
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(3, Position { x: 4., y: 0. });
    d.order(point(AbilitySlot::A, 8.));
    through(&mut d, 708);
    d.order(Command::Attack(d.victim));
    directed(
        &batch(&d.seat, 708)[0],
        2200,
        3011870743,
        226,
        17,
        0.007069703,
        0.,
    );
    tracked(&batch(&d.seat, 709)[9], 2201, 3964527601, 222, [17, 17, 18]);
    d
}

fn gust_contacts(d: &Duel) {
    let b = batch(&d.seat, 710);
    for (i, target, id, amount) in [(6, ENEMY, 4194822, -91.666664f32), (7, 1503, 4195334, -88.)] {
        assert!(b[i].is(Opcode::ApplyBuffCompact));
        assert_eq!(assert_grant(&b[i], Def::Slow, OWNER, target, 1.5), id);
        let h = hit(&b[i + 2]).unwrap();
        assert_eq!(
            (
                h.source,
                h.target,
                h.operand.to_bits(),
                h.word,
                h.byte,
                h.flag
            ),
            (OWNER, target, amount.to_bits(), 10, 1, 0)
        );
    }
}

#[tokio::test]
async fn fold_gust_and_the_following_basic_are_both_airborne_before_contact() {
    let mut d = gust_basic();
    assert!(impacts(&d.seat, OWNER, ENEMY).is_empty());
    for m in snapshots(&mut d).await {
        for id in [ENEMY, 1503] {
            assert!(active(&m, id, Def::Slow).is_none());
        }
    }
}

#[tokio::test]
async fn fold_gust_slows_both_heroes_before_the_tracked_shot_arrives() {
    let mut d = gust_basic();
    through(&mut d, 710);
    gust_contacts(&d);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(710, -91.666664, 10, 1, 0)]
    );
    assert_eq!(impacts(&d.seat, OWNER, 1503), [(710, -88., 10, 1, 0)]);
}

#[tokio::test]
async fn fold_rejoin_with_two_projectiles_retains_the_single_target_followup() {
    let mut d = gust_basic();
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 712);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(710, -91.666664, 10, 1, 0), (712, -58.333332, 5, 1, 0)]
    );
    assert_eq!(impacts(&d.seat, OWNER, 1503), [(710, -88., 10, 1, 0)]);
    for m in snapshots(&mut d).await {
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), 589f32.to_bits());
        assert_eq!(m.actors[&1503].hp.to_bits(), 754f32.to_bits());
    }
}

#[tokio::test]
async fn fold_second_basic_does_not_restart_either_gust_slow() {
    let mut d = gust_basic();
    through(&mut d, 739);
    tracked(&batch(&d.seat, 726)[3], 2202, 866438805, 222, [17, 17, 18]);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [
            (710, -91.666664, 10, 1, 0),
            (712, -58.333332, 5, 1, 0),
            (729, -58.333332, 5, 1, 0)
        ]
    );
    for (i, m) in snapshots(&mut d).await.into_iter().enumerate() {
        for (target, id, wire, hp) in [
            (ENEMY, 4194822, 7008, 534.0467f32),
            (1503, 4195334, 7009, 758.79),
        ] {
            let g = active(&m, target, Def::Slow).unwrap();
            assert_eq!(
                (
                    g.prefix.source,
                    g.prefix.instance,
                    g.prefix.duration_bits,
                    g.expires,
                    m.actors[&target].hp.to_bits()
                ),
                (
                    OWNER,
                    if i == 2 { wire } else { id },
                    if i == 0 { 0x3e00 } else { 0x2a66 },
                    Some(740),
                    hp.to_bits()
                )
            );
        }
    }
}

#[tokio::test]
async fn fold_gust_expiry_retires_both_slow_handles_during_the_next_swing() {
    let mut d = gust_basic();
    through(&mut d, 741);
    // The live model retains expired entries for two steps. Their
    // deadlines stay fixed while fresh openings omit both slows.
    for actor in [ENEMY, 1503] {
        assert_eq!(
            active(&d.seat.model, actor, Def::Slow).unwrap().expires,
            Some(740)
        );
    }
    through(&mut d, 743);
    gust_contacts(&d);
    for m in snapshots(&mut d).await {
        assert!(active(&m, ENEMY, Def::Slow).is_none());
        assert!(active(&m, 1503, Def::Slow).is_none());
    }
}

const RISE_VICTIM: u32 = 1505;
fn bolts() -> Duel {
    let mut d = interruptions::rise("Samuel");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(6, Position { x: 4., y: 0. });
    d.order(point(AbilitySlot::A, 8.));
    walk(&mut d, 1);
    d.order(Command::Attack(d.victim));
    delta(&batch(&d.seat, 702)[3], ActorResource::Energy, -60.);
    directed(&batch(&d.seat, 703)[2], 2200, 1043493024, 98, 14, 0., 30.);
    d
}

fn river_hit(b: &[Message], i: usize, id: u32, amount: f32, word: u16, byte: u8) {
    assert_eq!(
        assert_grant(
            &b[i - 1],
            Def::RiverCombatLockout,
            u32::MAX,
            RISE_VICTIM,
            5.
        ),
        id
    );
    let h = hit(&b[i]).unwrap();
    assert_eq!(
        (
            h.source,
            h.target,
            h.operand.to_bits(),
            h.word,
            h.byte,
            h.flag
        ),
        (OWNER, RISE_VICTIM, amount.to_bits(), word, byte, 0)
    );
}

#[tokio::test]
async fn rise_first_bolt_contacts_after_the_basic_launch_on_the_same_tick() {
    let d = bolts();
    let b = batch(&d.seat, 704);
    tracked(&b[11], 2201, 2083742818, 95, [14, 14, 21]);
    river_hit(b, 13, 5308416, -175., 10, 1);
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_VICTIM),
        [(704, -175., 10, 1, 0)]
    );
}

#[tokio::test]
async fn rise_samuel_perk_trails_the_basic_and_has_its_own_river_lockout() {
    let mut d = bolts();
    through(&mut d, 707);
    let b = batch(&d.seat, 707);
    river_hit(b, 2, 5308417, -62.4, 5, 0);
    river_hit(b, 5, 5308418, -54.166668, 10, 1);
    assert!(impacts(&d.seat, OWNER, 1506).is_empty());
}

#[tokio::test]
async fn rise_second_bolt_fires_while_the_alternate_basic_is_in_flight() {
    let mut d = bolts();
    through(&mut d, 723);
    tracked(&batch(&d.seat, 721)[4], 2202, 1173798744, 95, [14, 14, 21]);
    directed(&batch(&d.seat, 723)[1], 2203, 1043493024, 98, 14, 0., 30.);
    assert_eq!(
        impacts(&d.seat, OWNER, RISE_VICTIM),
        [
            (704, -175., 10, 1, 0),
            (707, -62.4, 5, 0, 0),
            (707, -54.166668, 10, 1, 0)
        ]
    );
}

#[tokio::test]
async fn rise_alternate_basic_lands_before_the_second_bolt_after_rejoin() {
    let mut d = bolts();
    through(&mut d, 723);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 724);
    let b = batch(&d.seat, 724);
    river_hit(b, 64, 5308419, -62.4, 5, 0);
    river_hit(b, 66, 5308420, -175., 10, 1);
    assert!(impacts(&d.seat, OWNER, 1506).is_empty());
}

#[tokio::test]
async fn rise_five_contacts_refresh_one_lockout_without_changing_the_second_hero() {
    let mut d = bolts();
    through(&mut d, 734);
    let b = batch(&d.seat, 724);
    river_hit(b, 2, 5308419, -62.4, 5, 0);
    river_hit(b, 4, 5308420, -175., 10, 1);
    for (i, m) in snapshots(&mut d).await.into_iter().enumerate() {
        let g = active(&m, RISE_VICTIM, Def::RiverCombatLockout).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.instance,
                g.prefix.duration_bits,
                g.expires
            ),
            (
                u32::MAX,
                if i == 2 { 7036 } else { 5308416 },
                if i == 0 { 0x4500 } else { 0x4480 },
                Some(824)
            )
        );
        assert_eq!(m.actors[&RISE_VICTIM].hp.to_bits(), 202.18335f32.to_bits());
        assert!(active(&m, 1506, Def::RiverCombatLockout).is_none());
    }
}

fn grumpjaw() -> Duel {
    let mut d = Duel::new(SoloBotsFold, "Grumpjaw", 2.);
    {
        let mut r = d.seat.room.lock().unwrap();
        // Supply a starter Flask, retaining the Fold tower and Living Armor.
        let mut starter = halcyon_sim::World::new(7, 6);
        starter.use_six_human_roster().unwrap();
        starter.use_aral_lane().unwrap();
        r.world.entities[0].aral_inventory = starter.entities[0].aral_inventory.take();
        r.world.practice_add_levels(d.source, 11).unwrap();
        r.world
            .entities
            .set_position(0, Position { x: 15.06, y: 1.93 });
    }
    d.seat.disconnect();
    d.seat.connect();
    d.order(Command::ActivateHealingFlask { instance: 2000 });
    let b = batch(&d.seat, 702);
    assert_eq!(
        assert_grant(&b[37], Def::ItemHealingFlask, OWNER, OWNER, 5.),
        4194671
    );
    delta(&b[40], ActorResource::Barrier, 500.);
    d
}

fn tower_shot(d: &Duel, tick: u64, id: u32) {
    tracked(&batch(&d.seat, tick)[0], id, 403962522, 112, [15, 15, 17]);
}

async fn armor_views(d: &mut Duel, hp: f32, barrier: f32) {
    for (m, id) in snapshots(d)
        .await
        .into_iter()
        .zip([4194671, 4194671, 7001, 4194671])
    {
        let a = &m.actors[&OWNER];
        assert_eq!(
            (a.hp.to_bits(), a.barrier.to_bits()),
            (hp.to_bits(), barrier.to_bits())
        );
        let flask = active(&m, OWNER, Def::ItemHealingFlask).unwrap();
        assert_eq!(
            (flask.prefix.source, flask.prefix.instance, flask.expires),
            (OWNER, id, Some(802))
        );
    }
}

#[tokio::test]
async fn fold_grumpjaw_absorbs_the_opener_without_a_health_hit() {
    let mut d = grumpjaw();
    through(&mut d, 717);
    tower_shot(&d, 713, 2200);
    delta(&batch(&d.seat, 717)[1], ActorResource::Barrier, -108.10809);
    assert!(impacts(&d.seat, 2015, OWNER).is_empty());
    armor_views(&mut d, 2592.06, 500. - 108.10809).await;
}

#[tokio::test]
async fn fold_grumpjaw_second_shot_counts_the_absorption_across_rejoin() {
    let mut d = grumpjaw();
    through(&mut d, 717);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 737);
    tower_shot(&d, 733, 2201);
    delta(&batch(&d.seat, 737)[1], ActorResource::Barrier, -175.67567);
    assert!(impacts(&d.seat, 2015, OWNER).is_empty());
    armor_views(&mut d, 2592.06, 500. - 108.10809 - 175.67567).await;
}

#[tokio::test]
async fn fold_capped_shot_spends_the_last_barrier_before_health_regen() {
    let mut d = grumpjaw();
    through(&mut d, 757);
    tower_shot(&d, 753, 2202);
    // The third launch is at 2.25x. The 041E carries the entire hit,
    // including the shielded part, before the 041D regeneration pulse.
    assert_eq!(impacts(&d.seat, 2015, OWNER), [(757, -241.62161, 5, 3, 0)]);
    let b = batch(&d.seat, 757);
    assert_eq!(assert_grant(&b[0], Def::Revealed, 2015, 2015, 2.2), 100043);
    assert!(b[1].is(Opcode::HealthImpact));
    delta(&b[3], ActorResource::Hp, 4.75);
    armor_views(&mut d, 2571.4048, 0.).await;
}

#[tokio::test]
async fn fourth_fold_shot_keeps_the_cap_as_living_armor_gains_a_stack() {
    let mut d = grumpjaw();
    through(&mut d, 782);
    tower_shot(&d, 773, 2203);
    assert_eq!(
        impacts(&d.seat, 2015, OWNER),
        [(757, -241.62161, 5, 3, 0), (777, -214.05405, 5, 3, 0)]
    );
    armor_views(&mut d, 2414.926, 0.).await;
}

// Fold base turret, 300 weapon. Ardan absorbs the opening shot,
// then full Living Armor and Metal Jacket mitigate the next three.
fn armored_switch() -> Duel {
    let mut d = Duel::with_setup(SoloBotsFold, "Grumpjaw", 2., |w| {
        w.entities.set_gold(0, 6000);
        w.purchase(1, halcyon_sim::BasicItem::MetalJacket).unwrap();
    })
    .0;
    // Five passive gains, one every three seconds.
    through(&mut d, 941);
    let pos = {
        let mut r = d.seat.room.lock().unwrap();
        let mut starter = halcyon_sim::World::new(7, 6);
        starter.use_six_human_roster().unwrap();
        starter.use_aral_lane().unwrap();
        r.world.entities[2].aral_inventory = starter.entities[2].aral_inventory.take();
        r.world.practice_add_levels(3, 11).unwrap();
        r.world.practice_add_levels(1, 11).unwrap();
        let e = &mut r.world.entities;
        let i = e
            .iter()
            .position(|e| e.type_id == EntityTemplate::HfBaseTurret.as_raw() && e.team != 0)
            .unwrap();
        let mut pos = e.position(i);
        pos.y += 4.;
        e.set_position(2, pos);
        pos
    };
    d.seat.disconnect();
    d.seat.connect();
    d.seat
        .step(&[(3, Command::ActivateHealingFlask { instance: 2000 })]);
    through(&mut d, 958);
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_position(2, Position::default());
        r.world.entities.set_position(0, pos);
    }

    through(&mut d, 961);
    tracked(&batch(&d.seat, 955)[0], 2200, 403962522, 112, [13, 13, 19]);
    let b = batch(&d.seat, 961);
    for (m, target, selector) in [(&b[0], 2013, 2), (&b[1], OWNER, 1)] {
        assert!(m.is(Opcode::PlayTargetAbility));
        let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
        assert_eq!(
            (play.actor, play.target, play.selector),
            (2013, target, selector)
        );
    }
    let barrier = ResourceChange::read(&b[5]).unwrap();
    assert_eq!(
        (
            barrier.actor,
            barrier.resource(),
            barrier.set_mode,
            barrier.value.to_bits()
        ),
        (1502, ActorResource::Barrier, 0, (-149.9925f32).to_bits())
    );
    assert!(impacts(&d.seat, 2013, 1502).is_empty());
    d
}

#[tokio::test]
async fn fold_base_turret_switch_preserves_the_absorbed_opening_shot() {
    let mut d = armored_switch();
    through(&mut d, 981);
    tracked(&batch(&d.seat, 975)[0], 2201, 403962522, 112, [13, 13, 17]);
    assert_eq!(impacts(&d.seat, 2013, OWNER), [(981, -103.59376, 5, 3, 0)]);
    for m in snapshots(&mut d).await {
        let ally = &m.actors[&1502];
        assert_eq!(
            (ally.hp.to_bits(), ally.barrier.to_bits()),
            (2638.04f32.to_bits(), 350.0075f32.to_bits())
        );
    }
}

#[tokio::test]
async fn fold_full_armor_and_jacket_reach_the_cap_on_the_second_grumpjaw_hit() {
    let mut d = armored_switch();
    through(&mut d, 1020);
    tracked(&batch(&d.seat, 995)[0], 2202, 403962522, 112, [13, 13, 17]);
    assert_eq!(
        impacts(&d.seat, 2013, OWNER),
        [(981, -103.59376, 5, 3, 0), (1001, -143.43752, 5, 3, 0)]
    );
    for m in snapshots(&mut d).await {
        assert_eq!(m.actors[&OWNER].hp.to_bits(), 2354.6436f32.to_bits());
        assert_eq!(m.actors[&1502].barrier.to_bits(), 350.0075f32.to_bits());
    }
}

#[tokio::test]
async fn fold_rejoin_in_flight_does_not_reset_the_base_turret_cap() {
    let mut d = armored_switch();
    through(&mut d, 1015);
    tracked(&batch(&d.seat, 1015)[0], 2203, 403962522, 112, [13, 13, 17]);
    d.seat.disconnect();
    d.seat.connect();
    through(&mut d, 1021);
    assert_eq!(
        impacts(&d.seat, 2013, OWNER),
        [
            (981, -103.59376, 5, 3, 0),
            (1001, -143.43752, 5, 3, 0),
            (1021, -143.43752, 5, 3, 0)
        ]
    );
    assert!(impacts(&d.seat, 2013, 1502).is_empty());
}

#[path = "transactions.rs"]
mod transactions;

#[path = "combat_replacements.rs"]
mod combat_replacements;

#[path = "hydrated.rs"]
mod hydrated;
