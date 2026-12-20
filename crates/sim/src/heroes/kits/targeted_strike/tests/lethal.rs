//! ARAL 04. Reconstruct the minions' health from their birth wave and
//! every earlier 041E. The first two are second hits. The last opener
//! procs Stormcrown with Serpent Mask and heals three times.
use super::*;
use crate::{EquipmentHeal, ItemEvent, LifecycleEvent, RewardSource};
use halcyon_data::EntityTemplate;

fn samples(victim: u32) -> impl Iterator<Item = (usize, f32)> {
    include_str!("../lethal.tsv")
        .lines()
        .skip(1)
        .filter_map(move |row| {
            let fields: Vec<_> = row.split('\t').collect();
            let [id, seq, target, source, bits] = fields[..] else {
                panic!("{row}")
            };
            if id.parse::<u32>().unwrap() != victim {
                return None;
            }
            let value = f32::from_bits(u32::from_str_radix(bits, 16).unwrap());
            if value < 0. {
                assert_eq!(target, id);
            } else {
                assert_eq!((target, source), ("1501", "4294967295"));
            }
            Some((seq.parse().unwrap(), value))
        })
}

fn one_defeat(w: &World, victim: usize, events: &[Event]) {
    let target = w.entities[victim].id;
    let count = |check: fn(&Event) -> bool| events.iter().filter(|e| check(e)).count();
    assert_eq!(w.entities.hp(victim), 0.);
    assert_eq!(w.player_score(1).unwrap().lane_last_hits, 1);
    assert_eq!(
        count(|e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { .. }))),
        1
    );
    assert_eq!(
        count(|e| matches!(
            e,
            Event::Progression(ProgressionEvent::GoldAward {
                id: 1,
                reward: RewardSource::LaneLastHit,
                ..
            })
        )),
        1,
        "{events:?}"
    );
    assert_eq!(
        count(|e| matches!(
            e,
            Event::Progression(ProgressionEvent::CreepScore {
                id: 1,
                ambient: false
            })
        )),
        1
    );
    let death = events
        .iter()
        .position(|e| {
            matches!(e,
                Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 }) if *id == target
            )
        })
        .unwrap();
    assert!(events[..death].iter().any(|e| matches!(
        e,
        Event::HeroAbility(HeroAbilityEvent::AttackRecoveryOnGrant { source: 1, .. })
    )));
    assert!(!events[death..].iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::Damage { .. }) | Event::Item(ItemEvent::EquipmentHeal { .. })
    )));
}

#[test]
fn rona_foesplitter_keeps_both_components_when_the_weapon_crystal_or_crown_takes_the_last_hp() {
    // 124 at #2425, #49275, #63039. The first side's third actor in
    // wave one and fourth actors in waves 14 and 18. The 0430 messages
    // are #5381, #54673 and #69972 respectively.
    for (id, born, template, max, level, rank, first, killer) in [
        (
            3591,
            340,
            EntityTemplate::LeadMinion,
            794.,
            4,
            2,
            5361,
            5361,
        ),
        (
            8544,
            6353,
            EntityTemplate::RangedMinion,
            406.,
            11,
            5,
            54654,
            54657,
        ),
        (
            9997,
            8197,
            EntityTemplate::RangedMinion,
            462.,
            12,
            5,
            69947,
            69948,
        ),
    ] {
        let (mut w, _) = lane(1500, level, 4);
        w.tick = born;
        w.spawn_aral_wave(&mut vec![]);
        let victim = w
            .entities
            .iter()
            .position(|a| a.kind == Kind::Minion && a.team == 1)
            .unwrap();
        assert_eq!(w.entities[victim].type_id, template.as_raw());
        assert_eq!(w.entities.hp(victim), max);
        let mut hp = max;
        let mut records = samples(id).peekable();
        while let Some((_, value)) = records.next_if(|(seq, _)| *seq < first) {
            hp += value;
        }
        assert!(hp > 0., "#{first}");
        w.entities.set_hp(victim, hp);
        w.entities.set_position(victim, Position { x: 1., y: 4. });
        let second = id != 9997;
        if !second {
            w.shop.enable_all_store_for_test();
            w.entities.set_gold(0, 10_000);
            // #62080/81 grant 479 and +70 WP. #62160/61 add 507
            // and +50 WP. Stormcrown contributes no weapon power.
            w.purchase(1, BasicItem::SerpentMask).unwrap();
            w.purchase(1, BasicItem::BreakingPoint).unwrap();
            w.purchase(1, BasicItem::Stormcrown).unwrap();
            assert_eq!(w.entities[0].item_stats.bonus_weapon, 120.);
        }
        let events = contact(
            &mut w,
            victim,
            rank,
            second,
            if second { 100. } else { 25. },
        );
        let mut actual = events.iter().filter_map(|e| match *e {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                amount,
                presentation: Some(p),
                ..
            }) if target == w.entities[victim].id => Some((-w.impact_damage(p, amount), amount)),
            Event::Item(ItemEvent::EquipmentHeal {
                actor: 1,
                kind: EquipmentHeal::Vampirism,
                amount,
            }) => Some((amount, 0.)),
            _ => None,
        });
        for (seq, expected) in records {
            let (value, loss) = actual
                .next()
                .unwrap_or_else(|| panic!("#{seq}: {events:?}"));
            assert!(
                (value - expected).abs() < 0.0001,
                "#{seq}: {value} vs {expected}"
            );
            let spent = (-expected).clamp(0., hp);
            assert!((loss - spent).abs() < 0.0001, "#{seq}: {loss} vs {spent}");
            hp -= spent;
            assert_eq!(hp == 0., seq >= killer, "#{seq}");
        }
        assert!(actual.next().is_none());
        one_defeat(&w, victim, &events);
    }
}
