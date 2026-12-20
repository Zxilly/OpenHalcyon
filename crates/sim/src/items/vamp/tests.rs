use super::*;
use crate::{CombatEvent, EquipmentHeal, HealKind, World};

fn shielded(hero: EntityTemplate, kind: BasicItem, barrier: f32) -> World {
    let mut w = World::new(43, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.shop.enable_all_store_for_test();
    w.entities[0].type_id = hero.as_raw();
    w.entities.set_level(0, 12);
    w.entities.set_gold(0, 10_000);
    w.purchase(1, kind).unwrap();
    w.entities.set_max_hp(0, 2000.);
    w.entities.set_hp(0, 1000.);
    let until = w.tick + 5 * TICK_HZ;
    let status = w.entities.status_mut(1);
    status.barrier = barrier;
    status.barrier_until = until;
    w
}

fn displayed(events: &[Event]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Item(ItemEvent::EquipmentHeal {
                actor: 1,
                kind: EquipmentHeal::Vampirism,
                amount,
            }) => Some(amount.to_bits()),
            _ => None,
        })
        .collect()
}

#[test]
fn shroud_repeats_only_the_matching_post_hit_capacity_without_healing() {
    // 00 #83061..73 (Eve), 04 #98956..64 (Serpent). Drain one
    // component, then strike another hero on the very same step.
    for (kind, school, other, remaining) in [
        (
            BasicItem::EveOfHarvest,
            DamageSchool::Crystal,
            DamageSchool::Weapon,
            348,
        ),
        (
            BasicItem::SerpentMask,
            DamageSchool::Weapon,
            DamageSchool::Crystal,
            60,
        ),
    ] {
        let mut w = shielded(EntityTemplate::Varya, kind, 0.);
        w.entities.set_gold(3, 10_000);
        w.purchase(4, BasicItem::SeraphicShell).unwrap();
        *pool(w.entities.item_runtime_or_insert(0), kind).value = f32::from(remaining) + 100.;
        let mut events = Vec::new();
        let reported = |events: &[Event]| {
            events
                .iter()
                .filter_map(|e| match *e {
                    Event::Item(ItemEvent::EquipmentCapacity {
                        actor: 1,
                        kind: k,
                        count,
                        impact_target,
                    }) if k == kind => Some((count, impact_target)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        w.hurt(1, 0, 1, 100., school, &mut events);
        assert_eq!(reported(&events), [(remaining, Some(2))]);
        let hp = [w.entities.hp(0), w.entities.hp(3)];
        events.clear();
        w.hurt(1, 0, 3, 80., school, &mut events);
        w.hurt(1, 0, 3, 60., other, &mut events);
        assert_eq!(reported(&events), [(remaining, None)]);
        assert_eq!(w.vamp_capacity(1, kind), Some(remaining));
        assert!(displayed(&events).is_empty());
        assert_eq!([w.entities.hp(0), w.entities.hp(3)], hp);
    }
}

#[test]
fn a_final_exposure_after_death_cannot_republish_the_meter() {
    use crate::ImpactEffect;
    let kind = BasicItem::EveOfHarvest;
    let mut w = shielded(EntityTemplate::Varya, kind, 0.);
    w.entities[1].type_id = EntityTemplate::Idris.as_raw();
    w.entities.set_ability_ranks(1, [1, 0, 0]);
    let mut events = Vec::new();
    let hp = w.entities.hp(1);
    w.hurt(1, 0, 1, hp + 10., DamageSchool::Crystal, &mut events);
    assert!(w.fell_this_step(1, &events));
    let before = events.len();
    w.finish_exposure(
        1,
        0,
        1,
        (
            DamageSchool::Crystal,
            ImpactEffect::LyraSigilPulse { field: 7 },
        ),
        &mut events,
    );
    assert!(events[before..].iter().any(|e| matches!(
        e,
        Event::HeroAbility(crate::HeroAbilityEvent::IdrisContactLockout { target: 2 })
    )));
    assert!(!events[before..].iter().any(|e| matches!(
        e,
        Event::Item(ItemEvent::EquipmentCapacity { .. } | ItemEvent::EquipmentHeal { .. })
    )));
}

#[test]
fn alpha_with_one_hp_caps_only_the_base_rate_under_a_barrier() {
    use crate::{AbilitySlot, CastTarget, Command, HeroAbilityEvent};
    // 00 #88200..88399. Alpha's HP is explicitly set before the barrier.
    let kind = BasicItem::EveOfHarvest;
    let mut w = shielded(EntityTemplate::Varya, kind, 0.);
    w.select_hero(1, "Alpha", halcyon_data::GameData::builtin())
        .unwrap();
    w.tick = 30 * TICK_HZ;
    w.set_external_bot_driver(true);
    w.enable_builtin_hero_kits();
    w.entities.set_level(1, 12);
    w.entities.set_ability_ranks(1, [1, 1, 3]);
    assert!(w.entities.hp(1) > 1.);
    w.command(
        2,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        },
    )
    .unwrap();
    let opening = w.step();
    assert_eq!(
        opening
            .iter()
            .filter(|event| matches!(
                event,
                Event::HeroAbility(HeroAbilityEvent::AlphaTerminationStarted {
                    source: 2,
                    hp: 1.,
                    ..
                })
            ))
            .count(),
        1,
        "{opening:?}"
    );
    assert_eq!(w.entities.hp(1), 1.);
    assert_eq!(w.entities.shield_state(1).barrier, 1000.);
    *pool(w.entities.item_runtime_or_insert(0), kind).value = 6.;
    let mut events = Vec::new();
    w.basic_hit(
        1,
        0,
        1,
        f32::from_bits(0x4263_6a0a),
        DamageSchool::Crystal,
        &mut events,
    );
    assert_eq!(w.vamp_capacity(1, kind), Some(0));
    assert_eq!(displayed(&events), [0x3fd3_3333]);
    w.tick += 1;
    for raw in [0x42a0_f6d0, 0x422a_f6c1] {
        w.hurt(
            1,
            0,
            1,
            f32::from_bits(raw),
            DamageSchool::Crystal,
            &mut events,
        );
    }
    w.basic_hit(
        1,
        0,
        1,
        f32::from_bits(0x3ef3_cf3d),
        DamageSchool::Weapon,
        &mut events,
    );
    assert_eq!(
        displayed(&events),
        [0x3fd3_3333, 0x3e19_999a, 0x3e19_999a, 0x3d92_4925]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                Event::Item(ItemEvent::EquipmentCapacity {
                    actor: 1,
                    count: 0,
                    ..
                })
            ))
            .count(),
        3
    );
    assert_eq!(w.entities.hp(1), 1.);
    assert!(w.entities.shield_state(1).barrier > 0.);
    assert!(w.alpha_detonation_deadline(2).is_some());
}

#[test]
fn idris_and_rona_spend_only_the_matching_meter_through_a_full_barrier() {
    // 00 #71572..71653. All three components share an opening count.
    let eve = BasicItem::EveOfHarvest;
    let mut w = shielded(EntityTemplate::Idris, eve, f32::from_bits(0x4527_e83e));
    *pool(w.entities.item_runtime_or_insert(0), eve).value = 733.;
    let mut events = Vec::new();
    let hp = w.entities.hp(1);
    for (school, raw, after) in [
        (DamageSchool::Crystal, 0x421f_08e6, 694),
        (DamageSchool::Weapon, 0x3ef8_a5c2, 694),
        (DamageSchool::Crystal, 0x4315_3a45, 584),
    ] {
        w.hurt(1, 0, 1, f32::from_bits(raw), school, &mut events);
        assert_eq!(w.vamp_capacity(1, eve), Some(after));
    }
    assert_eq!(w.entities.hp(1), hp);
    assert_eq!(displayed(&events), [0x417e_74a4, 0x3d95_3042, 0x426e_c3a2]);

    // 04 #93522..93599. Weapon drains Serpent, crystal pays base only.
    let serpent = BasicItem::SerpentMask;
    let mut w = shielded(EntityTemplate::Rona, serpent, 777.5);
    *pool(w.entities.item_runtime_or_insert(0), serpent).value = 98.;
    let hp = w.entities.hp(1);
    events.clear();
    w.basic_hit(
        1,
        0,
        1,
        f32::from_bits(0x4385_ed5f),
        DamageSchool::Weapon,
        &mut events,
    );
    assert_eq!(w.vamp_capacity(1, serpent), Some(0));
    w.hurt(
        1,
        0,
        1,
        f32::from_bits(0x41df_ff8b),
        DamageSchool::Crystal,
        &mut events,
    );
    assert_eq!(w.entities.hp(1), hp);
    assert_eq!(displayed(&events), [0x4281_5b39, 0x4086_6621]);
}

#[test]
fn flask_absorbs_caines_first_hit_and_part_of_the_second_without_discounting_vamp() {
    // 07 #52586..52776.
    let mut w = shielded(EntityTemplate::Caine, BasicItem::BarbedNeedle, 0.);
    let until = w.tick + 5 * TICK_HZ;
    let status = w.entities.status_mut(1);
    status.flask_until = until;
    status.flask_barrier = 360.;
    let hp = w.entities.hp(1);
    let mut events = vec![];
    let first = f32::from_bits(0x435d_96e0);
    let second = f32::from_bits(0x4376_a3ae);
    w.basic_hit(1, 0, 1, first, DamageSchool::Weapon, &mut events);
    assert_eq!(w.entities.hp(1), hp);
    assert_eq!(w.entities.status(1).flask_barrier, 360. - first);
    w.tick += 1;
    w.basic_hit(1, 0, 1, second, DamageSchool::Weapon, &mut events);
    assert_eq!(w.entities.hp(1), hp - (second - (360. - first)));
    assert_eq!(w.entities.status(1).flask_barrier, 0.);
    assert_eq!(displayed(&events), [0x41b1_4580, 0x41c5_4fbf]);
}

#[test]
fn shielded_bloodsong_hit_leech_uses_the_previous_three_stacks() {
    use crate::HeroAbilityEvent;
    // 02 #28045, #28244, #28343 and #28434. One incoming and three
    // outgoing basics. The fourth grants 411 while the Flask is active.
    let mut w = shielded(EntityTemplate::Glaive, BasicItem::BarbedNeedle, 0.);
    w.entities.set_ability_ranks(0, [1, 1, 1]);
    let mut events = vec![];
    w.basic_hit(1, 0, 1, 145.25, DamageSchool::Weapon, &mut events);
    w.basic_hit(2, 1, 0, 170.07083, DamageSchool::Weapon, &mut events);
    let raw = f32::from_bits(0x436f_a999);
    w.basic_hit(1, 0, 1, raw, DamageSchool::Weapon, &mut events);
    assert_eq!(displayed(&events).last(), Some(&0x41ed_bec5));
    let hp = w.entities.hp(1);
    let until = w.tick + 5 * TICK_HZ;
    let status = w.entities.status_mut(1);
    status.flask_until = until;
    status.flask_barrier = 325.;
    events.clear();
    w.basic_hit(1, 0, 1, raw, DamageSchool::Weapon, &mut events);
    assert_eq!(w.entities.hp(1), hp);
    assert_eq!(w.entities.status(1).flask_barrier, 325. - raw);
    assert_eq!(displayed(&events), [0x4202_605c]);
    let stack = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::HeroAbility(HeroAbilityEvent::BloodsongStack {
                    source: 1,
                    stacks: 4,
                    ..
                })
            )
        })
        .unwrap();
    assert!(matches!(
        events[stack + 1],
        Event::Item(ItemEvent::EquipmentHeal {
            actor: 1,
            kind: EquipmentHeal::Vampirism,
            ..
        })
    ));
}

#[test]
fn full_health_last_hit_displays_both_equipment_heals_without_ledger_credit() {
    let mut w = World::new(29, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.shop.enable_all_store_for_test();
    w.entities.set_gold(0, 10_000);
    w.purchase(1, BasicItem::BarbedNeedle).unwrap();
    w.entities[0].stats.range = 2.;
    let max = w.entities.max_hp(0);
    w.entities.set_hp(0, max);
    w.entities[1].kind = Kind::Minion;
    // ARAL 02 #4442–44. The remaining HP is inferred from the 10% heal.
    let remaining = 42.744446;
    w.entities.set_hp(1, remaining);
    let mut events = Vec::new();
    w.basic_hit(1, 0, 1, 165.5, DamageSchool::Weapon, &mut events);
    let changes = events
        .iter()
        .filter_map(|event| match *event {
            Event::Item(ItemEvent::EquipmentHeal {
                actor: 1,
                kind,
                amount,
            }) => Some((Some(kind), amount)),
            Event::Combat(CombatEvent::Damage {
                source: 1, amount, ..
            }) => Some((None, -amount)),
            Event::Combat(CombatEvent::Heal { target: 1, .. }) => {
                panic!("unexpected ledger credit {event:?}")
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        changes,
        [
            (Some(EquipmentHeal::LastHit), 30.),
            (None, -remaining),
            (Some(EquipmentHeal::Vampirism), f32::from_bits(0x4088_c840)),
        ]
    );
    assert_eq!(w.entities.hp(0), max);
}

#[test]
fn same_update_reuses_both_meter_and_deficit_without_duplicating_ledger_credit() {
    let mut w = World::new(18, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.shop.enable_all_store_for_test();
    w.entities.set_gold(0, 10_000);
    w.entities[0].type_id = EntityTemplate::Varya.as_raw();
    w.entities.set_level(0, 10);
    let kind = BasicItem::EveOfHarvest;
    w.purchase(1, kind).unwrap();
    *pool(w.entities.item_runtime_or_insert(0), kind).value = 202.;
    w.entities.set_max_hp(0, 1857.);
    w.entities.set_hp(0, 1857. - 13.224731);
    // 00 #76627..34. The two hits share one opening balance of 202.
    let mut events = vec![];
    for (loss, after, display) in [
        (0x422c_fe52, 159, 0x418a_650e),
        (0x4260_e438, 150, 0x41ad_43ea),
    ] {
        w.hurt(
            1,
            0,
            1,
            f32::from_bits(loss),
            DamageSchool::Crystal,
            &mut events,
        );
        assert_eq!(w.vamp_capacity(1, kind), Some(after));
        let nominal = events.iter().rev().find_map(|event| match *event {
            Event::Item(ItemEvent::EquipmentHeal {
                actor: 1,
                kind: EquipmentHeal::Vampirism,
                amount,
            }) => Some(amount.to_bits()),
            _ => None,
        });
        assert_eq!(nominal, Some(display));
        assert_eq!(w.entities.hp(0), 1857.);
    }
    w.tick += 1;
    w.hurt(1, 0, 1, 100., DamageSchool::Crystal, &mut events);
    assert_eq!(w.vamp_capacity(1, kind), Some(150));
    let Some(Event::Item(ItemEvent::EquipmentHeal {
        actor: 1,
        kind: EquipmentHeal::Vampirism,
        amount,
    })) = events.last()
    else {
        panic!("missing base vamp on the next update {events:?}");
    };
    assert!((*amount - 15.).abs() < 1e-5);
    let actual = events
        .iter()
        .filter_map(|event| match *event {
            Event::Combat(CombatEvent::Heal {
                target: 1,
                kind: HealKind::Equipment(EquipmentHeal::Vampirism),
                amount,
                ..
            }) => Some(amount),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, [13.224731]);
}

#[test]
fn extra_heal_uses_the_opening_deficit_and_the_ledger_caps_the_combined_heal() {
    // ARAL 02. The game-layer vamp_cap.tsv test reconstructs both actors'
    // HP from preceding impacts and resource writes. The adjacent original
    // 0443 and 041E supply the independent expected counts and float bits.
    for (target_hp, missing, before, after, display) in [
        (1287.5869, 3.5107422, 599u16, 585, 0x41e8_2bc3),
        (133.83624, 8.959961, 91, 56, 0x41e8_487f),
        (
            1287.5869,
            0.,
            599,
            599,
            (f32::from_bits(0x432a_1222) * 0.15).to_bits(),
        ),
    ] {
        // The equipment has opposite damage schools and identical rates.
        for kind in ITEMS {
            let mut w = World::new(29, 6);
            w.use_six_human_roster().unwrap();
            w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            w.use_aral_lane().unwrap();
            w.shop.enable_all_store_for_test();
            w.entities.set_gold(1, 10_000);
            w.entities[1].type_id = EntityTemplate::Lance.as_raw();
            w.entities[0].type_id = EntityTemplate::Amael.as_raw();
            w.entities.set_level(1, 8);
            w.purchase(2, kind).unwrap();
            *pool(w.entities.item_runtime_or_insert(1), kind).value = f32::from(before);
            w.entities.set_max_hp(1, 1966.48);
            w.entities.set_hp(1, 1966.48 - missing);
            w.entities.set_max_hp(0, 1942.);
            w.entities.set_hp(0, target_hp);
            let mut events = Vec::new();
            let raw = f32::from_bits(0x432a_1222);
            if kind == BasicItem::SerpentMask {
                w.basic_hit(2, 1, 0, raw, DamageSchool::Weapon, &mut events);
            } else {
                w.hurt(2, 1, 0, raw, DamageSchool::Crystal, &mut events);
            }
            let meter = events
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        Event::Item(ItemEvent::EquipmentCapacity {
                            actor: 2, kind: k, count, ..
                        }) if *k == kind && *count == after
                    )
                })
                .expect("absolute update");
            assert_eq!(w.vamp_capacity(2, kind), Some(after));
            let Some(Event::Item(ItemEvent::EquipmentHeal {
                actor: 2,
                kind: EquipmentHeal::Vampirism,
                amount,
            })) = events.get(meter + 1)
            else {
                panic!("missing vamp after the meter update {events:?}");
            };
            assert_eq!(amount.to_bits(), display);
            let restored = events
                .iter()
                .filter_map(|e| match *e {
                    Event::Combat(CombatEvent::Heal {
                        target: 2,
                        amount,
                        kind: HealKind::Equipment(EquipmentHeal::Vampirism),
                        ..
                    }) => Some(amount),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(restored, (missing > 0.).then_some(missing).as_slice());
            assert_eq!(w.entities.hp(1), w.entities.max_hp(1));
        }
    }
}
