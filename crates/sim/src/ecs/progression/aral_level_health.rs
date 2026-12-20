//! The two observed HP pulses bracket a level without intervening damage.
//! Each packet independently encodes a fraction of the missing HP before
//! that pulse. Other heals include 07 #17909, sampled with #17910.
use crate::{Event, ProgressionEvent, World};
use halcyon_data::GameData;

fn pulse(raw: &str, controller: &str) -> (f32, f32) {
    let amount = f32::from_bits(u32::from_str_radix(raw, 16).unwrap());
    let rate = match controller {
        "map" => 0.02,
        "item" => 0.0075,
        other => panic!("unexpected healing controller {other}"),
    };
    (amount, rate)
}

#[test]
fn all_47_aral_levels_between_undisturbed_regen_pulses_preserve_health_fraction() {
    let data = GameData::builtin();
    let mut world = World::from_data(141, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let mut count = 0;
    for row in include_str!("aral_level_health.tsv").lines().skip(1) {
        let cols: Vec<_> = row.split('\t').collect();
        let [
            _,
            _,
            name,
            next_level,
            bonus,
            _,
            rate0,
            raw0,
            other0,
            _,
            other1,
            _,
            rate1,
            raw1,
        ] = cols[..]
        else {
            panic!("{row}")
        };
        let next_level: u8 = next_level.parse().unwrap();
        let bonus: f32 = bonus.parse().unwrap();
        let old_level = next_level - 1;
        let unit = data.unit(name).unwrap();
        let maximum = |level: u8| unit.hp_per_level.mul_add(f32::from(level - 1), unit.hp) + bonus;
        let (first, prior_fraction) = pulse(raw0, rate0);
        let (second, next_fraction) = pulse(raw1, rate1);
        let prior_missing = first / prior_fraction - first - other0.parse::<f32>().unwrap();
        let next_missing = second / next_fraction + other1.parse::<f32>().unwrap();
        assert!((next_missing - prior_missing).abs() > 6., "{row}");
        let required = world.native_xp_required(old_level).unwrap();
        world.entities.set_level(0, old_level);
        world.select_hero(0, name, data).unwrap();
        *world.entities.bonus_hp_mut(0) = bonus;
        world.entities.set_max_hp(0, maximum(old_level));
        world.entities.set_hp(0, maximum(old_level) - prior_missing);
        world.entities.set_xp(0, required);
        let mut events = Vec::new();
        world.apply_earned_levels(0, &mut events);
        assert!(
            matches!(&events[..], [Event::Progression(ProgressionEvent::Level {id:1,level})] if *level==next_level),
            "{row}"
        );
        let v = world.entities.vitals(0);
        assert_eq!(v.max_hp, maximum(next_level), "{row}");
        // Dividing two rounded pulse operands back into HP loses precision.
        let actual = v.max_hp - v.hp;
        assert!(
            (actual - next_missing).abs() < 0.0005,
            "{row}: {actual} vs {next_missing}"
        );
        count += 1;
    }
    assert_eq!(count, 47);
}
