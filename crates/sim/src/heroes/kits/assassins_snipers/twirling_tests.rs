//! ARAL 02 and 04, Ringo's independently advancing projectiles.
use super::*;
use crate::combat::{SpellEffect, persistent_spells::TimedSpell};
use crate::{
    AttackItem, AttackItemState, BasicItem, CombatEvent, Command, DamageOrigin, EquipmentHeal,
    Event, HealKind, HeroAbilityEvent, ImpactEffect, ItemEvent, Kind, LifecycleEvent, Position,
    ProjectileId, TICK_HZ, World,
};
use halcyon_data::GameData;
use std::num::NonZeroU8;

fn lane() -> World {
    let data = GameData::builtin();
    let mut w = World::from_data(243, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.select_hero(0, "Ringo", data).unwrap();
    w.select_hero(1, "Ardan", data).unwrap();
    w.use_aral_lane().unwrap();
    w.enable_builtin_hero_kits();
    w.shop.enable_all_store_for_test();
    w.entities.set_gold(0, 20_000);
    w.entities.set_gold(2, 20_000);
    w.entities.set_ability_ranks(0, [1, 1, 0]);
    w.entities[1].stats.armor = 0.;
    w.entities[1].stats.shield = 0.;
    w.tick = 30 * TICK_HZ;
    w
}

fn split(w: &mut World) {
    w.set_named_talent(
        1,
        Some(("Talent_Ringo_BulletSplit", NonZeroU8::new(10).unwrap())),
        GameData::builtin(),
    )
    .unwrap();
}

fn twirl(w: &mut World) {
    w.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::SelfCast, &mut vec![])
        .unwrap();
}

fn minion(w: &mut World, x: f32, hp: f32) -> u32 {
    let mut stats = w.stats[5];
    stats.hp = 1000.;
    stats.armor = 0.;
    stats.shield = 0.;
    let id = w.spawn_with_stats(1, Kind::Minion, stats, Position { x, y: 4. }, false);
    let victim = w.index(id).unwrap();
    w.entities.set_hp(victim, hp);
    id
}

/// Use the reference's projectile ID only as a local label. The simulation
/// assigns its own actor and projectile IDs when going through orders.
fn shot(w: &World, target: u32, raw: f32, id: u64, delay: u64) -> SpellEffect {
    let idx = w.index(target).unwrap();
    let initial = crate::items::shop::mitigated(raw, w.ability_armor(idx), 0.);
    SpellEffect::basic_impact(w.tick + delay, 1, 0, target, initial, DamageSchool::Weapon)
        .with_attack_damage(false, Some(raw))
        .with_kit_basic_hit()
        .launched(ProjectileId::Hero(id), target)
        .with_basic_projectile_release(w.tick)
}

fn arrive(w: &mut World, mut projectile: SpellEffect) -> Vec<Event> {
    let mut events = Vec::new();
    assert!(!projectile.advance(bevy_ecs::entity::Entity::PLACEHOLDER, w, &mut events));
    events
}

#[derive(Debug, PartialEq)]
enum Delta {
    Crystal,
    Weapon { critical: bool },
    Recovery(HealKind),
}

fn changes(events: &[Event]) -> Vec<(Delta, f32)> {
    events
        .iter()
        .filter_map(|e| match *e {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                effect,
                presentation: Some(p),
                ..
            }) => {
                let component = match effect {
                    ImpactEffect::RingoTwirlingSilver => {
                        assert_eq!(p.origin, DamageOrigin::AttackBonus);
                        assert_eq!(p.school, DamageSchool::Crystal);
                        assert!(!p.critical);
                        Delta::Crystal
                    }
                    ImpactEffect::Standard => {
                        assert_eq!(p.school, DamageSchool::Weapon);
                        Delta::Weapon {
                            critical: p.critical,
                        }
                    }
                    _ => panic!("unexpected component {e:?}"),
                };
                Some((component, -(p.unclamped_hp_damage + p.absorbed)))
            }
            Event::Item(ItemEvent::EquipmentHeal {
                actor: 1,
                kind,
                amount,
            }) => Some((Delta::Recovery(HealKind::Equipment(kind)), amount)),
            Event::Combat(CombatEvent::Heal {
                kind: kind @ HealKind::JuliasGift { attacker: 1 },
                amount,
                ..
            }) => Some((Delta::Recovery(kind), amount)),
            _ => None,
        })
        .collect()
}

/// Compare actual ordered, signed operands with original 041E bodies.
/// The source of a Lifesteal write is the sentinel. A flat last-hit heal
/// credits Ringo and Julia's Gift names Ringo as the incoming attacker.
fn compare(events: &[Event], game: u8, from: u32, through: u32) {
    const SIGNED_AMOUNT: usize = 8;
    const STATUS: usize = 12;
    const CRITICAL: usize = 15;
    const SOURCE: usize = 4;
    const TARGET: usize = 0;
    let expected = include_str!("twirling.tsv")
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_ascii_whitespace();
            let recording = columns.next()?.parse::<u8>().unwrap();
            let seq = columns.next()?.parse::<u32>().unwrap();
            if recording != game || !(from..=through).contains(&seq) || columns.next()? != "041e" {
                return None;
            }
            let hex = columns.next().unwrap();
            assert_eq!(hex.len(), 44);
            let bytes: [u8; 22] =
                std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap());
            let word =
                |start: usize| u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap());
            let value = f32::from_bits(word(SIGNED_AMOUNT));
            let delta = if value > 0. {
                Delta::Recovery(match word(SOURCE) {
                    u32::MAX => HealKind::Equipment(EquipmentHeal::Vampirism),
                    actor if word(TARGET) == actor => HealKind::Equipment(EquipmentHeal::LastHit),
                    _ => HealKind::JuliasGift { attacker: 1 },
                })
            } else {
                match &bytes[STATUS..CRITICAL] {
                    [0, 1, 1] => Delta::Crystal,
                    [0, 5, 0] => Delta::Weapon {
                        critical: bytes[CRITICAL] != 0,
                    },
                    _ => panic!("unknown damage {line}"),
                }
            };
            Some((seq, delta, value))
        })
        .collect::<Vec<_>>();
    let actual = changes(events);
    assert!(!expected.is_empty());
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for ((found, value), (seq, wanted, reference)) in actual.into_iter().zip(expected) {
        assert_eq!(found, wanted, "ARAL {game} #{seq}");
        assert!(
            (value - reference).abs() < 0.001,
            "ARAL {game} #{seq} {found:?} {value} vs {reference}"
        );
    }
}

#[test]
fn both_components_pay_vamp_through_an_ardan_barrier() {
    let mut w = lane();
    w.purchase(1, BasicItem::BookOfEulogies).unwrap();
    w.entities.set_hp(0, 100.);
    // 04. The nearby unarmored unit takes 322.8182 crystal and a
    // 217.5 critical weapon. Ardan has 140.01 armor and 140.006 shield.
    w.entities[0].item_stats.crystal = 397.2727;
    w.entities[1].stats.armor = 140.01;
    w.entities[1].stats.shield = 140.006;
    w.entities.set_max_hp(1, 2000.);
    w.entities.set_hp(1, 1155.5737);
    let status = w.entities.status_mut(1);
    status.barrier = 400.;
    status.barrier_until = 40 * TICK_HZ;
    twirl(&mut w);
    let basic = shot(&w, 2, 145., 0x28c8, 0);
    let events = arrive(&mut w, basic);
    compare(&events, 4, 66407, 66421);
    assert!(
        events.iter().all(
            |e| !matches!(e, Event::Combat(CombatEvent::Damage { amount, .. }) if *amount != 0.)
        )
    );
    assert!(w.entities.hp(1) > 1155.5737);
}

#[test]
fn lethal_bonus_preserves_the_weapon_and_second_shiv_hit_before_one_death() {
    let mut w = lane();
    w.purchase(1, BasicItem::PoisonedShiv).unwrap();
    w.entities.set_hp(0, 100.);
    w.entities[0].item_stats.crystal = 340.;
    twirl(&mut w);
    // The second contact opens at 62.3514 HP after the preceding pair.
    let target = minion(&mut w, 2., 554.3514);
    let first = shot(&w, target, 215., 0x3370, 0);
    let events = arrive(&mut w, first);
    compare(&events, 4, 91437, 91441);
    let armed = events
        .iter()
        .find_map(|e| match e {
            Event::Item(ItemEvent::AttackItem { change, .. })
                if change.item == AttackItem::PoisonedShiv
                    && change.state == AttackItemState::Armed =>
            {
                Some(change.instance)
            }
            _ => None,
        })
        .unwrap();
    w.tick += 4;
    let second = shot(&w, target, 215., 0x3373, 0);
    let events = arrive(&mut w, second);
    compare(&events, 4, 91474, 91489);
    for event in &events {
        if let Event::Combat(CombatEvent::Damage {
            projectile,
            presentation: Some(p),
            ..
        }) = event
        {
            assert_eq!(p.basic_projectile_release_tick, Some(w.tick));
            assert_eq!(*projectile, Some(ProjectileId::Hero(0x3373)));
        }
    }
    let ordered = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage { .. } | CombatEvent::Heal { .. })
                    | Event::Item(
                        ItemEvent::MortalWoundApplied { .. } | ItemEvent::AttackItem { .. }
                    )
                    | Event::Lifecycle(LifecycleEvent::Death { .. })
            )
        })
        .collect::<Vec<_>>();
    use EquipmentHeal::{LastHit, Vampirism};
    use HealKind::Equipment;
    let [
        Event::Combat(CombatEvent::Heal {
            kind: Equipment(LastHit),
            ..
        }),
        Event::Combat(CombatEvent::Damage { amount, hp: 0., .. }),
        Event::Combat(CombatEvent::Heal {
            kind: Equipment(Vampirism),
            ..
        }),
        Event::Combat(CombatEvent::Damage {
            amount: 0., hp: 0., ..
        }),
        Event::Item(ItemEvent::MortalWoundApplied { .. }),
        Event::Item(ItemEvent::AttackItem { change, .. }),
        Event::Combat(CombatEvent::Heal {
            kind: Equipment(Vampirism),
            ..
        }),
        Event::Lifecycle(LifecycleEvent::Death { id, .. }),
    ] = ordered.as_slice()
    else {
        panic!("unexpected hit sequence {ordered:?}");
    };
    assert!(*amount > 0.);
    assert_eq!(*id, target);
    assert_eq!(change.instance, armed);
    assert!(matches!(change.state, AttackItemState::Spent { target: t, .. } if t == target));
}

#[test]
fn in_flight_armor_changes_apply_from_the_next_update() {
    let mut w = lane();
    w.enable_independent_bonesaw_stacks();
    w.purchase(3, BasicItem::Bonesaw).unwrap();
    w.entities[0].item_stats.crystal = 340.;
    w.entities[1].stats.armor = 160.01;
    w.entities[1].stats.shield = 230.006;
    w.entities.set_max_hp(1, 5000.);
    w.entities.set_hp(1, 5000.);
    // Isolate armor and damage from the defender's separate healing rule.
    w.entities[1].type_id = T::Ringo.as_raw();
    twirl(&mut w);
    let at = w.tick;
    let layer = |w: &mut World, offset: u64| {
        w.tick = at + offset;
        let mut output = Vec::new();
        w.basic_hit(3, 0, 1, 1., DamageSchool::Weapon, &mut output);
        assert!(output.iter().any(|e| matches!(
            e,
            Event::Item(ItemEvent::BonesawApplied {
                source: 3,
                target: 2,
                ..
            })
        )));
    };
    let first = shot(&w, 2, 215., 0x3653, 8);
    layer(&mut w, 6);
    w.tick = at + 8;
    compare(&arrive(&mut w, first), 4, 97438, 97441);
    layer(&mut w, 14);
    w.tick = at + 16;
    let second = shot(&w, 2, 215., 0x366c, 6);
    layer(&mut w, 20);
    w.tick = at + 22;
    let third = shot(&w, 2, 215., 0x3678, 6);
    compare(&arrive(&mut w, second), 4, 97600, 97603);
    layer(&mut w, 28);
    compare(&arrive(&mut w, third), 4, 97648, 97651);
    w.tick = at + 30;
    let last = shot(&w, 2, 215., 0x3686, 6);
    layer(&mut w, 34);
    w.tick = at + 36;
    compare(&arrive(&mut w, last), 4, 97767, 97770);
}

#[test]
fn split_bonus_can_kill_without_consuming_a_second_basic_attack() {
    let mut w = lane();
    w.purchase(1, BasicItem::PoisonedShiv).unwrap();
    w.entities.set_hp(0, 100.);
    split(&mut w);
    twirl(&mut w);
    let target = minion(&mut w, 3., 0.1000061);
    let extra = SpellEffect::ringo_split(w.tick, 1, 0, target, 118.)
        .with_basic_projectile_release(w.tick - 3)
        .launched(ProjectileId::Hero(0x1816), target);
    let events = arrive(&mut w, extra);
    compare(&events, 2, 14542, 14549);
    let deaths = events.iter().filter(|event| {
        matches!(event, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == target)
    });
    assert_eq!(deaths.count(), 1);
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, Event::Item(ItemEvent::AttackItem { .. })))
    );
    for e in events {
        if let Event::Combat(CombatEvent::Damage {
            presentation: Some(p),
            ..
        }) = e
        {
            assert_ne!(p.origin, DamageOrigin::BasicAttack);
        }
    }
}

#[test]
fn two_projectiles_sample_one_buff_at_different_arrival_ticks() {
    let mut w = lane();
    split(&mut w);
    w.purchase(1, BasicItem::BarbedNeedle).unwrap();
    w.entities.set_hp(0, 100.);
    twirl(&mut w);
    let primary = minion(&mut w, 2., 800.);
    let other = minion(&mut w, 5., 800.);
    w.tick += 4 * TICK_HZ - 4;
    let first = shot(&w, primary, 124., 0x1a26, 2);
    let last = SpellEffect::ringo_split(w.tick + 4, 1, 0, other, 124.)
        .with_basic_projectile_release(w.tick)
        .launched(ProjectileId::Hero(0x1a25), other);
    w.tick += 2;
    compare(&arrive(&mut w, first), 2, 17210, 17213);
    w.tick += 2;
    compare(&arrive(&mut w, last), 2, 17245, 17246);
}

#[test]
fn paired_minion_and_tower_use_separate_defenses_and_vamp_eligibility() {
    for (expired, first, last) in [(true, 13704, 13712), (false, 14233, 14250)] {
        let mut w = lane();
        w.purchase(1, BasicItem::BarbedNeedle).unwrap();
        w.entities.set_hp(0, 100.);
        split(&mut w);
        twirl(&mut w);
        if expired {
            w.tick += 4 * TICK_HZ - 3;
        }
        let tower = crate::ARAL_FIRST_STATIC_ACTOR + 15;
        let target = minion(&mut w, 5., 800.);
        let primary = shot(&w, tower, 118., 0x17d5, 4);
        let extra = SpellEffect::ringo_split(w.tick + 6, 1, 0, target, 118.)
            .with_basic_projectile_release(w.tick)
            .launched(ProjectileId::Hero(0x17d4), target);
        w.tick += 4;
        let mut events = arrive(&mut w, primary);
        w.tick += 2;
        events.extend(arrive(&mut w, extra));
        compare(&events, 2, first, last);
    }
}

#[test]
fn split_shots_keep_separate_targets_and_never_copy_double_down() {
    for (weapon, double_down, start, end) in [(112., false, 4409, 4431), (124., true, 17095, 17123)]
    {
        let mut w = lane();
        split(&mut w);
        w.purchase(1, BasicItem::BarbedNeedle).unwrap();
        w.entities.set_hp(0, 100.);
        w.entities[0].stats.weapon = weapon;
        w.entities.status_mut(0).double_down = double_down.then_some(77);
        w.entities[0].item_stats.crit_damage = 0.05;
        w.entities.set_position(0, Position { x: 0., y: 4. });
        w.entities.set_position(1, Position { x: 24., y: 4. });
        let primary = minion(&mut w, 2., 800.);
        let other = minion(&mut w, 5., 800.);
        twirl(&mut w);
        w.command(1, Command::Attack(primary)).unwrap();
        let mut events = Vec::new();
        for _ in 0..TICK_HZ {
            let frame = w.step();
            if frame.iter().any(|e| {
                matches!(
                    e,
                    Event::Combat(CombatEvent::BasicProjectile { source: 1, .. })
                )
            }) {
                w.command(1, Command::Stop).unwrap();
            }
            events.extend(frame);
            if events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::ProjectileEnded { source: 1, .. })
                    )
                })
                .count()
                == 2
            {
                break;
            }
        }
        let (shot_id, split_id) = events
            .iter()
            .find_map(|e| match *e {
                Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
                    source: 1,
                    split: Some(extra),
                    twirling: true,
                    critical,
                    projectile,
                    ..
                }) => {
                    assert_eq!(extra.target, CastTarget::Entity(other));
                    assert_eq!(critical, double_down);
                    Some((projectile, extra.id))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected paired release {events:?}"));
        assert_ne!(shot_id, split_id);
        let impacts = events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target,
                    projectile,
                    ..
                }) => Some((target, projectile)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            impacts,
            [
                (primary, Some(shot_id)),
                (primary, Some(shot_id)),
                (other, Some(split_id)),
                (other, Some(split_id))
            ]
        );
        compare(&events, 2, start, end);
    }
}

#[test]
fn ordinary_launch_gains_a_bonus_and_a_buffed_launch_loses_it_in_flight() {
    let mut w = lane();
    // 04 #5085 and #5228 show 92 unmitigated weapon. The target's
    // defenses are reconstructed from the ordinary hits around #6709.
    w.entities[1].type_id = T::Ringo.as_raw();
    w.entities[0].item_stats.crystal = 30.;
    w.entities[1].stats.armor = 38.638;
    w.entities[1].stats.shield = 29.546;
    let first = shot(&w, 2, 92., 0x10ca, 8);
    w.tick += 6;
    twirl(&mut w);
    w.tick += 2;
    compare(&arrive(&mut w, first), 4, 6709, 6710);
    w.tick += 4 * TICK_HZ - 6;
    let second = shot(&w, 2, 98., 0x115d, 6);
    w.tick += 6;
    compare(&arrive(&mut w, second), 4, 8763, 8763);
}

#[test]
fn double_down_and_equipment_crit_use_the_full_multiplier_against_towers() {
    for active in [false, true] {
        let mut w = lane();
        split(&mut w);
        w.entities[0].stats.weapon = 118.;
        w.entities[0].item_stats.crit_damage = 0.05;
        if active {
            w.entities[0].item_stats.crit_chance = 1.;
        } else {
            w.entities.status_mut(0).double_down = Some(77);
        }
        let tower = crate::ARAL_FIRST_STATIC_ACTOR + 15;
        let pos = w.entities.position(w.index(tower).unwrap());
        w.entities.set_position(
            0,
            Position {
                x: pos.x - 2.,
                y: pos.y,
            },
        );
        if active {
            twirl(&mut w);
        }
        w.command(1, Command::Attack(tower)).unwrap();
        let events = (0..9).flat_map(|_| w.step()).collect::<Vec<_>>();
        let release = events.iter().find_map(|event| match *event {
            Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
                source: 1,
                critical: true,
                twirling,
                split: None,
                ..
            }) => Some(twirling),
            _ => None,
        });
        assert_eq!(release, Some(active), "{events:?}");
        if active {
            compare(&events, 2, 10528, 10530);
        } else {
            compare(&events, 2, 10345, 10345);
        }
    }
}
