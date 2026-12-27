//! Simultaneous area effects, deaths and handle replacement.
use super::*;

fn assert_sight(m: &Message, target: u32) {
    assert!(m.is(Opcode::ModifyVisibility));
    let v = ModifyVisibilityBody::read_body(&m.body).unwrap();
    assert_eq!((v.actor, v.index, v.state, v.masks), (target, 1, 1, [1, 0]));
}

// Field pulses use rounded binary16 (0x30cd), unlike casts that
// truncate 0.15 seconds to 0x30cc.
fn full_slow(m: &Message, target: u32, instance: u32) {
    assert!(m.is(Opcode::ApplyBuffCompact));
    let g = application(m).unwrap();
    assert_eq!(
        (
            g.target,
            g.source,
            g.instance,
            g.definition,
            g.duration_bits
        ),
        (target, OWNER, instance, Def::FlickerBSlow.as_raw(), 0x30cd)
    );
}

// The last sight sample was hidden, but the field is still ticking. The
// next declaration and authoritative pulse must not each grant a slow.
fn reveal_pulse(d: &mut Duel, actors: &[u32]) {
    let at = d.tick();
    {
        let mut r = d.seat.room.lock().unwrap();
        let team = usize::from(r.world.entities[0].team);
        for &a in actors {
            let id = a - OWNER + 1;
            assert!(r.visible[team].remove(&id));
            r.visibility_rows[team].remove(&(id, team as u8));
            r.scene_views[0].mirror.set_visible(id, false, at);
        }
    }
    d.seat.step(&[]);
    let r = d.seat.room.lock().unwrap();
    let team = usize::from(r.world.entities[0].team);
    for &a in actors {
        let id = a - OWNER + 1;
        assert!(r.visible[team].contains(&id));
        assert!(r.scene_views[0].mirror.get(id).unwrap().visible);
    }
}

#[tokio::test]
async fn revealing_two_victims_on_the_first_pulse_grants_one_full_slow_each() {
    let mut d = flicker(711);
    reveal_pulse(&mut d, &[ENEMY, 1503]);
    check_dust(&d, 712, false);
    dust_views(&mut d, 712, 7087).await;
}

#[tokio::test]
async fn one_returning_victim_cannot_duplicate_the_other_slow() {
    let mut d = flicker(715);
    reveal_pulse(&mut d, &[ENEMY]);
    // The returning target's short grant has elapsed. The other
    // target still has a witnessed slot to retire before reuse.
    let b = batch(&d.seat, 716);
    let [sight, _, _, first, cancel, second] = b else {
        panic!("{b:?}")
    };
    assert_sight(sight, ENEMY);
    assert!(cancel.is(Opcode::CancelBuff));
    let c = cancel.buff_mutation().unwrap();
    assert_eq!(
        (c.target, c.instance, c.change),
        (1503, 4195334, BuffChange::Cancel)
    );
    for ((target, id), m) in DUST.into_iter().zip([first, second]) {
        full_slow(m, target, id);
    }
    dust_views(&mut d, 716, 7089).await;
}

#[tokio::test]
async fn both_revealed_targets_retire_extended_slows_before_the_full_pulse() {
    let mut d = flicker(715);
    for (a, id) in DUST {
        extend_dust(&mut d, a, id);
    }
    reveal_pulse(&mut d, &[1503, ENEMY]);
    let b = batch(&d.seat, 716);
    assert_eq!(b.len(), 10);
    for (i, (target, id)) in DUST.into_iter().enumerate() {
        let extend = &b[2 * i];
        assert!(extend.is(Opcode::ModifyBuffDuration));
        let e = extend.buff_mutation().unwrap();
        assert_eq!(
            (e.target, e.instance, e.change),
            (target, id, BuffChange::Duration(0.1))
        );
        assert_sight(&b[2 * i + 1], target);
        let pair = &b[6 + 2 * i..][..2];
        assert!(pair[0].is(Opcode::CancelBuff) && pair[1].is(Opcode::ApplyBuffCompact));
        let c = pair[0].buff_mutation().unwrap();
        assert_eq!(
            (c.target, c.instance, c.change),
            (target, id, BuffChange::Cancel)
        );
        full_slow(&pair[1], target, id);
    }
    dust_views(&mut d, 716, 7089).await;
}

#[tokio::test]
async fn rejoin_then_reveal_does_not_advance_the_damage_clock() {
    let mut d = flicker(715);
    d.seat.disconnect();
    d.seat.connect();
    reveal_pulse(&mut d, &[1503]);
    check_dust(&d, 716, true);
    through(&mut d, 721);
    for (actor, amount) in [(ENEMY, -6.7070875), (1503, -6.197016)] {
        assert_eq!(impacts(&d.seat, OWNER, actor), [(721, amount, 10, 1, 0)]);
    }
}

const POOL: u32 = 40000;
fn spitfire() -> Duel {
    let mut d = Duel::new(BlitzBotsSolo, "Hero010", 3.);
    d.order(point(AbilitySlot::B, 3.));
    walk(&mut d, 10);
    d.order(point(AbilitySlot::A, 6.));
    through(&mut d, 716);
    let b = batch(&d.seat, 709);
    assert!(b[0].is(Opcode::EntitySpawn));
    assert_eq!(
        assert_grant(&b[1], Def::SkaarfGoopPool, OWNER, POOL, -1.),
        30000
    );
    d
}

fn lethal(d: &mut Duel) {
    d.seat.room.lock().unwrap().world.entities.set_hp(1, 1.);
    through(d, 717);
    let b = batch(&d.seat, 717);
    let ignition: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| application(m).filter(|g| g.target == POOL).map(|g| (i, g)))
        .collect();
    let [(i, _), (j, _)] = ignition.as_slice() else {
        panic!("{ignition:?}")
    };
    assert_eq!(*j, *i + 1);
    assert!(b[*i].is(Opcode::ApplyBuffCompact) && b[*j].is(Opcode::ApplyBuffCompact));
    assert_eq!(
        assert_grant(&b[*i], Def::SkaarfGoopPoolOnFire, OWNER, POOL, -1.),
        30004
    );
    assert_eq!(
        assert_grant(&b[*j], Def::DelayedDestroy, OWNER, POOL, 5.),
        30005
    );
    let c = b[*i + 2].buff_mutation().unwrap();
    assert_eq!(
        (c.target, c.instance, c.change),
        (POOL, 30000, BuffChange::Cancel)
    );
    let h = hit(&b[*i + 4]).unwrap();
    assert_eq!(
        (
            h.source,
            h.target,
            h.operand.to_bits(),
            h.word,
            h.byte,
            h.flag
        ),
        (OWNER, ENEMY, (-40.242527f32).to_bits(), 10, 1, 0)
    );
    assert_eq!(b[*i + 5], Message::actor_death(ENEMY, OWNER));
}

#[tokio::test]
async fn a_lethal_spitfire_ignites_the_existing_pool_before_the_victim_dies() {
    let mut d = spitfire();
    lethal(&mut d);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(717, -40.242527, 10, 1, 0)]
    );
    assert_eq!(d.seat.model.actors[&ENEMY].life, ClientLifeState::Dying);
}

#[tokio::test]
async fn the_dead_victim_loses_the_slow_but_all_views_keep_the_new_pool_timer() {
    let mut d = spitfire();
    lethal(&mut d);
    for (i, m) in snapshots(&mut d).await.iter().enumerate() {
        let fire = active(m, POOL, Def::SkaarfGoopPoolOnFire).unwrap();
        let timer = active(m, POOL, Def::DelayedDestroy).unwrap();
        let id = if i == 2 { 7092 } else { 30004 };
        assert_eq!(
            (
                fire.prefix.source,
                fire.prefix.instance,
                fire.prefix.duration_bits,
                fire.expires
            ),
            (OWNER, id, 0xbc00, None)
        );
        assert_eq!(
            (
                timer.prefix.source,
                timer.prefix.instance,
                timer.prefix.duration_bits,
                timer.expires
            ),
            (OWNER, id + 1, 0x4500, Some(817))
        );
        assert!(active(m, POOL, Def::SkaarfGoopPool).is_none());
        assert!(active(m, ENEMY, Def::SkaarfBurn).is_none());
        assert!(active(m, ENEMY, Def::SkaarfGoopPoolSlow).is_none());
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), 0);
    }
}

#[tokio::test]
async fn joining_one_tick_before_the_lethal_impact_keeps_the_pool_and_original_victim() {
    let mut d = spitfire();
    d.seat.disconnect();
    d.seat.connect();
    lethal(&mut d);
    through(&mut d, 725);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(717, -40.242527, 10, 1, 0)]
    );
    assert_eq!(
        active(&d.seat.model, POOL, Def::DelayedDestroy)
            .unwrap()
            .expires,
        Some(817)
    );
}

#[tokio::test]
async fn a_surviving_target_renews_the_burn_without_restarting_the_destroy_timer() {
    let mut d = spitfire();
    through(&mut d, 725);
    let b = batch(&d.seat, 717);
    assert_eq!(
        assert_grant(&b[8], Def::SkaarfGoopPoolOnFire, OWNER, POOL, -1.),
        30005
    );
    assert_eq!(
        assert_grant(&b[9], Def::DelayedDestroy, OWNER, POOL, 5.),
        30006
    );
    for (i, m) in snapshots(&mut d).await.iter().enumerate() {
        let g = active(m, ENEMY, Def::SkaarfBurn).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.instance,
                g.prefix.duration_bits,
                g.expires
            ),
            (OWNER, if i == 2 { 7101 } else { 30010 }, 0x4400, Some(805))
        );
        let timer = active(m, POOL, Def::DelayedDestroy).unwrap();
        assert_eq!(
            (timer.prefix.duration_bits, timer.expires),
            [
                (0x4500, Some(817)),
                (0x449a, Some(818)),
                (0x4499, Some(817)),
                (0x4499, Some(817))
            ][i]
        );
        assert_eq!(m.actors[&ENEMY].hp.to_bits(), 1815.263f32.to_bits());
    }
}

fn rose() -> Duel {
    let mut d = Duel::new(CasualAral, "Blackfeather", 3.);
    d.order(point(AbilitySlot::C, 4.));
    let b = batch(&d.seat, 702);
    for (i, def, id) in [
        (10, Def::BlackfeatherUltBonusDefense, 4194581),
        (12, Def::BlockDebuffs, 4194586),
    ] {
        assert!(b[i].is(Opcode::ApplyBuffCompact));
        assert_eq!(assert_grant(&b[i], def, OWNER, OWNER, 0.9), id);
    }
    d
}

fn extend_rose(d: &mut Duel, seconds: f32) {
    through(d, 719);
    let e = BuffMutation {
        target: OWNER,
        instance: 4194586,
        change: BuffChange::Duration(seconds),
        padding: &[],
    }
    .to_message()
    .unwrap();
    assert!(e.is(Opcode::ModifyBuffDuration));
    d.seat.room.lock().unwrap().scene_views[0]
        .mirror
        .observe_sent(&e, 719);
    d.seat.model.ingest(std::slice::from_ref(&e), 719);
    d.seat.history.last_mut().unwrap().1.push(e);
}

fn second_dash(d: &mut Duel, extended: bool) {
    through(d, 723);
    d.order(point(AbilitySlot::C, 0.));
    let b = batch(&d.seat, 724);
    let rows: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            if m.buff_mutation().is_some_and(|c| c.instance == 4194586)
                || application(m).is_some_and(|g| g.definition == Def::BlockDebuffs.as_raw())
            {
                Some((i, m.known_opcode().unwrap()))
            } else {
                None
            }
        })
        .collect();
    if extended {
        assert_eq!(
            rows,
            [(5, Opcode::CancelBuff), (6, Opcode::ApplyBuffCompact)]
        );
        let end = b[5].buff_mutation().unwrap();
        assert_eq!((end.target, end.change), (OWNER, BuffChange::Cancel));
    } else {
        assert_eq!(rows, [(5, Opcode::ApplyBuffCompact)]);
    }
    assert_eq!(
        assert_grant(
            &b[rows.last().unwrap().0],
            Def::BlockDebuffs,
            OWNER,
            OWNER,
            0.9
        ),
        4194586
    );
}

#[tokio::test]
async fn rose_defense_and_immunity_are_distinct_through_the_first_hit() {
    let mut d = rose();
    through(&mut d, 707);
    assert_eq!(impacts(&d.seat, OWNER, ENEMY), [(705, -171.2069, 5, 0, 0)]);
    for (i, m) in snapshots(&mut d).await.iter().enumerate() {
        for (def, id, wire) in [
            (Def::BlackfeatherUltBonusDefense, 4194581, 7025),
            (Def::BlockDebuffs, 4194586, 7026),
        ] {
            let g = active(m, OWNER, def).unwrap();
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
                    [0x3b33, 0x3933, 0x3866, 0x3866][i],
                    Some([720, 720, 718, 718][i])
                )
            );
        }
    }
}

#[tokio::test]
async fn an_extended_block_is_retired_immediately_before_slot_reuse() {
    let mut d = rose();
    extend_rose(&mut d, 0.7);
    assert_eq!(
        active(&d.seat.model, OWNER, Def::BlockDebuffs)
            .unwrap()
            .expires,
        Some(733)
    );
    second_dash(&mut d, true);
    through(&mut d, 727);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(705, -171.2069, 5, 0, 0), (727, -171.2069, 5, 0, 0)]
    );
}

#[tokio::test]
async fn a_block_ending_on_the_second_dash_is_not_cancelled_again() {
    let mut d = rose();
    extend_rose(&mut d, 0.25);
    assert_eq!(
        active(&d.seat.model, OWNER, Def::BlockDebuffs)
            .unwrap()
            .expires,
        Some(724)
    );
    second_dash(&mut d, false);
}

#[tokio::test]
async fn a_new_dash_after_rejoin_keeps_only_the_replacement_immunity() {
    let mut d = rose();
    through(&mut d, 707);
    d.seat.disconnect();
    d.seat.connect();
    extend_rose(&mut d, 0.7);
    second_dash(&mut d, true);
    for (i, m) in snapshots(&mut d).await.iter().enumerate() {
        for (def, id, wire) in [
            (Def::BlackfeatherUltBonusDefense, 4194581, 7036),
            (Def::BlockDebuffs, 4194586, 7037),
        ] {
            let g = active(m, OWNER, def).unwrap();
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
                    if i < 2 { 0x3b33 } else { 0x3a66 },
                    Some(if i < 2 { 742 } else { 740 })
                )
            );
        }
    }
}

async fn gust_views(d: &mut Duel, hp: f32, live: (u16, u64), restored: (u16, u64)) {
    for (i, m) in snapshots(d).await.iter().enumerate() {
        for (a, id, wire, health) in [(ENEMY, 4194822, 7008, hp), (1503, 4195334, 7009, 754.)] {
            let g = active(m, a, Def::Slow).unwrap();
            assert_eq!(
                (
                    g.prefix.source,
                    g.prefix.instance,
                    g.prefix.duration_bits,
                    g.expires,
                    m.actors[&a].hp.to_bits()
                ),
                (
                    OWNER,
                    if i == 2 { wire } else { id },
                    if i == 0 { live.0 } else { restored.0 },
                    Some(if i == 0 { live.1 } else { restored.1 }),
                    health.to_bits()
                )
            );
        }
    }
}

#[tokio::test]
async fn fold_gust_reduces_both_health_pools_before_the_basic_lands() {
    let mut d = gust_basic();
    through(&mut d, 711);
    gust_contacts(&d);
    gust_views(&mut d, 647.3333, (0x3e00, 740), (0x3dcd, 741)).await;
}

#[tokio::test]
async fn fold_basic_does_not_shorten_the_secondary_slow() {
    let mut d = gust_basic();
    through(&mut d, 713);
    assert_eq!(
        impacts(&d.seat, OWNER, ENEMY),
        [(710, -91.666664, 10, 1, 0), (712, -58.333332, 5, 1, 0)]
    );
    gust_views(&mut d, 589., (0x3e00, 740), (0x3d66, 740)).await;
}

#[tokio::test]
async fn fold_reconnecting_between_gust_and_the_basic_spends_damage_only_once() {
    let mut d = gust_basic();
    through(&mut d, 711);
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    through(&mut d, 713);
    let hits: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(hit)
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.operand.to_bits(), h.word, h.byte, h.flag))
        .collect();
    assert_eq!(hits, [(ENEMY, (-58.333332f32).to_bits(), 5, 1, 0)]);
    // The rejoined seat decoded the remaining 1.45 seconds at tick
    // 711 from binary16. At 713 the new opening carries 1.35 seconds.
    gust_views(&mut d, 589., (0x3dcd, 741), (0x3d66, 740)).await;
}

async fn lockout(d: &mut Duel, hp: f32, deadline: u64) {
    for (i, m) in snapshots(d).await.iter().enumerate() {
        let g = active(m, RISE_VICTIM, Def::RiverCombatLockout).unwrap();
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
                0x4500,
                Some(deadline)
            )
        );
        assert_eq!(m.actors[&RISE_VICTIM].hp.to_bits(), hp.to_bits());
        assert_eq!(m.actors[&1506].hp.to_bits(), 892f32.to_bits());
        assert!(active(m, 1506, Def::RiverCombatLockout).is_none());
    }
}

#[tokio::test]
async fn rise_two_contacts_refresh_one_river_handle_in_every_opening() {
    let mut d = bolts();
    through(&mut d, 707);
    let b = batch(&d.seat, 707);
    river_hit(b, 2, 5308417, -62.4, 5, 0);
    river_hit(b, 5, 5308418, -54.166668, 10, 1);
    lockout(&mut d, 436.43335, 807).await;
}

#[tokio::test]
async fn rise_seek_on_the_second_bolt_keeps_the_first_handle_and_latest_deadline() {
    let mut d = bolts();
    through(&mut d, 724);
    let b = batch(&d.seat, 724);
    river_hit(b, 2, 5308419, -62.4, 5, 0);
    river_hit(b, 4, 5308420, -175., 10, 1);
    lockout(&mut d, 202.18335, 824).await;
}

#[tokio::test]
async fn rise_rejoin_after_the_perk_preserves_the_following_double_hit() {
    let mut d = bolts();
    through(&mut d, 707);
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    through(&mut d, 724);
    let hits: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(hit)
        .filter(|h| h.source == OWNER)
        .map(|h| (h.target, h.operand.to_bits(), h.word, h.byte, h.flag))
        .collect();
    assert_eq!(
        hits,
        [
            (RISE_VICTIM, (-62.4f32).to_bits(), 5, 0, 0),
            (RISE_VICTIM, (-175f32).to_bits(), 10, 1, 0)
        ]
    );
    lockout(&mut d, 202.18335, 824).await;
}
