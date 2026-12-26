//! Multi-rule fixtures exercise the full synchronous path, with a single
//! event buffer shared by neighboring components, child hits and rewards.
use crate::{
    ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS, BasicItem, CombatEvent, CombatFeedback, DamageSchool,
    DefensiveItem, Event, FeedbackEffect, ImpactEffect, ItemEvent, ItemSlow, LifecycleEvent,
    ProgressionEvent, RewardSource, TICK_HZ, World,
};

fn shop() -> World {
    let mut w = World::new(42, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.shop.enable_all_store_for_test();
    w.entities.set_gold(0, 50_000);
    w.entities.set_gold(1, 50_000);
    w.tick = 50 * TICK_HZ;
    w
}

#[test]
fn aral_turret_contacts_ramp_through_a_full_barrier() {
    let mut w = shop();
    let tower = ARAL_FIRST_STATIC_ACTOR + 7;
    let hp = w.entities.hp(1);
    w.entities.set_position(1, crate::Position { x: 0., y: 0. });
    let until = w.tick + 10 * TICK_HZ;
    let shield = w.entities.status_mut(1);
    shield.barrier = 1000.;
    shield.barrier_until = until;
    for remaining in [900., 737.5, 512.5] {
        let mut events = Vec::new();
        w.hurt_basic(tower, 0, 1, 100., DamageSchool::Weapon, &mut events);
        assert_eq!(w.entities.hp(1), hp);
        assert_eq!(w.entities.status(1).barrier, remaining);
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::AralTurret {
                change: crate::TurretEffect::Amplify { .. },
                ..
            })
        )));
        w.tick += TICK_HZ;
    }
}

#[test]
fn rise_overload_pays_bonus_weapon_before_clipping_to_missing_health() {
    use crate::heroes::engine::{MarkInstance, marks};
    let data = halcyon_data::GameData::builtin();
    let mut w = World::from_data(2, 10, data).unwrap();
    w.use_sovereigns_rise_5v5(Some(data)).unwrap();
    w.select_hero(0, "Alpha", data).unwrap();
    w.entities.set_ability_ranks(0, [1, 1, 0]);
    let src = w.entities[0].id;
    let until = w.tick + 8 * TICK_HZ;
    w.entities.hero_kit_or_insert(0).marks.insert(
        marks::CORE_OVERLOAD,
        MarkInstance {
            stacks: 1,
            until,
            source_id: src,
        },
    );
    let full = 7. + 0.03 * w.hero_stat_layers(0).wp;
    let max = w.entities.max_hp(0);
    for (missing, input, restored) in [
        (20., full, 7.),
        (20., full * 0.25, 1.75),
        (4., full, 4.),
        (20., 5., 5.),
    ] {
        w.entities.set_hp(0, max - missing);
        let mut events = Vec::new();
        w.heal(src, 0, input, &mut events);
        assert_eq!(w.entities.hp(0), max - missing + restored);
        assert!(
            matches!(events.as_slice(), [Event::Combat(CombatEvent::Heal { amount, .. })] if *amount == restored)
        );
    }
}

#[test]
fn spiked_brew_credits_the_allied_turret_but_excludes_self_damage() {
    // ARAL 04 #25686 is the exact difference between 1500's tower
    // column and enemy-only 041E. #38451 does not enter its hero column.
    let mut w = shop();
    let tower = w.index(ARAL_FIRST_STATIC_ACTOR + 7).unwrap();
    assert_eq!(w.entities[tower].team, 0);
    let hit = (DamageSchool::Crystal, ImpactEffect::SpikedBrewSplash);
    let mut events = Vec::new();
    let hp = w.entities.hp(0);
    w.hurt_with_effect(1, 0, tower, 272.5, hit, &mut events);
    w.hurt_with_effect(1, 0, 0, 272.5, hit, &mut events);
    assert_eq!(w.entities.hp(0), hp - 272.5);
    let score = w.player_score(1).unwrap();
    assert_eq!(score.damage_to_structures, 272.5);
    assert_eq!(score.damage_to_heroes, 0.);
    assert_eq!(score.crystal_damage_to_heroes, 0.);
    assert_eq!(w.structure_damage().towers.others, 272.5);
    for side in w.team_scores() {
        assert_eq!(side.structure_damage.towers.others, 0.);
    }
}

fn protection(events: &[Event], tower: u32) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Combat(CombatEvent::Feedback {
                actor,
                feedback:
                    CombatFeedback::Timed {
                        effect: FeedbackEffect::StructureProtection,
                        show_text,
                        ..
                    },
            }) if actor == tower => Some(show_text),
            _ => None,
        })
        .collect()
}

#[test]
fn protected_tower_grants_spellfire_then_rejects_all_six_ticks() {
    // ARAL 04 #76936..39 and #77023..77615. Each rejection grants 206
    // and only the first rejection in a short window also emits 0440.
    let mut w = shop();
    w.purchase(1, BasicItem::Spellfire).unwrap();
    w.purchase(1, BasicItem::Clockwork).unwrap();
    let tower = ARAL_FIRST_STATIC_ACTOR + u32::from(ARAL_SIDE_SLOTS) + 5;
    let index = w.index(tower).unwrap();
    let hp = w.entities.hp(index);
    let mut events = Vec::new();
    w.hurt_with_effect(
        1,
        0,
        index,
        563.5,
        (DamageSchool::Crystal, ImpactEffect::RingoHellfireImpact),
        &mut events,
    );
    assert!(
        matches!(
            events.as_slice(),
            [
                Event::Item(ItemEvent::MortalWoundApplied {
                    buff,
                    spellfire: Some(fire),
                    penalized: false,
                }),
                Event::Combat(CombatEvent::Feedback { .. }),
            ] if buff.source == 1 && buff.target == tower && buff.instance == fire + 1
        ),
        "{events:?}"
    );
    assert_eq!(protection(&events, tower), [true]);
    for n in 1..=6 {
        w.tick += TICK_HZ / 2;
        events.clear();
        crate::items::passives::advance_passives(&mut w, &mut events);
        assert_eq!(protection(&events, tower), [true], "pulse {n}");
        if n == 6 {
            w.hurt_with_effect(
                1,
                0,
                index,
                50.,
                (DamageSchool::Crystal, ImpactEffect::RingoHellfireBurn),
                &mut events,
            );
            assert_eq!(protection(&events, tower), [true, false]);
        }
        assert!(!events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::Damage { .. })
                | Event::Item(ItemEvent::MortalWoundApplied { .. })
        )));
        assert_eq!(w.entities.hp(index), hp);
    }
    assert!(
        w.entities
            .item_runtime(index)
            .unwrap()
            .spellfire_burn
            .is_none()
    );
    assert_eq!(w.aral_clockwork(1), None);
    assert_eq!(w.player_score(1).unwrap().damage_to_structures, 0.);
}

#[test]
fn nested_projectiles_restore_attribution_and_only_the_reserved_shot_spends_foot() {
    let mut w = shop();
    w.purchase(1, BasicItem::MinionsFoot).unwrap();
    let first = w.next_hero_projectile();
    let second = w.next_hero_projectile();
    let rt = w.entities.item_runtime_or_insert(0);
    rt.minions_foot_pending = Some((2, Some(first)));
    rt.minions_foot_ready = false;
    let mut events = Vec::new();
    let critical = (DamageSchool::Weapon, true);
    w.resolve_projectile(first, &mut events, |w, events| {
        w.resolve_projectile(second, events, |w, events| {
            w.hurt_basic_with_critical(1, 0, 1, 10., critical, events);
        });
        w.finish_basic_reservation(1, 2, Some(second));
        assert!(w.minions_foot_active(1));
        w.hurt_basic_with_critical(1, 0, 1, 20., critical, events);
        assert!(!w.minions_foot_active(1));
    });
    w.finish_basic_reservation(1, 2, Some(first));
    w.hurt_basic_with_critical(1, 0, 1, 30., critical, &mut events);
    assert!(!w.minions_foot_active(1));
    assert!(
        matches!(
            events.as_slice(),
            [
                ..,
                Event::Combat(CombatEvent::Damage {
                    amount: 10.,
                    projectile: Some(b),
                    ..
                }),
                Event::Item(ItemEvent::MinionsFootConsumed { actor: 1 }),
                Event::Combat(CombatEvent::Damage {
                    amount: 20.,
                    projectile: Some(a),
                    ..
                }),
                Event::Combat(CombatEvent::Damage {
                    amount: 30.,
                    projectile: None,
                    ..
                }),
            ] if *b == second && *a == first
        ),
        "{events:?}"
    );
}

#[test]
fn cancelled_melee_and_lost_projectiles_rearm_only_their_own_reservation() {
    use crate::combat::SpellEffect;
    use crate::combat::persistent_spells::TimedSpell;
    let mut w = shop();
    w.purchase(1, BasicItem::MinionsFoot).unwrap();
    let mut events = Vec::new();
    for projectile in [None, Some(w.next_hero_projectile())] {
        let rt = w.entities.item_runtime_or_insert(0);
        rt.minions_foot_ready = false;
        rt.minions_foot_pending = Some((2, projectile));
        let base = SpellEffect::impact(w.tick, 1, 0, 2, 40., DamageSchool::Weapon)
            .with_attack_damage(true, None);
        let mut effect = if let Some(id) = projectile {
            w.entities.set_hp(1, 0.);
            base.launched(id, 2)
        } else {
            let until = w.tick + 1;
            w.entities.status_mut(0).stun.set_unattributed(until);
            base.melee_swing(true, 0.)
        };
        assert!(!effect.advance(bevy_ecs::entity::Entity::PLACEHOLDER, &mut w, &mut events));
        let rt = w.entities.item_runtime(0).unwrap();
        assert!(rt.minions_foot_ready);
        assert_eq!(rt.minions_foot_pending, None);
    }
    assert!(matches!(
        events.as_slice(),
        [
            Event::Combat(CombatEvent::AttackSwingCancelled {
                source: 1,
                target: 2
            }),
            Event::Combat(CombatEvent::ProjectileEnded {
                source: 1,
                reason: crate::ProjectileEnd::TargetLost,
                ..
            }),
        ]
    ));
}

#[test]
fn rise_weapon_vamp_uses_net_loss_after_julias_gift_and_warmail() {
    let data = halcyon_data::GameData::builtin();
    for retaliation in [false, true] {
        let mut w = World::from_data(28, 10, data).unwrap();
        let team = w.entities[0].team;
        let target = (1..10).find(|&i| w.entities[i].team != team).unwrap();
        w.select_hero(0, "Baron", data).unwrap();
        w.select_hero(target, "Ardan", data).unwrap();
        w.use_sovereigns_rise_5v5(Some(data)).unwrap();
        w.enable_builtin_hero_kits();
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 50_000);
        w.entities.set_gold(target, 50_000);
        let victim = w.entities[target].id;
        w.purchase(1, BasicItem::BookOfEulogies).unwrap();
        if retaliation {
            w.purchase(victim, BasicItem::Warmail).unwrap();
        }
        w.tick = 50 * TICK_HZ;
        w.entities.set_max_hp(0, 1500.);
        w.entities.set_hp(0, 1000.);
        w.entities.set_max_hp(target, 2000.);
        w.entities.set_hp(target, 1200.);
        let mut events = Vec::new();
        w.basic_hit(1, team, target, 300., DamageSchool::Weapon, &mut events);
        let healed = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::Heal { target, amount, .. }) if target == victim => {
                    Some(amount)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(healed.len(), 1 + usize::from(retaliation), "{events:?}");
        assert!(healed.iter().all(|value| *value > 0.));
        let net = 1200. - w.entities.hp(target);
        assert!((net - (300. - healed.iter().sum::<f32>())).abs() < 0.001);
        assert!(
            events.iter().any(|e| matches!(
                e,
                Event::Combat(CombatEvent::Heal {
                    target: 1,
                    amount,
                    kind: crate::HealKind::Lifesteal,
                    ..
                }) if (*amount - net * 0.05).abs() < 0.001
            )),
            "{events:?}"
        );
    }
}

#[test]
fn aral_weapon_vamp_uses_the_receipt_before_julias_gift_and_warmail_never_retaliates() {
    // Rise pays net HP change. ARAL 04 #69946..51 pays each component.
    let mut w = shop();
    w.enable_builtin_hero_kits();
    w.entities[0].type_id = halcyon_data::EntityTemplate::Baron.as_raw();
    w.entities[1].type_id = halcyon_data::EntityTemplate::Ardan.as_raw();
    w.purchase(1, BasicItem::BookOfEulogies).unwrap();
    w.purchase(2, BasicItem::Warmail).unwrap();
    w.entities.set_max_hp(0, 1500.);
    w.entities.set_hp(0, 1000.);
    w.entities.set_max_hp(1, 2000.);
    w.entities.set_hp(1, 1200.);
    let mut events = Vec::new();
    w.basic_hit(1, 0, 1, 300., DamageSchool::Weapon, &mut events);
    assert!(w.entities.hp(1) > 900.);
    assert_eq!(w.entities.hp(0), 1015.);
    let trace = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::HeroAbility(crate::HeroAbilityEvent::JuliasGift { .. })
                    | Event::Combat(CombatEvent::Damage { .. } | CombatEvent::Heal { .. })
            )
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(
            trace.as_slice(),
            [
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    amount: 300.,
                    ..
                }),
                Event::HeroAbility(crate::HeroAbilityEvent::JuliasGift {
                    source: 2,
                    attacker: 1,
                    ..
                }),
                Event::Combat(CombatEvent::Heal {
                    source: 2,
                    target: 2,
                    kind: crate::HealKind::JuliasGift { attacker: 1 },
                    ..
                }),
                Event::Combat(CombatEvent::Heal {
                    target: 1,
                    amount: 15.,
                    kind: crate::HealKind::Equipment(crate::EquipmentHeal::Vampirism),
                    ..
                }),
            ]
        ),
        "{trace:?}"
    );
}

#[test]
fn aral_warmail_grants_both_defenses_without_reflecting_either_school() {
    use halcyon_data::EntityTemplate;
    for (owner, attacker, hits) in [
        // 00 #4523..25 and #10597..10600.
        (
            EntityTemplate::Lyra,
            EntityTemplate::Alpha,
            [71.4629, 125.3557],
        ),
        // 08 #11409..11 and #15363..64.
        (
            EntityTemplate::Skye,
            EntityTemplate::Gwen,
            [77.951775, 82.960526],
        ),
    ] {
        let mut w = shop();
        w.entities[0].type_id = attacker.as_raw();
        w.entities[1].type_id = owner.as_raw();
        let armor = w.entities[1].stats.armor;
        let shield = w.entities[1].stats.shield;
        w.purchase(2, BasicItem::Warmail).unwrap();
        assert_eq!(w.entities[1].stats.armor, armor + 30.);
        assert_eq!(w.entities[1].stats.shield, shield + 30.);
        w.entities.set_hp(1, 500.);
        let hp = w.entities.hp(0);
        let mut events = Vec::new();
        w.hurt(1, 0, 1, hits[0], DamageSchool::Weapon, &mut events);
        w.hurt(1, 0, 1, hits[1], DamageSchool::Crystal, &mut events);
        assert_eq!(w.entities.hp(0), hp);
        assert_eq!(w.entities.hp(1), 500. - hits[0] - hits[1]);
        assert!(
            w.entities
                .item_runtime(1)
                .is_none_or(|rt| rt.warmail_ready == 0)
        );
        assert!(!events.iter().any(|event| matches!(
            event,
            Event::Combat(
                CombatEvent::Damage { source: 2, .. } | CombatEvent::Heal { target: 2, .. }
            )
        )));
    }
}

#[test]
fn shield_only_contact_scores_grants_and_leeches_without_defender_hp_triggers() {
    let mut w = shop();
    w.purchase(1, BasicItem::Spellfire).unwrap();
    w.purchase(1, BasicItem::EveOfHarvest).unwrap();
    w.purchase(2, BasicItem::Pulseweave).unwrap();
    w.entities.set_hp(0, 100.);
    let opening = w.entities.hp(1);
    let until = w.tick + TICK_HZ;
    let status = w.entities.status_mut(1);
    status.barrier = 300.;
    status.barrier_until = until;
    let capacity = w.vamp_capacity(1, BasicItem::EveOfHarvest).unwrap();
    let mut events = Vec::new();
    w.hurt(1, 0, 1, 100., DamageSchool::Crystal, &mut events);
    assert_eq!(w.entities.hp(0), 140.);
    assert_eq!(w.entities.hp(1), opening);
    assert_eq!(w.entities.status(1).barrier, 200.);
    assert_eq!(w.player_score(1).unwrap().damage_to_heroes, 100.);
    assert_eq!(
        w.vamp_capacity(1, BasicItem::EveOfHarvest),
        Some(capacity - 100)
    );
    assert_eq!(w.aral_defenses(2).count(), 0);
    assert!(
        matches!(
            events.as_slice(),
            [
                ..,
                Event::Item(ItemEvent::MortalWoundApplied {
                    spellfire: Some(_),
                    ..
                }),
                Event::Combat(CombatEvent::Damage {
                    target: 2,
                    amount: 0.,
                    presentation: Some(p),
                    ..
                }),
                Event::Item(ItemEvent::EquipmentCapacity {
                    actor: 1,
                    kind: BasicItem::EveOfHarvest,
                    count,
                    impact_target: Some(2),
                }),
                Event::Item(ItemEvent::EquipmentHeal {
                    actor: 1,
                    kind: crate::EquipmentHeal::Vampirism,
                    amount: 40.,
                }),
                Event::Combat(CombatEvent::Heal {
                    target: 1,
                    kind: crate::HealKind::Equipment(crate::EquipmentHeal::Vampirism),
                    amount: 40.,
                    ..
                }),
            ] if p.absorbed == 100. && *count == capacity - 100
        ),
        "{events:?}"
    );
}

#[test]
fn replacement_starts_a_fresh_spellfire_clock_and_death_clears_it() {
    let mut w = shop();
    w.entities.set_gold(2, 50_000);
    for actor in [1, 3] {
        w.purchase(actor, BasicItem::Spellfire).unwrap();
    }
    let mut events = Vec::new();
    let start = w.tick;
    w.hurt(1, 0, 1, 10., DamageSchool::Crystal, &mut events);
    w.tick += TICK_HZ / 4;
    w.hurt(3, 0, 1, 10., DamageSchool::Crystal, &mut events);
    let active = w.entities.item_runtime(1).unwrap().spellfire_burn.unwrap();
    assert_eq!(active.source, 3);
    assert_eq!(
        active.cadence.next_due(crate::periodic::Tail::Prorate),
        Some(start + 3 * TICK_HZ / 4)
    );
    events.clear();
    w.tick = start + TICK_HZ / 2;
    crate::items::passives::advance_passives(&mut w, &mut events);
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::Damage {
            effect: ImpactEffect::SpellfireBurn,
            ..
        })
    )));
    w.tick = start + 3 * TICK_HZ / 4;
    crate::items::passives::advance_passives(&mut w, &mut events);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::Damage {
            source: 3,
            target: 2,
            effect: ImpactEffect::SpellfireBurn,
            ..
        })
    )));
    w.hurt(1, 0, 1, 50_000., DamageSchool::True, &mut events);
    assert!(w.entities.item_runtime(1).unwrap().spellfire_burn.is_none());
    assert!(!w.aral_mortal_wounds().any(|b| b.target == 2));
    w.tick = w.entities.respawn_tick(1) - 1;
    let events = w.step();
    assert!(w.entities.hp(1) > 0.);
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::Damage {
            target: 2,
            effect: ImpactEffect::SpellfireBurn,
            ..
        })
    )));
}

#[test]
fn lethal_child_can_start_a_reboot_without_spending_a_bounty() {
    let mut w = shop();
    w.entities[1].type_id = halcyon_data::EntityTemplate::Alpha.as_raw();
    w.purchase(1, BasicItem::Stormcrown).unwrap();
    w.entities.set_hp(1, 11.);
    let mut events = Vec::new();
    w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
    assert!(w.entities.is_rebooting(1));
    assert_eq!(w.team_scores()[0].hero_kills, 0);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::HeroAbility(crate::HeroAbilityEvent::RebootStarted { actor: 2, .. })
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Lifecycle(LifecycleEvent::Death { .. })
            | Event::Progression(ProgressionEvent::GoldAward {
                reward: RewardSource::HeroKill { .. },
                ..
            })
    )));
    for _ in 0..2 {
        w.hurt(1, 0, 1, 50_000., DamageSchool::True, &mut events);
    }
    assert_eq!(w.team_scores()[0].hero_kills, 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id: 2, .. })))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                Event::Progression(ProgressionEvent::GoldAward {
                    reward: RewardSource::HeroKill { victim: 2, .. },
                    ..
                })
            ))
            .count(),
        1
    );
}

#[test]
fn stormcrown_child_alone_settles_a_lethal_follow_up() {
    let mut w = shop();
    w.purchase(1, BasicItem::Stormcrown).unwrap();
    w.entities.set_hp(1, 11.);
    let mut events = Vec::new();
    w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut events);
    let trace = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage { target: 2, .. })
                    | Event::Lifecycle(LifecycleEvent::Death { id: 2, .. })
                    | Event::Progression(ProgressionEvent::GoldAward {
                        reward: RewardSource::HeroKill { victim: 2, .. },
                        ..
                    })
            )
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(
            trace.as_slice(),
            [
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    amount: 10.,
                    hp: 1.,
                    ..
                }),
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    amount: 1.,
                    hp: 0.,
                    effect: ImpactEffect::StormguardHit,
                    ..
                }),
                Event::Lifecycle(LifecycleEvent::Death { killer: 1, .. }),
                Event::Progression(ProgressionEvent::GoldAward { id: 1, .. }),
            ]
        ),
        "{trace:?}"
    );
    assert_eq!(w.team_scores()[0].hero_kills, 1);
}

#[test]
fn a_cooling_upgrade_still_excludes_its_ready_component_in_both_slot_orders() {
    for reversed in [true, false] {
        let mut w = World::new(323, 6);
        w.use_six_human_roster().unwrap();
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 50_000);
        w.purchase(1, BasicItem::RooksDecree).unwrap();
        w.purchase(1, BasicItem::ProtectorContract).unwrap();
        w.purchase(1, BasicItem::Shiversteel).unwrap();
        w.purchase(1, BasicItem::DragonbloodContract).unwrap();
        if reversed {
            w.entities[0].inventory.reverse();
        }
        w.tick = 5 * TICK_HZ;
        let now = w.tick;
        let rt = w.entities.item_runtime_or_insert(0);
        rt.contract_armed_until = now + 2 * TICK_HZ;
        rt.rooks_ready = now + TICK_HZ;
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut Vec::new());
        let rt = w.entities.item_runtime(0).unwrap();
        assert_eq!(rt.protector_ready, 0);
        assert_eq!(rt.dragonblood_ready, 0);
        assert_eq!(rt.contract_armed_until, now + 2 * TICK_HZ);
        assert!(w.entities.status(1).generic_slow_until() > now);
        w.tick = now + TICK_HZ;
        w.basic_hit(1, 0, 1, 10., DamageSchool::Weapon, &mut Vec::new());
        let rt = w.entities.item_runtime(0).unwrap();
        assert!(rt.rooks_ready > w.tick);
        assert_eq!(rt.protector_ready, 0);
        assert_eq!(rt.contract_armed_until, 0);
    }
}

#[test]
fn subscriber_order_is_stable_across_inventory_order_and_identical_contacts() {
    use BasicItem::{Clockwork, Frostburn, Spellfire};
    for order in [
        [Clockwork, Frostburn, Spellfire],
        [Spellfire, Frostburn, Clockwork],
    ] {
        let mut w = shop();
        for item in order {
            w.purchase(1, item).unwrap();
        }
        w.purchase(2, BasicItem::Pulseweave).unwrap();
        let mut events = Vec::new();
        for _ in 0..2 {
            w.hurt(1, 0, 1, 15., DamageSchool::Crystal, &mut events);
        }
        let components = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    Event::Item(
                        ItemEvent::DefenseTriggered { .. }
                            | ItemEvent::ClockworkTriggered { .. }
                            | ItemEvent::EquipmentSlow { .. }
                            | ItemEvent::MortalWoundApplied { .. }
                    ) | Event::Combat(CombatEvent::Damage { .. })
                )
            })
            .collect::<Vec<_>>();
        assert!(
            matches!(
                components.as_slice(),
                [
                    Event::Item(ItemEvent::DefenseTriggered {
                        item: DefensiveItem::Pulseweave,
                        ..
                    }),
                    Event::Item(ItemEvent::ClockworkTriggered { .. }),
                    Event::Item(ItemEvent::EquipmentSlow {
                        item: ItemSlow::Frostburn,
                        ..
                    }),
                    Event::Item(ItemEvent::MortalWoundApplied {
                        spellfire: Some(_),
                        ..
                    }),
                    Event::Combat(CombatEvent::Damage { target: 2, .. }),
                    Event::Item(ItemEvent::DefenseTriggered {
                        item: DefensiveItem::Pulseweave,
                        ..
                    }),
                    Event::Item(ItemEvent::EquipmentSlow {
                        item: ItemSlow::Frostburn,
                        ..
                    }),
                    Event::Item(ItemEvent::MortalWoundApplied {
                        spellfire: Some(_),
                        ..
                    }),
                    Event::Combat(CombatEvent::Damage { target: 2, .. }),
                ]
            ),
            "{components:?}"
        );
    }
}
