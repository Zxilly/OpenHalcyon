//! ARAL 04. Each row starts at a recorded 0415 and retains the two
//! original signed 041E operands. Rank and levels follow 043A and 0434.
//! Sum 041C flat and percentage changes separately up to the weapon hit.
//! Clamp each 041D/3 delta to [0, 100] and honor absolute SETs. Never use
//! a damage value to infer the attacking or defending stats.
use super::*;
use crate::heroes::engine::marks;
use crate::{
    AbilitySlot, BasicItem, CombatEvent, DamageOrigin, DamageSchool, Event, HeroAbilityEvent,
    ImpactEffect, Position, ProgressionEvent, TICK_HZ, TurretEffect, World,
};
use halcyon_data::GameData;

mod lethal;

fn hero_level(w: &mut World, index: usize, level: u8) {
    let start = w.entities.level(index);
    w.entities.apply_growth(index, level - start);
    w.entities.set_level(index, level);
}

fn lane(target: u32, level: u8, target_level: u8) -> (World, usize) {
    let data = GameData::builtin();
    let mut w = World::from_data(504, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.select_hero(0, "Hero016", data).unwrap();
    let opponent = match target {
        1500 => Some("Ardan"),
        1504 => Some("Karas"),
        1505 => Some("Blackfeather"),
        _ => None,
    };
    if let Some(hero) = opponent {
        w.select_hero(1, hero, data).unwrap();
    }
    w.use_aral_lane().unwrap();
    w.enable_independent_bonesaw_stacks();
    w.enable_builtin_hero_kits();
    w.tick = 30 * TICK_HZ;
    hero_level(&mut w, 0, level);
    let position = Position { x: 1., y: 4. };
    let victim = if opponent.is_some() {
        hero_level(&mut w, 1, target_level);
        w.entities.set_position(1, position);
        1
    } else {
        let (kind, defense) = match target {
            2001 => (Kind::Crystal, 0.),
            2003 | 2004 | 2006 | 2007 => (Kind::Tower, 32. + 13. * f32::from(target_level - 1)),
            3000.. => (Kind::Minion, 0.),
            _ => panic!("unknown target {target}"),
        };
        let mut stats = w.stats[5];
        stats.hp = 3000.;
        stats.armor = defense;
        stats.shield = defense;
        let id = w.spawn_with_stats(1, kind, stats, position, false);
        w.index(id).unwrap()
    };
    (w, victim)
}

fn equip(w: &mut World, bonus: f32, pierce: f32, shred: u8, victim: usize) {
    let base = w.entities[0].stats.weapon;
    if pierce > 0. {
        w.shop.enable_all_store_for_test();
        w.entities.set_gold(0, 10_000);
        w.purchase(1, BasicItem::Bonesaw).unwrap();
        assert_eq!(w.entities[0].item_stats.armor_pierce, pierce);
    }
    // #93830 is already active, #93878 belongs to the current hit.
    if shred > 0 {
        let tick = w.tick;
        let rt = w.entities.item_runtime_or_insert(victim);
        rt.armor_shred_stacks = shred;
        rt.armor_shred_per_stack = 0.1;
        rt.armor_shred_until = tick + TICK_HZ;
    }
    w.entities[0].stats.weapon = base + bonus;
    w.entities[0].item_stats.bonus_weapon = bonus;
}

fn contact(w: &mut World, victim: usize, rank: u8, second: bool, rage: f32) -> Vec<Event> {
    let mut events = Vec::new();
    w.entities.set_position(0, Position { x: 0., y: 4. });
    let target = w.entities[victim].id;
    w.entities.set_ability_ranks(0, [1, rank, 1]);
    w.set_kit_resource(0, rage, 0., &mut events);
    let mut ctx = HeroKitContext::new(w, &mut events, 0);
    if second {
        ctx.add_mark(0, marks::RONA_SECOND_HIT, 1, 1, 3.);
        ctx.open_recast(AbilitySlot::B, 1, target, 3.);
        events.clear();
        w.kit_execute_release(
            0,
            AbilitySlot::B,
            rank,
            CastTarget::Entity(target),
            &mut events,
        )
        .unwrap();
    } else {
        TargetedStrike::Foesplitter { rank, target }.land(&mut ctx);
    }
    events
}

#[test]
fn rona_foesplitter_matches_all_48_recorded_damage_pairs() {
    let mut counts = [0; 2];
    for line in include_str!("foesplitter.tsv").lines().skip(1) {
        let fields: Vec<_> = line.split('\t').collect();
        let [
            play,
            selector,
            rank,
            level,
            wp,
            rage,
            target,
            victim_level,
            armor,
            shield,
            shred,
            pierce,
            weapon_packet,
            weapon_bits,
            crystal_packet,
            crystal_bits,
        ] = fields[..]
        else {
            panic!("malformed contact {line}")
        };
        let second = match selector {
            "1" => false,
            "4" => true,
            _ => panic!("unknown 0415 selector {line}"),
        };
        let (mut w, victim) = lane(
            target.parse().unwrap(),
            level.parse().unwrap(),
            victim_level.parse().unwrap(),
        );
        equip(
            &mut w,
            wp.parse().unwrap(),
            pierce.parse().unwrap(),
            shred.parse().unwrap(),
            victim,
        );
        w.entities[victim].stats.armor += armor.parse::<f32>().unwrap();
        w.entities[victim].stats.shield += shield.parse::<f32>().unwrap();
        let events = contact(
            &mut w,
            victim,
            rank.parse().unwrap(),
            second,
            rage.parse().unwrap(),
        );
        let mut hits = events.iter().filter_map(|event| match *event {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                amount,
                presentation: Some(p),
                ..
            }) if target == w.entities[victim].id => Some((p.school, w.impact_damage(p, amount))),
            _ => None,
        });
        for (school, seq, bits) in [
            (DamageSchool::Weapon, weapon_packet, weapon_bits),
            (DamageSchool::Crystal, crystal_packet, crystal_bits),
        ] {
            let expected = -f32::from_bits(u32::from_str_radix(bits, 16).unwrap());
            let (kind, amount) = hits.next().unwrap_or_else(|| panic!("#{seq}: {events:?}"));
            assert_eq!(kind, school, "#{seq}");
            assert!(
                (amount - expected).abs() < 0.0001,
                "#{play} -> #{seq}: {amount} vs {expected}"
            );
        }
        assert!(hits.next().is_none(), "#{play}");
        if second && w.entities[victim].kind == Kind::Tower {
            // #78446..52 and #82688..94. The second 197 belongs to
            // crystal damage. Only the weapon triggers an attack reward.
            let first = events
                .iter()
                .position(|event| matches!(event, Event::Combat(CombatEvent::Damage { .. })))
                .unwrap();
            assert!(
                matches!(&events[first..], [
                Event::Combat(CombatEvent::Damage { .. }),
                Event::Combat(CombatEvent::AralTurret {
                    change: TurretEffect::Attackable { attacker: 1, instance: a, .. }, ..
                }),
                Event::Progression(ProgressionEvent::Bloodrage { id: 1, delta: 8. }),
                Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction {
                    source: 1, slot: AbilitySlot::B, seconds: 1.,
                }),
                Event::Combat(CombatEvent::Damage { effect: ImpactEffect::FoesplitterFollowup, .. }),
                Event::Combat(CombatEvent::AralTurret {
                    change: TurretEffect::Attackable { attacker: 1, instance: b, .. }, ..
                }), ..
            ] if a != b),
                "#{play}: {events:?}"
            );
        }
        counts[usize::from(second)] += 1;
    }
    assert_eq!(counts, [32, 16]);
}

#[test]
fn rona_foesplitter_orders_attack_reward_before_stormcrown_and_the_crystal_bonus() {
    let (mut w, victim) = lane(2001, 12, 0);
    w.shop.enable_all_store_for_test();
    w.entities.set_gold(0, 10_000);
    w.purchase(1, BasicItem::Stormcrown).unwrap();
    equip(&mut w, 120., 0., 0, victim);
    let events = contact(&mut w, victim, 5, true, 100.);
    // #83709..15. Only the first component triggers a basic attack.
    let mutations = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage { .. })
                    | Event::Progression(ProgressionEvent::Bloodrage { .. })
                    | Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction { .. })
            )
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(mutations.as_slice(), [
        Event::Combat(CombatEvent::Damage { amount: 497., presentation: Some(p), .. }),
        Event::Progression(ProgressionEvent::Bloodrage { id: 1, delta: 8. }),
        Event::HeroAbility(HeroAbilityEvent::AbilityCooldownReduction {
            source: 1, slot: AbilitySlot::B, seconds: 1.
        }),
        Event::Combat(CombatEvent::Damage { effect: ImpactEffect::StormguardHit, .. }),
        Event::Combat(CombatEvent::Damage { amount: 140., effect: ImpactEffect::FoesplitterFollowup, .. }),
    ] if p.origin == DamageOrigin::BasicAttack),
        "{events:?}"
    );
}
