use super::*;
use crate::modes::aral::fixtures::indexed;
use halcyon_sim::{BasicItem, ItemEvent, Position, TICK_HZ};

fn samples(game: u8) -> Vec<Message> {
    indexed(include_str!("../../modes/aral/fixtures/hero_regen.tsv"))
        .filter_map(|(g, _, message)| (g == game).then_some(message))
        .collect()
}

fn lane(seat: usize, name: &str) -> World {
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world
        .select_hero(seat, name, halcyon_data::GameData::builtin())
        .unwrap();
    world.entities.set_position(seat, Position::default());
    world
}

fn equip(world: &mut World, seat: usize, item: BasicItem) {
    let id = world.entities[seat].id;
    let home = world.aral_hero_pad(id).unwrap();
    world.entities.set_position(seat, home);
    world.entities.set_gold(seat, 50_000);
    world.purchase(id, item).unwrap();
    world.entities.set_position(seat, Position::default());
}

fn energy_rows(game: u8, first: usize, last: usize) -> Vec<Message> {
    let rows = indexed(include_str!("../../modes/aral/fixtures/hero_energy.tsv"))
        .filter_map(|(g, i, m)| (g == game && (first..=last).contains(&i)).then_some(m))
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), last - first + 1);
    rows
}

fn step(world: &mut World, id: u32) -> Vec<Message> {
    let mut out = Vec::new();
    for event in world.step() {
        if matches!(event, Event::Progression(
            ProgressionEvent::GoldAward { id: hero, .. }
            | ProgressionEvent::XpGain { id: hero, .. }
            | ProgressionEvent::HealthRegenerated { id: hero, .. }
            | ProgressionEvent::EnergyRestored { id: hero, .. }
            | ProgressionEvent::Level { id: hero, .. }
            | ProgressionEvent::PassiveIncomePulse { id: hero, .. }
        ) if hero == id)
        {
            append_declared_award(world, &mut out, &event);
        } else if matches!(event, Event::Item(ItemEvent::FlaskPulse { actor, .. }) if actor == id) {
            append_combat(&mut out, world, &event, |actor| actor == id);
        }
    }
    out.iter_mut().for_each(Message::pad_transport_body);
    out
}

#[test]
fn aral_energy_starts_before_income_and_sends_the_full_final_operand() {
    let mut world = lane(3, "Ringo");
    equip(&mut world, 3, BasicItem::HalcyonChargers);
    world.set_aral_income_phase(4);
    world.tick = 29 * TICK_HZ - 5;
    let maximum = world.entities.max_energy(3);
    let mut energy = maximum;
    for (debit, first, last) in [
        (Some(3374), 3452, 3452),
        (Some(3477), 3584, 3584),
        (None, 3740, 3742),
    ] {
        if let Some(index) = debit {
            energy += ResourceChange::read(&energy_rows(4, index, index)[0])
                .unwrap()
                .value;
            world.entities.set_energy(3, energy);
        }
        assert_eq!(step(&mut world, 4), energy_rows(4, first, last));
        energy += 8.3025;
        assert_eq!(world.entities.energy(3), energy);
        for _ in 1..TICK_HZ {
            assert!(step(&mut world, 4).is_empty());
            assert_eq!(world.entities.energy(3), energy);
        }
    }
    // 04 #6668 has 8.3025 left on the wire with only 0.185 missing.
    world.entities.set_energy(3, maximum - 0.185);
    let max_hp = world.entities.max_hp(3);
    world.entities.set_hp(3, max_hp - 12.);
    assert_eq!(step(&mut world, 4), energy_rows(4, 6665, 6668));
    assert_eq!(world.entities.energy(3), maximum);
    world.tick += TICK_HZ - 1;
    assert_eq!(step(&mut world, 4), energy_rows(4, 6665, 6667));
}

#[test]
fn aral_energy_follows_xp_before_the_level_change_for_both_income_rates() {
    for (seat, name, item, game, first, next, delay) in [
        (
            3,
            "Ringo",
            BasicItem::HalcyonChargers,
            4,
            8402,
            8613,
            TICK_HZ,
        ),
        (
            4,
            "Varya",
            BasicItem::EnergyBattery,
            0,
            12136,
            12169,
            TICK_HZ / 10,
        ),
    ] {
        let mut world = lane(seat, name);
        let id = world.entities[seat].id;
        equip(&mut world, seat, item);
        world.entities.set_energy(seat, 100.);
        let max_hp = world.entities.max_hp(seat);
        world.entities.set_hp(seat, max_hp - 30.);
        world.entities.set_xp(seat, 90.);
        world.tick = 40 * TICK_HZ - 1;
        assert_eq!(step(&mut world, id), energy_rows(game, first, first + 5));
        assert_eq!(world.entities.level(seat), 5);
        for _ in 1..delay {
            assert!(step(&mut world, id).is_empty());
        }
        assert_eq!(step(&mut world, id), energy_rows(game, next, next + 3));
        if name == "Ringo" {
            // A rounded f32 subtotal would miss the level-six operand.
            world.entities.set_level(seat, 6);
            world.tick += delay - 1;
            assert_eq!(step(&mut world, id), energy_rows(4, 13647, 13650));
        }
    }
}

#[test]
fn aral_energy_scales_with_the_equipped_pool_on_level_up() {
    let mut world = lane(5, "Reim");
    equip(&mut world, 5, BasicItem::HalcyonChargers);
    world.tick = 40 * TICK_HZ - 1;
    world.entities.set_xp(5, 90.);
    step(&mut world, 6);
    assert_eq!(world.entities.energy(5), 558.);
    let spend = |world: &mut World, index| {
        let cost = ResourceChange::read(&energy_rows(1, index, index)[0])
            .unwrap()
            .value;
        world
            .entities
            .set_energy(5, world.entities.energy(5) + cost);
    };
    // 01 #15157 tops off Reim. Two casts precede the next payment.
    spend(&mut world, 15211);
    spend(&mut world, 15293);
    world.entities.set_xp(5, 130.);
    world.tick += TICK_HZ - 1;
    assert_eq!(step(&mut world, 6), energy_rows(1, 15376, 15380));
    assert_eq!(world.entities.max_energy(5), 580.);
    let payment = energy_rows(1, 15485, 15487);
    for second in 1..=19 {
        match second {
            4 => spend(&mut world, 15779),
            8 => spend(&mut world, 16357),
            _ => {}
        }
        world.tick += TICK_HZ - 1;
        let actual = step(&mut world, 6);
        match second {
            // A flat 22 energy increase at #15379 would fill the pool
            // here and lose the final natural payment at #17722.
            17 => {
                assert_eq!(actual, energy_rows(1, 17594, 17596));
                assert!((world.entities.energy(5) - 579.72).abs() < 0.001);
            }
            18 => {
                assert_eq!(actual, energy_rows(1, 17720, 17722));
                assert_eq!(world.entities.energy(5), 580.);
            }
            19 => assert_eq!(actual, energy_rows(1, 17837, 17838)),
            _ => assert_eq!(actual, payment),
        }
    }
}

#[test]
fn aral_flask_and_natural_energy_share_the_opening_deficit() {
    let mut world = lane(4, "Ylva");
    world.tick = 40 * TICK_HZ - 1;
    world.entities.set_xp(4, 220.);
    step(&mut world, 5);
    assert_eq!(world.entities.max_energy(4), 388.);
    world.entities.set_hp(4, 700.);
    world.entities.set_energy(4, 381.97525);
    world.tick += TICK_HZ - 1;
    world.activate_healing_flask(5, 2000).unwrap();
    let mut expected = energy_rows(8, 18630, 18630);
    expected.extend(energy_rows(8, 18636, 18639));
    assert_eq!(step(&mut world, 5), expected);
    assert_eq!(world.entities.energy(4), 388.);
    world.tick += TICK_HZ - 1;
    assert_eq!(step(&mut world, 5), energy_rows(8, 18865, 18867));
}

#[test]
fn aral_energy_on_a_fallen_hero_is_a_nominal_write_until_respawn() {
    let mut world = lane(2, "Varya");
    equip(&mut world, 2, BasicItem::Chronograph);
    world.entities.set_level(2, 6);
    world.entities.set_hp(2, 0.);
    world.entities.set_energy(2, 100.);
    world.tick = 40 * TICK_HZ;
    let pulse = TICK_HZ / 10;
    let respawn = world.tick + 181 * pulse;
    world.entities.set_respawn(2, respawn);
    let expected = energy_rows(7, 19888, 19890);
    assert_eq!(expected, energy_rows(7, 23240, 23242));
    for _ in 0..180 {
        for _ in 1..pulse {
            assert!(step(&mut world, 3).is_empty());
        }
        let mut sent = step(&mut world, 3);
        // 123 can share a tick with Varya's fractional income update.
        sent.retain(|m| ResourceChange::read(m).is_none_or(|r| r.resource() != ActorResource::Hp));
        assert_eq!(sent, expected);
        assert_eq!(world.entities.energy(2), 100.);
        assert_eq!(world.entities.hp(2), 0.);
    }
    for _ in 0..pulse {
        assert!(
            !step(&mut world, 3)
                .iter()
                .filter_map(ResourceChange::read)
                .any(|r| r.resource() == ActorResource::Energy)
        );
    }
    assert_eq!(world.entities.energy(2), world.entities.max_energy(2));
}

#[test]
fn aral_energy_distinguishes_a_full_upgrade_from_a_new_pool_while_dead() {
    for (seat, name, item, game, first, last) in [
        (0, "Idris", BasicItem::EveOfHarvest, 0, 57815, 57817),
        (1, "Lance", BasicItem::HalcyonChargers, 2, 20064, 20066),
        (4, "Varya", BasicItem::VoidBattery, 0, 40720, 40721),
    ] {
        let mut world = lane(seat, name);
        if name == "Varya" {
            equip(&mut world, seat, BasicItem::EnergyBattery);
        }
        world.entities.set_hp(seat, 0.);
        world.entities.set_respawn(seat, 45 * TICK_HZ);
        equip(&mut world, seat, item);
        world.tick = 40 * TICK_HZ - 1;
        let id = world.entities[seat].id;
        assert_eq!(step(&mut world, id), energy_rows(game, first, last));
        let expected = if name == "Varya" {
            world.entities.max_energy(seat)
        } else {
            0.
        };
        assert_eq!(world.entities.energy(seat), expected);
    }
}

#[test]
fn aral_varya_receives_base_regen_before_each_tenth_second_income_pair() {
    let mut world = lane(4, "Varya");
    let expected = samples(0);
    world.entities.set_hp(4, 600.);
    world.tick = 40 * TICK_HZ;
    assert_eq!(expected.len(), 6);
    for triple in expected.as_chunks::<3>().0 {
        let before = world.entities.hp(4);
        assert!(step(&mut world, 5).is_empty());
        assert_eq!(world.entities.hp(4), before);
        assert_eq!(step(&mut world, 5), triple);
        assert_eq!(
            world.entities.hp(4),
            before + ResourceChange::read(&triple[0]).unwrap().value
        );
    }
}

#[test]
fn aral_base_regen_waits_for_real_damage_and_caps_hp_without_truncating_the_operand() {
    let mut world = lane(3, "Vox");
    world.set_aral_income_phase(18);
    let maximum = world.entities.max_hp(3);
    assert_eq!(world.entities.hp(3).next_up(), maximum);
    for _ in 0..2 {
        assert!(step(&mut world, 4).is_empty());
    }
    world.entities.set_hp(3, maximum - 0.8);
    for _ in 1..TICK_HZ {
        assert!(step(&mut world, 4).is_empty());
    }
    // Base regen starts before the 30-second income delay. A final
    // increment still carries its full operand (00 #45593..47715).
    let expected = samples(6);
    assert_eq!(step(&mut world, 4), &expected[..1]);
    assert_eq!(world.entities.hp(3), maximum);
    for _ in 0..TICK_HZ {
        assert!(step(&mut world, 4).is_empty());
    }
}

#[test]
fn aral_vox_recomputes_map_regen_around_the_separate_base_regen() {
    let mut world = lane(3, "Vox");
    world.set_aral_income_phase(4);
    world.entities.set_level(3, 5);
    let expected = &samples(6)[1..];
    // Recover the starting deficit from #11524. Keep HP in the same f32
    // exponent range to check all subsequent additions against wire bits.
    let missing = ResourceChange::read(&expected[0]).unwrap().value / 0.02;
    let max = world.entities.max_hp(3);
    world.entities.set_hp(3, max - missing);
    world.tick = 82 * TICK_HZ + 3;
    let mut sampled = Vec::new();
    for age in 0..=50 {
        let messages = step(&mut world, 4);
        match age {
            0 | 10 | 20 | 30 | 40 | 50 => assert_eq!(messages.len(), 1),
            12 | 32 => assert_eq!(messages.len(), 3),
            _ => assert!(messages.is_empty(), "unexpected messages at {age}"),
        }
        sampled.extend(messages);
    }
    assert_eq!(sampled, expected);
}
