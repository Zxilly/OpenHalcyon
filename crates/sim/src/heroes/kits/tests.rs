use crate::CombatEvent;
use std::collections::BTreeSet;
use std::num::NonZeroU8;

use halcyon_data::GameData;

use super::{all_specs, kit_spec, kit_spec_by_hero_id};
use crate::combat::{AbilitySlot, CastTarget};
use crate::heroes::engine::{CastTargeting, HeroKitBook, HeroKitContext, HeroKitSpec, marks};
use crate::heroes::talents::{
    ALL_TALENTS, ActiveTalentState, TalentRarity, apply_cooldown_modifier, eval_talent_mod,
    find_talent, load_talents_from_data, talent_barrier_multiplier, talent_bonus_charges,
    talent_bonus_range, talent_damage_multiplier, talent_heal_multiplier, talent_matches_hero,
    talent_passive_stats,
};
use crate::{Command, Event, Kind, Position, World};

#[test]
fn native_phase_delays_stay_separate_from_button_windups() {
    for (ab, phase, windup) in [
        (&super::ALPHA.a, 0.1, 0.4),
        (&super::ALPHA.c, 0.5, 0.),
        (&super::BAPTISTE.c, 0.7, 0.),
        (&super::IDRIS.c, 0.2, 0.),
        (&super::LANCE.c, 0.3, 0.),
        (&super::MAGNUS.c, 1., 0.),
    ] {
        let meta = halcyon_data::ability_table::native_ability(ab.ability_id).unwrap();
        assert_eq!(meta.startup.unwrap(), [phase; 5], "{}", ab.ability_id);
        assert_eq!(ab.startup.ranks, [windup; 5], "{}", ab.ability_id);
    }
}

#[test]
fn self_radii_and_preparation_times_match_all_retail_ranks() {
    use super::{
        ALPHA, BLACKFEATHER, GLAIVE, GRACE, ISHTAR, KENSEI, KESTREL, KINETIC, KOSHKA, LEO,
    };
    let mut book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
    // Extracted variable rows, independent of the kit defaults. Exercise
    // resolution again after changing the last rank in the loaded book only.
    for (hero, ab, spec, key, expected) in [
        (&ALPHA, &ALPHA.c, ALPHA.c.range, "Explosion Radius", 4.5),
        (&GLAIVE, &GLAIVE.c, GLAIVE.c.range, "Damage_Radius", 5.4),
        (&GRACE, &GRACE.b, GRACE.b.range, "IMPACT_RADIUS", 3.5),
        (&ISHTAR, &ISHTAR.b, ISHTAR.b.range, "DAMAGE_RADIUS", 3.5),
        (&KESTREL, &KESTREL.b, KESTREL.b.range, "TrapAOESize", 3.),
        (&KOSHKA, &KOSHKA.b, KOSHKA.b.range, "DamageRadius", 3.9),
        (
            &BLACKFEATHER,
            &BLACKFEATHER.a,
            BLACKFEATHER.a.startup,
            "PreparationDuration",
            0.2,
        ),
        (&KENSEI, &KENSEI.c, KENSEI.c.startup, "DELAY_PREDASH", 0.7),
        (
            &KINETIC,
            &KINETIC.c,
            KINETIC.c.startup,
            "CHANNEL_DURATION",
            1.,
        ),
        (&LEO, &LEO.c, LEO.c.startup, "JUMP_DELAY", 0.4),
    ] {
        assert_eq!(spec.var_name, Some(key));
        let loaded = &book.heroes[hero.hero_id].abilities[ab.ability_id];
        let ranks = loaded.max_rank;
        assert_eq!(loaded.vars[key].ranks, vec![expected; usize::from(ranks)]);
        let resolve = |book: Option<&HeroKitBook>, rank| {
            spec.resolve(book, hero.type_id, ab.ability_id, rank, Default::default())
        };
        for rank in 1..=ranks {
            assert_eq!(resolve(Some(&book), rank), expected);
            assert_eq!(resolve(None, rank), expected);
        }
        let ab = book
            .heroes
            .get_mut(hero.hero_id)
            .unwrap()
            .abilities
            .get_mut(ab.ability_id)
            .unwrap();
        *ab.vars.get_mut(key).unwrap().ranks.last_mut().unwrap() = expected * 2.;
        assert_eq!(resolve(Some(&book), ranks), expected * 2.);
        assert_eq!(resolve(Some(&book), 1), expected);
    }
}

#[test]
fn kestrel_trap_uses_the_loaded_arming_time_and_both_radii() {
    use crate::heroes::engine::{KitEffect, KitEffectKind};
    let hero = &super::KESTREL;
    let mut book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
    let vars = &mut book
        .heroes
        .get_mut(hero.hero_id)
        .unwrap()
        .abilities
        .get_mut(hero.b.ability_id)
        .unwrap()
        .vars;
    assert_eq!(vars["GracePeriodAtStart"].ranks, [0.7; 5]);
    assert_eq!(vars["TrapArmDuration"].ranks, [1.2; 5]);
    vars.get_mut("TrapArmDuration").unwrap().ranks[1] = 0.5;
    vars.get_mut("TrapAOESize").unwrap().ranks[1] = 4.;
    let (mut w, ..) = prepare_hero_matchup(hero, 7);
    std::sync::Arc::make_mut(&mut w.abilities).hero_kits = Some(book);
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    hero.b.custom_exec.unwrap()(&mut ctx, AbilitySlot::B, 2, CastTarget::SelfCast).unwrap();
    assert!(w.entities.spells::<KitEffect>().any(|e| matches!(e.kind,
        KitEffectKind::TrapZone {armed_at, trigger_radius: 4., blast_radius: 4., ..}
        if armed_at == w.tick + crate::TICK_HZ / 2)));
}

#[test]
fn native_passives_and_ammo_resolve_every_bound_rank_before_fallback() {
    use crate::heroes::engine::EvalInputs;
    let book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
    let mut checked = [0; 3];
    for hero in all_specs() {
        for ab in [&hero.a, &hero.b, &hero.c] {
            for (idx, value) in [
                ab.passive_bonus.map(|(_, v)| v),
                Some(ab.charges),
                Some(ab.between_charges_cd),
            ]
            .into_iter()
            .enumerate()
            {
                let Some(value) = value else { continue };
                let Some(name) = value.var_name else { continue };
                let Some(row) = book
                    .hero_by_type(hero.type_id)
                    .and_then(|h| h.abilities.get(ab.ability_id))
                    .and_then(|a| a.vars.get(name))
                else {
                    // Skye C has no CHARGES row in the shipped table.
                    assert_eq!((ab.ability_id, name), ("Ability__Skye__C", "CHARGES"));
                    continue;
                };
                assert!(!row.ranks.is_empty());
                for (i, base) in row.ranks.iter().enumerate() {
                    let rank = i as u8 + 1;
                    assert_eq!(*base, value.ranks[i], "{}", ab.ability_id);
                    for cp in [0., 100., 500.] {
                        let inputs = EvalInputs {
                            cp,
                            ..Default::default()
                        };
                        assert_eq!(
                            value.resolve(Some(&book), hero.type_id, ab.ability_id, rank, inputs),
                            value.resolve(None, hero.type_id, ab.ability_id, rank, inputs),
                            "{} {name}",
                            ab.ability_id
                        );
                    }
                }
                checked[idx] += 1;
            }
        }
    }
    assert_eq!(checked, [6, 3, 3]);
}

#[test]
fn loaded_ammo_passive_and_recast_interval_reach_the_live_kit() {
    let mut book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
    for (hero, slot, name, value) in [
        (&super::BARON, &super::BARON.a, "Charges", 3.),
        (
            &super::BARON,
            &super::BARON.c,
            "Passive Attack Range Bonus",
            0.75,
        ),
        (&super::REZA, &super::REZA.b, "COOLDOWN2", 0.75),
    ] {
        let ability = book
            .heroes
            .get_mut(hero.hero_id)
            .unwrap()
            .abilities
            .get_mut(slot.ability_id)
            .unwrap();
        ability.vars.get_mut(name).unwrap().ranks[0] = value;
    }
    let (mut world, actor, ..) = prepare_hero_matchup(&super::BARON, 81);
    std::sync::Arc::make_mut(&mut world.abilities).hero_kits = Some(book);
    world.entities.set_ability_ranks(0, [1, 1, 1]);
    assert_eq!(
        world.ability_charge_capacity(actor, AbilitySlot::A),
        Some(3)
    );
    assert_eq!(world.kit_bonus_stats(0).attack_range, 0.75);
    world.entities[0].type_id = super::REZA.type_id;
    world
        .command(
            actor,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 27., y: 0. }),
            },
        )
        .unwrap();
    for _ in 0..crate::TICK_HZ {
        if world.step().iter().any(|e| matches!(e, Event::Combat(CombatEvent::Cast { source, slot: AbilitySlot::B, .. }) if *source == actor)) {
            assert_eq!(world.entities.cooldown(0)[1], world.tick + 15);
            return;
        }
    }
    panic!("Reza did not release B");
}

#[test]
fn krul_projectile_snapshots_the_loaded_stack_count_at_each_rank() {
    use crate::heroes::engine::{KitEffect, KitEffectKind, ProjectileImpact};
    for (rank, expected) in [(1, 2), (2, 3), (3, 4), (3, 6)] {
        let (mut world, ..) = prepare_hero_matchup(&super::KRUL, 8);
        let mut book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
        if expected == 6 {
            let hero = book.heroes.get_mut(super::KRUL.hero_id).unwrap();
            let ability = hero.abilities.get_mut(super::KRUL.c.ability_id).unwrap();
            ability.vars.get_mut("Stacks Applied").unwrap().ranks[2] = 6.;
        }
        std::sync::Arc::make_mut(&mut world.abilities).hero_kits = Some(book);
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        super::KRUL.c.custom_exec.unwrap()(
            &mut ctx,
            AbilitySlot::C,
            rank,
            CastTarget::Point(Position { x: 30., y: 0. }),
        )
        .unwrap();
        assert!(
            world
                .entities
                .spells::<KitEffect>()
                .any(|effect| matches!(effect.kind,
            KitEffectKind::Projectile {impact: ProjectileImpact::KrulHellrazor {apply_stacks,..},..}
                if apply_stacks==expected))
        );
    }
}

pub(super) fn prepare_hero_matchup(spec: &HeroKitSpec, seed: u64) -> (World, u32, u32, u32) {
    let mut w = World::new(seed, 10);
    w.enable_builtin_hero_kits();

    let hero_idx = 0usize;
    let hero_team = w.entities[hero_idx].team;
    let ally_idx = w
        .entities
        .iter()
        .position(|e| {
            e.kind == Kind::Hero && e.team == hero_team && e.id != w.entities[hero_idx].id
        })
        .expect("ally hero");
    let enemy_idx = w
        .entities
        .iter()
        .position(|e| e.kind == Kind::Hero && e.team != hero_team)
        .expect("enemy hero");

    for (idx, pos) in [
        (hero_idx, Position { x: 24.0, y: 0.0 }),
        (ally_idx, Position { x: 25.5, y: 0.5 }),
        (enemy_idx, Position { x: 26.5, y: 0.0 }),
    ] {
        w.entities.set_position(idx, pos);
        w.entities.set_vitals(
            idx,
            crate::ActorVitals {
                hp: 4000.0,
                max_hp: 4000.0,
                energy: 2000.0,
                max_energy: 2000.0,
            },
        );
    }

    w.entities[hero_idx].type_id = spec.type_id;
    let mut prog = w.entities.progression(hero_idx);
    prog.level = 12;
    prog.skill_points = 12;
    prog.ability_ranks = [0; 3];
    w.entities.set_progression(hero_idx, prog);
    let hero = &mut w.entities[hero_idx];
    hero.item_stats.crystal = 150.0;
    hero.item_stats.bonus_weapon = 120.0;
    *w.entities.bonus_hp_mut(hero_idx) = 400.0;

    let hid = w.entities[hero_idx].id;
    let aid = w.entities[ally_idx].id;
    let eid = w.entities[enemy_idx].id;
    (w, hid, aid, eid)
}

#[test]
fn fortress_packmates_charges_in_range_and_holds_two_seconds_after_separation() {
    let (mut world, ..) = prepare_hero_matchup(kit_spec_by_hero_id("Fortress").unwrap(), 259);
    let team = world.entities[0].team;
    let indices: Vec<_> = world
        .entities
        .iter()
        .enumerate()
        .filter(|(i, e)| *i != 0 && e.team == team && e.kind == Kind::Hero)
        .map(|(i, _)| i)
        .collect();
    let origin = world.entities.position(0);
    for &ally in &indices {
        world.entities.set_position(
            ally,
            Position {
                x: origin.x + 6.,
                y: origin.y,
            },
        );
    }
    let sample = |w: &mut World, tick, distance| {
        w.tick = tick;
        w.entities.set_position(
            indices[0],
            Position {
                x: origin.x + distance,
                y: origin.y,
            },
        );
        w.tick_hero_kits(&mut vec![]);
        w.kit_bonus_stats(0).move_speed_flat
    };
    assert_eq!(sample(&mut world, 1, 4.), 0.);
    assert_eq!(sample(&mut world, 20, 4.1), 0.);
    assert_eq!(sample(&mut world, 21, 4.), 0.);
    assert_eq!(sample(&mut world, 40, 4.), 0.);
    assert_eq!(sample(&mut world, 41, 4.), 1.7);
    assert_eq!(sample(&mut world, 80, 4.1), 1.7);
    assert_eq!(sample(&mut world, 81, 4.1), 0.);
    assert_eq!(sample(&mut world, 82, 3.), 0.);
    assert_eq!(sample(&mut world, 102, 3.), 1.7);
    assert_eq!(sample(&mut world, 103, 6.), 1.7);
    assert_eq!(sample(&mut world, 141, 3.), 1.7);
    assert_eq!(sample(&mut world, 145, 5.), 1.7);
    world.kit_on_death(0);
    assert_eq!(sample(&mut world, 146, 3.), 0.);
}

#[test]
fn minion_pursuit_waits_for_knockback_landing() {
    let data = GameData::builtin();
    let mut world = World::from_data(440, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
    world.select_hero(0, "Inara", data).unwrap();
    world.use_blitz().unwrap();
    world.install_map_data(data).unwrap();
    world.enable_builtin_hero_kits();
    step_ticks(&mut world, 10 * crate::TICK_HZ as usize);
    let idx = world
        .entities
        .iter()
        .position(|unit| {
            unit.team == 1 && unit.type_id == halcyon_data::EntityTemplate::LeadMinion.as_raw()
        })
        .unwrap();
    let before = world.entities.position(idx);
    let mut events = vec![];
    let from = Position {
        x: before.x + 1.,
        y: before.y,
    };
    HeroKitContext::new(&mut world, &mut events, 0).knockback(idx, from, 3., 0.);
    let landing = world.entities.position(idx);
    assert!(landing.dist(before) > 1.);
    for _ in 0..4 {
        world.step();
        assert_eq!(world.entities.position(idx), landing);
    }
    world.step();
    assert_ne!(world.entities.position(idx), landing);
}

#[test]
fn aral_ringo_split_skips_a_hidden_or_untargetable_first_candidate() {
    let data = GameData::builtin();
    for hidden in [true, false] {
        let mut world = World::from_data(3, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Ringo", data).unwrap();
        world.use_aral_lane().unwrap();
        world.enable_builtin_hero_kits();
        world
            .set_named_talent(
                1,
                Some(("Talent_Ringo_BulletSplit", NonZeroU8::new(10).unwrap())),
                data,
            )
            .unwrap();
        for (index, x) in [(0, 0.), (1, 2.), (3, 4.), (5, 5.)] {
            world.entities.set_position(index, Position { x, y: 2. });
        }
        let mut events = Vec::new();
        let mut candidate = HeroKitContext::new(&mut world, &mut events, 3);
        if hidden {
            candidate.set_stealth(3, crate::StealthKind::TakaSmokeBomb, 4., 1., 0.);
            assert!(!world.visible_index(0, 3));
        } else {
            candidate.set_untargetable(3, 4.);
            assert!(world.is_untargetable(3));
        }
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        let split = super::ringo_split_shot(&mut ctx, 1, 100.).unwrap();
        assert_eq!(split.cast().target, CastTarget::Entity(6));
    }
}

#[test]
fn ally_barriers_allow_range_leeway_only_at_release() {
    for (hero, slot, range) in [
        ("Viola", AbilitySlot::A, 11.0),
        ("Lorelai", AbilitySlot::C, 12.0),
    ] {
        for (drift, released) in [(1.5, true), (1.51, false)] {
            let spec = kit_spec_by_hero_id(hero).unwrap();
            let (mut world, caster, ally, _) = prepare_hero_matchup(spec, 156);
            let recipient = world.index(ally).unwrap();
            world.entities[0].bot = false;
            world.entities[recipient].bot = false;
            world.command(caster, Command::Learn(slot)).unwrap();
            let target = CastTarget::Entity(ally);
            let cast = Command::Cast { slot, target };
            let start_limit = world.entities.position(0).x + range + 0.75;
            let position = |offset| Position {
                x: start_limit + offset,
                y: 0.0,
            };
            world.entities.set_position(recipient, position(0.01));
            assert!(!world.can_cast(0, slot, target));
            assert_eq!(world.command(caster, cast), Err("cast out of range"));
            world.entities.set_position(recipient, position(0.0));
            assert!(world.can_cast(0, slot, target));
            world.command(caster, cast).unwrap();
            world.entities.set_position(recipient, position(drift));
            let ticks = (world.entities.cast(0).unwrap().release - world.tick).max(1);
            let events = step_ticks(&mut world, ticks as usize);
            assert_eq!(events.iter().any(|event| matches!(
                event, Event::Combat(CombatEvent::CastReleased { source, .. }) if *source == caster
            )), released, "{hero}");
            assert_eq!(events.iter().any(|event| matches!(
                event, Event::Combat(CombatEvent::CastCancelled { source, .. }) if *source == caster
            )), !released, "{hero}");
            assert_eq!(
                world.entities.status(recipient).barrier > 0.0,
                released,
                "{hero}"
            );
            assert_eq!(world.entities.energy(0) < 2000.0, released, "{hero}");
            assert_eq!(
                world.entities.cooldown(0)[slot.idx()] > world.tick,
                released,
                "{hero}"
            );
        }
    }
}

#[test]
fn directional_channels_use_the_whole_ray_and_integrate_the_native_dps() {
    use crate::heroes::engine::KitEffect;
    // CE Joule C: CHANNEL_TIME=1.5, TICKS_PER_SECOND=6, DAMAGE_PER_SEC=600.
    // CE SAW B: Channel_Duration=2, TicksDuringChannel=6, DPS=140.
    for (name, slot, schedule, per_hit) in [
        (
            "Joule",
            AbilitySlot::C,
            &[1, 4, 7, 11, 14, 17, 21, 24, 27][..],
            100.,
        ),
        (
            "SAW",
            AbilitySlot::B,
            &[1, 7, 14, 21, 27, 34][..],
            280. / 6.,
        ),
    ] {
        let (mut world, source, _, close) =
            prepare_hero_matchup(kit_spec_by_hero_id(name).unwrap(), 242);
        let team = world.entities[world.index(close).unwrap()].team;
        let mut targets = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, a)| a.team == team && a.kind == Kind::Hero && a.id != close)
            .map(|(idx, _)| idx)
            .collect::<Vec<_>>();
        targets.truncate(2);
        let far = world.entities[targets[0]].id;
        let off = world.entities[targets[1]].id;
        world
            .entities
            .set_position(targets[0], Position { x: 34., y: 0. });
        world
            .entities
            .set_position(targets[1], Position { x: 32., y: 3. });
        world.entities[0].item_stats.crystal = 0.;
        for victim in [close, far, off] {
            let idx = world.index(victim).unwrap();
            world.entities[idx].stats.shield = 0.;
            world.entities.set_max_hp(idx, 4000.);
            world.entities.set_hp(idx, 4000.);
        }
        let mut events = vec![];
        world
            .kit_execute_release(
                0,
                slot,
                1,
                CastTarget::Point(Position { x: 25., y: 0. }),
                &mut events,
            )
            .unwrap();
        let mut times = vec![];
        for tick in 1..=45 {
            world.tick = tick;
            events.clear();
            world.advance_spell_family::<KitEffect>(&mut events);
            let mut victims = vec![];
            for event in &events {
                match event {
                    Event::Combat(CombatEvent::ChannelPulse { source: id, .. })
                        if *id == source =>
                    {
                        times.push(tick)
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: id,
                        target,
                        amount,
                        ..
                    }) if *id == source && [close, far, off].contains(target) => {
                        assert!((*amount - per_hit).abs() < 0.001, "{name} {tick} {amount}");
                        victims.push(*target);
                    }
                    _ => {}
                }
            }
            if schedule.contains(&tick) {
                assert_eq!(victims, [close, far], "{name} at {tick}");
            } else {
                assert!(victims.is_empty(), "{name} at {tick}");
            }
        }
        assert_eq!(times, schedule);
    }
}

#[test]
fn joule_heavy_plating_follows_walk_and_basic_attack_facing() {
    let spec = kit_spec_by_hero_id("Joule").unwrap();
    let (mut world, joule, _, enemy) = prepare_hero_matchup(spec, 156);
    let enemy_index = world.index(enemy).unwrap();
    world.entities[0].bot = false;
    world.entities[enemy_index].bot = false;
    world.entities[0].stats.range = 2.;
    world
        .command(joule, Command::MoveTo(Position { x: 25., y: 0. }))
        .unwrap();
    world.step();
    world.command(joule, Command::Stop).unwrap();
    let origin = world.entities.position(0);
    assert!(origin.x > 24.);
    let front = Position {
        x: origin.x + 1.,
        y: origin.y,
    };
    let side = Position {
        x: origin.x,
        y: origin.y + 1.,
    };
    let rear = Position {
        x: origin.x - 1.,
        y: origin.y,
    };
    let rear_side = Position {
        x: origin.x - 1.,
        y: origin.y + 1.,
    };
    let hit_from = |world: &mut World, point, school, expected: f32| {
        world.entities.set_position(enemy_index, point);
        let before = world.entities.hp(0);
        let mut events = Vec::new();
        world.hurt(enemy, 1, 0, 100., school, &mut events);
        assert!((before - world.entities.hp(0) - expected).abs() < 0.001);
    };
    use crate::DamageSchool::{Crystal, True, Weapon};
    hit_from(&mut world, front, Weapon, 70.);
    hit_from(&mut world, side, Crystal, 70.);
    hit_from(&mut world, rear_side, Weapon, 75.);
    hit_from(&mut world, origin, True, 75.);
    hit_from(&mut world, rear, Weapon, 100.);
    world.command(joule, Command::Attack(enemy)).unwrap();
    world.step();
    world.command(joule, Command::Stop).unwrap();
    hit_from(&mut world, rear, Weapon, 70.);
    hit_from(&mut world, front, Weapon, 100.);
}

#[test]
fn baron_mortar_carries_only_bonus_weapon_scaling_into_the_applied_slow() {
    for (bonus, expected) in [(0., 0.1), (120., 0.22)] {
        let (mut world, source, _, target) =
            prepare_hero_matchup(kit_spec_by_hero_id("Baron").unwrap(), 77);
        let victim = world.index(target).unwrap();
        world.entities[victim].type_id = halcyon_data::EntityTemplate::Ringo.as_raw();
        world.entities[0].item_stats.bonus_weapon = bonus;
        world.entities[0].stats.weapon = 80. + bonus;
        let aim = CastTarget::Point(world.entities.position(victim));
        world
            .kit_execute_release(0, AbilitySlot::A, 1, aim, &mut Vec::new())
            .unwrap();
        let events = step_ticks(&mut world, 28);
        let slow = events
            .iter()
            .find_map(|event| match *event {
                Event::HeroAbility(crate::HeroAbilityEvent::BaronMortarSlow {
                    source: owner,
                    target: hit,
                    amount,
                    seconds,
                    ..
                }) if (owner, hit) == (source, target) => Some((amount, seconds)),
                _ => None,
            })
            .unwrap();
        assert!((slow.0 - expected).abs() < 1e-6);
        assert_eq!(slow.1, 2.2);
        let factor = world.entities.status(victim).active_slow_factor(world.tick);
        assert!((factor - (1. - expected)).abs() < 1e-6);
    }
}

#[test]
fn baron_rocket_launcher_uses_distinct_primary_and_splash_weapon_ratios() {
    let data = GameData::builtin();
    let mut world = World::from_data(77, 6, data).unwrap();
    world.assign_teams(&[0, 1, 1, 0, 0, 1]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Baron", data).unwrap();
    for (index, x, y) in [(0, 24., 0.), (1, 25., 0.), (2, 25., 1.)] {
        world.entities[index].bot = false;
        world.entities.set_position(index, Position { x, y });
    }
    world.entities[1].stats.armor = 50.;
    world.entities[2].stats.armor = 0.;
    let weapon_power = world.entities[0].stats.weapon;
    let source = world.entities[0].id;
    let target = world.entities[1].id;
    let nearby = world.entities[2].id;
    world.command(source, Command::Attack(target)).unwrap();

    let mut primary = Vec::new();
    let mut splash = Vec::new();
    for event in step_ticks(&mut world, 15) {
        if let Event::Combat(CombatEvent::Damage {
            source: attacker,
            target: victim,
            amount,
            ..
        }) = event
            && attacker == source
        {
            if victim == target {
                primary.push(amount);
            } else if victim == nearby {
                splash.push(amount);
            }
        }
    }
    assert_eq!(primary.len(), 1);
    assert_eq!(splash.len(), 1);
    assert!((primary[0] - weapon_power * 1.25 / 1.5).abs() < 0.001);
    assert!((splash[0] - weapon_power * 0.9).abs() < 0.001);
}

#[test]
fn standard_blitz_baron_splash_reaches_the_edge_of_a_lane_minion() {
    let data = GameData::builtin();
    let mut world = World::from_data(77, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 1, 0, 0, 1]).unwrap();
    world.select_hero(0, "Baron", data).unwrap();
    world.use_blitz().unwrap();
    world.install_map_data(data).unwrap();
    world
        .entities
        .set_position(1, Position { x: -0.5384, y: 8. });
    let unit = world.blitz_state().unwrap().units.rows[2];
    let mut events = Vec::new();
    for y in [5.5, 4.5] {
        world.spawn_lane_minion(1, unit, Position { x: -0.5, y }, &mut events);
    }
    let near = world.entities.len() - 2;
    let hp = world.entities.hp(near);
    let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
    super::baron_rocket_splash(&mut ctx, 1, 90.);
    assert!(world.entities.hp(near) < hp);
    assert_eq!(world.entities.hp(near + 1), hp);
}

#[test]
fn standard_blitz_baron_basic_cadence_scales_without_adjusting_other_heroes() {
    let data = GameData::builtin();
    let mut world = World::from_data(77, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 1, 0, 0, 1]).unwrap();
    world.select_hero(0, "Baron", data).unwrap();
    world.select_hero(1, "Ringo", data).unwrap();
    world.use_blitz().unwrap();
    world.install_map_data(data).unwrap();
    world.enable_builtin_hero_kits();
    assert_eq!(world.basic_attack_interval(0, 0.), 22);
    // Baron stat_308 = 0.90 AS scaling weight: ceil(23*0.1 + (23/1.58)*0.9) = 16.
    assert_eq!(world.basic_attack_interval(0, 0.50), 16);
    assert_eq!(world.basic_attack_interval(1, 0.), 14);
}

#[test]
fn standard_blitz_baron_rocket_checks_neighbors_when_live_primary_is_hit() {
    let data = GameData::builtin();
    for (enter, dead_source, dead_primary) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut world = World::from_data(77, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 1, 0, 0, 1]).unwrap();
        world.select_hero(0, "Baron", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        world.enable_builtin_hero_kits();
        for _ in 0..20 * crate::TICK_HZ {
            world.step();
        }
        let minion = world
            .entities
            .iter()
            .position(|actor| actor.team == 1 && actor.kind == crate::Kind::Minion)
            .expect("first enemy wave has spawned");
        for (i, x, y) in [
            (0, -3., 4.5),
            (1, 0., 4.5),
            (minion, 0., if enter { 9. } else { 5.5 }),
        ] {
            world.entities.set_position(i, Position { x, y });
        }
        let source = world.entities[0].id;
        let primary = world.entities[1].id;
        let neighbor = world.entities[minion].id;
        world.command(source, Command::Attack(primary)).unwrap();
        let mut released = None;
        for _ in 0..crate::TICK_HZ {
            let events = world.step();
            if events.iter().any(|event| {
                matches!(
                    event, Event::Combat(CombatEvent::Attack { source: a, target: b, .. })
                    if (*a, *b) == (source, primary)
                )
            }) {
                assert!(!events.iter().any(|event| matches!(
                    event, Event::Combat(CombatEvent::Damage { source: a, .. }) if *a == source
                )));
                released = Some(world.tick);
                break;
            }
        }
        let released = released.expect("Baron must release an attack");
        world.command(source, Command::Stop).unwrap();
        let mut launched = false;
        for _ in 0..crate::TICK_HZ {
            let events = world.step();
            if events.iter().any(|event| {
                matches!(event,
                    Event::Combat(CombatEvent::BaronProjectile {source: a,target:b,release_tick, .. })
                      if (*a,*b,*release_tick)==(source,primary,released)
                )
            }) {
                assert_eq!(world.tick - released, 6);
                launched = true;
                break;
            }
        }
        assert!(launched, "Baron must launch after its windup");
        world.entities.set_position(
            minion,
            Position {
                x: 0.,
                y: if enter { 5.5 } else { 9. },
            },
        );
        if dead_source {
            world.apply_true_damage(source, 10_000.);
        }
        if dead_primary {
            world.apply_true_damage(primary, 10_000.);
        }
        let mut direct_tick = None;
        let mut splash_tick = None;
        for _ in 0..crate::TICK_HZ {
            for event in world.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source: attacker,
                    target,
                    ..
                }) = event
                    && attacker == source
                {
                    if target == primary {
                        assert!(direct_tick.replace(world.tick).is_none());
                    } else if target == neighbor {
                        assert!(splash_tick.replace(world.tick).is_none());
                    }
                }
            }
        }
        assert_eq!(direct_tick.is_some(), !dead_primary);
        assert_eq!(splash_tick, if enter { direct_tick } else { None });
    }
}

fn pick_target(
    targeting: CastTargeting,
    enemy_id: u32,
    ally_id: u32,
    enemy_pos: Position,
) -> CastTarget {
    match targeting {
        CastTargeting::InstantSelf => CastTarget::SelfCast,
        CastTargeting::TargetEnemy
        | CastTargeting::TargetEnemyHero
        | CastTargeting::TargetAnyHero => CastTarget::Entity(enemy_id),
        CastTargeting::TargetAlly => CastTarget::Entity(ally_id),
        CastTargeting::TargetAllyOrSelf => CastTarget::SelfCast,
        CastTargeting::GroundPoint
        | CastTargeting::Directional
        | CastTargeting::TargetLocationOrEntity => CastTarget::Point(enemy_pos),
    }
}

#[test]
fn blackfeather_heartthrob_basic_strikes_follow_crystal_ratio_and_target_cap() {
    use crate::ecs::score::DamageSchool;
    use crate::heroes::engine::HeroKitContext;

    let spec = kit_spec_by_hero_id("Blackfeather").unwrap();
    let on_attack = spec.perk.on_basic_attack.unwrap();
    for (target_kind, level, cp, expected_per_stack, cap) in [
        (Kind::Hero, 1, 0., 5., 5),
        (Kind::Hero, 12, 15., 12.7, 5),
        (Kind::Minion, 1, 15., 7.7, 2),
        (Kind::Neutral, 12, 0., 10., 2),
    ] {
        let (mut world, _, _, target) = prepare_hero_matchup(spec, 31);
        let index = world.index(target).unwrap();
        world.entities[index].kind = target_kind;
        world.entities.set_level(0, level);
        world.entities[0].item_stats.crystal = cp;
        let mut events = Vec::new();
        for hit in 1_u8..=6 {
            let (damage, school) = on_attack(
                &mut HeroKitContext::new(&mut world, &mut events, 0),
                index,
                1.,
                false,
            );
            assert_eq!(school, DamageSchool::Crystal);
            assert_eq!(
                world.kit_mark_stacks(target, marks::HEARTTHROB),
                hit.min(cap)
            );
            let paid = if target_kind == Kind::Minion {
                hit - 1
            } else {
                hit
            };
            assert_eq!(damage, f32::from(paid.min(cap)) * expected_per_stack);
        }
    }
}

pub(super) fn step_ticks(w: &mut World, n: usize) -> Vec<Event> {
    let mut out = Vec::new();
    for _ in 0..n {
        out.extend(w.step());
    }
    out
}

fn horizontal_dashes(events: &[Event], source: u32) -> Vec<(f32, f32, f32, f32)> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: crate::ForcedMoveKind::Dash,
                origin,
                destination,
                speed,
                duration_seconds,
                ..
            }) if actor == source => {
                assert_eq!(origin.y, destination.y);
                Some((origin.x, destination.x, speed, duration_seconds))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn amael_and_inara_recasts_scale_dash_speed_to_travel_distance() {
    // Original ARAL 0403 endpoints and the same actor's following 042E
    // give the horizontal distances below. The client includes terrain Y
    // in speed. Compare its horizontal component with the 2D simulation.
    for (name, slot, rank, distance, elevation, wire_speed, seconds) in [
        // 8033dd36 server records 4099, 29529 and 33711.
        (
            "Amael",
            AbilitySlot::A,
            1,
            10.,
            0.037398_f32,
            33.333565_f32,
            0.3,
        ),
        (
            "Amael",
            AbilitySlot::A,
            4,
            8.123339,
            0.042884,
            27.078173,
            0.3,
        ),
        ("Amael", AbilitySlot::A, 5, 11., 0.037398, 36.666874, 0.3),
        // b98d3255 server record 17615.
        ("Inara", AbilitySlot::C, 1, 2., 0.037398, 10.001759, 0.2),
    ] {
        let (mut world, source, _, _) =
            prepare_hero_matchup(kit_spec_by_hero_id(name).unwrap(), 17);
        world.entities.set_position(0, Position { x: 0., y: 0. });
        world
            .kit_execute_release(0, slot, rank, CastTarget::SelfCast, &mut Vec::new())
            .unwrap();
        world.tick += 2 * crate::TICK_HZ;
        let mut events = Vec::new();
        world
            .kit_execute_release(
                0,
                slot,
                rank,
                CastTarget::Point(Position { x: distance, y: 0. }),
                &mut events,
            )
            .unwrap();
        let [(from, to, speed, duration)] = horizontal_dashes(&events, source)
            .try_into()
            .expect("one dash on second cast");
        let travel = to - from;
        assert!(
            (travel - distance).abs() < 0.0001,
            "{name} distance {travel}"
        );
        assert!(
            (speed.hypot(elevation / seconds) - wire_speed).abs() < 0.0001,
            "{name} speed {speed}"
        );
        assert!(
            (duration - seconds).abs() < 0.0001,
            "{name} duration {duration}"
        );
    }
}

#[test]
fn amael_b_backsteps_then_hits_once_on_the_forward_dash() {
    // 8033dd36 server records 4265, 4268, 4361. The aim was 6.174 units
    // away. The two planar legs measured 2 and 9 units along that axis.
    let (mut world, source, _, target) =
        prepare_hero_matchup(kit_spec_by_hero_id("Amael").unwrap(), 4265);
    let victim = world.index(target).unwrap();
    let before = world.entities.hp(victim);
    let mut events = Vec::new();
    world
        .kit_execute_release(
            0,
            AbilitySlot::B,
            1,
            CastTarget::Point(Position { x: 30.174, y: 0. }),
            &mut events,
        )
        .unwrap();
    assert_eq!(horizontal_dashes(&events, source), [(24., 22., 20., 0.1)]);
    assert_eq!(world.entities.hp(victim), before);
    world.entities[victim].bot = false;
    let windup = step_ticks(&mut world, 5);
    assert!(horizontal_dashes(&windup, source).is_empty());
    assert_eq!(world.entities.hp(victim), before);
    assert_eq!(world.entities.position(0), Position { x: 22., y: 0. });
    let release = world.step();
    assert_eq!(horizontal_dashes(&release, source), [(22., 31., 45., 0.2)]);
    assert_eq!(world.entities.hp(victim), before);
    let sweep = step_ticks(&mut world, 4);
    assert_eq!(world.entities.position(0), Position { x: 31., y: 0. });
    assert!(world.entities.hp(victim) < before);
    // The setup grants 120 bonus weapon power. One contact has two
    // damage components and only the first owns a reveal pair.
    let parts: Vec<_> = sweep
        .iter()
        .filter_map(|e| match e {
            Event::Combat(CombatEvent::Damage {
                source: caster,
                target: hit,
                effect: crate::ImpactEffect::AmaelDash { reveal },
                presentation: Some(damage),
                ..
            }) if *caster == source && *hit == target => Some((damage.school, reveal.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(
        parts,
        [
            (crate::DamageSchool::Weapon, true),
            (crate::DamageSchool::Crystal, false)
        ]
    );
    assert!(horizontal_dashes(&sweep, source).is_empty());
}

#[test]
fn amael_pump_it_up_boosts_weapon_and_stuns_on_the_next_ability_hit() {
    use crate::heroes::engine::BuffStatKind;

    let spec = kit_spec_by_hero_id("Amael").unwrap();
    let (mut world, source, _, target) = prepare_hero_matchup(spec, 31);
    let target_index = world.index(target).unwrap();
    world.entities[target_index].bot = false;
    for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
        world.command(source, Command::Learn(slot)).unwrap();
    }
    let caster_position = Position { x: 24., y: 0. };
    let target_position = Position { x: 26.5, y: 0. };
    let cast = |world: &mut World, slot| {
        world
            .command(
                source,
                Command::Cast {
                    slot,
                    target: CastTarget::Point(target_position),
                },
            )
            .unwrap();
    };
    cast(&mut world, AbilitySlot::B);
    assert!((0..50).any(|_| {
        world.step();
        world
            .entities
            .hero_kit(0)
            .is_some_and(|kit| kit.counters[0] == 1)
    }));

    world.entities.set_position(0, caster_position);
    cast(&mut world, AbilitySlot::A);
    step_ticks(&mut world, 30);
    assert_eq!(world.entities.hero_kit(0).unwrap().counters[0], 1);
    assert_eq!(world.amael_empower_meter(source), 1);
    cast(&mut world, AbilitySlot::A);
    assert!((0..50).any(|_| {
        world.step();
        world
            .entities
            .hero_kit(0)
            .is_some_and(|kit| kit.counters[0] == 0)
    }));
    assert_eq!(world.amael_empower_meter(source), 0);
    let kit = world.entities.hero_kit(0).unwrap();
    let buff = kit
        .buffs
        .iter()
        .find(|buff| buff.stat == BuffStatKind::WeaponPowerFlat)
        .unwrap();
    assert_eq!(buff.amount, 30.);
    assert_eq!(buff.until, world.tick + 6 * crate::TICK_HZ);

    world.entities.set_position(target_index, target_position);
    world.entities.set_position(0, caster_position);
    cast(&mut world, AbilitySlot::C);
    assert!((0..50).any(|_| {
        world.step();
        world.entities.status(target_index).stun.active(world.tick)
    }));
    assert_eq!(
        world.entities.status(target_index).stun.until(),
        world.tick + 3 * crate::TICK_HZ / 2
    );
    assert_eq!(world.entities.hero_kit(0).unwrap().counters[0], 1);
}

#[test]
fn lance_and_leo_basic_cleave_stays_in_front_of_the_attack() {
    let data = GameData::builtin();
    for (hero, direction) in [("Lance", 1.0), ("Leo", -1.0)] {
        let mut world = World::from_data(421, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.use_aral_lane().unwrap();
        world.select_hero(0, hero, data).unwrap();
        world.entities[0].bot = false;
        world.entities.set_position(0, Position { x: 24., y: 0. });
        let source = world.entities[0].id;
        let mut spawn_target = |offset: f32| {
            let pos = Position {
                x: 24. + offset * direction,
                y: 0.,
            };
            let id = world.spawn(1, Kind::Minion, 1, pos, false);
            let index = world.index(id).unwrap();
            world.entities[index].stats.weapon = 0.;
            id
        };
        let primary = spawn_target(1.0);
        let ahead = spawn_target(1.6);
        let behind = spawn_target(-0.8);

        world.command(source, Command::Attack(primary)).unwrap();
        let events = step_ticks(&mut world, 10);
        let damaged: BTreeSet<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source: attacker,
                    target,
                    amount,
                    ..
                }) if *attacker == source && *amount > 0. => Some(*target),
                _ => None,
            })
            .collect();
        assert!(
            !damaged.contains(&behind),
            "{hero} cleaved behind the attacker"
        );
        assert_eq!(damaged, BTreeSet::from([primary, ahead]), "{hero}");
    }
}

#[test]
fn anka_execute_scales_with_missing_health_and_recharges_in_eight_seconds() {
    use crate::ecs::score::DamageSchool;

    let data = GameData::builtin();
    let mut world = World::from_data(77, 2, data).unwrap();
    world.assign_teams(&[0, 1]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Anka", data).unwrap();
    world.entities[0].bot = false;
    world.entities[1].bot = false;
    world.entities[1].stats.armor = 0.;
    world.entities[1].stats.shield = 0.;
    world.entities[1]
        .stats
        .physiology
        .as_mut()
        .unwrap()
        .hp_regen = 0.;
    world.entities.set_position(0, Position { x: 24., y: 0. });
    world.entities.set_position(1, Position { x: 25., y: 0. });
    world.entities.set_max_hp(1, 2000.);
    world.entities.set_hp(1, 1000.);
    let source = world.entities[0].id;
    let target = world.entities[1].id;
    world.command(source, Command::Attack(target)).unwrap();
    let mut damage = Vec::new();
    for _ in 0..10 {
        damage.extend(world.step().into_iter().filter_map(|event| match event {
            Event::Combat(CombatEvent::Damage {
                source: a,
                target: b,
                amount,
                presentation: Some(presentation),
                ..
            }) if a == source && b == target => Some((amount, presentation.school)),
            _ => None,
        }));
        if damage.len() == 2 {
            break;
        }
    }
    let [
        (basic, DamageSchool::Weapon),
        (execute, DamageSchool::Crystal),
    ] = damage.as_slice()
    else {
        panic!("expected ordinary and Execute Strike damage, got {damage:?}");
    };
    assert!((execute - (1000. + basic) * 0.20).abs() < 0.001);
    assert_eq!(
        world.entities.hero_kit(0).unwrap().timers[0],
        world.tick + 8 * crate::TICK_HZ
    );
}

#[test]
fn batch_a_covers_exact_30_unique_heroes_and_non_empty_ids() {
    let specs = all_specs();
    assert_eq!(specs.len(), 61, "Batch A + B must register exact 61 heroes");

    let mut tids = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for spec in &specs {
        assert!(
            tids.insert(spec.type_id),
            "duplicate type_id {}",
            spec.type_id
        );
        assert!(
            ids.insert(spec.hero_id),
            "duplicate hero_id {}",
            spec.hero_id
        );
        assert!(
            !spec.perk.id.is_empty(),
            "missing perk id for {}",
            spec.hero_id
        );
        assert!(!spec.a.ability_id.is_empty());
        assert!(!spec.b.ability_id.is_empty());
        assert!(!spec.c.ability_id.is_empty());
        assert_eq!(
            kit_spec(spec.type_id).map(|s| s.hero_id),
            Some(spec.hero_id)
        );
        assert_eq!(
            kit_spec_by_hero_id(spec.hero_id).map(|s| s.type_id),
            Some(spec.type_id)
        );
    }

    for expected in [
        "Amael",
        "Adagio",
        "Alpha",
        "Anka",
        "Ardan",
        "Baptiste",
        "Baron",
        "Blackfeather",
        "Caine",
        "Catherine",
        "Celeste",
        "Churnwalker",
        "Flicker",
        "Fortress",
        "Glaive",
        "Grace",
        "Grumpjaw",
        "Gwen",
        "Idris",
        "Inara",
        "Ishtar",
        "Joule",
        "Karas",
        "Kensei",
        "Kestrel",
        "Kinetic",
        "Koshka",
        "Hero009",
        "Lance",
        "Leo",
    ] {
        assert!(ids.contains(expected), "missing Batch A hero {expected}");
    }
}

#[test]
fn hero_kit_specs_match_shared_ability_profiles() {
    use halcyon_data::AbilitySlot as DataSlot;
    use halcyon_data::ability_profiles::hero_ability_profile;

    for spec in all_specs() {
        let prof = hero_ability_profile(spec.type_id)
            .unwrap_or_else(|| panic!("missing shared profile for {}", spec.hero_id));
        assert_eq!(
            spec.hero_id, prof.hero_id,
            "hero_id mismatch tid={}",
            spec.type_id
        );
        for (kit_slot, data_slot) in [
            (&spec.a, DataSlot::A),
            (&spec.b, DataSlot::B),
            (&spec.c, DataSlot::C),
        ] {
            let wire = prof.slot(data_slot, 0);
            assert_eq!(
                kit_slot.ability_id, wire.ability_id,
                "{} {:?} ability_id mismatch",
                spec.hero_id, data_slot
            );
            assert!(
                kit_slot
                    .cooldown
                    .var_name
                    .is_some_and(|v| v.eq_ignore_ascii_case(wire.cooldown_var)),
                "{} {:?} cooldown var mismatch: {:?} vs {}",
                spec.hero_id,
                data_slot,
                kit_slot.cooldown.var_name,
                wire.cooldown_var
            );
            assert_eq!(
                kit_slot.cooldown.ranks, wire.cooldowns,
                "{} {:?} cooldown ranks mismatch",
                spec.hero_id, data_slot
            );
        }
    }
}

#[test]
fn talents_runtime_covers_all_189_unique_talents_and_scaling_math() {
    assert_eq!(ALL_TALENTS.len(), 189, "must cover all 189 talents");
    let mut ids = BTreeSet::new();
    let mut generic_count = 0usize;
    let mut rarities = [0usize; 4];

    for t in ALL_TALENTS {
        assert!(ids.insert(t.id), "duplicate talent id {}", t.id);
        assert_eq!(find_talent(t.id).map(|s| s.id), Some(t.id));
        match t.rarity {
            TalentRarity::Rare => rarities[0] += 1,
            TalentRarity::Epic => rarities[1] += 1,
            TalentRarity::Legendary => rarities[2] += 1,
            TalentRarity::Generic => rarities[3] += 1,
        }
        if let Some(hero) = t.hero_id {
            assert!(talent_matches_hero(t.id, hero, None).is_ok());
            let wrong = if hero == "Ringo" { "Amael" } else { "Ringo" };
            assert!(talent_matches_hero(t.id, wrong, None).is_err());
        } else {
            generic_count += 1;
            assert!(talent_matches_hero(t.id, "Amael", None).is_ok());
            assert!(talent_matches_hero(t.id, "Leo", None).is_ok());
        }
        let lvl = NonZeroU8::new(3).unwrap();
        for m in t.mods {
            let v1 = m.value_at(NonZeroU8::new(1).unwrap(), 100.0, 100.0);
            let v3 = m.value_at(lvl, 100.0, 100.0);
            assert!(
                v1.is_finite() && v3.is_finite(),
                "non-finite mod in {}",
                t.id
            );
        }
    }
    assert_eq!(generic_count, 17);
    assert!(rarities.iter().all(|&c| c > 0));

    // Verify Talent_BonusAttackSpeed, COOLDOWN_MODIFIER < 0, damage/barrier/heal/range/charges.
    let as_state = ActiveTalentState {
        id: "Talent_BonusAttackSpeed".into(),
        level: NonZeroU8::new(5).unwrap(),
    };
    let passive = talent_passive_stats(&as_state, 0.0, 0.0, None);
    assert!(passive.attack_speed > 0.0);

    let ringo_cd = ActiveTalentState {
        id: "Talent_Ringo_SpikedBrew".into(),
        level: NonZeroU8::new(3).unwrap(),
    };
    let reduced = apply_cooldown_modifier(&ringo_cd, AbilitySlot::C, 30.0, 0.0, 0.0, None);
    assert!(reduced < 30.0 && reduced > 5.0, "got {reduced}");

    let amael_cd = ActiveTalentState {
        id: "Talent_Amael_TalentC".into(),
        level: NonZeroU8::new(3).unwrap(),
    };
    let reduced_flat = apply_cooldown_modifier(&amael_cd, AbilitySlot::C, 30.0, 0.0, 0.0, None);
    assert!((reduced_flat - 16.0).abs() < 0.01, "got {reduced_flat}");

    let dmg_state = ActiveTalentState {
        id: "Talent_Amael_TalentA".into(),
        level: NonZeroU8::new(5).unwrap(),
    };
    assert!(talent_damage_multiplier(&dmg_state, AbilitySlot::A, 100.0, 100.0, None) > 1.0);

    let bar_state = ActiveTalentState {
        id: "Talent_Ardan_Vanguardian".into(),
        level: NonZeroU8::new(5).unwrap(),
    };
    assert!(talent_barrier_multiplier(&bar_state, AbilitySlot::A, 0.0, 0.0, None) > 1.0);

    let heal_state = ActiveTalentState {
        id: "Talent_Grace_UnitedFront".into(),
        level: NonZeroU8::new(5).unwrap(),
    };
    assert!(talent_heal_multiplier(&heal_state, AbilitySlot::C, 100.0, 0.0, None) > 1.0);

    let range_state = ActiveTalentState {
        id: "Talent_Ringo_LongShot".into(),
        level: NonZeroU8::new(5).unwrap(),
    };
    assert!(talent_bonus_range(&range_state, AbilitySlot::A, 0.0, 0.0, None) > 0.0);

    let charge_state = ActiveTalentState {
        id: "Talent_Grace_DoubleBenediction".into(),
        level: NonZeroU8::new(1).unwrap(),
    };
    assert!(talent_bonus_charges(&charge_state, AbilitySlot::A, 0.0, 0.0, None) >= 1);

    // Check eval_talent_mod linear scaling on known label.
    assert!(
        eval_talent_mod(
            &dmg_state.id,
            "DAMAGE_MODIFIER",
            dmg_state.level,
            0.0,
            0.0,
            None,
        )
        .is_some()
    );
}

#[test]
fn ardan_vanguard_applies_one_speed_and_barrier_to_the_recipient_at_landing() {
    use crate::{SimBuffKind, TICK_HZ};

    for self_cast in [false, true] {
        let spec = kit_spec_by_hero_id("Ardan").unwrap();
        let (mut world, caster, ally, _) = prepare_hero_matchup(spec, 12);
        let target = if self_cast { caster } else { ally };
        let index = world.entities.gameplay_index(target).unwrap();
        world.tick = 100;
        if !self_cast {
            world.entities[index].type_id = halcyon_data::EntityTemplate::Varya.as_raw();
            world
                .entities
                .set_position(index, Position { x: 28., y: 0. });
        }
        let before = world.actor_move_speed_snapshot(index);
        let mut events = Vec::new();
        world
            .kit_execute_release(
                0,
                AbilitySlot::A,
                1,
                CastTarget::Entity(target),
                &mut events,
            )
            .unwrap();
        if !self_cast {
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::ForcedMove { actor, speed, .. })
                    if *actor == caster && (*speed - 16.).abs() < 1e-5
            )));
            for _ in 0..5 {
                assert_eq!(world.entities.status(index).barrier, 0.);
                assert_eq!(
                    world.actor_move_speed_snapshot(index).effective,
                    before.effective
                );
                world.tick += 1;
                world.tick_hero_kits(&mut events);
            }
        }
        world.reconcile_sim_buffs(&mut events);
        let status = world.entities.status(index);
        assert_eq!(status.barrier, if self_cast { 110. } else { 220. });
        assert_eq!(status.barrier_until, world.tick + 2 * TICK_HZ);
        let after = world.actor_move_speed_snapshot(index);
        assert_eq!(after.flat_bonus, before.flat_bonus);
        assert!(
            (after.effective - before.effective - if self_cast { 1. } else { 2. }).abs() < 1e-4
        );
        let applied = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.target == target
                        && matches!(
                            buff.kind,
                            SimBuffKind::ArdanVanguardSpeed
                                | SimBuffKind::ArdanVanguard
                                | SimBuffKind::Barrier
                                | SimBuffKind::MoveSpeedBoost
                        ) =>
                {
                    assert_eq!(buff.source, caster);
                    assert_eq!(buff.remaining_seconds, 2.);
                    Some(buff.kind)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            applied,
            [SimBuffKind::ArdanVanguardSpeed, SimBuffKind::ArdanVanguard]
        );
        world.tick += 2 * TICK_HZ;
        assert_eq!(
            world.actor_move_speed_snapshot(index).effective,
            before.effective
        );
        assert!(world.active_actor_buffs(target).iter().all(|b| !matches!(
            b.kind,
            SimBuffKind::ArdanVanguardSpeed | SimBuffKind::ArdanVanguard
        )));
    }
}

#[test]
fn ardan_vanguard_does_not_transfer_to_the_caster_when_the_recipient_dies_in_flight() {
    let spec = kit_spec_by_hero_id("Ardan").unwrap();
    let (mut world, source, target, _) = prepare_hero_matchup(spec, 19);
    world.tick = 100;
    let mut events = Vec::new();
    world
        .kit_execute_release(
            0,
            AbilitySlot::A,
            1,
            CastTarget::Entity(target),
            &mut events,
        )
        .unwrap();
    let ally = world.entities.gameplay_index(target).unwrap();
    world.entities.set_hp(ally, 0.);
    for _ in 0..3 {
        world.tick += 1;
        world.tick_hero_kits(&mut events);
    }
    assert!(!events.iter().any(|event| matches!(
        event,
        Event::Combat(CombatEvent::BuffApplied { buff, .. })
            if buff.source == source && matches!(
                buff.kind, crate::SimBuffKind::ArdanVanguardSpeed | crate::SimBuffKind::ArdanVanguard
            )
    )));
    assert_eq!(world.entities.status(0).barrier, 0.);
}

#[test]
fn ardan_julias_gift_heals_missing_health_with_the_damage_cap() {
    use crate::ecs::score::DamageSchool;

    let data = GameData::builtin();
    for (damage, expected_healing) in [(100., 8.), (1., 0.75)] {
        let mut world = World::from_data(77, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Ardan", data).unwrap();
        world.entities.set_max_hp(0, 2000.);
        world.entities.set_hp(0, 1000.);
        let source = world.entities[1].id;
        let target = world.entities[0].id;
        let mut events = Vec::new();
        world.hurt(source, 1, 0, damage, DamageSchool::True, &mut events);
        assert!(events.iter().any(|event| {
            matches!(event, Event::Combat(CombatEvent::Heal {
                source: healer, target: beneficiary, amount, ..
            }) if *healer == target && *beneficiary == target && (*amount - expected_healing).abs() < 0.001)
        }));
        assert!((world.entities.hp(0) - (1000. + expected_healing - damage)).abs() < 0.001);
    }
}

#[test]
fn baptiste_soul_fragment_heals_with_level_and_crystal_power() {
    let data = GameData::builtin();
    for (level, crystal_bit, expected_healing) in [
        (1, false, 20.),
        (12, false, 86.),
        (1, true, 24.5),
        (12, true, 90.5),
    ] {
        let mut world = World::from_data(77, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Baptiste", data).unwrap();
        world.entities[0].bot = false;
        world.entities[1].bot = false;
        world.entities.set_level(0, level);
        world.entities.set_hp(0, 200.);
        let caster = world.entities[0].id;
        let target = world.entities[1].id;
        if crystal_bit {
            world.entities.set_gold(0, 300);
            world
                .purchase(caster, crate::BasicItem::CrystalBit)
                .unwrap();
        }
        world.entities.set_position(0, Position { x: 24., y: 0. });
        world.entities.set_position(1, Position { x: 25., y: 0. });
        world.command(caster, Command::Attack(target)).unwrap();
        let healing = step_ticks(&mut world, 10)
            .into_iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::Heal {
                    source,
                    target,
                    amount,
                    ..
                }) if source == caster && target == caster => Some(amount),
                _ => None,
            })
            .expect("first landed basic attack should heal Baptiste");
        assert!((healing - expected_healing).abs() < 0.001);
    }
}

#[test]
fn all_30_heroes_learn_cast_and_maintain_deterministic_digests() {
    for (idx, spec) in all_specs().into_iter().enumerate() {
        let seed = 100 + idx as u64;
        let (mut w1, h1, a1, e1) = prepare_hero_matchup(spec, seed);
        let (mut w2, h2, a2, e2) = prepare_hero_matchup(spec, seed);
        assert_eq!((h1, a1, e1), (h2, a2, e2));

        // Learn A, B, and C cleanly on both rooms.
        for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
            w1.command(h1, Command::Learn(slot))
                .unwrap_or_else(|e| panic!("{} learn {:?} failed: {e}", spec.hero_id, slot));
            w2.command(h2, Command::Learn(slot)).unwrap();
        }
        assert_eq!(w1.entities.ability_ranks(0), [1, 1, 1]);
        assert_eq!(w1.state_digest(), w2.state_digest());

        // Pre-seed Churnwalker tether or Alpha reboot readiness where C has a gate.
        let enemy_pos = w1
            .entities
            .position(w1.entities.iter().position(|e| e.id == e1).unwrap());
        for (w, h, a, e) in [(&mut w1, h1, a1, e1), (&mut w2, h2, a2, e2)] {
            for (slot, ab) in [
                (AbilitySlot::A, &spec.a),
                (AbilitySlot::B, &spec.b),
                (AbilitySlot::C, &spec.c),
            ] {
                let tgt = pick_target(ab.targeting, e, a, enemy_pos);
                let res = w.command(h, Command::Cast { slot, target: tgt });
                // If C is gated (e.g., Alpha reboot or resource check), verify it either succeeds cleanly
                // or returns a deterministic validation error without desyncing.
                let _ = res;
                let _ = step_ticks(w, 12);
            }
        }
        assert_eq!(
            w1.state_digest(),
            w2.state_digest(),
            "digest mismatch after A/B/C casts for {}",
            spec.hero_id
        );
    }
}

#[test]
fn key_hero_kits_and_recasts_and_perks_behave_as_designed() {
    // 1. Amael A recast + B slow
    {
        let spec = kit_spec_by_hero_id("Amael").unwrap();
        let (mut w, h, _, _) = prepare_hero_matchup(spec, 1);
        w.command(h, Command::Learn(AbilitySlot::A)).unwrap();
        let aim = CastTarget::Point(Position { x: 26.5, y: 0.0 });
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::A,
                target: aim,
            },
        )
        .unwrap();
        step_ticks(&mut w, 4);
        assert!(
            w.entities
                .hero_kit(0)
                .is_some_and(|k| w.tick < k.recast_until[0]),
            "Amael A1 must open A2 recast"
        );
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::A,
                target: aim,
            },
        )
        .unwrap();
        step_ticks(&mut w, 4);
    }

    // 2. Ardan Vengeance + Vanguard barrier + Gauntlet stun on boundary cross
    {
        let spec = kit_spec_by_hero_id("Ardan").unwrap();
        let (mut w, h, a, e) = prepare_hero_matchup(spec, 2);
        w.command(h, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(h, Command::Learn(AbilitySlot::C)).unwrap();
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(a),
            },
        )
        .unwrap();
        step_ticks(&mut w, 3);
        let ally_idx = w.entities.iter().position(|u| u.id == a).unwrap();
        assert!(w.entities.status(ally_idx).barrier > 0.0);

        let enemy_idx = w.entities.iter().position(|u| u.id == e).unwrap();
        let center = Position { x: 30.0, y: 0.0 };
        w.entities
            .set_position(enemy_idx, Position { x: 34.4, y: 0.0 });
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(center),
            },
        )
        .unwrap();
        step_ticks(&mut w, 25);
        assert!(
            w.entities.status(enemy_idx).stun.active(w.tick) || w.entities.hp(enemy_idx) < 4000.0
        );
    }

    // 3. Caine 6-ammo Peacemaker clip + B reload
    {
        let spec = kit_spec_by_hero_id("Caine").unwrap();
        let (mut w, h, _, e) = prepare_hero_matchup(spec, 3);
        w.command(h, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(h, Command::Learn(AbilitySlot::B)).unwrap();
        assert_eq!(w.kit_ammo(h, AbilitySlot::A), 6);
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 26.5, y: 0.0 }),
            },
        )
        .unwrap();
        step_ticks(&mut w, 4);
        w.command(h, Command::Attack(e)).unwrap();
        step_ticks(&mut w, 14);
        let before_b = w.kit_ammo(h, AbilitySlot::A);
        assert!(
            before_b < 6,
            "expected <6 bullets after A+attack, got {before_b}"
        );
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 22.0, y: 0.0 }),
            },
        )
        .unwrap();
        step_ticks(&mut w, 4);
        let after_b = w.kit_ammo(h, AbilitySlot::A);
        assert!(
            after_b > before_b,
            "expected reload on B ({before_b} -> {after_b})"
        );
    }

    // 4. Celeste basic crystal + A Heliogenesis nova explosion on 2nd star cast
    {
        let spec = kit_spec_by_hero_id("Celeste").unwrap();
        let (mut w, h, _, e) = prepare_hero_matchup(spec, 4);
        w.command(h, Command::Learn(AbilitySlot::A)).unwrap();
        let enemy_idx = w.entities.iter().position(|u| u.id == e).unwrap();
        let target_pos = w.entities.position(enemy_idx);
        let hp_before = w.entities.hp(enemy_idx);
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(target_pos),
            },
        )
        .unwrap();
        step_ticks(&mut w, 18);
        let hp_mid = w.entities.hp(enemy_idx);
        assert!(hp_mid < hp_before);
        step_ticks(&mut w, 40);
        // Second A on existing star detonates supernova for extra burst!
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(target_pos),
            },
        )
        .unwrap();
        step_ticks(&mut w, 16);
        assert!(w.entities.hp(enemy_idx) < hp_mid);
    }

    // 6. Idris Divergent Paths (WP>=120 Stamina vs CP>=120 ranged) + Shimmer Blink recast
    {
        let spec = kit_spec_by_hero_id("Idris").unwrap();
        let (mut w, h, _, e) = prepare_hero_matchup(spec, 6);
        w.command(h, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(h, Command::Learn(AbilitySlot::C)).unwrap();
        assert!(w.kit_resource(h) > 0.0);
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(e),
            },
        )
        .unwrap();
        let leap = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(Position { x: 29., y: 0. }),
        };
        step_ticks(&mut w, 4);
        assert_eq!(w.command(h, leap), Err("cooldown"));
        let ready = step_ticks(&mut w, 6);
        assert!(ready.iter().any(|e| matches!(
            e,
            Event::HeroAbility(crate::HeroAbilityEvent::IdrisLeapReady { .. })
        )));
        w.command(h, leap).unwrap();
        step_ticks(&mut w, 6);
        let enemy_idx = w.entities.iter().position(|u| u.id == e).unwrap();
        assert!(w.entities.hp(enemy_idx) < 4000.0);
    }

    // 7. Kensei 3-step Lotus Strike + Joule Big Red Button ChannelBeam
    {
        let spec = kit_spec_by_hero_id("Kensei").unwrap();
        let (mut w, h, _, _) = prepare_hero_matchup(spec, 7);
        w.command(h, Command::Learn(AbilitySlot::A)).unwrap();
        let aim = CastTarget::Point(Position { x: 26.5, y: 0.0 });
        for _ in 0..3 {
            w.command(
                h,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: aim,
                },
            )
            .unwrap();
            step_ticks(&mut w, 4);
        }

        let jspec = kit_spec_by_hero_id("Joule").unwrap();
        let (mut jw, jh, _, je) = prepare_hero_matchup(jspec, 8);
        jw.command(jh, Command::Learn(AbilitySlot::C)).unwrap();
        let j_enemy_idx = jw.entities.iter().position(|u| u.id == je).unwrap();
        jw.command(
            jh,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(jw.entities.position(j_enemy_idx)),
            },
        )
        .unwrap();
        step_ticks(&mut jw, 25);
        assert!(jw.entities.hp(j_enemy_idx) < 4000.0);
    }

    // 8. Krul Shadows Empower Me + Weakness stacks + Lance cleave
    {
        let spec = kit_spec_by_hero_id("Hero009").unwrap();
        let (mut w, h, _, e) = prepare_hero_matchup(spec, 9);
        w.command(h, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(h, Command::Attack(e)).unwrap();
        step_ticks(&mut w, 20);
        assert!(w.kit_mark_stacks(e, marks::WEAKNESS) > 0);
        w.command(
            h,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Entity(e),
            },
        )
        .unwrap();
        step_ticks(&mut w, 4);
        assert_eq!(w.kit_mark_stacks(e, marks::WEAKNESS), 0);
    }
}

#[test]
fn startup_windups_match_native_ability_variables_at_every_rank() {
    use super::{KESTREL, PHINN, TONY};
    use crate::heroes::engine::{EvalInputs, seconds_to_ticks};

    let book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
    let inputs = EvalInputs::default();
    for (hero, slot, variable, seconds, ticks) in [
        (&PHINN, &PHINN.b, "StartupDelay", 0.8, 16),
        (&TONY, &TONY.b, "STARTUP_DELAY", 0.8, 16),
        (&TONY, &TONY.c, "STARTUP_DELAY", 0.5, 10),
        (&KESTREL, &KESTREL.a, "FireStartupDelay", 0.5, 10),
        (&KESTREL, &KESTREL.c, "StartupDuration", 0.7, 14),
    ] {
        let id = slot.ability_id;
        let native = &book.heroes[hero.hero_id].abilities[id];
        assert_eq!(slot.startup.var_name, Some(variable), "{id}");
        for rank in 1..=native.max_rank {
            let delay = native.vars[variable].eval(rank, native.max_rank, inputs, false);
            assert_eq!(delay, seconds, "{id} rank {rank}");
            assert_eq!(seconds_to_ticks(delay), ticks, "{id} rank {rank}");
            assert_eq!(slot.startup.eval_fallback(rank, inputs), delay, "{id}");
            assert_eq!(
                book.eval_value(hero.type_id, id, rank, slot.startup, inputs),
                delay,
                "{id} rank {rank}"
            );
        }
    }
}

#[test]
fn live_data_validates_all_30_batch_a_heroes_and_all_189_talents() {
    let data = GameData::builtin();

    // 1. Validate HeroKitBook covers all 61 data heroes & all 30 Batch A heroes from abilities.json.
    let book = HeroKitBook::load(data)
        .unwrap()
        .expect("HeroKitBook loaded");
    assert_eq!(data.combat_content().heroes().count(), 61);
    for spec in all_specs() {
        let loaded = book.heroes.get(spec.hero_id).unwrap_or_else(|| {
            panic!(
                "Batch A hero {} missing from loaded HeroKitBook",
                spec.hero_id
            )
        });
        for ab in [&spec.a, &spec.b, &spec.c] {
            assert!(
                loaded.abilities.contains_key(ab.ability_id),
                "{} missing ability {}",
                spec.hero_id,
                ab.ability_id
            );
        }
    }

    // 2. Validate ALL 189 talents from talents_full.json match ALL_TALENTS.
    let loaded_talents = load_talents_from_data(data);
    assert_eq!(loaded_talents.len(), 189);
    for t in ALL_TALENTS {
        assert!(
            loaded_talents.contains_key(t.id),
            "ALL_TALENTS entry {} missing from live talents_full.json",
            t.id
        );
    }

    // 3. Validate set_named_talent applies & cleanly restores baseline state_digest().
    let mut w = World::from_data(77, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.use_aral_lane().unwrap();
    w.select_hero(0, "Caine", data).unwrap();
    let baseline = w.state_digest();
    let lvl = NonZeroU8::new(5).unwrap();
    w.set_named_talent(1, Some(("Talent_Caine_TalentA", lvl)), data)
        .unwrap();
    assert_ne!(w.state_digest(), baseline);
    w.set_named_talent(1, Some(("Talent_BonusAttackSpeed", lvl)), data)
        .unwrap();
    assert!(
        w.set_named_talent(1, Some(("Talent_Amael_TalentA", lvl)), data)
            .is_err()
    );
    assert!(
        w.set_named_talent(1, Some(("Talent_NonExistent_Xyz", lvl)), data)
            .is_err()
    );
    w.set_named_talent(1, None, data).unwrap();
    assert_eq!(w.state_digest(), baseline);

    // 4. Validate builtin() parity doesn't panic and select_hero works on live Batch A heroes.
    let builtin = HeroKitBook::builtin();
    assert!(builtin.heroes.is_empty());
    w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
    w.command(
        1,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(Position { x: 10.0, y: 0.0 }),
        },
    )
    .unwrap();
    let e = w.step();
    assert!(!e.is_empty());
}

#[test]
fn amael_lawn_mower_hits_enemies_crossed_during_the_dash() {
    let data = GameData::builtin();
    for (target_pos, hits) in [
        (Position { x: 27., y: 0. }, true),
        (Position { x: 30.5, y: 0. }, true),
        (Position { x: 27., y: 4. }, false),
    ] {
        let mut world = World::from_data(77, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Amael", data).unwrap();
        world.entities[0].bot = false;
        world.entities[1].bot = false;
        world.entities.set_ability_ranks(0, [0, 1, 0]);
        world.entities.set_position(0, Position { x: 24., y: 0. });
        world.entities.set_position(1, target_pos);
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 31., y: 0. }),
                },
            )
            .unwrap();
        assert_eq!(
            step_ticks(&mut world, 20)
                .iter()
                .filter(|event| matches!(event,
                    Event::Combat(CombatEvent::Damage { source: a, target: b, .. })
                        if *a == source && *b == target
                ))
                .count(),
            usize::from(hits),
        );
    }
}

#[test]
fn baron_casts_succeed_during_continuous_joystick_move_and_leap_lands_cleanly() {
    let baron = kit_spec_by_hero_id("Baron").expect("Baron spec");
    let (mut w, hid, _, _) = prepare_hero_matchup(baron, 701);
    w.command(hid, Command::Learn(AbilitySlot::A)).unwrap();
    w.command(hid, Command::Learn(AbilitySlot::B)).unwrap();
    w.entities.set_level(0, 9);
    w.entities.set_skill_points(0, 9);
    w.command(hid, Command::Learn(AbilitySlot::C)).unwrap();

    // 1. Cast Baron A (0.2s windup, castable_during_movement = true) while issuing Joystick MoveTo every tick.
    let start_pos = w.entities.position(0);
    let aim = Position {
        x: start_pos.x + 5.0,
        y: start_pos.y,
    };
    w.command(
        hid,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(aim),
        },
    )
    .unwrap();
    let mut saw_a_cast = false;
    for step_idx in 0..8 {
        let move_goal = Position {
            x: start_pos.x - 10.0,
            y: start_pos.y + step_idx as f32 * 0.1,
        };
        w.command(hid, Command::MoveTo(move_goal)).unwrap();
        for ev in w.step() {
            if matches!(
                ev,
                Event::Combat(CombatEvent::Cast {
                    source,
                    slot: AbilitySlot::A,
                    ..
                }) if source == hid
            ) {
                saw_a_cast = true;
            }
        }
    }
    assert!(
        saw_a_cast,
        "continuous Joystick MoveTo must not cancel Baron A windup"
    );
    assert!(
        w.entities.position(0).x < start_pos.x - 0.5,
        "Baron A must allow moving during and after windup"
    );

    // 2. Cast Baron B (Jump Jets) + Baron C while moving continuously.
    let b_origin = w.entities.position(0);
    let b_goal = Position {
        x: b_origin.x + 6.0,
        y: b_origin.y + 1.0,
    };
    w.command(
        hid,
        Command::Cast {
            slot: AbilitySlot::B,
            target: CastTarget::Point(b_goal),
        },
    )
    .unwrap();
    w.command(
        hid,
        Command::MoveTo(Position {
            x: b_origin.x - 3.0,
            y: b_origin.y,
        }),
    )
    .unwrap();
    let mut released = false;
    for _ in 0..2 * crate::TICK_HZ {
        let events = w.step();
        released |= events.iter().any(|ev| matches!(
            ev,
            Event::Combat(CombatEvent::Cast { source, slot: AbilitySlot::B, .. }) if *source == hid
        ));
        if w.is_baron_quick_attack_active(hid) {
            break;
        }
    }
    assert!(released);
    assert_eq!(w.baron_quick_attack_charges(hid), 2);
    assert!(w.entities.position(0).dist(b_goal) < 0.01);

    w.command(
        hid,
        Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::Point(Position {
                x: b_origin.x + 15.0,
                y: 0.0,
            }),
        },
    )
    .unwrap();
    w.command(
        hid,
        Command::MoveTo(Position {
            x: b_origin.x - 5.0,
            y: 0.0,
        }),
    )
    .unwrap();
    let evs_c = step_ticks(&mut w, 4);
    assert!(evs_c.iter().any(|ev| matches!(
        ev,
        Event::Combat(CombatEvent::Cast {
            source,
            slot: AbilitySlot::C,
            ..
        }) if *source == hid
    )));
}

#[cfg(test)]
mod batch_b_tests {
    use std::collections::BTreeSet;

    use super::super::{HERO057, MALENE, SHIN, SILVERNAIL, VIOLA, batch_b_specs as specs};
    use crate::heroes::engine::{
        CastTargeting, HeroKitContext, HeroKitSpec, KitEffect, KitEffectKind, marks,
    };
    use crate::{AbilitySlot, CastTarget, Command, Event, Kind, Position, World};

    fn prepare_hero_matchup(spec: &HeroKitSpec, seed: u64) -> (World, u32, u32, u32) {
        let mut w = World::new(seed, 10);
        w.enable_builtin_hero_kits();

        let hero_idx = 0usize;
        let hero_team = w.entities[hero_idx].team;
        let ally_idx = w
            .entities
            .iter()
            .position(|e| {
                e.kind == Kind::Hero && e.team == hero_team && e.id != w.entities[hero_idx].id
            })
            .expect("ally hero");
        let enemy_idx = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != hero_team)
            .expect("enemy hero");

        for (idx, pos) in [
            (hero_idx, Position { x: 24.0, y: 0.0 }),
            (ally_idx, Position { x: 25.5, y: 0.5 }),
            (enemy_idx, Position { x: 26.5, y: 0.0 }),
        ] {
            w.entities.set_position(idx, pos);
            w.entities.set_vitals(
                idx,
                crate::ActorVitals {
                    hp: 4000.0,
                    max_hp: 4000.0,
                    energy: 2000.0,
                    max_energy: 2000.0,
                },
            );
        }

        w.entities[hero_idx].type_id = spec.type_id;
        let mut prog = w.entities.progression(hero_idx);
        prog.level = 12;
        prog.skill_points = 12;
        prog.ability_ranks = [0; 3];
        w.entities.set_progression(hero_idx, prog);
        let hero = &mut w.entities[hero_idx];
        hero.item_stats.crystal = 150.0;
        hero.item_stats.bonus_weapon = 120.0;
        *w.entities.bonus_hp_mut(hero_idx) = 400.0;

        let hid = w.entities[hero_idx].id;
        let aid = w.entities[ally_idx].id;
        let eid = w.entities[enemy_idx].id;
        (w, hid, aid, eid)
    }

    fn pick_target(
        targeting: CastTargeting,
        hid: u32,
        enemy_id: u32,
        ally_id: u32,
        enemy_pos: Position,
    ) -> CastTarget {
        match targeting {
            CastTargeting::InstantSelf => CastTarget::SelfCast,
            CastTargeting::TargetEnemy
            | CastTargeting::TargetEnemyHero
            | CastTargeting::TargetAnyHero => CastTarget::Entity(enemy_id),
            CastTargeting::TargetAlly => CastTarget::Entity(ally_id),
            CastTargeting::TargetAllyOrSelf => CastTarget::Entity(hid),
            CastTargeting::GroundPoint
            | CastTargeting::Directional
            | CastTargeting::TargetLocationOrEntity => CastTarget::Point(enemy_pos),
        }
    }

    pub(super) fn step_ticks(w: &mut World, n: usize) -> Vec<Event> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.extend(w.step());
        }
        out
    }

    #[test]
    fn batch_b_covers_exact_31_unique_heroes_and_non_empty_ids() {
        let list = specs();
        assert_eq!(list.len(), 31, "Batch B must register exact 31 heroes");
        let mut tids = BTreeSet::new();
        let mut names = BTreeSet::new();
        for spec in list {
            assert!(!spec.hero_id.is_empty());
            assert_ne!(spec.type_id, 0);
            assert!(!spec.a.ability_id.is_empty());
            assert!(!spec.b.ability_id.is_empty());
            assert!(!spec.c.ability_id.is_empty());
            assert!(
                tids.insert(spec.type_id),
                "duplicate type_id {}",
                spec.type_id
            );
            assert!(
                names.insert(spec.hero_id),
                "duplicate hero_id {}",
                spec.hero_id
            );
        }
    }

    #[test]
    fn batch_b_all_31_heroes_learn_cast_and_preserve_state_digest() {
        for (idx, spec) in specs().iter().enumerate() {
            let seed = 0xB47C_B000 + idx as u64;
            let run_once = || {
                let (mut w, hid, aid, eid) = prepare_hero_matchup(spec, seed);
                for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                    w.command(hid, Command::Learn(slot))
                        .unwrap_or_else(|e| panic!("{} learn {:?}: {e}", spec.hero_id, slot));
                }

                // Satisfy hero-specific cast prerequisites (Skye Target Lock, Viola 3-note chord).
                if spec.hero_id == "Skye" {
                    let k = w.entities.hero_kit_or_insert(0);
                    k.lock_target_id = eid;
                    k.lock_target_until = 500;
                } else if spec.hero_id == "Viola" {
                    let k = w.entities.hero_kit_or_insert(0);
                    k.musical_notes = [
                        Some(crate::heroes::engine::MusicalNote::Harmony),
                        Some(crate::heroes::engine::MusicalNote::Discord),
                        Some(crate::heroes::engine::MusicalNote::Discord),
                    ];
                    k.musical_note_count = 3;
                } else if spec.type_id == halcyon_data::EntityTemplate::Rona.as_raw() {
                    let k = w.entities.hero_kit_or_insert(0);
                    k.resource = 75.0;
                    k.resource_initialized = true;
                }

                let enemy_pos = w.entities.position(
                    w.entities
                        .iter()
                        .position(|e| e.id == eid)
                        .expect("enemy entity"),
                );
                w.command(hid, Command::Attack(eid)).ok();
                step_ticks(&mut w, 6);

                for (slot, ab) in [
                    (AbilitySlot::A, spec.a),
                    (AbilitySlot::B, spec.b),
                    (AbilitySlot::C, spec.c),
                ] {
                    let target = pick_target(ab.targeting, hid, eid, aid, enemy_pos);
                    w.command(hid, Command::Cast { slot, target })
                        .unwrap_or_else(|e| panic!("{} cast {:?}: {e}", spec.hero_id, slot));
                    step_ticks(&mut w, 25);
                }
                w.state_digest()
            };

            let d1 = run_once();
            let d2 = run_once();
            assert_eq!(d1, d2, "digest diverged for {}", spec.hero_id);
        }
    }

    #[test]
    fn malene_six_slot_form_swap_switches_light_and_dark_kits() {
        let (mut w, hid, _aid, _eid) = prepare_hero_matchup(&MALENE, 0xA1E4_0001);
        assert!(MALENE.ult_from_level_one);
        for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
            w.command(hid, Command::Learn(slot)).unwrap();
        }
        assert_eq!(w.kit_form(hid), 0);
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        step_ticks(&mut w, 5);
        assert_eq!(w.kit_form(hid), 1);
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 26.5, y: 0.0 }),
            },
        )
        .unwrap();
        step_ticks(&mut w, 10);
    }

    #[test]
    fn silvernail_tripwires_spawn_segment_barrier_and_c_stuns_behind_target() {
        let (mut w, hid, _aid, eid) = prepare_hero_matchup(&SILVERNAIL, 0x5117_0001);
        w.command(hid, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(hid, Command::Learn(AbilitySlot::C)).unwrap();
        let enemy_idx = w
            .entities
            .iter()
            .position(|e| e.id == eid)
            .expect("enemy entity");
        let eid_pos = w.entities.position(enemy_idx);
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position {
                    x: eid_pos.x + 2.0,
                    y: eid_pos.y - 2.0,
                }),
            },
        )
        .unwrap();
        step_ticks(&mut w, 15);
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position {
                    x: eid_pos.x + 2.0,
                    y: eid_pos.y + 2.0,
                }),
            },
        )
        .unwrap();
        step_ticks(&mut w, 5);
        let has_barrier = w
            .entities
            .spells::<KitEffect>()
            .any(|eff| matches!(eff.kind, KitEffectKind::SegmentBarrier { .. }));
        assert!(has_barrier, "Silvernail A should spawn SegmentBarrier");

        let before_hp = w.entities.hp(enemy_idx);
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(eid_pos),
            },
        )
        .unwrap();
        step_ticks(&mut w, 10);
        assert!(w.entities.hp(enemy_idx) < before_hp);
    }

    #[test]
    fn viola_all_four_three_note_chords_execute_cleanly() {
        for (notes, selector, cooldowns) in [
            ([1, 1, 1], 3, [22, 18, 14]),
            ([1, 1, 2], 4, [18, 15, 12]),
            ([1, 2, 2], 5, [22, 18, 14]),
            ([2, 2, 2], 6, [22, 18, 14]),
        ] {
            let (mut w, hid, _aid, _eid) = prepare_hero_matchup(&VIOLA, 0xF101_0001);
            w.command(hid, Command::Learn(AbilitySlot::A)).unwrap();
            w.command(hid, Command::Learn(AbilitySlot::B)).unwrap();
            w.command(hid, Command::Learn(AbilitySlot::C)).unwrap();
            {
                let k = w.entities.hero_kit_or_insert(0);
                k.musical_notes = notes.map(|n| {
                    Some(if n == 1 {
                        crate::heroes::engine::MusicalNote::Harmony
                    } else {
                        crate::heroes::engine::MusicalNote::Discord
                    })
                });
                k.musical_note_count = 3;
            }
            assert_eq!(w.viola_song_selector(hid), Some(selector));
            for (rank, seconds) in (1..=3).zip(cooldowns) {
                w.entities.set_ability_ranks(0, [1, 1, rank]);
                let cast = w
                    .kit_castable(0, AbilitySlot::C, CastTarget::SelfCast)
                    .unwrap();
                assert_eq!(cast.cost, [40.0, 50.0, 60.0][usize::from(rank - 1)]);
                assert_eq!(cast.cooldown_ticks, seconds * crate::TICK_HZ);
            }
            w.entities.set_energy(0, 59.0);
            assert!(matches!(
                w.kit_castable(0, AbilitySlot::C, CastTarget::SelfCast),
                Err("insufficient energy")
            ));
            w.entities.set_energy(0, 60.0);
            w.command(
                hid,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            step_ticks(&mut w, 5);
            assert_eq!(w.viola_song_selector(hid), None);
            assert!(
                w.entities.energy(0) < 10.0,
                "song {selector} must spend energy"
            );
            assert_eq!(
                w.entities.hero_kit(0).map_or(0, |k| k.musical_note_count),
                0
            );
        }
    }

    #[test]
    fn shin_four_heat_stacks_empower_ability_and_open_recast() {
        let (mut w, hid, _aid, eid) = prepare_hero_matchup(&SHIN, 0x5414_0001);
        w.command(hid, Command::Learn(AbilitySlot::A)).unwrap();
        {
            let mut ev = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut ev, 0);
            ctx.add_mark(0, marks::HEAT, 4, 4, 10.0);
        }
        assert_eq!(w.kit_mark_stacks(hid, marks::HEAT), 4);
        let epos = w.entities.position(
            w.entities
                .iter()
                .position(|e| e.id == eid)
                .expect("enemy entity"),
        );
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(epos),
            },
        )
        .unwrap();
        step_ticks(&mut w, 5);
        assert_eq!(w.kit_mark_stacks(hid, marks::HEAT), 0);
        assert_eq!(w.entities.hero_kit(0).map_or(0, |k| k.step_stage[0]), 1);
    }

    #[test]
    fn hero057_attaches_to_ally_and_leaps_off_with_stun() {
        let (mut w, hid, aid, eid) = prepare_hero_matchup(&HERO057, 0x4570_0001);
        w.command(hid, Command::Learn(AbilitySlot::B)).unwrap();
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Entity(aid),
            },
        )
        .unwrap();
        step_ticks(&mut w, 4);
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|eff| matches!(eff.kind, KitEffectKind::Attachment { .. }))
        );
        let epos = w.entities.position(
            w.entities
                .iter()
                .position(|e| e.id == eid)
                .expect("enemy entity"),
        );
        w.command(
            hid,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(epos),
            },
        )
        .unwrap();
        step_ticks(&mut w, 6);
        assert!(
            !w.entities
                .spells::<KitEffect>()
                .any(|eff| matches!(eff.kind, KitEffectKind::Attachment { .. }))
        );
    }
}

mod wave_a_hero_kit_gap_tests {
    use std::num::NonZeroU8;

    use halcyon_data::items::StoreSettings;

    use crate::BasicItem;
    use crate::heroes::engine::{
        CastTargeting, HeroKitSpec, KitEffect, KitEffectKind, ResourceKind, marks,
    };
    use crate::heroes::kits::{all_specs, kit_spec_by_hero_id};
    use crate::heroes::talents::{
        ALL_TALENTS, ActiveTalentState, TalentSpecial, talent_passive_stats,
        talent_special_is_wired, talent_startup_seconds,
    };
    use crate::{AbilitySlot, CastTarget, Command, Event, Kind, Position, TICK_HZ, World};

    fn find_talent_id(special: TalentSpecial) -> &'static str {
        ALL_TALENTS
            .iter()
            .find(|t| t.special == special)
            .unwrap_or_else(|| panic!("missing catalog entry for {special:?}"))
            .id
    }

    fn setup_matchup(spec: &HeroKitSpec, seed: u64) -> (World, u32, u32, u32) {
        setup_matchup_with_items(spec, seed, &[])
    }

    fn setup_matchup_with_items(
        spec: &HeroKitSpec,
        seed: u64,
        items: &[BasicItem],
    ) -> (World, u32, u32, u32) {
        let mut w = World::new(seed, 6);
        w.use_six_human_roster().unwrap();
        w.enable_builtin_hero_kits();

        let dummy_tid = kit_spec_by_hero_id("Ringo").unwrap().type_id;
        for idx in 1..w.entities.len() {
            if w.entities[idx].kind == Kind::Hero {
                w.entities[idx].type_id = dummy_tid;
            }
        }
        w.entities[0].type_id = spec.type_id;
        let mut prog = w.entities.progression(0);
        prog.level = 12;
        prog.skill_points = 12;
        prog.ability_ranks = [0; 3];
        w.entities.set_progression(0, prog);

        let hid = w.entities[0].id;
        if !items.is_empty() {
            w.shop.enable_all_store_for_test();
            w.use_catalog_store(StoreSettings::Five);
            w.entities.set_gold(0, 50_000);
            for &it in items {
                w.purchase(hid, it).unwrap();
            }
        } else {
            w.entities[0].item_stats.crystal = 180.0;
            w.entities[0].item_stats.bonus_weapon = 120.0;
            *w.entities.bonus_hp_mut(0) = 400.0;
        }

        let hero_team = w.entities[0].team;
        let ally_idx = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == hero_team && e.id != hid)
            .expect("ally hero");
        let enemy_idx = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != hero_team)
            .expect("enemy hero");

        for (idx, pos) in [
            (0usize, Position { x: 24.0, y: 0.0 }),
            (ally_idx, Position { x: 25.2, y: 0.4 }),
            (enemy_idx, Position { x: 26.2, y: 0.0 }),
        ] {
            w.entities.set_position(idx, pos);
            w.entities.set_vitals(
                idx,
                crate::ActorVitals {
                    hp: 4000.0,
                    max_hp: 4000.0,
                    energy: 2000.0,
                    max_energy: 2000.0,
                },
            );
            w.entities.set_level(idx, 12);
        }

        let aid = w.entities[ally_idx].id;
        let eid = w.entities[enemy_idx].id;
        (w, hid, aid, eid)
    }

    fn learn_all_round_robin(w: &mut World, hid: u32) {
        for _ in 0..5 {
            for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
                let _ = w.command(hid, Command::Learn(slot));
            }
        }
    }

    #[test]
    fn ylva_shattered_fang_uses_a_separate_mine_at_the_departure_point() {
        let spec = kit_spec_by_hero_id("Ylva").unwrap();
        for talent in [true, false] {
            let (mut w, actor, _, enemy) = setup_matchup(spec, 37);
            learn_all_round_robin(&mut w, actor);
            if talent {
                equip_special(&mut w, 0, TalentSpecial::YlvaDropMineOnB);
            }
            let start = w.entities.position(0);
            w.kit_execute_release(
                0,
                AbilitySlot::B,
                1,
                CastTarget::Entity(enemy),
                &mut Vec::new(),
            )
            .unwrap();
            let mines = w
                .active_combat_children()
                .filter(|child| child.owner == actor)
                .collect::<Vec<_>>();
            assert_eq!(mines.len(), usize::from(talent));
            if let Some(mine) = mines.first() {
                assert_eq!(mine.template.as_raw(), 438);
                assert_eq!(mine.position, start);
                assert_eq!(mine.armed_at, Some(w.tick + 2 * crate::TICK_HZ));
            }
        }
    }

    fn equip_special(w: &mut World, entity_idx: usize, special: TalentSpecial) {
        let tid = find_talent_id(special).to_owned();
        let state = w.entities.hero_kit_or_insert(entity_idx);
        state.talent = Some(ActiveTalentState {
            id: tid,
            level: NonZeroU8::new(1).unwrap(),
        });
    }

    fn step_n(w: &mut World, n: usize) -> Vec<Event> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.extend(w.step());
        }
        out
    }

    fn pick_cast_target(
        targeting: CastTargeting,
        hid: u32,
        enemy_id: u32,
        ally_id: u32,
        enemy_pos: Position,
    ) -> CastTarget {
        match targeting {
            CastTargeting::InstantSelf => CastTarget::SelfCast,
            CastTargeting::TargetEnemy
            | CastTargeting::TargetEnemyHero
            | CastTargeting::TargetAnyHero => CastTarget::Entity(enemy_id),
            CastTargeting::TargetAlly => CastTarget::Entity(ally_id),
            CastTargeting::TargetAllyOrSelf => CastTarget::Entity(hid),
            CastTargeting::GroundPoint
            | CastTargeting::Directional
            | CastTargeting::TargetLocationOrEntity => CastTarget::Point(enemy_pos),
        }
    }

    #[test]
    fn all_189_talents_and_all_talent_specials_are_explicitly_wired() {
        assert_eq!(ALL_TALENTS.len(), 189);
        for t in ALL_TALENTS {
            assert!(
                talent_special_is_wired(t.special),
                "talent {} ({:?}) is unexpectedly unwired",
                t.id,
                t.special
            );
        }

        // 1. Adagio A fortified + Adagio C ally healing.
        {
            let spec = kit_spec_by_hero_id("Adagio").unwrap();
            let (mut w, hid, _aid, _eid) = setup_matchup(spec, 11);
            learn_all_round_robin(&mut w, hid);
            equip_special(&mut w, 0, TalentSpecial::AdagioGiftFortified);
            w.command(
                hid,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(hid),
                },
            )
            .unwrap();
            step_n(&mut w, 4);
            assert!(w.entities.hero_kit(0).unwrap().fortified_health > 0.0);

            let (mut wc, hc, ac, _ec) = setup_matchup(spec, 12);
            learn_all_round_robin(&mut wc, hc);
            equip_special(&mut wc, 0, TalentSpecial::AdagioHealingVerseAllies);
            let aidx = wc.entities.iter().position(|e| e.id == ac).unwrap();
            wc.entities.set_hp(aidx, 2000.0);
            wc.command(
                hc,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            step_n(&mut wc, 40);
            assert!(wc.entities.hp(aidx) > 2000.0);
        }

        // 2. Catherine C shockwave knockback+stun + A basic CDR + Advancing Guard CP boost.
        {
            let spec = kit_spec_by_hero_id("Catherine").unwrap();
            let (mut w, hid, _aid, eid) = setup_matchup(spec, 13);
            learn_all_round_robin(&mut w, hid);
            equip_special(&mut w, 0, TalentSpecial::CatherineShockwaveKnockbackStun);
            let eidx = w.entities.iter().position(|e| e.id == eid).unwrap();
            let start_x = w.entities.position(eidx).x;
            w.command(
                hid,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(w.entities.position(eidx)),
                },
            )
            .unwrap();
            let stunned = (0..30).any(|_| {
                step_n(&mut w, 1);
                w.entities.status(eidx).stun.active(w.tick)
            });
            assert!(
                stunned,
                "Catherine C shockwave should stun hit hero (tick={}, hp={}, pos={:?}, stun_until={}, cast={:?}, talent={:?})",
                w.tick,
                w.entities.hp(eidx),
                w.entities.position(eidx),
                w.entities.status(eidx).stun.until(),
                w.entities.cast(0),
                w.entities.hero_kit(0).and_then(|k| k.talent.as_ref()),
            );
            assert!(w.entities.position(eidx).x > start_x);

            let (mut wa, ha, _aa, ea) = setup_matchup(spec, 14);
            learn_all_round_robin(&mut wa, ha);
            equip_special(&mut wa, 0, TalentSpecial::CatherineQuickPursuitCdr);
            wa.entities.cooldown_mut(0)[0] = wa.tick + 10 * TICK_HZ;
            wa.entities.cooldown_mut(0)[2] = wa.tick + 10 * TICK_HZ;
            let before_a_cd = wa.entities.cooldown(0)[0];
            let before_c_cd = wa.entities.cooldown(0)[2];
            wa.command(
                ha,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            step_n(&mut wa, 2);
            wa.command(ha, Command::Attack(ea)).unwrap();
            step_n(&mut wa, 8);
            assert!(wa.entities.cooldown(0)[0] < before_a_cd);
            assert!(wa.entities.cooldown(0)[2] < before_c_cd);

            let (mut wp, hp, _ap, _ep) = setup_matchup(spec, 15);
            learn_all_round_robin(&mut wp, hp);
            equip_special(&mut wp, 0, TalentSpecial::CatherineAdvancingGuardPower);
            let base_cp = wp.kit_bonus_stats(0).crystal_pct;
            wp.command(
                hp,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            step_n(&mut wp, 2);
            assert!(wp.kit_bonus_stats(0).crystal_pct > base_cp);
        }

        // 3. Celeste B 4 collapses + A supernova chain.
        {
            let spec = kit_spec_by_hero_id("Celeste").unwrap();
            let (mut w, hid, _aid, eid) = setup_matchup(spec, 16);
            learn_all_round_robin(&mut w, hid);
            equip_special(&mut w, 0, TalentSpecial::CelesteFourCollapses);
            let epos = w
                .entities
                .position(w.entities.iter().position(|e| e.id == eid).unwrap());
            w.command(
                hid,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            let delayed = (0..15)
                .map(|_| {
                    step_n(&mut w, 1);
                    w.entities
                        .spells::<KitEffect>()
                        .filter(|eff| matches!(eff.kind, KitEffectKind::CelesteBlast { .. }))
                        .count()
                })
                .max()
                .unwrap_or(0);
            assert!(delayed >= 4, "expected 4 delayed collapses, got {delayed}");

            let (mut wc, hc, _ac, ec) = setup_matchup(spec, 17);
            learn_all_round_robin(&mut wc, hc);
            equip_special(&mut wc, 0, TalentSpecial::CelesteChainSupernova);
            let eidx = wc.entities.iter().position(|e| e.id == ec).unwrap();
            let epos = wc.entities.position(eidx);
            wc.command(
                hc,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            step_n(&mut wc, 8);
            let hp_after_first = wc.entities.hp(eidx);
            wc.entities.cooldown_mut(0)[0] = 0;
            wc.command(
                hc,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position {
                        x: epos.x + 1.0,
                        y: epos.y,
                    }),
                },
            )
            .unwrap();
            step_n(&mut wc, 8);
            assert!(wc.entities.hp(eidx) < hp_after_first);
        }

        // 4. Flicker B root + speed, Fortress A spawns wolves + wolf crit chance, Glaive A punt stun.
        {
            let flicker = kit_spec_by_hero_id("Flicker").unwrap();
            let (mut wf, hf, _af, ef) = setup_matchup(flicker, 18);
            learn_all_round_robin(&mut wf, hf);
            equip_special(&mut wf, 0, TalentSpecial::FlickerDustRootAndSpeed);
            wf.command(
                hf,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            let eidx = wf.entities.iter().position(|e| e.id == ef).unwrap();
            let mut talent_speed_applied = false;
            let rooted = (0..90).any(|_| {
                step_n(&mut wf, 1);
                talent_speed_applied |= wf.kit_bonus_stats(0).move_speed_flat > 0.0;
                wf.entities.status(eidx).root.active(wf.tick)
            });
            assert!(
                rooted,
                "FlickerDustRootAndSpeed should root enemy (tick={}, hp={}, root_until={}, slow_until={}, cast={:?}, zones={}, ms={})",
                wf.tick,
                wf.entities.hp(eidx),
                wf.entities.status(eidx).root.until(),
                wf.entities.status(eidx).generic_slow_until(),
                wf.entities.cast(0),
                wf.entities.spells::<KitEffect>().count(),
                wf.kit_bonus_stats(0).move_speed_flat,
            );
            assert!(talent_speed_applied);

            let fort = kit_spec_by_hero_id("Fortress").unwrap();
            let (mut wo, ho, _ao, eo) = setup_matchup(fort, 19);
            learn_all_round_robin(&mut wo, ho);
            equip_special(&mut wo, 0, TalentSpecial::FortressSpawnWolvesOnAb);
            wo.command(
                ho,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Entity(eo),
                },
            )
            .unwrap();
            step_n(&mut wo, 3);
            let pets = wo
                .entities
                .spells::<KitEffect>()
                .filter(|eff| matches!(eff.kind, KitEffectKind::SummonPet(_)))
                .count();
            assert!(pets >= 1, "Fortress A should spawn wolves with talent");
            let base_crit = wo.kit_bonus_stats(0).crit_chance;
            equip_special(&mut wo, 0, TalentSpecial::FortressWolvesCritChance);
            assert!(wo.kit_bonus_stats(0).crit_chance > base_crit);

            let glaive = kit_spec_by_hero_id("Glaive").unwrap();
            let (mut wg, hg, _ag, eg) = setup_matchup(glaive, 20);
            learn_all_round_robin(&mut wg, hg);
            equip_special(&mut wg, 0, TalentSpecial::GlaiveAfterburnPuntStun);
            let eidx = wg.entities.iter().position(|e| e.id == eg).unwrap();
            // Aim through the victim. Afterburn always travels eight
            // units, including when the requested point is closer.
            let epos = Position { x: 30., y: 0. };
            wg.entities.set_position(eidx, epos);
            wg.command(
                hg,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            step_n(&mut wg, 8);
            wg.command(hg, Command::Attack(eg)).unwrap();
            let hits = step_n(&mut wg, 10);
            assert_eq!(
                hits.iter()
                    .filter(|e| matches!(e,
                        Event::HeroAbility(crate::HeroAbilityEvent::GlaivePunt { source, target })
                        if (*source, *target) == (hg, eg)
                    ))
                    .count(),
                1
            );
            assert!(wg.entities.status(eidx).stun.active(wg.tick));
        }

        // 5. Grumpjaw C eats multiple, Gwen C 3 cards, Idris B 3 chakrams, Ishtar C blade attack speed.
        {
            let grump = kit_spec_by_hero_id("Grumpjaw").unwrap();
            let (mut wg, hg, _ag, eg) = setup_matchup(grump, 21);
            learn_all_round_robin(&mut wg, hg);
            equip_special(&mut wg, 0, TalentSpecial::GrumpjawEatMultiple);
            let hteam = wg.entities[0].team;
            let mut moved_enemies = 0usize;
            for idx in 0..wg.entities.len() {
                let e = &wg.entities[idx];
                if e.kind == Kind::Hero && e.team != hteam {
                    wg.entities.set_position(
                        idx,
                        Position {
                            x: 26.0 + (moved_enemies as f32) * 0.4,
                            y: 0.0,
                        },
                    );
                    moved_enemies += 1;
                    if moved_enemies >= 2 {
                        break;
                    }
                }
            }
            wg.command(
                hg,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Entity(eg),
                },
            )
            .unwrap();
            let eaten = (0..25)
                .map(|_| {
                    step_n(&mut wg, 1);
                    wg.entities
                        .spells::<KitEffect>()
                        .filter(|eff| matches!(eff.kind, KitEffectKind::Attachment { .. }))
                        .count()
                })
                .max()
                .unwrap_or(0);
            assert!(
                eaten >= 2,
                "GrumpjawEatMultiple expected >= 2 attached, got {eaten}"
            );

            let gwen = kit_spec_by_hero_id("Gwen").unwrap();
            let (mut wgw, hgw, _agw, egw) = setup_matchup(gwen, 22);
            learn_all_round_robin(&mut wgw, hgw);
            equip_special(&mut wgw, 0, TalentSpecial::GwenThreeCards);
            let epos = wgw
                .entities
                .position(wgw.entities.iter().position(|e| e.id == egw).unwrap());
            wgw.command(
                hgw,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            let cards = (0..15)
                .map(|_| {
                    step_n(&mut wgw, 1);
                    wgw.entities
                        .spells::<KitEffect>()
                        .filter(|eff| matches!(eff.kind, KitEffectKind::Projectile { .. }))
                        .count()
                })
                .max()
                .unwrap_or(0);
            assert!(
                cards >= 3,
                "GwenThreeCards expected >= 3 cards, got {cards}"
            );

            let idris = kit_spec_by_hero_id("Idris").unwrap();
            let (mut wi, hi, _ai, ei) = setup_matchup(idris, 23);
            learn_all_round_robin(&mut wi, hi);
            equip_special(&mut wi, 0, TalentSpecial::IdrisTripleChakram);
            let epos = wi
                .entities
                .position(wi.entities.iter().position(|e| e.id == ei).unwrap());
            wi.command(
                hi,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            let chakrams = (0..15)
                .map(|_| {
                    step_n(&mut wi, 1);
                    wi.entities
                        .spells::<crate::heroes::native::chakram::Chakram>()
                        .count()
                })
                .max()
                .unwrap_or(0);
            assert_eq!(chakrams, 3);

            let ishtar = kit_spec_by_hero_id("Ishtar").unwrap();
            let (mut wis, his, _ais, eis) = setup_matchup(ishtar, 24);
            learn_all_round_robin(&mut wis, his);
            equip_special(&mut wis, 0, TalentSpecial::IshtarBladeAttackSpeedStacks);
            let base_as = wis.kit_bonus_stats(0).attack_speed;
            let epos = wis
                .entities
                .position(wis.entities.iter().position(|e| e.id == eis).unwrap());
            wis.command(
                his,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            step_n(&mut wis, 4);
            assert!(wis.kit_bonus_stats(0).attack_speed > base_as);
        }

        // 6. Karas A double, B heal, basic AoE; Leo movespeed; Malene Shadow A fear & B explosion.
        {
            let karas = kit_spec_by_hero_id("Karas").unwrap();
            let (mut wk, hk, _ak, ek) = setup_matchup(karas, 25);
            learn_all_round_robin(&mut wk, hk);
            equip_special(&mut wk, 0, TalentSpecial::KarasDoubleGust);
            let epos = wk
                .entities
                .position(wk.entities.iter().position(|e| e.id == ek).unwrap());
            wk.command(
                hk,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            let gusts = (0..15)
                .map(|_| {
                    step_n(&mut wk, 1);
                    wk.entities
                        .spells::<KitEffect>()
                        .filter(|eff| matches!(eff.kind, KitEffectKind::Projectile { .. }))
                        .count()
                })
                .max()
                .unwrap_or(0);
            assert!(gusts >= 2, "KarasDoubleGust should spawn >= 2 gusts");

            let (mut wkh, hkh, _akh, ekh) = setup_matchup(karas, 26);
            learn_all_round_robin(&mut wkh, hkh);
            equip_special(&mut wkh, 0, TalentSpecial::KarasTwisterHeal);
            wkh.entities.set_hp(0, 2000.0);
            let epos = wkh
                .entities
                .position(wkh.entities.iter().position(|e| e.id == ekh).unwrap());
            wkh.command(
                hkh,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            step_n(&mut wkh, 20);
            assert!(wkh.entities.hp(0) > 2000.0);

            let (mut wkd, hkd, _akd, ekd) = setup_matchup(karas, 27);
            learn_all_round_robin(&mut wkd, hkd);
            equip_special(&mut wkd, 0, TalentSpecial::KarasDevilsDustAoE);
            let hteam = wkd.entities[0].team;
            let secondary_idx = wkd
                .entities
                .iter()
                .position(|e| e.kind == Kind::Hero && e.team != hteam && e.id != ekd)
                .unwrap();
            wkd.entities
                .set_position(secondary_idx, Position { x: 26.8, y: 0.4 });
            let mut sv = wkd.entities.vitals(secondary_idx);
            sv.hp = 4000.0;
            sv.max_hp = 4000.0;
            wkd.entities.set_vitals(secondary_idx, sv);
            wkd.command(
                hkd,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::Point(Position { x: 26.8, y: 0.4 }),
                },
            )
            .unwrap();
            step_n(&mut wkd, 5);
            wkd.command(hkd, Command::Attack(ekd)).unwrap();
            step_n(&mut wkd, 30);
            assert!(wkd.entities.hp(secondary_idx) < 4000.0);

            let leo = kit_spec_by_hero_id("Leo").unwrap();
            let (mut wl, hl, _al, _el) = setup_matchup(leo, 28);
            let base_ms = wl.kit_bonus_stats(0).move_speed_pct;
            equip_special(&mut wl, 0, TalentSpecial::LeoTurboMoveSpeed);
            learn_all_round_robin(&mut wl, hl);
            wl.command(
                hl,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::Point(Position { x: 25.0, y: 0.0 }),
                },
            )
            .unwrap();
            step_n(&mut wl, 20);
            assert!(wl.kit_bonus_stats(0).move_speed_pct > base_ms);

            let malene = kit_spec_by_hero_id("Malene").unwrap();
            let (mut wm, hm, _am, em) = setup_matchup(malene, 29);
            learn_all_round_robin(&mut wm, hm);
            equip_special(&mut wm, 0, TalentSpecial::MaleneShadowAFear);
            wm.entities.hero_kit_or_insert(0).form = 1;
            let eidx = wm.entities.iter().position(|e| e.id == em).unwrap();
            let epos = wm.entities.position(eidx);
            wm.command(
                hm,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            let feared = (0..30).any(|_| {
                step_n(&mut wm, 1);
                wm.entities
                    .hero_kit(eidx)
                    .is_some_and(|k| k.fear_until > wm.tick)
            });
            assert!(feared, "MaleneShadowAFear should fear hit hero");
        }

        // 7. Ozo C charge, Petal no-knockback, Reim path damage, Ringo B split shot, Rona max bloodrage, SAW range, Sanfeng fling, Ylva 3 mines, startup reductions.
        {
            let ozo = kit_spec_by_hero_id("Ozo").unwrap();
            let (mut wo, ho, _ao, _eo) = setup_matchup(ozo, 30);
            equip_special(&mut wo, 0, TalentSpecial::OzoUltBonusCharge);
            learn_all_round_robin(&mut wo, ho);
            let base_charges = wo.kit_max_charges(0, AbilitySlot::C);
            assert!(base_charges >= 2);

            let petal = kit_spec_by_hero_id("Petal").unwrap();
            let (mut wp0, hp0, _ap0, ep0) = setup_matchup(petal, 31);
            learn_all_round_robin(&mut wp0, hp0);
            let eidx0 = wp0.entities.iter().position(|e| e.id == ep0).unwrap();
            wp0.entities
                .set_position(eidx0, Position { x: 25.8, y: 0.0 });
            wp0.command(
                hp0,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 25.5, y: 0.0 }),
                },
            )
            .unwrap();
            step_n(&mut wp0, 35);
            let moved_base = wp0
                .entities
                .position(eidx0)
                .dist(Position { x: 25.8, y: 0.0 });

            let (mut wp1, hp1, _ap1, ep1) = setup_matchup(petal, 31);
            learn_all_round_robin(&mut wp1, hp1);
            equip_special(&mut wp1, 0, TalentSpecial::PetalSeedHeavyNoKnockback);
            let eidx1 = wp1.entities.iter().position(|e| e.id == ep1).unwrap();
            wp1.entities
                .set_position(eidx1, Position { x: 25.8, y: 0.0 });
            wp1.command(
                hp1,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(Position { x: 25.5, y: 0.0 }),
                },
            )
            .unwrap();
            step_n(&mut wp1, 35);
            let moved_heavy = wp1
                .entities
                .position(eidx1)
                .dist(Position { x: 25.8, y: 0.0 });
            assert!(moved_base > 0.2 && moved_heavy < 0.05);

            let reim = kit_spec_by_hero_id("Reim").unwrap();
            let (mut wr, hr, _ar, er) = setup_matchup(reim, 32);
            learn_all_round_robin(&mut wr, hr);
            equip_special(&mut wr, 0, TalentSpecial::ReimSpirePathDamage);
            let eidx = wr.entities.iter().position(|e| e.id == er).unwrap();
            let epos = wr.entities.position(eidx);
            wr.command(
                hr,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(epos),
                },
            )
            .unwrap();
            step_n(&mut wr, 20);
            assert!(wr.entities.hp(eidx) < 4000.0);

            let ringo = kit_spec_by_hero_id("Ringo").unwrap();
            let (mut wri, hri, _ari, eri) = setup_matchup(ringo, 33);
            learn_all_round_robin(&mut wri, hri);
            equip_special(&mut wri, 0, TalentSpecial::RingoSplitShotB);
            let hteam = wri.entities[0].team;
            let second_idx = wri
                .entities
                .iter()
                .position(|e| e.kind == Kind::Hero && e.team != hteam && e.id != eri)
                .unwrap();
            wri.entities
                .set_position(second_idx, Position { x: 26.8, y: 0.6 });
            let mut rv = wri.entities.vitals(second_idx);
            rv.hp = 4000.0;
            rv.max_hp = 4000.0;
            wri.entities.set_vitals(second_idx, rv);
            wri.command(
                hri,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            step_n(&mut wri, 10);
            wri.command(hri, Command::Attack(eri)).unwrap();
            step_n(&mut wri, 25);
            assert!(wri.entities.hp(second_idx) < 4000.0);

            let rona = kit_spec_by_hero_id("Hero016").unwrap();
            let (mut wro, _hro, _aro, _ero) = setup_matchup(rona, 34);
            let base_rage_max = wro.kit_resource_max(0);
            equip_special(&mut wro, 0, TalentSpecial::RonaMaxBloodrage);
            assert!(wro.kit_resource_max(0) >= base_rage_max + 60.0);

            let saw = kit_spec_by_hero_id("SAW").unwrap();
            let (mut wsa, _hsa, _asa, _esa) = setup_matchup(saw, 35);
            let base_range = wsa.kit_bonus_stats(0).attack_range;
            equip_special(&mut wsa, 0, TalentSpecial::SawPiercingBasics);
            assert!(wsa.kit_bonus_stats(0).attack_range > base_range);

            let sanfeng = kit_spec_by_hero_id("Sanfeng").unwrap();
            let (mut wsf, hsf, _asf, esf) = setup_matchup(sanfeng, 36);
            learn_all_round_robin(&mut wsf, hsf);
            equip_special(&mut wsf, 0, TalentSpecial::SanfengReverseFling);
            let eidx = wsf.entities.iter().position(|e| e.id == esf).unwrap();
            wsf.command(
                hsf,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
            step_n(&mut wsf, 25);
            assert!(wsf.entities.position(eidx).x < wsf.entities.position(0).x);

            let ylva = kit_spec_by_hero_id("Ylva").unwrap();
            let (mut wy, hy, _ay, _ey) = setup_matchup(ylva, 37);
            learn_all_round_robin(&mut wy, hy);
            equip_special(&mut wy, 0, TalentSpecial::YlvaThreeBindingMines);
            for offset in [1.5_f32, 2.5, 3.5] {
                wy.entities.cooldown_mut(0)[2] = 0;
                if let Some(k) = wy.entities.hero_kit_mut(0) {
                    k.charges[2] = 1;
                    k.charges_initialized[2] = true;
                }
                wy.command(
                    hy,
                    Command::Cast {
                        slot: AbilitySlot::C,
                        target: CastTarget::Point(Position {
                            x: 24.0 - offset,
                            y: 0.0,
                        }),
                    },
                )
                .unwrap();
                step_n(&mut wy, 2);
            }
            let mines = wy
                .entities
                .spells::<KitEffect>()
                .filter(|eff| matches!(eff.kind, KitEffectKind::TrapZone { .. }))
                .count();
            assert_eq!(mines, 3);

            for sp in [
                TalentSpecial::VaryaFastArcBarrier,
                TalentSpecial::YatesFastUlt,
                TalentSpecial::SkaarfFastFlashFire,
            ] {
                let tid = find_talent_id(sp).to_owned();
                let t = ActiveTalentState {
                    id: tid,
                    level: NonZeroU8::new(1).unwrap(),
                };
                assert!(talent_startup_seconds(&t, AbilitySlot::B, 1.0, 0.0, 0.0, None) <= 1.0);
                assert!(talent_startup_seconds(&t, AbilitySlot::C, 1.0, 0.0, 0.0, None) <= 1.0);
            }

            let pierce_tid = find_talent_id(TalentSpecial::SawPiercingBasics).to_owned();
            let b = talent_passive_stats(
                &ActiveTalentState {
                    id: pierce_tid,
                    level: NonZeroU8::new(1).unwrap(),
                },
                0.0,
                0.0,
                None,
            );
            assert!(b.attack_range > 0.0);
        }
    }

    #[test]
    fn ability_basic_attack_on_hit_triggers_item_procs_without_double_damage() {
        // 1. Krul A (`triggers_basic = true`): compare zero-item single hit vs TensionBow+Bonesaw+TornadoTrigger.
        let krul = kit_spec_by_hero_id("Hero009").unwrap();
        let (mut w0, hk0, _ak0, ek0) = setup_matchup(krul, 101);
        learn_all_round_robin(&mut w0, hk0);
        w0.entities[0].item_stats = Default::default();
        *w0.entities.bonus_hp_mut(0) = 0.0;
        let eidx0 = w0.entities.iter().position(|e| e.id == ek0).unwrap();
        w0.entities[eidx0].stats.armor = 0.0;
        w0.entities[eidx0].stats.shield = 0.0;
        w0.command(
            hk0,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(ek0),
            },
        )
        .unwrap();
        step_n(&mut w0, 6);
        let no_item_dmg = 4000.0 - w0.entities.hp(eidx0);
        assert!(no_item_dmg > 10.0 && no_item_dmg < 1000.0);

        let (mut w1, hk1, _ak1, ek1) = setup_matchup_with_items(
            krul,
            101,
            &[
                BasicItem::TensionBow,
                BasicItem::Bonesaw,
                BasicItem::TornadoTrigger,
                BasicItem::Spellsword,
            ],
        );
        learn_all_round_robin(&mut w1, hk1);
        let eidx1 = w1.entities.iter().position(|e| e.id == ek1).unwrap();
        w1.entities[eidx1].stats.armor = 0.0;
        w1.entities[eidx1].stats.shield = 0.0;
        w1.entities.set_energy(0, 1000.0);
        w1.command(
            hk1,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Entity(ek1),
            },
        )
        .unwrap();
        step_n(&mut w1, 6);
        let item_dmg = 4000.0 - w1.entities.hp(eidx1);
        assert!(
            item_dmg > no_item_dmg + 120.0,
            "TensionBow basic proc should add real damage: base={no_item_dmg}, with_items={item_dmg}"
        );
        assert!(w1.entities.item_runtime(eidx1).unwrap().armor_shred_stacks >= 1);
        assert!(w1.entities.item_runtime(0).unwrap().tornado_ms_bonus > 0.0);

        // 2. Rona A arms Aftershock -> Rona B (`triggers_basic = true`) consumes Aftershock on hit.
        let rona = kit_spec_by_hero_id("Hero016").unwrap();
        let (mut wr, hr, _ar, er) =
            setup_matchup_with_items(rona, 102, &[BasicItem::Aftershock, BasicItem::Bonesaw]);
        learn_all_round_robin(&mut wr, hr);
        let er_idx = wr.entities.iter().position(|e| e.id == er).unwrap();
        let epos = wr.entities.position(er_idx);
        wr.command(
            hr,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(epos),
            },
        )
        .unwrap();
        step_n(&mut wr, 6);
        let hp_before_b = wr.entities.hp(er_idx);
        wr.command(
            hr,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Entity(er),
            },
        )
        .unwrap();
        step_n(&mut wr, 6);
        assert!(wr.entities.hp(er_idx) < hp_before_b);
        assert!(wr.entities.item_runtime(er_idx).unwrap().armor_shred_stacks >= 1);
        assert!(wr.entities.item_runtime(0).unwrap().aftershock_armed_until <= wr.tick);

        // 3. Vox B applies Resonance -> Vox A fires 2 resonant basic attacks with PoisonedShiv / Bonesaw.
        let vox = kit_spec_by_hero_id("Vox").unwrap();
        let (mut wv, hv, _av, ev) =
            setup_matchup_with_items(vox, 103, &[BasicItem::Bonesaw, BasicItem::PoisonedShiv]);
        learn_all_round_robin(&mut wv, hv);
        let ev_idx = wv.entities.iter().position(|e| e.id == ev).unwrap();
        wv.command(
            hv,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        step_n(&mut wv, 4);
        assert!(
            wv.entities
                .hero_kit(ev_idx)
                .is_some_and(|k| k.marks.contains_key(&marks::RESONANCE))
        );
        wv.command(
            hv,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 25.0, y: 0.0 }),
            },
        )
        .unwrap();
        step_n(&mut wv, 24);
        assert!(wv.entities.item_runtime(ev_idx).unwrap().armor_shred_stacks >= 2);
    }

    #[test]
    fn unified_13_heroes_and_all_57_playable_kits_cast_deterministically() {
        let unified_ids = [
            "Idris",
            "Gwen",
            "Amael",
            "Catherine",
            "Yates",
            "Reim",
            "Lorelai",
            "Ringo",
            "Adagio",
            "Lyra",
            "SAW",
            "Karas",
            "Shin",
        ];
        for hero_id in unified_ids {
            let spec = kit_spec_by_hero_id(hero_id)
                .unwrap_or_else(|| panic!("missing unified spec for {hero_id}"));
            let (mut w1, h1, a1, e1) = setup_matchup(spec, 300 + u64::from(spec.type_id));
            let (mut w2, h2, a2, e2) = setup_matchup(spec, 300 + u64::from(spec.type_id));
            for (w, h, a, e) in [(&mut w1, h1, a1, e1), (&mut w2, h2, a2, e2)] {
                learn_all_round_robin(w, h);
                for (slot, ab) in [
                    (AbilitySlot::A, &spec.a),
                    (AbilitySlot::B, &spec.b),
                    (AbilitySlot::C, &spec.c),
                ] {
                    if spec.resource != ResourceKind::None
                        && let Some(k) = w.entities.hero_kit_mut(0)
                    {
                        k.resource = spec.resource_max;
                        k.resource_initialized = true;
                    }
                    let epos = w
                        .entities
                        .position(w.entities.iter().position(|u| u.id == e).unwrap());
                    let target = pick_cast_target(ab.targeting, h, e, a, epos);
                    w.command(h, Command::Cast { slot, target })
                        .unwrap_or_else(|err| {
                            panic!("unified hero {hero_id} {slot:?} failed: {err}")
                        });
                    step_n(w, 8);
                    for _ in 0..40 {
                        if w.entities.cast(0).is_none() {
                            break;
                        }
                        step_n(w, 1);
                    }
                    step_n(w, 4);
                }
            }
            assert_eq!(
                w1.state_digest(),
                w2.state_digest(),
                "unified hero {hero_id} drifted across paired deterministic runs"
            );
        }

        let playable: Vec<&HeroKitSpec> = all_specs().into_iter().take(57).collect();
        assert_eq!(playable.len(), 57);
        for spec in playable {
            let seed = 900 + u64::from(spec.type_id);
            let (mut w1, h1, a1, e1) = setup_matchup(spec, seed);
            let (mut w2, h2, a2, e2) = setup_matchup(spec, seed);
            for (w, h, a, e) in [(&mut w1, h1, a1, e1), (&mut w2, h2, a2, e2)] {
                learn_all_round_robin(w, h);
                if spec.hero_id == "Glaive" {
                    // Finish the eight-unit dash within Twisted Stroke range.
                    let victim = w.index(e).unwrap();
                    w.entities.set_position(victim, Position { x: 30., y: 0. });
                }
                if spec.hero_id == "Skye" {
                    w.command(h, Command::Attack(e)).unwrap();
                    step_n(w, 8);
                }
                for (slot, ab) in [
                    (AbilitySlot::A, &spec.a),
                    (AbilitySlot::B, &spec.b),
                    (AbilitySlot::C, &spec.c),
                ] {
                    if spec.hero_id == "Viola" && slot == AbilitySlot::C {
                        w.entities.cooldown_mut(0)[0] = 0;
                        let epos = w
                            .entities
                            .position(w.entities.iter().position(|u| u.id == e).unwrap());
                        w.command(
                            h,
                            Command::Cast {
                                slot: AbilitySlot::A,
                                target: CastTarget::Point(epos),
                            },
                        )
                        .unwrap();
                        step_n(w, 6);
                        for _ in 0..40 {
                            if w.entities.cast(0).is_none() {
                                break;
                            }
                            step_n(w, 1);
                        }
                        step_n(w, 2);
                    }
                    if spec.resource != ResourceKind::None
                        && let Some(k) = w.entities.hero_kit_mut(0)
                    {
                        k.resource = spec.resource_max;
                        k.resource_initialized = true;
                    }
                    let epos = w
                        .entities
                        .position(w.entities.iter().position(|u| u.id == e).unwrap());
                    let target = pick_cast_target(ab.targeting, h, e, a, epos);
                    w.command(h, Command::Cast { slot, target })
                        .unwrap_or_else(|err| panic!("{} {slot:?} failed: {err}", spec.hero_id));
                    step_n(w, 6);
                    // A released dash can still be in flight or recovering.
                    for _ in 0..40 {
                        if w.entities.cast(0).is_none() && !w.lance_recovering(0) {
                            break;
                        }
                        step_n(w, 1);
                    }
                    step_n(w, 2);
                }
            }
            assert_eq!(
                w1.state_digest(),
                w2.state_digest(),
                "{} deterministic digest mismatch",
                spec.hero_id
            );
        }
    }
}

#[test]
fn smoke_bomb_and_camouflage_clear_attack_reveal_and_obey_damage_grace() {
    use crate::StealthKind;
    use crate::ecs::score::DamageSchool;
    for (name, kind, breaks_on_damage) in [
        ("Sayoc", StealthKind::TakaSmokeBomb, true),
        ("Kestrel", StealthKind::KestrelCamouflage, false),
    ] {
        let spec = kit_spec_by_hero_id(name).unwrap();
        let (mut world, hero, _, enemy) = prepare_hero_matchup(spec, 15);
        let enemy_idx = world.index(enemy).unwrap();
        let enemy_team = world.entities[enemy_idx].team;
        for i in 0..10 {
            world.entities[i].bot = false;
        }
        world.reveal_attacker_to_team(0, enemy_team);
        assert!(world.attack_revealed_this_tick(0));
        world.command(hero, Command::Learn(AbilitySlot::B)).unwrap();
        world
            .command(
                hero,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..50 {
            world.step();
            if world.active_stealth(0).is_some() {
                break;
            }
        }
        assert_eq!(world.active_stealth(0).unwrap().source.kind, kind);
        assert_eq!(world.entities.visibility_state(0).attack_revealed_mask, 0);
        assert!(!world.visible_index(enemy_team, 0));
        world.hurt(
            enemy,
            enemy_team,
            0,
            50.0,
            DamageSchool::True,
            &mut Vec::new(),
        );
        assert!(world.is_stealthed(0), "{name} lost stealth inside grace");
        world.tick += 14;
        world.hurt(
            enemy,
            enemy_team,
            0,
            50.0,
            DamageSchool::True,
            &mut Vec::new(),
        );
        assert_eq!(world.is_stealthed(0), !breaks_on_damage, "{name}");
    }
}

#[test]
fn flicker_perk_requires_brush_and_true_sight_can_reveal_it() {
    let data = GameData::builtin();
    let mut world = World::from_data(19, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.select_hero(0, "Flicker", data).unwrap();
    world.use_aral_lane().unwrap();
    world.install_map_data(data).unwrap();
    world.enable_builtin_hero_kits();
    let open = Position { x: -22.0, y: -1.0 };
    let brush = Position {
        x: -22.94,
        y: -5.37,
    };
    assert!(!world.in_brush(open));
    assert!(world.in_brush(brush));
    world.entities.set_position(0, open);
    step_ticks(&mut world, 25);
    assert!(!world.is_stealthed(0));
    world.entities.set_position(0, brush);
    step_ticks(&mut world, 25);
    assert_eq!(
        world.active_stealth(0).unwrap().source.kind,
        crate::StealthKind::FlickerBrush
    );
    assert!(!world.visible_index(1, 0));
    world.apply_true_sight_reveal(0, world.tick + 20);
    assert!(world.visible_index(1, 0));
    assert!(world.is_stealthed(0));
}

#[test]
fn ishtar_c_empowered_damage_scales_with_level_and_persists_beyond_eight_attacks() {
    let spec = kit_spec_by_hero_id("Ishtar").unwrap();
    for (level, expected) in [(6, 135.), (12, 159.)] {
        let (mut world, ishtar, _, enemy) = prepare_hero_matchup(spec, 128);
        let enemy_index = world.index(enemy).unwrap();
        world.entities[0].bot = false;
        world.entities[enemy_index].bot = false;
        world.entities.set_level(0, level);
        world.entities[0].stats.weapon = 100.;
        world.entities[0].stats.range = 5.;
        world.entities[0].item_stats.crystal = 50.;
        world.entities[0].item_stats.attack_speed = 2.;
        world.entities[enemy_index].stats.armor = 0.;
        let mut vitals = world.entities.vitals(enemy_index);
        vitals.hp = 20_000.;
        vitals.max_hp = 20_000.;
        world.entities.set_vitals(enemy_index, vitals);
        world
            .entities
            .set_position(enemy_index, Position { x: 28., y: 0. });
        world
            .command(ishtar, Command::Learn(AbilitySlot::C))
            .unwrap();
        world
            .command(
                ishtar,
                Command::Cast {
                    slot: AbilitySlot::C,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        world.step();
        let end = world.entities.hero_kit(0).unwrap().empowered_until;
        assert!(end > world.tick);
        world.command(ishtar, Command::Attack(enemy)).unwrap();
        let mut hits = Vec::new();
        while world.tick < end + 20 {
            hits.extend(world.step().into_iter().filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    presentation: Some(presentation),
                    ..
                }) if source == ishtar
                    && target == enemy
                    && presentation.school == crate::DamageSchool::Weapon =>
                {
                    Some((world.tick, amount))
                }
                _ => None,
            }));
        }
        assert_eq!(world.entities.hero_kit(0).unwrap().empowered_attacks, 0);
        assert!(hits.len() >= 9, "level={level} hits={hits:?}");
        assert!(
            hits.iter()
                .all(|&(tick, amount)| tick < end && (amount - expected).abs() < 0.001),
            "{hits:?}"
        );
    }
}

#[test]
fn ishtar_shadow_razor_keeps_the_four_commanded_blades_at_their_destination() {
    use halcyon_data::CombatChildTemplate as Child;
    let data = GameData::builtin();
    let mut world = World::from_data(77, 2, data).unwrap();
    world.assign_teams(&[0, 1]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Ishtar", data).unwrap();
    world.entities[0].bot = false;
    world.entities[1].bot = false;
    world.entities.set_ability_ranks(0, [1, 1, 1]);
    world.entities.set_position(0, Position { x: 24., y: 0. });
    world.entities.set_position(1, Position { x: 40., y: 0. });
    world.entities[1].stats.shield = 0.;
    let owner = world.entities[0].id;
    let enemy = world.entities[1].id;
    let blades = |w: &World| {
        w.entities
            .iter_views()
            .filter(|a| {
                a.owner == Some(owner) && a.hp() > 0. && a.type_id == Child::IshtarMinion.as_raw()
            })
            .map(|a| (a.id, a.position()))
            .collect::<Vec<_>>()
    };
    let cast = |slot, target| Command::Cast { slot, target };
    world
        .command(owner, cast(AbilitySlot::C, CastTarget::SelfCast))
        .unwrap();
    step_ticks(&mut world, 16);
    let mut previous = blades(&world);
    assert_eq!(previous.len(), 4);
    let destination = Position { x: 31., y: 0. };
    world
        .command(owner, cast(AbilitySlot::A, CastTarget::Point(destination)))
        .unwrap();
    for _ in 0..24 {
        world.step();
        let current = blades(&world);
        assert_eq!(current.len(), 4);
        for ((id, pos), (last, from)) in current.iter().zip(&previous) {
            assert_eq!(id, last);
            assert!(
                from.dist(*pos) <= 24. / crate::TICK_HZ as f32 + 0.001,
                "blade {id} jumped from {from:?} to {pos:?}"
            );
        }
        previous = current;
    }
    assert!(
        previous.iter().all(|(_, p)| p.dist(destination) < 0.001),
        "{previous:?}"
    );
    // Blade Whirl reads the same positions as replication. None of the
    // four blades can return to the caster before the next command.
    world.entities.set_position(1, destination);
    world
        .command(owner, cast(AbilitySlot::B, CastTarget::SelfCast))
        .unwrap();
    let hits = step_ticks(&mut world, 12)
        .into_iter()
        .filter_map(|event| match event {
            Event::Combat(CombatEvent::Damage {
                source,
                target,
                amount,
                ..
            }) if source == owner && target == enemy => Some(amount),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(hits, [40., 30., 30., 30.]);
    assert_eq!(blades(&world), previous);
}

#[test]
fn ishtar_living_blades_attack_with_their_owner() {
    let data = GameData::builtin();
    for (slot, aim, expected_blades) in [
        (
            AbilitySlot::A,
            CastTarget::Point(Position { x: 25., y: 0. }),
            1,
        ),
        (AbilitySlot::C, CastTarget::SelfCast, 4),
    ] {
        let mut world = World::from_data(77, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Ishtar", data).unwrap();
        world.entities[0].bot = false;
        world.entities[1].bot = false;
        world.entities.set_ability_ranks(0, [1, 0, 1]);
        world.entities.set_position(0, Position { x: 24., y: 0. });
        world.entities.set_position(1, Position { x: 25., y: 0. });
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        world
            .command(source, Command::Cast { slot, target: aim })
            .unwrap();

        let is_blade_damage = |event: &Event| {
            matches!(event, Event::Combat(CombatEvent::Damage {
                source: attacker, target: victim, amount, ..
            }) if *attacker == source && *victim == target && (*amount - 10. / 1.2).abs() < 0.001)
        };
        assert_eq!(
            step_ticks(&mut world, 30)
                .iter()
                .filter(|e| is_blade_damage(e))
                .count(),
            0
        );
        world.command(source, Command::Attack(target)).unwrap();
        let mut observed = 0;
        let mut released = false;
        for _ in 0..15 {
            for event in world.step() {
                if matches!(event, Event::Combat(CombatEvent::Attack {
                    source: attacker, target: victim, .. }) if attacker == source && victim == target)
                {
                    assert!(!released);
                    released = true;
                    world.command(source, Command::Stop).unwrap();
                }
                if is_blade_damage(&event) {
                    assert!(released);
                    observed += 1;
                }
            }
        }
        assert!(released);
        assert_eq!(observed, expected_blades, "{slot:?}");
    }
}

#[test]
fn only_phinn_grants_a_snapshot_buff_with_fortified_health() {
    use crate::SimBuffKind;

    let data = GameData::builtin();
    let mut world = World::from_data(137, 2, data).unwrap();
    world.assign_teams(&[0, 0]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Sanfeng", data).unwrap();
    world.select_hero(1, "Phinn", data).unwrap();
    let target = world.entities[0].id;
    let mut events = Vec::new();
    HeroKitContext::new(&mut world, &mut events, 0).grant_fortified(0, 100., 2.);
    assert_eq!(world.entities.shield_state(0).fortified_health, 100.);
    assert!(
        !world.active_actor_buffs(target).iter().any(|buff| matches!(
            buff.kind,
            SimBuffKind::FortifiedHealth | SimBuffKind::PhinnPoliteCompanyFortify
        ))
    );

    HeroKitContext::new(&mut world, &mut events, 1).grant_fortified(0, 200., 3.);
    let live = events
        .iter()
        .find_map(|event| match event {
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == SimBuffKind::PhinnPoliteCompanyFortify =>
            {
                Some(*buff)
            }
            _ => None,
        })
        .expect("Polite Company must grant a live buff");
    assert_eq!(live.source, world.entities[1].id);
    assert!(world.active_actor_buffs(target).contains(&live));
}

#[test]
fn ozo_recovery_amplifies_external_and_ability_healing_once() {
    use crate::heroes::engine::context::HeroKitContext;

    let data = GameData::builtin();
    for (hero, level, expected) in [("Ozo", 1, 117.), ("Ozo", 12, 130.), ("Baptiste", 1, 100.)] {
        let mut world = crate::World::from_data(137, 2, data).unwrap();
        world.assign_teams(&[0, 0]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, hero, data).unwrap();
        world.entities.set_level(0, level);
        let src = world.entities[1].id;
        let mut v = world.entities.vitals(0);
        v.max_hp = 4000.;
        v.hp = 3000.;
        world.entities.set_vitals(0, v);
        let mut events = Vec::new();

        world.heal(src, 0, 100., &mut events);
        assert!((world.entities.hp(0) - 3000. - expected).abs() < 0.001);
        {
            let mut ctx = HeroKitContext::new(&mut world, &mut events, 1);
            ctx.heal_unit(0, 100.);
            ctx.grant_fortified(0, 100., 2.);
        }
        assert!((world.entities.hp(0) - 3000. - expected * 2.).abs() < 0.001);
        assert!((world.entities.shield_state(0).fortified_health - expected).abs() < 0.001);

        let tick = world.tick;
        let rules = crate::items::actives::ActiveRules::default();
        crate::items::actives::grant_barrier(&mut world.entities, 1, 0, 100., 40, tick, &rules);
        assert!((world.entities.shield_state(0).barrier - expected).abs() < 0.001);
    }
}

#[test]
fn churnwalker_rejects_repeat_hooks_and_clears_broken_links() {
    use crate::heroes::engine::{KitEffect, KitEffectKind};

    let spec = kit_spec_by_hero_id("Churnwalker").unwrap();
    let (mut world, source, _, first) = prepare_hero_matchup(spec, 89);
    let second = world.entities[3].id;
    let first_pos = Position { x: 25., y: 0. };
    let second_pos = Position { x: 29., y: 0. };
    for (index, position) in [
        (0, Position { x: 24., y: 0. }),
        (1, first_pos),
        (3, second_pos),
    ] {
        world.entities[index].bot = false;
        world.entities.set_position(index, position);
        let mut vitals = world.entities.vitals(index);
        vitals.max_hp = 4000.;
        vitals.hp = 3000.;
        world.entities.set_vitals(index, vitals);
    }
    world
        .command(source, Command::Learn(AbilitySlot::A))
        .unwrap();
    for point in [first_pos, second_pos] {
        world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(point),
                },
            )
            .unwrap();
        step_ticks(&mut world, 24);
    }
    let links = |world: &crate::World| {
        world
            .entities
            .spells::<KitEffect>()
            .filter_map(|effect| match effect.kind {
                KitEffectKind::Tether {
                    required_mark: Some(marks::CHURNWALKER_TETHER),
                    target_id,
                    ..
                } if effect.owner_id == source => Some(target_id),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(links(&world), [first, second]);
    let before = world.entities.hero_kit(1).unwrap().marks[&marks::CHURNWALKER_TETHER];
    world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(first_pos),
            },
        )
        .unwrap();
    for _ in 0..12 {
        let events = world.step();
        assert!(events.iter().all(|event| !matches!(event,
            Event::Combat(CombatEvent::Damage { source: actor, target, amount, .. })
                if *actor == source && *target == first && *amount > 30.0
        )));
    }
    assert!(world.entities.cooldown(0)[0] > world.tick);
    assert_eq!(links(&world), [first, second]);
    assert_eq!(
        world.entities.hero_kit(1).unwrap().marks[&marks::CHURNWALKER_TETHER].until,
        before.until
    );

    world.entities.set_position(1, Position { x: 40., y: 0. });
    world.step();
    assert_eq!(links(&world), [second]);
    assert_eq!(world.kit_mark_stacks(first, marks::CHURNWALKER_TETHER), 0);
    assert_eq!(world.kit_mark_stacks(second, marks::CHURNWALKER_TETHER), 1);

    world
        .command(source, Command::Learn(AbilitySlot::B))
        .unwrap();
    world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
    step_ticks(&mut world, 12);
    assert_eq!(links(&world), [second]);

    // Generic tethers have no required mark, even from the same caster.
    world.entities.spawn_spell(KitEffect {
        child: None,
        projectile: None,
        owner_id: source,
        team: world.entities[0].team,
        position: second_pos,
        goal: second_pos,
        kind: KitEffectKind::Tether {
            required_mark: None,
            ability_slot: 0,
            target_id: second,
            anchor_pos: second_pos,
            break_range: 20.0,
            dps_pct_hp: 0.02,
            break_damage: 0.0,
            break_stun_ticks: 0,
            anchor_follows_caster: false,
            next_tick: world.tick + 20,
            end_tick: world.tick + 60,
        },
    });
    world
        .command(source, Command::Learn(AbilitySlot::C))
        .unwrap();
    world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Point(second_pos),
            },
        )
        .unwrap();
    step_ticks(&mut world, 16);
    assert!(links(&world).is_empty());
    assert_eq!(world.kit_mark_stacks(second, marks::CHURNWALKER_TETHER), 0);
    let generic_tether_pulses = (0..8).flat_map(|_| world.step()).any(|event| {
        matches!(
            event,
            Event::Combat(CombatEvent::Damage { source: actor, target, .. })
                if actor == source && target == second
        )
    });
    assert!(generic_tether_pulses);
}

#[test]
fn churnwalker_heals_from_own_hits_and_only_shares_damage_once() {
    let spec = kit_spec_by_hero_id("Churnwalker").unwrap();
    let (mut world, source, _, first) = prepare_hero_matchup(spec, 89);
    let second = world.entities[3].id;
    let origin = Position { x: 24., y: 0. };
    let first_pos = Position { x: 25., y: 0. };
    let second_pos = Position { x: 29., y: 0. };
    for (index, position) in [(0, origin), (1, first_pos), (3, second_pos)] {
        world.entities[index].bot = false;
        world.entities.set_position(index, position);
        let mut vitals = world.entities.vitals(index);
        vitals.max_hp = 4000.;
        vitals.hp = 3000.;
        world.entities.set_vitals(index, vitals);
    }
    assert_eq!(world.entities[1].id, first);
    world
        .command(source, Command::Learn(AbilitySlot::A))
        .unwrap();
    for point in [first_pos, second_pos] {
        world
            .command(
                source,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(point),
                },
            )
            .unwrap();
        step_ticks(&mut world, 24);
    }
    assert_eq!(world.kit_mark_stacks(first, marks::CHURNWALKER_TETHER), 1);
    assert_eq!(world.kit_mark_stacks(second, marks::CHURNWALKER_TETHER), 1);

    world.command(source, Command::Attack(first)).unwrap();
    let events = (0..40)
        .find_map(|_| {
            let events = world.step();
            events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::Damage { source: actor, target, presentation: Some(presentation), .. })
                    if *actor == source && *target == first && presentation.school == crate::DamageSchool::Weapon))
                .then_some(events)
        })
        .expect("Churnwalker's own basic must land");
    for (target, school) in [
        (first, crate::DamageSchool::Weapon),
        (second, crate::DamageSchool::True),
    ] {
        assert_eq!(events.iter().filter(|event| matches!(event,
            Event::Combat(CombatEvent::Damage { source: actor, target: victim, presentation: Some(presentation), .. })
                if *actor == source && *victim == target && presentation.school == school)).count(), 1);
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
        Event::Combat(CombatEvent::Heal { source: actor, target, amount, .. })
            if *actor == source && *target == source && *amount > 0.))
            .count(),
        1
    );
}

#[test]
fn baptiste_four_real_hits_amplify_basic_and_ability_damage_separately() {
    let spec = kit_spec_by_hero_id("Baptiste").unwrap();
    for cast_ability in [false, true] {
        let mut measured = Vec::new();
        for charged in [false, true] {
            let (mut world, source, _, target) = prepare_hero_matchup(spec, 211);
            let victim = world.index(target).unwrap();
            let aim = Position { x: 25., y: 0. };
            world.entities[victim].bot = false;
            world.entities.set_position(victim, aim);
            world
                .command(source, Command::Learn(AbilitySlot::A))
                .unwrap();
            if charged {
                world.command(source, Command::Attack(target)).unwrap();
                for _ in 0..200 {
                    world.step();
                    if world.kit_mark_stacks(source, marks::BAPTISTE_EMPOWERED) > 0 {
                        break;
                    }
                }
                assert_eq!(world.kit_mark_stacks(source, marks::BAPTISTE_EMPOWERED), 1);
                world.command(source, Command::Stop).unwrap();
                step_ticks(&mut world, 8);
            }
            if cast_ability {
                world
                    .command(
                        source,
                        Command::Cast {
                            slot: AbilitySlot::A,
                            target: CastTarget::Point(aim),
                        },
                    )
                    .unwrap();
            } else {
                world.command(source, Command::Attack(target)).unwrap();
            }
            let school = if cast_ability {
                crate::DamageSchool::Crystal
            } else {
                crate::DamageSchool::Weapon
            };
            let hit = (0..70)
                .find_map(|_| {
                    world.step().into_iter().find_map(|event| {
                        if let Event::Combat(CombatEvent::Damage {
                            source: actor,
                            target: victim,
                            amount,
                            presentation: Some(presentation),
                            ..
                        }) = event
                            && actor == source
                            && victim == target
                            && amount > 0.
                            && presentation.school == school
                        {
                            Some(amount)
                        } else {
                            None
                        }
                    })
                })
                .expect("expected a damaging hit");
            measured.push(hit);
            if charged {
                assert_eq!(world.kit_mark_stacks(source, marks::SOUL_FRAGMENT), 0);
            }
        }
        let expected = if cast_ability { 2. } else { 1.35 };
        assert!(
            (measured[1] - measured[0] * expected).abs() < 0.01,
            "{cast_ability}: {measured:?}"
        );
    }
}

#[test]
fn ishtar_blade_storm_hits_around_actual_blades_and_reduces_overlap() {
    let data = GameData::builtin();
    for overlapping in [false, true] {
        let mut world = crate::World::from_data(149, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Ishtar", data).unwrap();
        for i in 0..2 {
            world.entities[i].bot = false;
        }
        world.entities.set_level(0, 6);
        world.entities.set_skill_points(0, 2);
        world.entities.set_position(0, Position { x: 24., y: 0. });
        world.entities.set_position(1, Position { x: 36., y: 0. });
        world.entities[1].stats.shield = 0.;
        let caster = world.entities[0].id;
        let target = world.entities[1].id;
        let blade = Position { x: 30., y: 0. };
        for slot in [AbilitySlot::A, AbilitySlot::B] {
            world.command(caster, Command::Learn(slot)).unwrap();
        }
        world
            .command(
                caster,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(blade),
                },
            )
            .unwrap();
        step_ticks(&mut world, 20);
        let x = if overlapping { 27. } else { 30.5 };
        world.entities.set_position(1, Position { x, y: 0. });
        world
            .command(
                caster,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        let damage: Vec<_> = step_ticks(&mut world, 15)
            .into_iter()
            .filter_map(|event| {
                if let Event::Combat(CombatEvent::Damage {
                    source,
                    target: victim,
                    amount,
                    ..
                }) = event
                    && source == caster
                    && victim == target
                {
                    Some(amount)
                } else {
                    None
                }
            })
            .collect();
        let expected = if overlapping {
            &[40., 30.][..]
        } else {
            &[40.][..]
        };
        assert_eq!(damage, expected);
        assert!(world.entities.status(1).generic_slow_until() > world.tick);
        assert!(world.kit_bonus_stats(0).move_speed_flat > 0.);
    }
}

#[test]
fn karas_one_cast_grants_point_four_movement_speed_for_five_seconds() {
    let spec = kit_spec_by_hero_id("Karas").unwrap();
    let (mut world, source, _, _) = prepare_hero_matchup(spec, 233);
    world
        .command(source, Command::Learn(AbilitySlot::A))
        .unwrap();
    world
        .command(
            source,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(Position { x: 26., y: 0. }),
            },
        )
        .unwrap();
    for _ in 0..16 {
        world.step();
        if world.kit_bonus_stats(0).move_speed_flat > 0. {
            break;
        }
    }
    let duration = 5 * crate::TICK_HZ as usize;
    assert_eq!(world.kit_bonus_stats(0).move_speed_flat, 0.4);
    step_ticks(&mut world, duration - 1);
    assert_eq!(world.kit_bonus_stats(0).move_speed_flat, 0.4);
    step_ticks(&mut world, 1);
    assert_eq!(world.kit_bonus_stats(0).move_speed_flat, 0.);
}

#[test]
fn karas_mistral_layers_expire_independently_and_allow_a_later_cast() {
    let spec = kit_spec_by_hero_id("Karas").unwrap();
    let (mut world, source, _, _) = prepare_hero_matchup(spec, 367);
    for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
        world.command(source, Command::Learn(slot)).unwrap();
    }

    fn cast(world: &mut World, source: u32, slot: AbilitySlot) {
        let position = world.entities.position(0);
        let target = CastTarget::Point(Position {
            x: position.x + 1.5,
            y: position.y,
        });
        world
            .command(source, Command::Cast { slot, target })
            .unwrap();
        step_ticks(world, 12);
    }

    fn move_one_tick(world: &mut World, source: u32) -> f32 {
        let previous = world.entities.position(0);
        world
            .command(
                source,
                Command::MoveTo(Position {
                    x: previous.x + 4.,
                    y: previous.y,
                }),
            )
            .unwrap();
        step_ticks(world, 1);
        world.command(source, Command::Stop).unwrap();
        previous.dist(world.entities.position(0))
    }

    let baseline_step = move_one_tick(&mut world, source);
    let bonus = |world: &mut World, expected: f32| {
        assert!((world.kit_bonus_stats(0).move_speed_flat - expected).abs() < 0.001);
        let moved = move_one_tick(world, source);
        assert!((moved - baseline_step - expected / crate::TICK_HZ as f32).abs() < 0.001);
    };

    for (slot, expected) in [
        (AbilitySlot::A, 0.4),
        (AbilitySlot::B, 0.8),
        (AbilitySlot::C, 1.2),
    ] {
        cast(&mut world, source, slot);
        bonus(&mut world, expected);
    }
    let [first, second, third] = world.entities.hero_kit(0).unwrap().mistral_stacks_until[..]
    else {
        panic!("expected three active layers")
    };
    assert!(first < second && second < third);

    // Reset A to exercise a fourth pulse above the movement cap in the simulator.
    world.entities.cooldown_mut(0)[AbilitySlot::A.idx()] = 0;
    cast(&mut world, source, AbilitySlot::A);
    bonus(&mut world, 1.2);
    let [a, b, c, fourth] = world.entities.hero_kit(0).unwrap().mistral_stacks_until[..] else {
        panic!("expected four active pulses")
    };
    assert_eq!((a, b, c), (first, second, third));
    assert!(third < fourth);

    for (until, expected) in [(first, 1.2), (second, 0.8), (third, 0.4), (fourth, 0.)] {
        while world.tick < until {
            world.step();
        }
        bonus(&mut world, expected);
    }

    while world.tick < world.entities.cooldown(0)[AbilitySlot::A.idx()] {
        world.step();
    }
    cast(&mut world, source, AbilitySlot::A);
    bonus(&mut world, 0.4);
}
#[test]
fn tony_perk_barrier_and_lockout_use_separate_deadlines_and_taunt_resets_only_lockout() {
    use crate::SimBuffKind::{TonyPerkBarrier, TonyPerkBarrierControl};
    let spec = kit_spec_by_hero_id("Tony").unwrap();
    for (level, bonus, amount, cooldown_ticks) in [
        (1, 0., 60., 200),
        (1, 150., 90., 200),
        (2, 0., 82., 193),
        (2, 150., 112., 193),
        (12, 0., 302., 120),
    ] {
        let (mut world, actor, _, _) = prepare_hero_matchup(spec, 397);
        world.entities.set_level(0, level);
        *world.entities.bonus_hp_mut(0) = bonus;
        let mut events = vec![];
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        let hit = spec.perk.on_take_damage.unwrap();
        hit(&mut ctx, None, 10., crate::DamageSchool::Weapon);
        hit(&mut ctx, None, 10., crate::DamageSchool::Weapon);
        let status = world.entities.status(0);
        assert_eq!(status.barrier, amount);
        assert_eq!(status.barrier_until, world.tick + 2 * crate::TICK_HZ);
        let applied = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::BuffApplied { buff, .. }) => {
                    Some((buff.kind, buff.remaining_seconds))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            applied,
            [
                (TonyPerkBarrier, 2.),
                (
                    TonyPerkBarrierControl,
                    cooldown_ticks as f32 / crate::TICK_HZ as f32
                )
            ]
        );
        world
            .kit_execute_release(0, AbilitySlot::B, 1, CastTarget::SelfCast, &mut events)
            .unwrap();
        let active = world.active_actor_buffs(actor);
        assert!(active.iter().any(|buff| buff.kind == TonyPerkBarrier));
        assert!(
            !active
                .iter()
                .any(|buff| buff.kind == TonyPerkBarrierControl)
        );
    }
}

#[test]
fn tony_barrier_break_with_same_hit_perk_reproc_records_pre_reproc_absorption_and_dirty_delta() {
    let spec = kit_spec_by_hero_id("Tony").unwrap();
    // Test both residual barrier (18.0 -> 134.0) and equal-value barrier (134.0 -> 134.0)
    // so ActorShieldState change detection stays dirty even when start == end.
    for old_barrier in [18.0_f32, 134.0_f32] {
        let (mut world, tony, enemy, _) = prepare_hero_matchup(spec, 397);
        world.entities.set_level(0, 3);
        *world.entities.bonus_hp_mut(0) = 150.0; // 60 + 22*2 + 0.2*150 = 134.0
        let until = world.tick + 40;
        {
            let status = world.entities.status_mut(0);
            status.barrier = old_barrier;
            status.barrier_until = until;
        }
        world.entities.sync_shield_state(0, world.tick);
        let _ = world.take_actor_deltas();
        world.step();
        let _ = world.take_actor_deltas();

        let hp_before = world.entities.hp(0);
        let hit_damage = old_barrier + 30.9053;
        let mut events = Vec::new();
        world.hurt(
            enemy,
            1,
            0,
            hit_damage,
            crate::DamageSchool::Weapon,
            &mut events,
        );

        let damage = events
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    target,
                    amount,
                    presentation: Some(presentation),
                    ..
                }) if *target == tony => Some((*amount, *presentation)),
                _ => None,
            })
            .expect("damage event on Tony");
        assert!((damage.0 - 30.9053).abs() < 1e-3);
        assert!((damage.1.unclamped_hp_damage - 30.9053).abs() < 1e-3);
        assert!(
            (damage.1.absorbed - old_barrier).abs() < 1e-3,
            "absorbed must reflect the depleted barrier before perk re-proc"
        );
        assert!((damage.1.shield_before.barrier - old_barrier).abs() < 1e-3);
        assert_eq!(damage.1.shield_after.barrier, 0.0);
        assert!((hp_before - world.entities.hp(0) - 30.9053).abs() < 1e-3);
        assert!((world.entities.shield_state(0).barrier - 134.0).abs() < 1e-3);
        world.step();
        assert!(
            world.take_actor_deltas().shield_changed.contains(&tony),
            "shield_changed must stay dirty for old_barrier={old_barrier}"
        );
    }
}

#[test]
fn tony_mighty_brawler_grants_attack_speed_without_arming_jawbreaker() {
    let data = GameData::builtin();
    for (talent, attack_speed) in [("Talent_Tony_TalentA", 0.1), ("Talent_Tony_TalentC", 0.)] {
        let mut w = World::from_data(397, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.use_aral_lane().unwrap();
        w.select_hero(0, "Tony", data).unwrap();
        w.set_named_talent(1, Some((talent, NonZeroU8::MIN)), data)
            .unwrap();
        let spec = kit_spec_by_hero_id("Tony").unwrap();
        let mut events = vec![];
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        spec.perk.on_tick.unwrap()(&mut ctx);
        assert_eq!(w.kit_bonus_stats(0).attack_speed, attack_speed);
        assert_eq!(w.kit_mark_stacks(1, marks::TONY_A_BOOST), 0);
    }
}

#[test]
fn tony_rise_punches_are_single_weapon_hits_and_only_the_live_third_is_special() {
    use crate::ImpactEffect::{Standard, TonyFinalPunch};
    use crate::combat::{SpellEffect, persistent_spells::TimedSpell};

    for (bonus, expire, passives) in [(0., false, false), (20., false, true), (0., true, true)] {
        let (mut world, source, _, target) =
            prepare_hero_matchup(kit_spec_by_hero_id("Tony").unwrap(), 397);
        world.use_sovereigns_rise_5v5(None).unwrap();
        world.tick = crate::SOVEREIGNS_5V5_PREP_TICKS + 1;
        let victim = world.index(target).unwrap();
        world.entities[victim].stats.armor = 100.;
        world.entities[0].stats.weapon = 83. + bonus;
        world.entities[0].item_stats.bonus_weapon = bonus;
        world.entities.set_ability_ranks(0, [1, 0, 0]);
        let mut events = vec![];
        world
            .kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut events)
            .unwrap();
        let start = world.tick;
        let base = (83. + bonus) / 2.;
        let boosted = base + (10. + 0.7 * bonus) / 2.;
        for punch in 1..=4 {
            let due = start
                + if expire && punch >= 3 {
                    4 * crate::TICK_HZ
                } else {
                    punch
                };
            let mut swing = SpellEffect::impact(
                due,
                source,
                world.entities[0].team,
                target,
                base,
                crate::DamageSchool::Weapon,
            )
            .with_kit_basic_hit()
            .melee_swing(passives, 0.);
            events.clear();
            world.tick = due;
            assert!(!swing.advance(
                bevy_ecs::entity::Entity::PLACEHOLDER,
                &mut world,
                &mut events
            ));
            let hits: Vec<_> = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(CombatEvent::Damage {
                        source: src,
                        target: dst,
                        amount,
                        effect,
                        ..
                    }) if src == source && dst == target => Some((amount, effect)),
                    _ => None,
                })
                .collect();
            let expected = match punch {
                1 | 2 => (boosted, Standard),
                3 if !expire => (boosted, TonyFinalPunch),
                _ => (base, Standard),
            };
            assert_eq!(
                hits,
                [expected],
                "punch {punch}, bonus {bonus}, expire {expire}"
            );
        }
    }
}

#[test]
fn tony_c_and_allied_rally_have_independent_speed_grants() {
    use crate::SimBuffKind::MoveSpeedBoost;
    let (mut world, tony, _, enemy) =
        prepare_hero_matchup(kit_spec_by_hero_id("Tony").unwrap(), 397);
    world
        .kit_execute_release(
            0,
            AbilitySlot::C,
            1,
            CastTarget::Point(world.entities.position(world.index(enemy).unwrap())),
            &mut Vec::new(),
        )
        .unwrap();
    assert!(
        world
            .active_actor_buffs(tony)
            .iter()
            .any(|b| b.kind == MoveSpeedBoost && b.remaining_seconds == 4.)
    );

    use halcyon_data::EntityTemplate::{Baron, Rona, Tony, Varya};
    for hero in [Tony, Rona, Baron, Varya] {
        let (mut world, _, ally, _) =
            prepare_hero_matchup(kit_spec_by_hero_id("Inara").unwrap(), 440);
        let index = world.index(ally).unwrap();
        world.entities[index].type_id = hero.as_raw();
        world
            .kit_execute_release(0, AbilitySlot::C, 1, CastTarget::SelfCast, &mut Vec::new())
            .unwrap();
        assert!(
            world
                .active_actor_buffs(ally)
                .iter()
                .any(|b| b.kind == MoveSpeedBoost && b.remaining_seconds == 7.),
            "{hero:?}"
        );
    }
}

#[test]
fn tony_jawbreaker_hits_share_a_deadline_and_consume_the_speed_boost() {
    use crate::SimBuffKind::{
        AttackSpeedBoost, MoveSpeedBoost, TonyAChargedAttack1, TonyAChargedAttack2,
        TonyAChargedAttack3, TonyASpeedBoostAndDamage,
    };
    let spec = kit_spec_by_hero_id("Tony").unwrap();
    for hits in 0..=3 {
        let (mut w, actor, _, enemy) = prepare_hero_matchup(spec, 397);
        let target = w.index(enemy).unwrap();
        w.command(actor, Command::Learn(AbilitySlot::A)).unwrap();
        let mut events = vec![];
        w.kit_execute_release(0, AbilitySlot::A, 1, CastTarget::SelfCast, &mut events)
            .unwrap();
        for (n, kind) in [
            TonyAChargedAttack1,
            TonyAChargedAttack2,
            TonyAChargedAttack3,
        ]
        .into_iter()
        .enumerate()
        {
            let active = w.active_actor_buffs(actor);
            let left = 4.0 - n as f32;
            for expected in [kind, TonyASpeedBoostAndDamage] {
                assert!(
                    active
                        .iter()
                        .any(|b| b.kind == expected && b.remaining_seconds == left)
                );
            }
            assert!(
                !active
                    .iter()
                    .any(|b| matches!(b.kind, AttackSpeedBoost | MoveSpeedBoost))
            );
            assert_eq!(w.kit_bonus_stats(0).move_speed_flat, 2.);
            assert_eq!(w.kit_bonus_stats(0).attack_speed, 0.4);
            assert_eq!(w.kit_bonus_stats(0).attack_range, 1.8);
            if n == hits {
                break;
            }
            w.tick += crate::TICK_HZ;
            w.kit_on_basic_attack(0, target, 100., false, &mut events);
            assert_eq!(w.entities.status(target).stun.active(w.tick), n == 2);
        }
        if hits < 3 {
            w.tick = 4 * crate::TICK_HZ;
            w.reconcile_sim_buffs(&mut events);
            w.kit_on_basic_attack(0, target, 100., false, &mut events);
            assert!(!w.entities.status(target).stun.active(w.tick));
        }
        let punches = events.iter().filter(|event| matches!(event,
            Event::Combat(CombatEvent::ForcedMove { actor: id, kind: crate::ForcedMoveKind::Dash,
                speed: 20., .. }) if *id == actor
        )).count();
        assert_eq!(punches, usize::from(hits != 0));
        let distance = w.entities.position(0).dist(w.entities.position(target));
        let expected = if hits == 0 { 2.5 } else { 1.85 };
        assert!((distance - expected).abs() < 0.001);
        assert_eq!(w.kit_bonus_stats(0).move_speed_flat, 0.);
        assert_eq!(w.kit_bonus_stats(0).attack_speed, 0.);
        assert_eq!(w.kit_bonus_stats(0).attack_range, 0.);
        assert!(!w.active_actor_buffs(actor).iter().any(|b| matches!(
            b.kind,
            TonyAChargedAttack1
                | TonyAChargedAttack2
                | TonyAChargedAttack3
                | TonyASpeedBoostAndDamage
        )));
    }
}

#[test]
fn kinetic_dash_charges_one_plasma_driver_and_survives_an_ordinary_attack() {
    let spec = kit_spec_by_hero_id("Kinetic").unwrap();
    let (mut world, kinetic, _, enemy) = prepare_hero_matchup(spec, 223);
    let target = world.index(enemy).unwrap();
    world.entities[0].bot = false;
    world.entities[target].bot = false;
    let aim = CastTarget::Point(world.entities.position(target));
    for slot in [AbilitySlot::A, AbilitySlot::B] {
        world.command(kinetic, Command::Learn(slot)).unwrap();
    }
    let cast_plasma = |world: &mut World| {
        world
            .command(
                kinetic,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: aim,
                },
            )
            .unwrap();
        step_ticks(world, 10)
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) if *source == kinetic && *target == enemy => Some(*amount),
                _ => None,
            })
            .expect("Plasma Driver damage")
    };
    let normal = cast_plasma(&mut world);
    world
        .command(
            kinetic,
            Command::Cast {
                slot: AbilitySlot::B,
                target: aim,
            },
        )
        .unwrap();
    step_ticks(&mut world, 5);
    assert_eq!(world.kit_mark_stacks(kinetic, marks::CHARGED_KINETIC), 1);
    world.command(kinetic, Command::Attack(enemy)).unwrap();
    let events = step_ticks(&mut world, 10);
    assert!(events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::Attack { source, target, .. }) if *source == kinetic && *target == enemy)));
    assert_eq!(world.kit_mark_stacks(kinetic, marks::CHARGED_KINETIC), 1);
    let charged = cast_plasma(&mut world);
    assert!((charged - normal * 1.30).abs() < 0.001);
    let snapshot = world.active_actor_buffs(enemy);
    assert!(
        snapshot
            .iter()
            .any(|b| b.kind == crate::SimBuffKind::KineticA2Slow)
    );
    assert!(!snapshot.iter().any(|b| b.kind == crate::SimBuffKind::Slow));
    assert_eq!(world.kit_mark_stacks(kinetic, marks::CHARGED_KINETIC), 0);
}

#[test]
fn rona_basic_hits_one_target_and_builds_bloodrage() {
    let data = GameData::builtin();
    for aral in [true, false] {
        let mut world = World::from_data(260, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        if aral {
            world.use_aral_lane().unwrap();
        } else {
            world.use_blitz().unwrap();
        }
        world.select_hero(0, "Hero016", data).unwrap();
        if !aral {
            world.tick = crate::map_blitz::BLITZ_PREP_TICKS;
        }
        let source = world.entities[0].id;
        world.entities[0].bot = false;
        world.entities.set_position(0, Position { x: 24., y: 0. });
        let primary = world.spawn(1, Kind::Minion, 1, Position { x: 25., y: 0. }, false);
        let adjacent = world.spawn(1, Kind::Minion, 1, Position { x: 25., y: 1. }, false);
        let primary_idx = world.index(primary).unwrap();
        let adjacent_idx = world.index(adjacent).unwrap();
        world.entities[primary_idx].stats.armor = 0.0;
        world.entities[primary_idx].stats.weapon = 0.0;
        world.entities[adjacent_idx].stats.weapon = 0.0;
        let expected = world.entities[0].weapon_power() * 0.9;
        let primary_hp = world.entities.hp(primary_idx);
        let adjacent_hp = world.entities.hp(adjacent_idx);
        assert!(world.entities[0].inventory.is_empty());
        assert_eq!(world.kit_resource_value(0), 0.0);

        world.command(source, Command::Attack(primary)).unwrap();
        let mut events = Vec::new();
        for _ in 0..10 {
            let frame = world.step();
            let landed = frame.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Damage { source: actor, target, .. })
                        if *actor == source && *target == primary
                )
            });
            events.extend(frame);
            if landed {
                break;
            }
        }
        assert!(events.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Damage { source: actor, target, amount, .. })
                if *actor == source && *target == primary && (*amount - expected).abs() < 0.001
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Damage { source: actor, target, .. })
                if *actor == source && *target == adjacent
        )));
        assert!(world.entities.hp(primary_idx) < primary_hp);
        assert_eq!(world.entities.hp(adjacent_idx), adjacent_hp);
        assert!(!events.iter().any(|event| matches!(
            event, Event::Combat(CombatEvent::Damage { target, amount, .. })
                 if *target == source && *amount > 0.
        )));
        assert_eq!(world.kit_resource_value(0), 8.0);
    }
}

#[test]
fn aral_rona_bloodrage_emits_the_full_amount_at_cap() {
    let data = GameData::builtin();
    let mut world = World::from_data(260, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.select_hero(0, "Hero016", data).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    world
        .purchase(1, crate::BasicItem::StormguardBanner)
        .unwrap();
    let mut events = Vec::new();
    world.set_kit_resource(0, 100., 100., &mut events);
    events.clear();
    super::aral_rona_damaged(&mut HeroKitContext::new(&mut world, &mut events, 0), 16.);
    // #4459 is a full level-four tank minion reward despite #4349 and #4438.
    assert!(
        matches!(events.as_slice(),[Event::Progression(crate::ProgressionEvent::Bloodrage{id:1,delta})] if (delta-0.3958045).abs()<0.000001)
    );
    assert_eq!(world.actor_bloodrage(1), Some((100., 100.)));
}

#[test]
fn rona_bloodrage_decays_after_combat_and_a_hit_at_cap_refreshes_the_delay() {
    let data = GameData::builtin();
    let mut world = World::from_data(260, 2, data).unwrap();
    world.assign_teams(&[0, 1]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Hero016", data).unwrap();
    for index in 0..2 {
        world.entities[index].bot = false;
        world.entities.set_position(
            index,
            Position {
                x: index as f32,
                y: 20.,
            },
        );
    }
    world.entities.set_vitals(
        1,
        crate::ActorVitals {
            hp: 10_000.,
            max_hp: 10_000.,
            energy: 0.,
            max_energy: 0.,
        },
    );
    let source = world.entities[0].id;
    let target = world.entities[1].id;
    world.command(source, Command::Attack(target)).unwrap();
    let mut hit_near_cap = false;
    assert!((0..640).any(|_| {
        let rage_before_hit = world.kit_resource(source);
        let events = world.step();
        let hit = events.iter().any(|event| {
            matches!(
                event, Event::Combat(CombatEvent::Damage { source: actor, target: victim, .. })
                    if *actor == source && *victim == target
            )
        });
        if hit && rage_before_hit > 92.0 {
            assert_eq!(
                events
                    .iter()
                    .filter_map(|event| match event {
                        Event::Progression(crate::ProgressionEvent::Bloodrage { id, delta })
                            if *id == source =>
                            Some(*delta),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                [8.0],
            );
            assert_eq!(world.kit_resource(source), 100.0);
            hit_near_cap |= rage_before_hit < 100.0;
        }
        hit && rage_before_hit == 100.0
    }));
    assert!(hit_near_cap);
    world.command(source, Command::Stop).unwrap();
    step_ticks(&mut world, (5 * crate::TICK_HZ + 1) as usize);
    assert_eq!(world.kit_resource(source), 100.);
    world.step();
    assert!((world.kit_resource(source) - 98.8).abs() < 0.001);
    world.step();
    assert!((world.kit_resource(source) - 98.8).abs() < 0.001);
    world.step();
    assert!((world.kit_resource(source) - 97.6).abs() < 0.001);

    world.apply_true_damage(source, f32::MAX);
    assert_eq!(world.entities.hp(0), 0.0);
    let death_rage = world.kit_resource(source);
    step_ticks(&mut world, (5 * crate::TICK_HZ + 4) as usize);
    assert_eq!(world.entities.hp(0), 0.0);
    assert!(world.kit_resource(source) < death_rage);
}

#[test]
fn rona_red_mist_requires_fifty_and_drains_each_active_half_second() {
    use crate::ProgressionEvent;

    let data = GameData::builtin();
    for (interruption, dies) in [
        (None, false),
        (Some(AbilitySlot::C), false),
        (Some(AbilitySlot::A), false),
        (None, true),
    ] {
        let mut world = World::from_data(260, 2, data).unwrap();
        world.assign_teams(&[0, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, "Hero016", data).unwrap();
        world.entities[0].bot = false;
        world.entities[1].bot = false;
        world.entities.set_level(0, 12);
        world.entities.set_skill_points(0, 12);
        let location = Position { x: 24., y: 0. };
        world.entities.set_position(0, location);
        world.entities.set_position(1, Position { x: 25.5, y: 0. });
        let source = world.entities[0].id;
        for slot in [AbilitySlot::A, AbilitySlot::C] {
            world.command(source, Command::Learn(slot)).unwrap();
            world.step();
        }
        let activate = Command::Cast {
            slot: AbilitySlot::C,
            target: CastTarget::SelfCast,
        };
        let rage = world.entities.hero_kit_or_insert(0);
        rage.resource_initialized = true;
        rage.resource = 49.0;
        assert!(world.command(source, activate).is_err());

        world.entities.hero_kit_or_insert(0).resource = 60.0;
        let is_whirlwind_cost = |event: &Event| {
            matches!(
                event, Event::Progression(ProgressionEvent::Bloodrage { id, delta })
                    if *id == source && (*delta + 12.5).abs() < 0.001
            )
        };
        world.command(source, activate).unwrap();
        let start = (0..10)
            .find_map(|_| {
                world
                    .step()
                    .iter()
                    .any(&is_whirlwind_cost)
                    .then_some(world.tick)
            })
            .expect("Red Mist spends the first pulse at activation");
        assert_eq!(world.entities.shield_state(0).fortified_health, 100.0);
        world
            .command(source, Command::MoveTo(Position { x: 23.5, y: 0. }))
            .unwrap();
        let next = (0..15)
            .find_map(|_| {
                world
                    .step()
                    .iter()
                    .any(&is_whirlwind_cost)
                    .then_some(world.tick)
            })
            .expect("Red Mist spends a second pulse");
        assert_eq!(next - start, crate::TICK_HZ / 2);
        assert_ne!(world.entities.position(0), location);

        if dies {
            world.apply_true_damage(source, f32::MAX);
            assert_eq!(world.entities.hp(0), 0.0);
            assert!(!step_ticks(&mut world, 30).iter().any(&is_whirlwind_cost));
            assert_eq!(world.entities.hero_kit(0).unwrap().recast_until[2], 0);
        } else if let Some(slot) = interruption {
            let target = if slot == AbilitySlot::C {
                CastTarget::SelfCast
            } else {
                CastTarget::Point(location)
            };
            world
                .command(source, Command::Cast { slot, target })
                .unwrap();
            assert!(!step_ticks(&mut world, 80).iter().any(&is_whirlwind_cost));
        } else {
            step_ticks(&mut world, crate::TICK_HZ as usize / 2);
            assert_eq!(world.entities.shield_state(0).fortified_health, 150.0);
            assert_eq!(world.rona_whirlwind_buffs(source), Some((3, None)));
            assert_eq!(
                step_ticks(&mut world, 80)
                    .iter()
                    .filter(|event| is_whirlwind_cost(event))
                    .count(),
                1,
                "four affordable pulses total before Red Mist exhausts Bloodrage"
            );
        }
        assert!(!world.cancel_rona_whirlwind(source));
        assert!(world.rona_whirlwind_buffs(source).is_none());
        if interruption != Some(AbilitySlot::A) {
            assert_eq!(world.entities.shield_state(0).fortified_health, 0.0);
        }
    }
}
#[test]
fn skye_forward_barrage_damages_at_the_native_shot_cadence() {
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    let (mut world, skye, _, target) = prepare_hero_matchup(spec, 412);
    world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
    let aim = world.entities.position(world.index(target).unwrap());
    world
        .command(
            skye,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    let mut cast_tick = None;
    let mut damage: Vec<(u64, f32)> = Vec::new();
    for _ in 0..4 * crate::TICK_HZ {
        for event in world.step() {
            match event {
                Event::Combat(CombatEvent::Cast { source, slot, .. })
                    if source == skye && slot == AbilitySlot::A =>
                {
                    cast_tick = Some(world.tick);
                }
                Event::Combat(CombatEvent::Damage {
                    source,
                    target: victim,
                    amount,
                    ..
                }) if source == skye && victim == target => {
                    damage.push((world.tick, amount));
                }
                _ => {}
            }
        }
    }
    let cast_tick = cast_tick.expect("Forward Barrage releases through the cast pipeline");
    let cadence = crate::TICK_HZ / 10;
    assert_eq!(damage.len(), 30, "{damage:?}");
    assert!(
        damage.iter().all(|(tick, _)| *tick > cast_tick),
        "shots land after their launch tick {cast_tick}: {damage:?}"
    );
    assert!(
        damage
            .windows(2)
            .all(|pair| pair[1].0 - pair[0].0 == cadence),
        "30 native shots arrive at the {cadence}-tick cadence: {damage:?}"
    );
    assert_eq!(
        damage[29].0 - damage[0].0,
        29 * cadence,
        "the full 3-second barrage spans 29 shot intervals: {damage:?}"
    );
    let per_shot = damage[0].1;
    assert!(
        damage
            .iter()
            .all(|(_, amount)| (*amount - per_shot).abs() < 0.001),
        "the per-second damage converts to uniform per-shot damage: {damage:?}"
    );
    let kit = world.entities.hero_kit(world.index(skye).unwrap()).unwrap();
    assert_eq!(kit.counters[0], 0, "every native shot has fired");
    assert_eq!(kit.timers[0], 0, "the channel has closed");
    assert!(world.tick >= kit.recast_until[0], "slot A is armed again");
}

#[test]
fn skye_forward_barrage_keeps_firing_from_the_current_position() {
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    let (mut world, skye, _, target) = prepare_hero_matchup(spec, 412);
    world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
    let aim = world.entities.position(world.index(target).unwrap());
    world
        .command(
            skye,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    let skye_idx = world.index(skye).unwrap();
    let mut hits = 0;
    let mut late_hits = 0;
    for _ in 0..4 * crate::TICK_HZ {
        let tick = world.tick;
        let events = world.step();
        if tick == 12 {
            world
                .command(
                    skye,
                    Command::MoveTo(Position {
                        x: world.entities.position(skye_idx).x,
                        y: 3.5,
                    }),
                )
                .unwrap();
        }
        if events.iter().any(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage { source, target: victim, .. })
                    if *source == skye && *victim == target
            )
        }) {
            hits += 1;
            if tick > 12 + 30 {
                late_hits += 1;
            }
        }
    }
    assert!(hits > 0 && hits < 30, "early shots hit, {hits} of 30");
    assert_eq!(
        late_hits, 0,
        "shots from the moved position miss the aim line"
    );
    let kit = world.entities.hero_kit(skye_idx).unwrap();
    assert_eq!(kit.counters[0], 0, "the barrage kept firing after the move");
    assert_eq!(kit.timers[0], 0);
}

#[test]
fn skye_preserves_attack_order_without_firing_during_forward_barrage() {
    // ARAL 08: none of the fifteen channels interleaves a new 0415.
    // #15397 and #17799 start an attack as the barrage cooldown starts.
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    for cancel in [false, true] {
        let (mut w, skye, _, target) = prepare_hero_matchup(spec, 412);
        w.use_sovereigns_rise_5v5(None).unwrap();
        let caster = w.index(skye).unwrap();
        let victim = w.index(target).unwrap();
        let aim = Position { x: 4., y: 0. };
        w.entities.set_position(caster, Position::default());
        w.entities.set_position(victim, aim);
        w.entities.set_max_hp(victim, 4000.);
        w.entities.set_hp(victim, 4000.);
        w.entities[caster].stats.range = 5.5;
        w.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
        w.command(
            skye,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
        let mut started = false;
        for _ in 0..crate::TICK_HZ {
            w.step();
            if w.skye_barrage_remaining_ticks(skye).is_some() {
                started = true;
                break;
            }
        }
        assert!(started);
        w.command(skye, Command::Attack(target)).unwrap();
        let mut first = None;
        let mut ended = None;
        let mut final_hit = None;
        for frame in 0..4 * crate::TICK_HZ {
            if cancel && frame == 4 {
                assert!(w.cancel_skye_barrage(skye));
            }
            let events = w.step();
            if w.skye_barrage_remaining_ticks(skye).is_none() {
                ended.get_or_insert(frame);
            }
            for event in events {
                match event {
                    Event::Combat(
                        CombatEvent::Attack {
                            source, target: id, ..
                        }
                        | CombatEvent::AttackSwingStarted {
                            source, target: id, ..
                        },
                    ) if source == skye && id == target => {
                        first.get_or_insert(frame);
                    }
                    Event::Combat(CombatEvent::Damage {
                        source,
                        target: id,
                        effect: crate::ImpactEffect::SkyeBarrage { .. },
                        ..
                    }) if source == skye && id == target => final_hit = Some(frame),
                    _ => {}
                }
            }
        }
        assert_eq!(first.unwrap(), ended.unwrap());
        assert!(final_hit.unwrap() >= ended.unwrap());
    }
}

#[test]
fn skye_forward_barrage_second_press_starts_the_cooldown_once() {
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    let (mut world, skye, _, target) = prepare_hero_matchup(spec, 412);
    world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
    let aim = world.entities.position(world.index(target).unwrap());
    world
        .command(
            skye,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    let skye_idx = world.index(skye).unwrap();
    let mut hits = 0;
    let mut cast_ready = None;
    let mut stopped_at = None;
    for _ in 0..4 * crate::TICK_HZ {
        let tick = world.tick;
        let events = world.step();
        if cast_ready.is_none()
            && events.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Cast { source, slot, .. })
                        if *source == skye && *slot == AbilitySlot::A
                )
            })
        {
            cast_ready = Some(world.entities.cooldown(skye_idx)[0]);
        }
        if events.iter().any(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Damage { source, target: victim, .. })
                    if *source == skye && *victim == target
            )
        }) {
            hits += 1;
        }
        if hits == 8 && stopped_at.is_none() {
            world
                .command(
                    skye,
                    Command::Cast {
                        slot: AbilitySlot::A,
                        target: CastTarget::Point(aim),
                    },
                )
                .unwrap();
            stopped_at = Some(
                world
                    .entities
                    .cast(skye_idx)
                    .unwrap()
                    .release
                    .max(world.tick + 1),
            );
        }
        if let Some(stop_tick) = stopped_at
            && tick > stop_tick + 5
            && events.iter().any(|event| {
                matches!(
                    event,
                    Event::Combat(CombatEvent::Damage { source, target: victim, .. })
                        if *source == skye && *victim == target
                )
            })
        {
            panic!("no further shots after the second A press at tick {stop_tick}");
        }
    }
    let Some(stop_tick) = stopped_at else {
        panic!("the barrage never landed 8 shots");
    };
    assert!(hits < 30, "the stop ended the barrage after {hits} shots");
    let kit = world.entities.hero_kit(skye_idx).unwrap();
    assert_eq!(kit.counters[0], 0);
    assert_eq!(kit.timers[0], 0);
    assert_eq!(
        world.entities.cooldown(skye_idx)[0],
        stop_tick + 6 * crate::TICK_HZ,
        "the stop arms slot A once at the cancellation tick"
    );
    assert_eq!(
        cast_ready,
        Some(0),
        "the firing channel owns no running cooldown"
    );
    assert!(!world.cancel_skye_barrage(skye));
}

#[test]
fn skye_forward_barrage_locks_onto_the_perk_target_for_full_damage() {
    fn cast_a(world: &mut World, skye: u32, aim: Position) {
        world
            .command(
                skye,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(aim),
                },
            )
            .unwrap();
    }
    // The barrage repeats one uniform per-shot amount far more often than any
    // stray basic-attack damage, so the modal amount is the per-shot damage.
    fn modal_barrage_amount(world: &mut World, skye: u32, target: u32, window: usize) -> f32 {
        let mut counts: std::collections::BTreeMap<u32, (f32, u32)> =
            std::collections::BTreeMap::new();
        for _ in 0..window {
            for event in world.step() {
                if let Event::Combat(CombatEvent::Damage {
                    source,
                    target: victim,
                    amount,
                    ..
                }) = event
                    && source == skye
                    && victim == target
                {
                    let row = counts.entry(amount.to_bits()).or_insert((amount, 0));
                    row.1 += 1;
                }
            }
        }
        let (amount, seen) = counts
            .into_values()
            .max_by_key(|(_, seen)| *seen)
            .expect("the barrage lands its shots");
        assert!(
            seen >= 20,
            "the modal amount is a barrage shot, {seen} hits"
        );
        amount
    }
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    let (mut world, skye, _, target) = prepare_hero_matchup(spec, 412);
    world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
    let skye_idx = world.index(skye).unwrap();
    let aim = world.entities.position(world.index(target).unwrap());
    // ARAL 08 #28323. LockOnBonus is 10% plus 0.2% per CP.
    world.entities[skye_idx].item_stats.crystal = 45.;
    cast_a(&mut world, skye, aim);
    let base_per_shot = modal_barrage_amount(&mut world, skye, target, 4 * crate::TICK_HZ as usize);
    assert!(
        (0..10 * crate::TICK_HZ).any(|_| {
            world.step();
            world.entities.cooldown(skye_idx)[0] <= world.tick
        }),
        "slot A becomes castable again after its cooldown"
    );
    world.command(skye, Command::Attack(target)).unwrap();
    let locked = (0..4 * crate::TICK_HZ).any(|_| {
        let events = world.step();
        events.iter().any(|event| {
            matches!(
                event,
                Event::Combat(CombatEvent::Attack { source, target: victim, .. })
                    if *source == skye && *victim == target
            )
        })
    });
    assert!(locked, "the basic attack executes and locks the target");
    cast_a(&mut world, skye, aim);
    let locked_per_shot =
        modal_barrage_amount(&mut world, skye, target, 4 * crate::TICK_HZ as usize);
    assert!(
        (locked_per_shot / base_per_shot - 1.19).abs() < 0.001,
        "locked shots at 45 CP receive a 19% bonus: base {base_per_shot}, locked {locked_per_shot}"
    );
}

#[test]
fn skye_barrage_cooldown_enforces_each_native_rank() {
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    for (rank, seconds) in [6, 6, 6, 6, 5].into_iter().enumerate() {
        let (mut world, skye, _, target) = prepare_hero_matchup(spec, 412);
        for _ in 0..=rank {
            world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
        }
        let cast = Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Point(world.entities.position(world.index(target).unwrap())),
        };
        world.command(skye, cast).unwrap();
        let source = world.index(skye).unwrap();
        // A ready input is consumed on the first simulation step.
        let release = world.tick + 1;
        world.step();
        assert_eq!(
            world.skye_barrage_remaining_ticks(skye),
            Some(3 * crate::TICK_HZ)
        );
        assert_eq!(world.entities.cooldown(source)[0], 0);
        let end = release + 3 * crate::TICK_HZ;
        while world.tick < end {
            world.step();
        }
        let ready = end + seconds * crate::TICK_HZ;
        assert_eq!(
            world.entities.cooldown(source)[0],
            ready,
            "rank {}",
            rank + 1
        );
        while world.tick + 1 < ready {
            world.step();
        }
        assert!(world.command(skye, cast).is_err());
        world.step();
        world.command(skye, cast).unwrap();
    }
}

#[test]
fn skye_barrage_lock_bonus_only_applies_to_the_enemy_it_hits() {
    fn barrage(pierces: bool, lock_far: bool) -> [Vec<f32>; 2] {
        let spec = kit_spec_by_hero_id("Skye").unwrap();
        let (mut world, skye, near, far) = prepare_hero_matchup(spec, 412);
        // ARAL 08 #39630, after the second crystal power purchase.
        world.entities[0].item_stats.crystal = 130.;
        let near_idx = world.index(near).unwrap();
        let far_idx = world.index(far).unwrap();
        world.entities[near_idx].team = world.entities[far_idx].team;
        world
            .entities
            .set_position(near_idx, Position { x: 26.5, y: 0. });
        world
            .entities
            .set_position(far_idx, Position { x: 29.5, y: 0. });
        if pierces {
            let state = world.entities.hero_kit_or_insert(0);
            state.talent = Some(ActiveTalentState {
                id: "Talent_Skye_PiercingBarrage".to_owned(),
                level: NonZeroU8::new(1).unwrap(),
            });
        }
        if lock_far {
            world.command(skye, Command::Learn(AbilitySlot::B)).unwrap();
            world.command(skye, Command::Attack(far)).unwrap();
            assert!(
                (0..crate::TICK_HZ).any(|_| world.step().iter().any(|event| {
                    matches!(event, Event::Combat(CombatEvent::Attack { source, target, .. })
                    if *source == skye && *target == far)
                }))
            );
            world.command(skye, Command::Stop).unwrap();
            step_ticks(&mut world, 10);
        }
        world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
        let aim = world.entities.position(far_idx);
        world
            .command(
                skye,
                Command::Cast {
                    slot: AbilitySlot::A,
                    target: CastTarget::Point(aim),
                },
            )
            .unwrap();
        let mut hits = [Vec::new(), Vec::new()];
        for event in step_ticks(&mut world, 64) {
            if let Event::Combat(CombatEvent::Damage {
                source,
                target,
                amount,
                ..
            }) = event
                && source == skye
            {
                if target == near {
                    hits[0].push(amount);
                } else if target == far {
                    hits[1].push(amount);
                }
            }
        }
        hits
    }
    for pierces in [false, true] {
        let base = barrage(pierces, false);
        let locked = barrage(pierces, true);
        assert!(!base[0].is_empty());
        assert_eq!(base[0], locked[0], "the near enemy was never locked");
        if pierces {
            assert!(!base[1].is_empty());
            assert_eq!(base[1].len(), locked[1].len());
            assert!(
                base[1]
                    .iter()
                    .zip(&locked[1])
                    .all(|(base, locked)| { (locked / base - 1.36).abs() < 0.001 })
            );
        } else {
            assert!(
                base[1].is_empty() && locked[1].is_empty(),
                "a normal shot stops at the near enemy"
            );
        }
    }
}

#[test]
fn skye_barrage_death_ends_the_channel_and_starts_cooldown() {
    let spec = kit_spec_by_hero_id("Skye").unwrap();
    let (mut world, skye, _, target) = prepare_hero_matchup(spec, 412);
    let source = world.index(skye).unwrap();
    let target_idx = world.index(target).unwrap();
    world.command(skye, Command::Learn(AbilitySlot::A)).unwrap();
    let aim = world.entities.position(target_idx);
    world
        .command(
            skye,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    assert!(step_ticks(&mut world, 12).iter().any(|event| {
        matches!(event, Event::Combat(CombatEvent::Damage { source, target: victim, .. })
            if *source == skye && *victim == target)
    }));
    assert_eq!(world.entities.cooldown(source)[0], 0);
    let ready = world.tick + 6 * crate::TICK_HZ;
    let enemy_team = world.entities[target_idx].team;
    world.apply_damage(
        target,
        enemy_team,
        source,
        10000.0,
        (crate::DamageSchool::True, crate::ImpactEffect::Standard),
        &mut Vec::new(),
    );
    assert_eq!(world.entities.hp(source), 0.0);
    let state = world.entities.hero_kit(source).unwrap();
    assert_eq!(state.counters[0], 0);
    assert_eq!(state.recast_until[AbilitySlot::A.idx()], 0);
    assert_eq!(world.entities.cooldown(source)[0], ready);
    assert!(!step_ticks(&mut world, 12).iter().any(|event| {
        matches!(event, Event::Combat(CombatEvent::Damage { source, target: victim, .. })
            if *source == skye && *victim == target)
    }));
}

mod directed_b_slots {
    use super::*;
    use crate::heroes::engine::BuffStatKind;

    fn setup(hero: &str) -> (World, u32, usize, u32) {
        let spec = kit_spec_by_hero_id(hero).unwrap();
        let (mut world, source, _, target) = prepare_hero_matchup(spec, 20261124);
        let target_index = world.index(target).unwrap();
        world
            .command(source, Command::Learn(AbilitySlot::B))
            .unwrap();
        world.step();
        (world, source, target_index, target)
    }

    fn b(target: CastTarget) -> Command {
        Command::Cast {
            slot: AbilitySlot::B,
            target,
        }
    }

    fn cast_b(world: &mut World, actor: u32, target: CastTarget) -> Vec<Event> {
        world.command(actor, b(target)).unwrap();
        let events = step_ticks(world, 16);
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::Cast { source, slot: AbilitySlot::B, .. }) if *source == actor
        )));
        events
    }

    fn hit(events: &[Event], actor: u32, victim: u32) -> bool {
        events.iter().any(|event| {
            matches!(event,
                Event::Combat(CombatEvent::Damage { source, target, amount, .. })
                    if *source == actor && *target == victim && *amount > 0.0
            )
        })
    }

    #[test]
    fn alpha_core_charge_has_one_primary_weapon_hit_and_separate_crystal_damage() {
        let base = alpha_core_charge_hit_amounts(0., false);
        let increased_weapon = alpha_core_charge_hit_amounts(80., false);
        assert!(base[0] < increased_weapon[0]);
        assert_eq!(base[1..], increased_weapon[1..]);
        let one_stack = alpha_core_charge_hit_amounts(0., true);
        for (before, after) in base.into_iter().zip(one_stack) {
            assert!((before * 1.15 - after).abs() < 0.001);
        }
    }

    fn alpha_core_charge_hit_amounts(extra_weapon: f32, stack: bool) -> Vec<f32> {
        let (mut world, alpha, target_idx, target) = setup("Alpha");
        world.entities[0].stats.weapon += extra_weapon;
        for _ in 0..4 {
            world
                .command(alpha, Command::Learn(AbilitySlot::B))
                .unwrap();
        }
        world
            .entities
            .set_hp(target_idx, world.entities.max_hp(target_idx));
        let mut bystanders = world
            .entities
            .iter()
            .enumerate()
            .filter(|(index, actor)| {
                *index != target_idx
                    && actor.kind == Kind::Hero
                    && actor.team != world.entities[0].team
            })
            .map(|(index, actor)| (index, actor.id));
        let (near_idx, near) = bystanders.next().unwrap();
        let (far_idx, far) = bystanders.next().unwrap();
        let center = world.entities.position(target_idx);
        world.entities.set_position(
            near_idx,
            Position {
                x: center.x + 2.389,
                y: center.y,
            },
        );
        world.entities.set_position(
            far_idx,
            Position {
                x: center.x + 12.,
                y: center.y,
            },
        );
        if stack {
            cast_b(&mut world, alpha, CastTarget::Entity(target));
            step_ticks(&mut world, 65);
        }
        let ordinary_damage = crate::items::shop::mitigated(
            world.entities[0].stats.weapon,
            world.entities[target_idx].stats.armor,
            world.entities[0].item_stats.armor_pierce,
        );
        let events = cast_b(&mut world, alpha, CastTarget::Entity(target));
        let effects: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target: victim,
                    effect,
                    ..
                }) if *source == alpha && [target, near, far].contains(victim) => Some(*effect),
                _ => None,
            })
            .collect();
        assert_eq!(
            effects,
            [
                crate::ImpactEffect::AlphaCoreStrike,
                crate::ImpactEffect::AlphaCoreBlast,
                crate::ImpactEffect::AlphaCoreSplash,
            ]
        );
        let hits: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target: victim,
                    amount,
                    presentation: Some(presentation),
                    ..
                }) if *source == alpha && [target, near, far].contains(victim) => {
                    Some(((*victim, presentation.school), *amount))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            hits.iter().map(|hit| hit.0).collect::<Vec<_>>(),
            [
                (target, crate::DamageSchool::Weapon),
                (target, crate::DamageSchool::Crystal),
                (near, crate::DamageSchool::Crystal)
            ]
        );
        assert!(!events.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Attack { source, .. }) if *source == alpha
        )));
        let expected_weapon = ordinary_damage * 1.1 * if stack { 1.15 } else { 1. };
        assert!((hits[0].1 - expected_weapon).abs() < 0.001);
        hits.into_iter().map(|hit| hit.1).collect()
    }

    #[test]
    fn alpha_prime_directive_preserves_positive_overload_and_clears_health_penalty() {
        let (mut world, alpha, target_idx, target) = setup("Alpha");
        let hit = CastTarget::Entity(target);
        let first = cast_b(&mut world, alpha, hit);
        assert!(!first.iter().any(|e| matches!(
            e,
            Event::HeroAbility(crate::HeroAbilityEvent::AlphaCoreChargeReduction { .. })
        )));
        assert_eq!(world.kit_mark_stacks(alpha, marks::CORE_OVERLOAD), 1);
        assert_eq!(world.kit_mark_stacks(alpha, marks::CORE_OVERLOAD_COST), 1);
        let aim = CastTarget::Point(world.entities.position(target_idx));
        world
            .kit_execute_release(0, AbilitySlot::A, 1, aim, &mut Vec::new())
            .unwrap();
        assert_eq!(world.kit_mark_stacks(alpha, marks::CORE_OVERLOAD), 1);
        assert_eq!(world.kit_mark_stacks(alpha, marks::CORE_OVERLOAD_COST), 0);
        world.entities.cooldown_mut(0)[1] = 0;
        let hp = world.entities.hp(0);
        world.command(alpha, b(hit)).unwrap();
        assert!((world.entities.hp(0) - hp * 0.98).abs() < 0.001);
        step_ticks(&mut world, 16);
        assert_eq!(world.kit_mark_stacks(alpha, marks::CORE_OVERLOAD), 2);
        assert_eq!(world.kit_mark_stacks(alpha, marks::CORE_OVERLOAD_COST), 1);
    }

    #[test]
    fn alpha_overload_credits_only_bonus_weapon_and_reports_restored_hp() {
        // c65272bb #10516, #11334, #13249. Also isolate the weapon
        // coefficient and a pulse clipped by the recipient's max HP.
        for (stacks, bonus, missing, expected) in [
            (1, 0., 50., 1.75),
            (2, 0., 50., 3.5),
            (3, 0., 50., 5.25),
            (1, 100., 50., 2.5),
            (1, 100., 1., 1.),
        ] {
            let (mut world, alpha, target_idx, _) = setup("Alpha");
            world.entities[target_idx].kind = Kind::Minion;
            world.entities[0].item_stats.bonus_weapon = bonus;
            world.entities[0].stats.weapon = 80. + bonus;
            let before = world.entities.max_hp(0) - missing;
            world.entities.set_hp(0, before);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
            ctx.add_mark(0, marks::CORE_OVERLOAD, stacks, 4, 8.);
            world.kit_on_basic_attack(0, target_idx, 80. + bonus, false, &mut events);
            let credits = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(CombatEvent::Heal {
                        source,
                        target,
                        amount,
                        hp,
                        kind: crate::HealKind::Ability,
                    }) if source == alpha && target == alpha => Some((amount, hp)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                credits,
                [(expected, before + expected)],
                "{stacks} stacks, +{bonus} WP"
            );
            assert_eq!(world.entities.hp(0), before + expected);
        }
    }

    #[test]
    fn alpha_basic_refreshes_core_overload_and_only_lane_minions_reduce_healing() {
        use crate::heroes::engine::marks;

        let mut healing = Vec::new();
        for kind in [Kind::Hero, Kind::Neutral, Kind::Minion] {
            let (mut world, alpha, target_idx, target) = setup("Alpha");
            let source = world.index(alpha).unwrap();
            world.entities[target_idx].kind = kind;
            cast_b(&mut world, alpha, CastTarget::Entity(target));
            let initial = world.entities.hero_kit(source).unwrap().marks[&marks::CORE_OVERLOAD];
            world
                .entities
                .set_hp(source, world.entities.max_hp(source) * 0.5);
            world.command(alpha, Command::Attack(target)).unwrap();
            let events = step_ticks(&mut world, 8);
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    Event::Combat(CombatEvent::Attack { source, target: victim, .. })
                        if *source == alpha && *victim == target
                )),
                "{kind:?}"
            );
            let amount = events
                .iter()
                .find_map(|event| match event {
                    Event::Combat(CombatEvent::Heal {
                        source,
                        target,
                        amount,
                        ..
                    }) if *source == alpha && *target == alpha => Some(*amount),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Alpha did not heal on hit against {kind:?}"));
            assert!(amount > 0.0);
            healing.push(amount);
            let refreshed = world.entities.hero_kit(source).unwrap().marks[&marks::CORE_OVERLOAD];
            assert_eq!(refreshed.stacks, initial.stacks);
            assert!(refreshed.until > initial.until);
            let cost = world.entities.hero_kit(source).unwrap().marks[&marks::CORE_OVERLOAD_COST];
            assert_eq!((cost.stacks, cost.until), (1, refreshed.until));
            assert!(events.iter().any(|e| matches!(
                e,
                Event::HeroAbility(crate::HeroAbilityEvent::AlphaCoreChargeReduction {
                    source, seconds: 1.,
                }) if *source == alpha
            )));
        }
        assert!((healing[0] - healing[1]).abs() < 0.001);
        assert!((healing[0] * 0.25 - healing[2]).abs() < 0.001);
    }

    #[test]
    fn kensei_b_hits_and_grants_fortification_and_stance() {
        let (mut world, actor, enemy_index, enemy) = setup("Kensei");
        let aim = world.entities.position(enemy_index);
        assert_eq!(world.entities.shield_state(0).fortified_health, 0.0);
        assert_eq!(world.kit_mark_stacks(actor, marks::KENSHO_STANCE), 0);
        let events = cast_b(&mut world, actor, CastTarget::Point(aim));
        assert!(hit(&events, actor, enemy));
        assert!(world.entities.shield_state(0).fortified_health > 0.0);
        assert_eq!(world.kit_mark_stacks(actor, marks::KENSHO_STANCE), 1);
    }

    #[test]
    fn sanfeng_b_damages_enemy_and_leaves_ally_inside_impact_unharmed() {
        let (mut world, actor, enemy_index, enemy) = setup("Sanfeng");
        let aim = world.entities.position(enemy_index);
        let ally = world
            .entities
            .iter()
            .find(|other| {
                other.kind == Kind::Hero
                    && other.team == world.entities[0].team
                    && other.id != actor
            })
            .unwrap()
            .id;
        assert!(
            world
                .entities
                .position(world.index(ally).unwrap())
                .dist(aim)
                < 3.2
        );
        let events = cast_b(&mut world, actor, CastTarget::Point(aim));
        assert!(hit(&events, actor, enemy));
        assert!(!hit(&events, actor, ally));
    }

    #[test]
    fn skye_target_lock_uses_the_native_b_rank_and_owns_its_strafe_speed() {
        for (rank, duration) in [(1, 4.0), (2, 4.5)] {
            let (mut world, source, index, target) = setup("Skye");
            world.entities.set_ability_ranks(0, [0, rank, 0]);
            let mut events = Vec::new();
            world.kit_on_basic_attack(0, index, 60.0, false, &mut events);
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.kind == crate::SimBuffKind::SkyeTargetLock
                        && buff.source == source && buff.target == target
                        && buff.remaining_seconds == duration
            )));
            let kit = world.entities.hero_kit(0).unwrap();
            assert_eq!(
                kit.lock_target_until,
                world.tick + (duration * crate::TICK_HZ as f32) as u64
            );
            assert!(
                kit.buffs
                    .iter()
                    .any(|b| b.stat == BuffStatKind::MoveSpeedFlat
                        && b.until == world.tick + 36
                        && b.owner_mark.is_some())
            );
            assert!(
                !world
                    .active_actor_buffs(source)
                    .iter()
                    .any(|b| b.kind == crate::SimBuffKind::MoveSpeedBoost)
            );
        }
    }

    #[test]
    fn skye_b_rejects_unlocked_cast_then_dashes_and_hits_the_locked_target() {
        let (mut world, actor, enemy_index, enemy) = setup("Skye");
        let origin = world.entities.position(0);
        let dest = Position {
            x: origin.x + 1.0,
            y: origin.y - 1.0,
        };
        assert!(world.command(actor, b(CastTarget::Point(dest))).is_err());
        world.command(actor, Command::Attack(enemy)).unwrap();
        assert!((0..80).any(|_| world.step().iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.source == actor && buff.target == enemy && buff.kind == crate::SimBuffKind::SkyeTargetLock
        ))));
        world.command(actor, Command::Stop).unwrap();
        let hp = world.entities.hp(enemy_index);
        let events = cast_b(&mut world, actor, CastTarget::Point(dest));
        assert!(hit(&events, actor, enemy));
        assert!(world.entities.hp(enemy_index) < hp);
        assert!(world.entities.position(0).dist(dest) < 0.1);
    }

    #[test]
    fn grumpjaw_b_leaps_and_empowers_a_followup_basic_attack() {
        let (mut world, actor, enemy_index, enemy) = setup("Grumpjaw");
        let aim = world.entities.position(enemy_index);
        let (mut unbuffed, _, _, _) = setup("Grumpjaw");
        let events = cast_b(&mut world, actor, CastTarget::Entity(enemy));
        assert!(!hit(&events, actor, enemy));
        assert!(world.entities.position(0).dist(aim) < 0.1);
        assert_eq!(world.entities.hero_kit(0).unwrap().empowered_attacks, 5);

        let first_basic = |world: &mut World| {
            world.command(actor, Command::Attack(enemy)).unwrap();
            (0..80).find_map(|_| {
                let events = world.step();
                events.iter().any(|event| matches!(event, Event::Combat(CombatEvent::Attack {source,..}) if *source == actor)).then_some(())
            }).expect("released basic attack");
            step_ticks(world, 8);
            world.entities.hp(enemy_index)
        };
        step_ticks(&mut unbuffed, 16);
        unbuffed.entities.set_position(0, aim);
        assert!(first_basic(&mut world) < first_basic(&mut unbuffed));
        assert_eq!(world.entities.hero_kit(0).unwrap().empowered_attacks, 4);
    }

    #[test]
    fn ardan_b_earns_full_vengeance_then_spends_it_on_lunge_and_hit() {
        let (mut world, actor, enemy_index, enemy) = setup("Ardan");
        let aim = world.entities.position(enemy_index);
        assert!(world.command(actor, b(CastTarget::Entity(enemy))).is_err());
        world.command(actor, Command::Attack(enemy)).unwrap();
        assert!((0..300).any(|_| {
            world.step();
            world.kit_resource(actor) >= 100.0
        }));
        world.command(actor, Command::Stop).unwrap();
        let events = cast_b(&mut world, actor, CastTarget::Entity(enemy));
        assert!(hit(&events, actor, enemy));
        assert!(world.entities.position(0).dist(aim) < 0.1);
        assert!(world.kit_resource(actor) < 10.0);
    }

    #[test]
    fn petal_trampoline_crosses_fold_terrain_and_lands_where_announced() {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.select_hero(0, "Petal", data).unwrap();
        world.use_blitz().unwrap();
        world.install_map_data(data).unwrap();
        world.enable_builtin_hero_kits();
        world.tick = 20 * crate::TICK_HZ;
        let actor = world.entities[0].id;
        world.entities.set_ability_ranks(0, [1, 1, 1]);
        // At this bend of the Fold lane the ground segment is blocked
        // after two ticks. A grounded dash never reaches the other side.
        let origin = Position {
            x: 20.308102,
            y: 4.579921,
        };
        let aim = Position {
            x: 13.848,
            y: 2.148,
        };
        let expected = Position { x: 14.225, y: 2.29 };
        world.entities.set_position(0, origin);
        assert!(!world.spell_motion_clear(origin, expected));
        assert_eq!(world.project_spell_landing(expected), Some(expected));
        let events = cast_b(&mut world, actor, CastTarget::Point(aim));
        let (destination, duration) = events
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::ForcedMove {
                    actor: a,
                    destination,
                    duration_seconds,
                    ..
                }) if *a == actor => Some((*destination, *duration_seconds)),
                _ => None,
            })
            .unwrap();
        assert!(destination.dist(expected) < 0.01, "{destination:?}");
        assert!((duration - 0.7).abs() < 0.001);
        let landed = world.entities.position(0);
        assert!(
            landed.dist(destination) < 0.01,
            "landed at {landed:?}, announced {destination:?}"
        );
    }

    #[test]
    fn petal_b_jumps_and_applies_three_offensive_buffs() {
        let (mut world, actor, _, _) = setup("Petal");
        let origin = world.entities.position(0);
        let aim = Position {
            x: origin.x - 3.0,
            y: origin.y,
        };
        cast_b(&mut world, actor, CastTarget::Point(aim));
        assert!(world.entities.position(0).x < origin.x - 2.0);
        let buffs = &world.entities.hero_kit(0).unwrap().buffs;
        for stat in [
            BuffStatKind::AttackRange,
            BuffStatKind::CrystalPowerPct,
            BuffStatKind::WeaponPowerPct,
        ] {
            assert!(
                buffs
                    .iter()
                    .any(|buff| buff.stat == stat && buff.amount > 0.0 && buff.until > world.tick),
                "{stat:?}"
            );
        }
    }
}

fn quiet_marksman_match(hero: &str) -> (World, u32, usize) {
    let spec = kit_spec_by_hero_id(hero).unwrap();
    let (mut world, source, _, enemy) = prepare_hero_matchup(spec, 1107);
    let primary = world.index(enemy).unwrap();
    for i in 0..world.entities.len() {
        if world.entities[i].kind == Kind::Hero {
            world.entities[i].bot = false;
            if i != 0 && i != primary {
                world
                    .entities
                    .set_position(i, Position { x: 60.0, y: 20.0 });
            }
        }
    }
    world.entities.set_ability_ranks(0, [5, 5, 3]);
    (world, source, primary)
}

#[test]
fn vox_pulse_basic_attack_and_sonic_zoom_launch_resonance_at_impact() {
    use crate::{ProjectileDefinition as Def, ProjectileLaunchKind, SimBuffKind};

    for echo_chamber in [false, true] {
        let (mut world, vox, primary) = quiet_marksman_match("Vox");
        let marked = world.entities[primary].id;
        let hostiles: Vec<_> = world
            .entities
            .iter()
            .enumerate()
            .filter(|&(i, e)| i != primary && e.kind == Kind::Hero && e.team == 1)
            .map(|(i, _)| i)
            .take(3)
            .collect();
        assert_eq!(hostiles.len(), 3);
        for (i, &enemy) in hostiles.iter().enumerate() {
            world.entities.set_position(
                enemy,
                Position {
                    x: 26.5,
                    y: 3.0 + i as f32,
                },
            );
        }
        if echo_chamber {
            world.entities.hero_kit_or_insert(0).talent = Some(ActiveTalentState {
                id: "Talent_Vox_EchoChamber".into(),
                level: NonZeroU8::new(1).unwrap(),
            });
        }

        let mut events = Vec::new();
        world
            .kit_execute_release(0, AbilitySlot::B, 5, CastTarget::SelfCast, &mut events)
            .unwrap();
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.source == vox && buff.target == marked && buff.kind == SimBuffKind::VoxResonance
        )));
        events.clear();
        world.kit_on_basic_attack(0, primary, 60.0, false, &mut events);
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.source == vox && buff.target == marked && buff.kind == SimBuffKind::VoxResonance
        )));
        let inspect_bounces = |events: &[Event]| {
            events
                .iter()
                .filter_map(|e| match e {
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        projectile,
                        source,
                        slot: None,
                        origin_actor: Some(origin),
                        def_override: Some(def),
                        kind: ProjectileLaunchKind::Tracked { target },
                    }) if *source == vox && *origin == marked => Some((*projectile, *def, *target)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let bounces = inspect_bounces(&events);
        assert_eq!(bounces.len(), if echo_chamber { 3 } else { 2 });
        assert_eq!(bounces[0].1, Def::VoxResonance);
        assert_eq!(
            bounces.last().unwrap().1,
            if echo_chamber {
                Def::VoxResonanceSilent
            } else {
                Def::VoxResonance
            }
        );
        assert!(!events.iter().any(
            |e| matches!(e, Event::Combat(CombatEvent::Damage { target, .. }) if *target != marked)
        ));
        let early = step_ticks(&mut world, 3);
        assert!(!early.iter().any(|e| matches!(e, Event::Combat(CombatEvent::Damage { projectile: Some(id), .. }) if bounces.iter().any(|p| p.0 == *id))));
        let arrivals = step_ticks(&mut world, 15);
        for (projectile, _, victim) in bounces {
            assert!(arrivals.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::Damage { projectile: Some(id), target, .. })
                    if *target == victim && *id == projectile
            )));
        }

        events.clear();
        world
            .kit_execute_release(
                0,
                AbilitySlot::A,
                5,
                CastTarget::Point(Position { x: 24.5, y: 0.0 }),
                &mut events,
            )
            .unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileSpawned { .. })))
        );
        let events = step_ticks(&mut world, 40);
        assert_eq!(events.iter().filter(|e| matches!(e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source, origin_actor: None, slot: Some(AbilitySlot::A),
                def_override: Some(Def::VoxSonicZoom), kind: ProjectileLaunchKind::Tracked { target }, ..
            }) if *source == vox && *target == marked
        )).count(), 2);
        assert_eq!(
            inspect_bounces(&events).len(),
            if echo_chamber { 6 } else { 4 }
        );
    }
}

#[test]
fn vox_wait_for_it_sends_delayed_second_wave_and_silences_at_impact() {
    use crate::{ProjectileDefinition as Def, SimBuffKind};
    let (mut world, vox, primary) = quiet_marksman_match("Vox");
    let victim = world.entities[primary].id;
    let position = world.entities.position(primary);
    let mut launch = Vec::new();
    world
        .kit_execute_release(
            0,
            AbilitySlot::C,
            3,
            CastTarget::Point(position),
            &mut launch,
        )
        .unwrap();
    let launched = |events: &[Event], definition| {
        events.iter().find_map(|e| match e {
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                projectile,
                def_override: Some(def),
                ..
            }) if *source == vox && *def == definition => Some(*projectile),
            _ => None,
        })
    };
    let first_id = launched(&launch, Def::VoxInitialWave).unwrap();
    let early = step_ticks(&mut world, 10);
    assert!(early.iter().any(|e| matches!(e, Event::Combat(CombatEvent::Damage { projectile: Some(id), target, .. }) if *id == first_id && *target == victim)));
    assert!(
        world
            .active_actor_buffs(victim)
            .iter()
            .any(|b| b.kind == SimBuffKind::VoxResonance)
    );
    assert!(
        !world
            .active_actor_buffs(victim)
            .iter()
            .any(|b| b.kind == SimBuffKind::Silence)
    );
    assert!(launched(&early, Def::VoxShockwave).is_none());
    let late = step_ticks(&mut world, 18);
    let second_id = launched(&late, Def::VoxShockwave).unwrap();
    assert!(late.iter().any(|e| matches!(e, Event::Combat(CombatEvent::Damage { projectile: Some(id), target, .. }) if *id == second_id && *target == victim)));
    assert!(
        world
            .active_actor_buffs(victim)
            .iter()
            .any(|b| b.kind == SimBuffKind::Silence)
    );
}

#[test]
fn marksman_buffs_apply_update_and_end_on_consume_expiry_and_death() {
    use crate::SimBuffKind;
    for (hero, mark, kind, cap, mark_self) in [
        (
            "Reza",
            marks::FIRESTARTER,
            SimBuffKind::RezaVolatileSpark,
            1,
            false,
        ),
        (
            "Blackfeather",
            marks::HEARTTHROB,
            SimBuffKind::BlackfeatherHeartthrob,
            5,
            false,
        ),
        ("SAW", marks::SPIN_UP, SimBuffKind::SawSpinUp, 12, true),
        (
            "Anka",
            marks::ANKA_MARKED,
            SimBuffKind::AnkaDaggerMark,
            1,
            false,
        ),
        ("Miho", marks::KEEN_EYE, SimBuffKind::MihoExpose, 3, false),
        (
            "Miho",
            marks::MIHO_READY,
            SimBuffKind::MihoMaxStacks,
            1,
            false,
        ),
    ] {
        let (mut world, source, primary) = quiet_marksman_match(hero);
        let index = if mark_self { 0 } else { primary };
        let target = world.entities[index].id;
        let mut events = Vec::new();
        {
            let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
            for _ in 0..cap {
                ctx.add_mark(index, mark, 1, cap, 1.0);
            }
        }
        let instance = events
            .iter()
            .find_map(|e| match e {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.kind == kind
                        && buff.source == source
                        && buff.target == target
                        && buff.stacks == 1 =>
                {
                    Some(buff.instance)
                }
                _ => None,
            })
            .unwrap();
        for count in 2..=cap {
            assert!(events.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::BuffUpdated { instance: id, stacks: Some(stacks), .. })
                    if *id == instance && *stacks == u32::from(count)
            )));
        }
        assert!(
            world
                .active_actor_buffs(target)
                .iter()
                .any(|b| b.instance == instance && b.stacks == u32::from(cap))
        );
        let removals = |events: &[Event], timeout| {
            events.iter().filter(|e| matches!(e,
            Event::Combat(CombatEvent::BuffRemoved { instance: id, timed_out, .. }) if *id == instance && *timed_out == timeout
        )).count()
        };
        HeroKitContext::new(&mut world, &mut events, 0).consume_mark(index, mark);
        assert_eq!(removals(&events, false), 1);
        HeroKitContext::new(&mut world, &mut events, 0).add_mark(index, mark, 1, cap, 0.10);
        assert_eq!(removals(&step_ticks(&mut world, 4), true), 1);
        events.clear();
        HeroKitContext::new(&mut world, &mut events, 0).add_mark(index, mark, 1, cap, 1.0);
        let killer = if mark_self {
            world.entities[primary].id
        } else {
            source
        };
        let team = if mark_self { 1 } else { 0 };
        world.hurt(
            killer,
            team,
            index,
            50_000.0,
            crate::DamageSchool::True,
            &mut events,
        );
        events.extend(world.step());
        assert_eq!(removals(&events, false), 1);
        assert!(
            !world
                .active_actor_buffs(target)
                .iter()
                .any(|b| b.instance == instance)
        );
        assert_eq!(world.kit_mark_stacks(target, mark), 0);
    }
}

#[test]
fn reza_and_miho_detonate_their_own_marks_on_a_basic_hit() {
    use crate::SimBuffKind;
    for (hero, mark, definition, stacks) in [
        (
            "Reza",
            marks::FIRESTARTER,
            SimBuffKind::RezaVolatileSpark,
            1,
        ),
        ("Miho", marks::KEEN_EYE, SimBuffKind::MihoExpose, 3),
    ] {
        let (mut world, source, primary) = quiet_marksman_match(hero);
        let victim = world.entities[primary].id;
        let mut events = Vec::new();
        {
            let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
            if hero == "Miho" {
                super::miho_apply_keen_eye(&mut ctx, primary, stacks);
            } else {
                ctx.add_mark(primary, mark, stacks, stacks, 5.0);
            }
        }
        let applied = world.active_actor_buffs(victim);
        let exposed = applied.iter().find(|b| b.kind == definition).unwrap();
        let ready = applied
            .iter()
            .find(|b| b.kind == SimBuffKind::MihoMaxStacks);
        assert_eq!(ready.is_some(), hero == "Miho");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::Damage { .. })))
        );
        world.kit_on_basic_attack(0, primary, 50.0, false, &mut events);
        assert!(events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::Damage { source: actor, target, .. }) if *actor == source && *target == victim)));
        for instance in std::iter::once(exposed.instance).chain(ready.map(|b| b.instance)) {
            assert!(events.iter().any(|e| matches!(e,
                Event::Combat(CombatEvent::BuffRemoved { instance: id, timed_out: false, .. }) if *id == instance
            )));
        }
        assert_eq!(world.kit_mark_stacks(victim, mark), 0);
    }
}

#[test]
fn anka_dagger_only_opens_blink_after_impact_and_consumes_the_target_mark() {
    use crate::{ForcedMoveKind, ProjectileDefinition, SimBuffKind};
    let (mut world, anka, victim) = quiet_marksman_match("Anka");
    let target = world.entities[victim].id;
    let aim = world.entities.position(victim);
    let mut launch = Vec::new();
    world
        .kit_execute_release(0, AbilitySlot::A, 5, CastTarget::Point(aim), &mut launch)
        .unwrap();
    let projectile = launch
        .iter()
        .find_map(|e| match e {
            Event::Combat(CombatEvent::ProjectileSpawned {
                projectile,
                def_override: Some(ProjectileDefinition::AnkaDagger),
                ..
            }) => Some(*projectile),
            _ => None,
        })
        .unwrap();
    assert!(world.active_actor_buffs(target).is_empty());
    assert!(
        !launch
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::AbilityOverrideChanged { .. })))
    );
    let arrival = step_ticks(&mut world, 4);
    assert!(arrival.iter().any(|e| matches!(e,
        Event::Combat(CombatEvent::Damage { projectile: Some(id), target: actor, .. }) if *id == projectile && *actor == target
    )));
    let instance = world
        .active_actor_buffs(target)
        .into_iter()
        .find(|b| b.kind == SimBuffKind::AnkaDaggerMark)
        .unwrap()
        .instance;
    assert!(arrival.iter().any(|e| matches!(e,
        Event::Combat(CombatEvent::AbilityOverrideChanged { source, slot: AbilitySlot::A, stage: 1, .. })
            if *source == anka
    )));

    world
        .command(
            anka,
            Command::Cast {
                slot: AbilitySlot::A,
                target: CastTarget::Point(aim),
            },
        )
        .unwrap();
    let blink = step_ticks(&mut world, 5);
    assert!(
        blink
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::ForcedMove {
        actor, kind: ForcedMoveKind::Blink, ..
    }) if *actor == anka))
    );
    assert!(
        blink
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::BuffRemoved {
        target: actor, instance: gone, timed_out: false
    }) if *actor == target && *gone == instance))
    );
    assert_eq!(world.kit_mark_stacks(target, marks::ANKA_MARKED), 0);
}

#[test]
fn joule_beam_applies_the_ranked_structure_reduction_only_to_the_tower() {
    use crate::heroes::engine::KitEffect;
    use crate::{ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS};

    const OUTER: u32 = ARAL_FIRST_STATIC_ACTOR + ARAL_SIDE_SLOTS as u32 + 7;
    let data = GameData::builtin();
    // Native TickDamage is 100/150/200 and STRUCTURE_DAMAGE_REDUCTION
    // is 50% at every rank. Also exercise a non-symmetric reduction so
    // that a hardcoded half or a direct multiplier cannot pass.
    for (rank, reduction, hero_hit, tower_hit) in [
        (1, None, 100., 50.),
        (2, None, 150., 75.),
        (3, None, 200., 100.),
        (2, Some(0.25), 150., 112.5),
    ] {
        let mut world = World::from_data(915, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.select_hero(0, "Joule", data).unwrap();
        let mut book = HeroKitBook::load(data).unwrap().unwrap();
        let joule = book.heroes.get_mut("Joule").unwrap();
        let beam = joule.abilities.get_mut("Ability__Joule__C").unwrap();
        let rule = beam.vars.get_mut("STRUCTURE_DAMAGE_REDUCTION").unwrap();
        assert_eq!(rule.ranks, [0.5; 3]);
        if let Some(value) = reduction {
            rule.ranks[usize::from(rank - 1)] = value;
        }
        std::sync::Arc::make_mut(&mut world.abilities).hero_kits = Some(book);
        let tower = world.index(OUTER).unwrap();
        let enemy = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        for (i, x) in [(0, 0.), (tower, 4.), (enemy, 8.)] {
            world.entities.set_position(i, Position { x, y: 30. });
            world.entities[i].stats.shield = 0.;
        }
        let mut events = Vec::new();
        world
            .kit_execute_release(
                0,
                AbilitySlot::C,
                rank,
                CastTarget::Point(Position { x: 12., y: 30. }),
                &mut events,
            )
            .unwrap();
        world.tick += 1;
        world.advance_spell_family::<KitEffect>(&mut events);
        for (i, expected) in [(tower, tower_hit), (enemy, hero_hit)] {
            let damage = events.iter().find_map(|event| match *event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) if source == world.entities[0].id && target == world.entities[i].id => {
                    Some(amount)
                }
                _ => None,
            });
            assert_eq!(damage, Some(expected), "rank {rank}, actor {i}");
        }
    }
}

#[test]
fn kestrel_one_shot_stops_at_exposed_structures_and_halves_damage() {
    use crate::heroes::engine::KitEffect;
    use crate::{ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS};

    const ENEMY_BASE: u32 = ARAL_FIRST_STATIC_ACTOR + ARAL_SIDE_SLOTS as u32;
    const OUTER: u32 = ENEMY_BASE + 7;
    const GUARDED: u32 = ENEMY_BASE + 6;
    const CRYSTAL: u32 = ENEMY_BASE + 1;
    let shoot = |structure, piercing| {
        let data = GameData::builtin();
        let mut world = World::from_data(915, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.select_hero(0, "Kestrel", data).unwrap();
        world.enable_builtin_hero_kits();
        let caster = world.entities[0].id;
        if piercing {
            world
                .set_named_talent(
                    caster,
                    Some(("Talent_Kestrel_PiercingShot", NonZeroU8::MIN)),
                    data,
                )
                .unwrap();
        }
        if structure == CRYSTAL {
            for i in 0..world.entities.len() {
                if world.entities[i].team == 1 && world.entities[i].kind == Kind::Tower {
                    world.entities.set_hp(i, 0.);
                }
            }
        }
        let target = world.index(structure).unwrap();
        let behind = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team == 1)
            .unwrap();
        for (i, x) in [(0, 0.), (target, 4.), (behind, 8.)] {
            world.entities.set_position(i, Position { x, y: 30. });
            world.entities[i].stats.armor = 0.;
        }
        let mut events = Vec::new();
        world
            .kit_execute_release(
                0,
                AbilitySlot::C,
                1,
                CastTarget::Point(Position { x: 12., y: 30. }),
                &mut events,
            )
            .unwrap();
        for _ in 0..10 {
            world.tick += 1;
            world.advance_spell_family::<KitEffect>(&mut events);
        }
        events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    ..
                }) if source == caster => {
                    Some((world.entities[world.index(target).unwrap()].kind, amount))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Rank one has 600 base weapon damage. A protected turret cannot block it.
    assert_eq!(shoot(GUARDED, false), [(Kind::Hero, 600.)]);
    assert_eq!(shoot(OUTER, false), [(Kind::Tower, 300.)]);
    assert_eq!(shoot(CRYSTAL, false), [(Kind::Crystal, 300.)]);
    assert_eq!(
        shoot(OUTER, true),
        [(Kind::Tower, 144.), (Kind::Hero, 720.)]
    );
}

#[test]
fn kestrel_mist_trap_requires_kestrel_damage_after_arming() {
    let (mut world, kestrel, victim) = quiet_marksman_match("Kestrel");
    let target = world.entities[victim].id;
    let vitals = world.entities.hp(victim);
    let mut windup = Vec::new();
    world
        .kit_execute_release(0, AbilitySlot::B, 5, CastTarget::SelfCast, &mut windup)
        .unwrap();
    let armed = step_ticks(&mut world, 26);
    assert!(!armed.iter().any(
        |e| matches!(e, Event::Combat(CombatEvent::Damage { source, target: actor, .. })
            if *source == kestrel && *actor == target
        )
    ));
    assert_eq!(world.entities.hp(victim), vitals);

    world.hurt(
        kestrel,
        0,
        victim,
        1.0,
        crate::DamageSchool::Weapon,
        &mut windup,
    );
    let trap = world.step();
    assert!(trap.iter().any(
        |e| matches!(e, Event::Combat(CombatEvent::Damage { source, target: actor, .. })
            if *source == kestrel && *actor == target
        )
    ));
    assert!(world.entities.status(victim).stun.active(world.tick));
}

#[test]
fn miho_wave_obstructs_enemy_projectiles_without_an_orphan_impact() {
    use crate::{ProjectileDefinition, ProjectileEnd};
    let (mut world, miho, enemy) = quiet_marksman_match("Miho");
    world.entities[enemy].type_id = halcyon_data::EntityTemplate::Vox.as_raw();
    let enemy_id = world.entities[enemy].id;
    let mut events = Vec::new();
    HeroKitContext::new(&mut world, &mut events, enemy).launch_homing(
        0,
        None,
        Some(AbilitySlot::A),
        ProjectileDefinition::VoxSonicZoom,
        8.0,
        crate::heroes::engine::HomingImpact::VoxSonicZoom { damage: 250.0 },
    );
    let shot = events
        .iter()
        .find_map(|event| match event {
            Event::Combat(CombatEvent::ProjectileSpawned {
                projectile, source, ..
            }) if *source == enemy_id => Some(*projectile),
            _ => None,
        })
        .unwrap();
    let aim = world.entities.position(enemy);
    world
        .kit_execute_release(0, AbilitySlot::C, 3, CastTarget::Point(aim), &mut events)
        .unwrap();
    let events = step_ticks(&mut world, 15);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Combat(CombatEvent::ProjectileEnded {
        projectile, target: Some(actor), reason: ProjectileEnd::Obstructed, ..
    }) if *projectile == shot && *actor == miho))
            .count(),
        1
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Combat(CombatEvent::Damage {
        projectile: Some(id), ..
    }) if *id == shot))
    );
}

mod mage_mechanics {
    use super::*;
    use crate::heroes::engine::{KitEffect, KitEffectKind};
    use crate::{ProjectileDefinition, SimBuffKind, TICK_HZ};
    use halcyon_data::{CombatChildTemplate as Child, EntityTemplate};

    fn matchup(hero: &str) -> (World, u32, usize) {
        let spec = kit_spec_by_hero_id(hero).unwrap();
        let (mut world, caster, _, enemy) = prepare_hero_matchup(spec, 127);
        let enemy = world.index(enemy).unwrap();
        for i in 0..world.entities.len() {
            world.entities[i].bot = false;
        }
        for (i, x) in [(0, 24.0), (enemy, 28.0)] {
            world.entities.set_position(i, Position { x, y: 0.0 });
        }
        for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
            world.command(caster, Command::Learn(slot)).unwrap();
        }
        (world, caster, enemy)
    }

    fn release(world: &mut World, slot: AbilitySlot, target: CastTarget) -> Vec<Event> {
        let mut events = Vec::new();
        world
            .kit_execute_release(0, slot, 1, target, &mut events)
            .unwrap();
        events
    }

    fn has_buff(world: &World, actor: usize, kind: SimBuffKind) -> bool {
        world
            .active_actor_buffs(world.entities[actor].id)
            .iter()
            .any(|buff| buff.kind == kind)
    }

    fn sample(world: &mut World, index: usize, x: f32, y: f32) {
        world.entities.set_position(index, Position { x, y });
        world.entities.set_hp(index, 4000.0);
        world.entities.set_max_hp(index, 4000.0);
    }

    #[test]
    fn magnus_marks_split_on_arrival_then_remove_mark_on_proc_and_death() {
        let (mut world, magnus, primary) = matchup("Magnus");
        let primary_id = world.entities[primary].id;
        let secondary = (primary + 1..world.entities.len())
            .find(|&i| {
                world.entities[i].kind == Kind::Hero
                    && world.entities[i].team != world.entities[0].team
            })
            .unwrap();
        let secondary_id = world.entities[secondary].id;
        sample(&mut world, secondary, 28.0, 3.0);
        let aim = CastTarget::Point(world.entities.position(primary));
        release(&mut world, AbilitySlot::A, aim);
        step_ticks(&mut world, 8);
        assert!(has_buff(&world, primary, SimBuffKind::MagnusArcaneMark));
        assert_eq!(world.entities.hp(secondary), 4000.0);

        let instance = world
            .active_actor_buffs(primary_id)
            .into_iter()
            .find(|b| b.kind == SimBuffKind::MagnusArcaneMark)
            .unwrap()
            .instance;
        release(&mut world, AbilitySlot::A, aim);
        let mut seeded = false;
        for _ in 0..10 {
            let events = world.step();
            if events.iter().any(|event| {
                matches!(event,
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        source, origin_actor: Some(origin),
                        def_override: Some(ProjectileDefinition::MagnusSecondaryMissile),
                        kind: crate::ProjectileLaunchKind::Tracked { target }, ..
                    }) if (*source, *origin, *target) == (magnus, primary_id, secondary_id)
                )
            }) {
                seeded = true;
                assert_eq!(world.entities.hp(secondary), 4000.0);
                assert!(events.iter().any(|event| matches!(event,
                    Event::Combat(CombatEvent::BuffRemoved { target, instance: removed, .. })
                        if (*target, *removed) == (primary_id, instance)
                )));
                break;
            }
        }
        assert!(seeded);
        step_ticks(&mut world, 7);
        assert!(world.entities.hp(secondary) < 4000.0);
        assert!(has_buff(&world, secondary, SimBuffKind::MagnusArcaneMark));
        assert!(!has_buff(&world, primary, SimBuffKind::MagnusArcaneMark));
        world.hurt(
            magnus,
            world.entities[0].team,
            secondary,
            10000.0,
            crate::DamageSchool::True,
            &mut Vec::new(),
        );
        assert!(!has_buff(&world, secondary, SimBuffKind::MagnusArcaneMark));
    }

    #[test]
    fn action_speed_grants_cross_fall_back_and_decay_from_tick_zero() {
        use crate::heroes::engine::{BuffStatKind, marks};
        let (mut world, _, _) = matchup("Lyra");
        world.tick = 0;
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        ctx.add_decaying_speed_mark(0, marks::LYRA_PORTAL_SPEED, 2.4, 1.);
        ctx.add_decaying_speed_mark(0, marks::LYRA_SIGIL_SPEED, 1.5, 2.);
        ctx.add_action_speed_boost(0, 0.6, 1.5);
        ctx.add_action_speed_boost(0, 0.5, 2.25);
        ctx.add_buff(0, BuffStatKind::MoveSpeedFlat, 0.25, 2.5);
        for (tick, expected) in [
            (0, 2.4),
            (10, 1.2),
            (11, 1.0875),
            (20, 0.75),
            (25, 0.6),
            (30, 0.5),
            (40, 0.5),
            (45, 0.),
        ] {
            world.tick = tick;
            let stats = world.kit_bonus_stats(0);
            assert!(
                (stats.action_speed - expected).abs() < 1e-5,
                "{tick} {stats:?}"
            );
            assert_eq!(stats.move_speed_flat, 0.25);
            assert!(stats.flat_decay.is_none());
        }
    }

    #[test]
    fn varya_charged_speed_decays_once_and_a_killing_basic_hit_does_not_charge() {
        for killed in [false, true] {
            let (mut world, source, enemy) = matchup("Varya");
            let target = world.entities[enemy].id;
            let mut events = Vec::new();
            world.kit_on_basic_attack(0, enemy, 80., false, &mut events);
            assert!(events.iter().any(|event| matches!(event,
                Event::HeroAbility(crate::HeroAbilityEvent::VaryaBasicHit { source:s, target:t })
                if (*s,*t)==(source,target)
            )));
            if killed {
                world.hurt(
                    source,
                    world.entities[0].team,
                    enemy,
                    10_000.,
                    crate::DamageSchool::True,
                    &mut events,
                );
                assert!(world.entities.respawn_tick(enemy) > world.tick + 6);
            }
            let charged = step_ticks(&mut world, 6);
            assert_eq!(charged.iter().any(|event| matches!(event,
                Event::HeroAbility(crate::HeroAbilityEvent::VaryaSpeed {chain_target: Some(t),..}) if *t==target
            )),!killed);
            assert_eq!(
                has_buff(&world, enemy, SimBuffKind::VaryaChainBeamPrimary),
                !killed
            );
            assert!(!has_buff(&world, 0, SimBuffKind::MoveSpeedBoost));
            let start = world.tick;
            for (elapsed, expected) in [(0, 1.1), (22, 0.55), (44, 0.)] {
                world.tick = start + elapsed;
                let speed = world.kit_bonus_stats(0);
                assert_eq!(speed.action_speed, if killed { 0. } else { expected });
                assert_eq!(speed.move_speed_flat, 0.);
            }
        }
    }

    #[test]
    fn varya_chain_cooldown_keeps_native_precision_across_level_up() {
        // c65272bb, 0428 for 0xd60c580b at 86.124s and 87.587s.
        for (level, expected) in [(1, 0x3f8c_cccd), (2, 0x3f8a_e7e5)] {
            let (mut world, _, enemy) = matchup("Varya");
            world.select_hero(0, "Varya", GameData::builtin()).unwrap();
            world.entities.set_level(0, level);
            world.entities.set_energy(0, 950.);
            world.kit_on_basic_attack(0, enemy, 80., false, &mut Vec::new());
            let events = step_ticks(&mut world, 6);
            let cooldown = events.iter().find_map(|event| match event {
                Event::HeroAbility(crate::HeroAbilityEvent::VaryaSpeed {
                    cooldown_seconds,
                    chain_target: Some(_),
                    ..
                }) => Some(cooldown_seconds.to_bits()),
                _ => None,
            });
            assert_eq!(cooldown, Some(expected));
        }
    }

    #[test]
    fn varya_chain_reports_the_energy_it_spends() {
        let (mut world, _, enemy) = matchup("Varya");
        world.select_hero(0, "Varya", GameData::builtin()).unwrap();
        world.entities.set_energy(0, 950.);
        let caster = world.entities[0].id;
        let mut events = Vec::new();
        world.kit_on_basic_attack(0, enemy, 80., false, &mut events);
        events.extend(step_ticks(&mut world, 6));
        let spent: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::HeroAbility(crate::HeroAbilityEvent::VaryaChainSpent { source, amount }) => {
                    Some((*source, *amount))
                }
                _ => None,
            })
            .collect();
        let [(source, amount)] = spent[..] else {
            panic!("expected one chain charge, got {spent:?}");
        };
        assert_eq!((source, amount), (caster, 170.));
        // Regeneration in these six ticks restores only part of the cost.
        assert!(world.entities.energy(0) < 950. - amount / 2.);
    }

    #[test]
    fn varya_chain_rise_weapon_hit_belongs_only_to_the_damaging_primary() {
        use crate::DamageSchool::{Crystal, Weapon};
        use crate::ecs::world::Stats;

        // Absolute operand bits from c65272bb at 40.875, 51.667 and 70.996s.
        for (kind, armor, expected) in [
            (Kind::Hero, 26., 0x3f4b_2cb3),
            (Kind::Minion, 0., 0x3f80_0000),
            (Kind::Tower, 0., 0x3f00_0000),
        ] {
            let (mut world, source, enemy) = matchup("Varya");
            world.use_sovereigns_rise_5v5(None).unwrap();
            let pos = Position { x: 12., y: 0. };
            let target = world.entities[enemy].id;
            world.entities.set_position(enemy, pos);
            world.entities[enemy].kind = kind;
            world.entities[enemy].type_id = match kind {
                Kind::Hero => EntityTemplate::Baron,
                Kind::Minion => EntityTemplate::TankMinion,
                _ => EntityTemplate::OuterTurret5v5,
            }
            .as_raw();
            world.entities[enemy].stats.armor = armor;
            let ally_team = world.entities[0].team;
            let minion = Stats::new(EntityTemplate::TankMinion, 600., 1., 0., 0., 0.);
            // A friendly wave avoids the independent backdoor reduction.
            world.spawn_with_stats(ally_team, Kind::Minion, minion, pos, false);
            let hop = world.spawn_with_stats(1 - ally_team, Kind::Minion, minion, pos, false);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
            crate::heroes::kits::mages::varya_chain(&mut ctx, enemy, 78., 78.);
            let hits: Vec<_> = events
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(crate::CombatEvent::Damage {
                        source: caster,
                        target,
                        presentation: Some(p),
                        amount,
                        ..
                    }) if caster == source => Some((target, p.school, amount)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                hits.iter()
                    .map(|&(actor, school, _)| (actor, school))
                    .collect::<Vec<_>>(),
                [(target, Crystal), (target, Weapon), (hop, Crystal)]
            );
            assert_eq!(hits[1].2.to_bits(), expected);
            events.clear();
            let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
            let mut pending = crate::ecs::progression::PendingDefeats::default();
            crate::heroes::native::varya::spear(&mut ctx, &mut pending, enemy, 78., 78., 0.);
            pending.finish(ctx.room, ctx.events);
            assert!(!events.iter().any(|event| matches!(
                event,
                Event::Combat(crate::CombatEvent::Damage { presentation: Some(p), .. })
                    if p.school == Weapon
            )));
        }
    }

    #[test]
    fn varya_chain_prioritizes_nearest_and_cleans_up_both_beam_marks() {
        let (mut world, caster, _) = matchup("Varya");
        assert!(!world.is_5v5_enabled());
        let enemy_team = 1 - world.entities[0].team;
        let ids: Vec<_> = [0.0, 1.5, 2.5, 3.5, 4.5]
            .into_iter()
            .map(|y| {
                world.spawn_with_stats(
                    enemy_team,
                    Kind::Minion,
                    crate::ecs::world::Stats::new(
                        EntityTemplate::TankMinion,
                        600.0,
                        1.0,
                        0.0,
                        0.0,
                        0.0,
                    ),
                    Position { x: 20.0, y },
                    false,
                )
            })
            .collect();
        let indices: Vec<_> = ids.iter().map(|&id| world.index(id).unwrap()).collect();
        let mut prog = world.entities.progression(0);
        prog.ability_ranks[2] = 0;
        world.entities.set_progression(0, prog);
        world.entities.hero_kit_or_insert(0).stationary_ticks = 12;
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        let attack = kit_spec_by_hero_id("Varya")
            .unwrap()
            .perk
            .on_basic_attack
            .unwrap();
        attack(&mut ctx, indices[0], 100.0, false);
        assert!(!has_buff(
            &world,
            indices[0],
            SimBuffKind::VaryaChainBeamPrimary
        ));
        use crate::ImpactEffect::{VaryaChainPrimary, VaryaChainSecondary};
        let hits = |events: &[Event]| {
            events
                .iter()
                .filter_map(|e| match *e {
                    Event::Combat(CombatEvent::Damage {
                        target,
                        effect: hit @ (VaryaChainPrimary | VaryaChainSecondary),
                        ..
                    }) => Some((target, hit)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(hits(&step_ticks(&mut world, 5)).is_empty());
        let charged = world.step();
        assert!(!charged.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::Damage {
                source, target, presentation: Some(p), ..
            }) if *source == caster && *target == ids[0] && p.school == crate::DamageSchool::Weapon
                && p.origin == crate::DamageOrigin::Ability
        )));
        assert_eq!(
            hits(&charged),
            [
                (ids[0], VaryaChainPrimary),
                (ids[1], VaryaChainSecondary),
                (ids[2], VaryaChainSecondary),
                (ids[3], VaryaChainSecondary),
            ]
        );
        assert!(has_buff(
            &world,
            indices[0],
            SimBuffKind::VaryaChainBeamPrimary
        ));
        assert!(has_buff(
            &world,
            indices[1],
            SimBuffKind::VaryaChainBeamSecondary
        ));
        assert!(world.entities.hp(indices[1]) < 600.0);
        assert!(world.entities.hp(indices[2]) < 600.0);
        assert!(world.entities.hp(indices[3]) < 600.0);
        assert_eq!(world.entities.hp(indices[4]), 600.0);
        step_ticks(&mut world, 8);
        assert!(!has_buff(
            &world,
            indices[0],
            SimBuffKind::VaryaChainBeamPrimary
        ));
        assert!(!has_buff(
            &world,
            indices[1],
            SimBuffKind::VaryaChainBeamSecondary
        ));
    }

    #[test]
    fn celeste_basic_attacks_grant_sight_of_heroes_only() {
        use crate::HeroAbilityEvent::CelesteJuliasLightSight;
        let grants = |events: &[Event]| {
            events
                .iter()
                .filter_map(|event| match event {
                    Event::HeroAbility(CelesteJuliasLightSight {
                        source,
                        target,
                        duration,
                    }) => Some((*source, *target, *duration)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let (mut world, celeste, enemy) = matchup("Celeste");
        let enemy_id = world.entities[enemy].id;
        world.command(celeste, Command::Attack(enemy_id)).unwrap();
        let hit = (0..3 * TICK_HZ)
            .map(|_| world.step())
            .find(|events| !grants(events).is_empty())
            .expect("a basic attack landed");
        assert_eq!(grants(&hit), [(celeste, enemy_id, 1.5)]);
        let damage = hit.iter().position(|event| {
            matches!(event, Event::Combat(CombatEvent::Damage { source, target, .. })
                if (*source, *target) == (celeste, enemy_id))
        });
        let sight = hit
            .iter()
            .position(|event| matches!(event, Event::HeroAbility(CelesteJuliasLightSight { .. })));
        assert!(damage.expect("damage") < sight.unwrap());

        // The same victim slot isolates the target kind from every other rule.
        for kind in [Kind::Minion, Kind::Neutral, Kind::Tower, Kind::Crystal] {
            let mut events = vec![];
            world.entities[enemy].kind = kind;
            world.kit_on_basic_attack(0, enemy, 50., false, &mut events);
            assert_eq!(grants(&events), [], "{kind:?}");
        }
        let mut events = vec![];
        world.entities[enemy].kind = Kind::Hero;
        world.kit_on_basic_attack(0, enemy, 50., false, &mut events);
        assert_eq!(grants(&events), [(celeste, enemy_id, 1.5)]);
    }

    #[test]
    fn celeste_supernova_consumes_exact_star_and_tail_shots_fly() {
        let (mut world, _, enemy) = matchup("Celeste");
        let aim = CastTarget::Point(world.entities.position(enemy));
        release(&mut world, AbilitySlot::A, aim);
        let forming = world.active_combat_children().next().unwrap();
        assert_eq!(forming.armed_at, Some(world.tick + 12));
        assert_eq!(forming.remaining_seconds, 10.);
        step_ticks(&mut world, 13);
        let star = world.active_combat_children().next().unwrap();
        assert_eq!(forming.id, star.id);
        assert_eq!(star.template, Child::CelesteStar);
        let hp = world.entities.hp(enemy);
        release(&mut world, AbilitySlot::A, aim);
        assert!(
            world
                .active_combat_children()
                .all(|child| child.id != star.id)
        );
        assert_eq!(world.entities.hp(enemy), hp);
        step_ticks(&mut world, 9);
        assert!(world.entities.hp(enemy) < hp);
        let cast = release(&mut world, AbilitySlot::C, aim);
        assert!(
            !cast
                .iter()
                .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileSpawned { .. })))
        );
        let launch = step_ticks(&mut world, 16);
        assert_eq!(
            launch
                .iter()
                .filter(|event| matches!(
                    event,
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        def_override: Some(ProjectileDefinition::CelesteLeadStar),
                        ..
                    })
                ))
                .count(),
            1
        );
        assert_eq!(
            launch
                .iter()
                .filter(|event| matches!(
                    event,
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        def_override: Some(ProjectileDefinition::CelesteTrailStar),
                        ..
                    })
                ))
                .count(),
            2
        );
    }

    #[test]
    fn celeste_solar_storm_adds_one_pair_per_upgrade_and_stays_on_axis() {
        for rank in 1..=3 {
            let (mut world, _, _) = matchup("Celeste");
            let origin = world.entities.position(0);
            let target = CastTarget::Point(Position {
                x: origin.x + 3.,
                y: origin.y + 4.,
            });
            let mut cast = Vec::new();
            world
                .kit_execute_release(0, AbilitySlot::C, rank, target, &mut cast)
                .unwrap();
            let enemy = usize::from(1 - world.entities[0].team);
            assert_eq!(
                world.entities.status(0).attack_reveal_until[enemy],
                world.tick + 3 * TICK_HZ / 2
            );
            cast.extend(step_ticks(&mut world, 15));
            assert!(
                !cast
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::ProjectileSpawned { .. })))
            );
            let launch = step_ticks(&mut world, 1);
            let lanes: Vec<_> = launch
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        kind:
                            crate::ProjectileLaunchKind::SolarStorm {
                                origin: start,
                                direction,
                                lane,
                            },
                        def_override: Some(definition),
                        ..
                    }) => {
                        assert_eq!(origin, start);
                        assert!(
                            (direction[0] - 0.6).abs() < 0.0001
                                && (direction[1] - 0.8).abs() < 0.0001
                        );
                        assert_eq!(
                            definition,
                            if lane == 0 {
                                ProjectileDefinition::CelesteLeadStar
                            } else {
                                ProjectileDefinition::CelesteTrailStar
                            }
                        );
                        Some(lane)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(lanes, [0, 1, -1, 2, -2, 3, -3][..1 + 2 * usize::from(rank)]);
        }
    }

    #[test]
    fn celeste_solar_storm_pierces_with_the_lead_and_stops_each_trail_at_first_contact() {
        let (mut world, _, front) = matchup("Celeste");
        let team = world.entities[front].team;
        let others: Vec<_> = world
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                (i != front && e.team == team && e.kind == Kind::Hero).then_some(i)
            })
            .collect();
        let (splash, back) = (others[0], others[1]);
        sample(&mut world, front, 36., 0.);
        sample(&mut world, splash, 35.45, 2.8);
        sample(&mut world, back, 52., 0.);
        release(
            &mut world,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 40., y: 0. }),
        );
        let mut events = step_ticks(&mut world, 16);
        let shots: Vec<_> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::ProjectileSpawned {
                    projectile,
                    kind: crate::ProjectileLaunchKind::SolarStorm { .. },
                    ..
                }) => Some(projectile),
                _ => None,
            })
            .collect();
        assert_eq!(shots.len(), 3);
        events.extend(step_ticks(&mut world, 40));
        let impacts = |index: usize| {
            events
                .iter()
                .filter_map(|event| match *event {
                    Event::Combat(CombatEvent::Damage {
                        projectile: Some(id),
                        target,
                        effect: crate::ImpactEffect::CelesteSolarStorm { .. },
                        ..
                    }) if target == world.entities[index].id => Some(id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(impacts(front), shots);
        assert_eq!(impacts(splash), [shots[1]]);
        assert_eq!(impacts(back), [shots[0]]);
        let ends: Vec<_> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::ProjectileEnded {
                    projectile,
                    target: Some(target),
                    ..
                }) if target == world.entities[front].id => Some(projectile),
                _ => None,
            })
            .collect();
        assert_eq!(ends, shots[1..]);
    }

    #[test]
    fn spitfire_loses_damage_after_each_pierced_minion() {
        let (mut world, source, enemy) = matchup("Hero010");
        sample(&mut world, enemy, 33., 0.);
        let minions = [25., 27., 29.].map(|x| {
            world.spawn_lane_minion(
                world.entities[enemy].team,
                crate::ecs::world::Stats::new(EntityTemplate::RangedMinion, 500., 0., 0., 0., 0.),
                Position { x, y: 0. },
                &mut Vec::new(),
            );
            world.entities[world.entities.len() - 1].id
        });
        release(
            &mut world,
            AbilitySlot::A,
            CastTarget::Point(Position { x: 33., y: 0. }),
        );
        let hits: Vec<_> = step_ticks(&mut world, TICK_HZ as usize)
            .into_iter()
            .filter_map(|e| match e {
                Event::Combat(CombatEvent::Damage {
                    source: actor,
                    target,
                    amount,
                    effect,
                    ..
                }) if actor == source
                    && minions.contains(&target)
                    && effect != crate::ImpactEffect::SkaarfBurn =>
                {
                    Some(amount)
                }
                _ => None,
            })
            .collect();
        assert_eq!(hits.len(), 3, "{hits:?}");
        for pair in hits.windows(2) {
            assert!((pair[1] / pair[0] - 0.85).abs() < 0.001, "{hits:?}");
        }
    }

    #[test]
    fn skaarf_burn_damage_matches_retail_fractional_intervals() {
        let (mut world, _, _) = matchup("Hero010");
        world.entities.set_level(0, 6);
        world.entities[0].item_stats.crystal = 75.;
        let mut events = Vec::new();
        let ctx = HeroKitContext::new(&mut world, &mut events, 0);
        // 2becf48d #24019..20, #24813 and #24861. The last two elapsed
        // times are inferred from the operands at 33.25 DPS, not clock
        // samples. Adjacent binary32 intervals can round to the same hit.
        for (elapsed, bits) in [
            (0.5, 0xc1850000),
            (0.4960735, 0xc183f49f),
            (0.49612018, 0xc183f7cd),
        ] {
            let raw = super::super::skaarf::burn_damage(&ctx, elapsed);
            assert_eq!((-raw).to_bits(), bits);
        }
    }

    #[test]
    fn skaarf_refresh_keeps_independent_phases_and_pays_only_the_unpaid_tail() {
        let (mut world, _, first) = matchup("Hero010");
        let second = (first + 1..world.entities.len())
            .find(|&i| {
                world.entities[i].kind == Kind::Hero
                    && world.entities[i].team == world.entities[first].team
            })
            .unwrap();
        world.entities.set_level(0, 6);
        world.entities[0].item_stats.crystal = 75.;
        for target in [first, second] {
            world.entities[target].stats.shield = 0.;
            sample(&mut world, target, 28., 0.);
        }
        let mut hits = Vec::new();
        for step in 0..=95 {
            if step == 0 || step == 2 || step == 4 {
                let target = if step == 2 { second } else { first };
                super::super::skaarf::burn(
                    &mut HeroKitContext::new(&mut world, &mut vec![], 0),
                    target,
                );
            }
            if step == 70 {
                world.entities.set_level(0, 7);
            }
            for event in world.step() {
                if let Event::Combat(CombatEvent::Damage {
                    target,
                    amount,
                    effect: crate::ImpactEffect::SkaarfBurn,
                    ..
                }) = event
                {
                    hits.push((step + 1, target, amount));
                }
            }
        }
        let mut expected = Vec::new();
        for tick in (10..=80).step_by(10) {
            expected.push((
                tick,
                world.entities[first].id,
                if tick > 70 { 17.625 } else { 16.625 },
            ));
            expected.push((
                tick + 2,
                world.entities[second].id,
                if tick + 2 > 70 { 17.625 } else { 16.625 },
            ));
        }
        expected.push((84, world.entities[first].id, 7.05));
        assert_eq!(hits, expected);
    }

    #[test]
    fn skaarf_isolated_burn_includes_the_four_second_pulse() {
        let (mut world, _, enemy) = matchup("Hero010");
        let point = CastTarget::Point(world.entities.position(enemy));
        release(&mut world, AbilitySlot::A, point);
        let victim = world.entities[enemy].id;
        let mut pulses = Vec::new();
        for frame in 0..6 * TICK_HZ {
            for event in step_ticks(&mut world, 1) {
                if matches!(event, Event::Combat(CombatEvent::Damage {
                    target, effect: crate::ImpactEffect::SkaarfBurn, ..
                }) if target == victim)
                {
                    pulses.push(frame);
                }
            }
        }
        assert_eq!(pulses.len(), 8, "{pulses:?}");
        assert!(pulses.windows(2).all(|w| w[1] - w[0] == TICK_HZ / 2));
        assert!(!has_buff(&world, enemy, SimBuffKind::SkaarfBurn));
    }

    #[test]
    fn burning_goop_remains_a_hazard_after_skaarf_dies() {
        let (mut world, caster, enemy) = matchup("Hero010");
        let caster = world.index(caster).unwrap();
        let mut center = world.entities.position(enemy);
        center.x += 0.5;
        let point = CastTarget::Point(center);
        release(&mut world, AbilitySlot::B, point);
        step_ticks(&mut world, (TICK_HZ / 4) as usize);
        assert_eq!(world.evaluate_threat(enemy).hazard_threat, 0.);
        release(&mut world, AbilitySlot::A, point);
        step_ticks(&mut world, 15);
        world.entities.set_hp(caster, 0.);
        let danger = world.evaluate_threat(enemy);
        assert!(danger.hazard_repulsion.x < 0.);
        assert!(danger.hazard_threat > 0.);
        assert_eq!(world.evaluate_threat(caster).hazard_threat, 0.);
        step_ticks(&mut world, 200);
        assert_eq!(world.evaluate_threat(enemy).hazard_threat, 0.);
    }

    #[test]
    fn goop_applies_oil_on_arrival_and_remembers_a_flame_between_samples() {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Hero010", data).unwrap();
        world.use_halcyon_fold().unwrap();
        let enemy = 1;
        let center = Position { x: 3., y: 4. };
        world.entities.set_position(0, Position { x: 0., y: 4. });
        world.entities.set_position(enemy, center);
        world.entities.set_ability_ranks(0, [1, 1, 0]);
        release(&mut world, AbilitySlot::B, CastTarget::Point(center));
        let arrival = step_ticks(&mut world, (TICK_HZ / 4) as usize);
        assert!(arrival.iter().any(|event| matches!(event,
            Event::HeroAbility(crate::HeroAbilityEvent::SkaarfPoolContact {
                target, burning: false, ..
            }) if *target == world.entities[enemy].id
        )));
        world.step();
        let mut events = Vec::new();
        super::super::skaarf::ignite(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            center,
            center,
            0.,
        );
        assert!(!world.active_combat_children().next().unwrap().active_phase);
        assert!(!has_buff(&world, enemy, SimBuffKind::SkaarfBurn));
        world.step();
        assert!(world.active_combat_children().next().unwrap().active_phase);
        assert!(has_buff(&world, enemy, SimBuffKind::SkaarfBurn));
    }

    #[test]
    fn skaarf_spitfire_ignites_goop_on_flight_and_burn_cancels() {
        let (mut world, _, enemy) = matchup("Hero010");
        let point = CastTarget::Point(world.entities.position(enemy));
        release(&mut world, AbilitySlot::B, point);
        assert!(world.active_combat_children().next().is_none());
        step_ticks(&mut world, (TICK_HZ / 4) as usize);
        assert!(!world.active_combat_children().next().unwrap().active_phase);
        assert!(!has_buff(&world, enemy, SimBuffKind::SkaarfBurn));
        release(&mut world, AbilitySlot::A, point);
        assert!(!world.active_combat_children().next().unwrap().active_phase);
        step_ticks(&mut world, 15);
        let pool = world.active_combat_children().next().unwrap();
        assert_eq!(pool.template, Child::SkaarfGoop);
        assert!(pool.active_phase);
        assert!(has_buff(&world, enemy, SimBuffKind::SkaarfBurn));
        let hp = world.entities.hp(enemy);
        step_ticks(&mut world, 20);
        assert!(world.entities.hp(enemy) < hp);
        step_ticks(&mut world, 200);
        assert!(world.active_combat_children().all(|c| c.id != pool.id));
        assert!(!has_buff(&world, enemy, SimBuffKind::SkaarfBurn));
    }

    #[test]
    fn samuel_corrupted_genius_reports_the_energy_it_restores() {
        const START: f32 = 50.;
        let (mut world, samuel, enemy) = matchup("Samuel");
        world.entities.set_energy(0, START);
        let mut events = Vec::new();
        world.kit_on_basic_attack(0, enemy, 60., false, &mut events);
        let after = world.entities.energy(0);
        assert!(after > START);
        let restored: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Progression(crate::ProgressionEvent::EnergyRestored {
                    id,
                    amount,
                    energy,
                }) if *id == samuel => Some((*amount, *energy)),
                _ => None,
            })
            .collect();
        assert_eq!(restored, [(after - START, after)]);
    }

    #[test]
    fn samuel_cloud_empowers_two_bolts_and_damage_wakes_oblivion() {
        let (mut world, samuel, enemy) = matchup("Samuel");
        let point = CastTarget::Point(world.entities.position(enemy));
        let [normal, ..] = release(&mut world, AbilitySlot::A, point)
            .into_iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::ProjectileSpawned { def_override, .. }) => def_override,
                _ => None,
            })
            .collect::<Vec<_>>()[..]
        else {
            panic!("normal bolt")
        };
        assert_eq!(normal, ProjectileDefinition::SamuelBolt);
        release(&mut world, AbilitySlot::B, point);
        step_ticks(&mut world, 9);
        let cast = release(&mut world, AbilitySlot::A, point);
        assert!(cast.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::ProjectileSpawned {
                def_override: Some(ProjectileDefinition::SamuelEmpoweredBolt),
                ..
            })
        )));
        let later = step_ticks(&mut world, TICK_HZ as usize + 1);
        assert!(later.iter().any(|event| matches!(
            event,
            Event::Combat(CombatEvent::ProjectileSpawned {
                def_override: Some(ProjectileDefinition::SamuelEmpoweredBolt),
                ..
            })
        )));
        world.entities.remove_spell::<KitEffect>(|e| {
            e.child
                .is_some_and(|c| c.template == Child::SamuelDarkField)
        });
        step_ticks(&mut world, 8);
        release(&mut world, AbilitySlot::C, point);
        step_ticks(&mut world, TICK_HZ as usize + 1);
        assert!(has_buff(&world, enemy, SimBuffKind::Sleep));
        world.hurt(
            samuel,
            world.entities[0].team,
            enemy,
            1.0,
            crate::DamageSchool::True,
            &mut Vec::new(),
        );
        assert!(!has_buff(&world, enemy, SimBuffKind::Sleep));
    }

    #[test]
    fn lorelai_uses_own_pool_for_attack_damage_and_waterwall() {
        let (mut world, _, enemy) = matchup("Lorelai");
        let aim = CastTarget::Point(world.entities.position(0));
        let attack = kit_spec_by_hero_id("Lorelai")
            .unwrap()
            .perk
            .on_basic_attack
            .unwrap();
        let normal = attack(
            &mut HeroKitContext::new(&mut world, &mut Vec::new(), 0),
            enemy,
            100.0,
            false,
        );
        assert_eq!(normal.0, 0.0);
        release(&mut world, AbilitySlot::B, aim);
        step_ticks(&mut world, 17);
        assert!(!has_buff(&world, 0, SimBuffKind::LorelaiInPool));
        step_ticks(&mut world, 2);
        assert!(has_buff(&world, 0, SimBuffKind::LorelaiInPool));
        let empowered = attack(
            &mut HeroKitContext::new(&mut world, &mut Vec::new(), 0),
            enemy,
            100.0,
            false,
        );
        assert!(empowered.0 > 0.0);
        release(&mut world, AbilitySlot::C, CastTarget::SelfCast);
        assert!(world.entities.status(0).barrier >= 750.0);
        assert!(
            world
                .active_combat_children()
                .all(|child| child.template != Child::LorelaiSplashdown)
        );
    }

    #[test]
    fn lyra_portal_accepts_an_opening_occupant_after_respawn_inside_the_gate() {
        let (mut world, lyra, enemy) = matchup("Lyra");
        let hero = &world.entities[enemy];
        let id = hero.id;
        let home = world.layout.home(id, hero.team, hero.kind);
        let exit = Position {
            x: home.x - 6.,
            ..home
        };
        world.entities.set_position(0, home);
        world.entities.set_position(enemy, home);
        release(&mut world, AbilitySlot::C, CastTarget::Point(exit));
        step_ticks(&mut world, TICK_HZ as usize);
        let gate = world
            .active_combat_children()
            .find(|child| child.template == Child::LyraPortal && child.position == home)
            .unwrap();
        assert!(world.lyra_portal_access(gate.id).unwrap().0.contains(&id));

        world.apply_damage(
            lyra,
            world.entities[0].team,
            enemy,
            10000.,
            (crate::DamageSchool::True, crate::ImpactEffect::Standard),
            &mut Vec::new(),
        );
        assert_eq!(world.entities.hp(enemy), 0.);
        // Blitz Revamp returns the hero before Arcane Passage expires.
        let respawn = world.tick + 4 * TICK_HZ;
        world.entities.set_respawn(enemy, respawn);
        let events = step_ticks(&mut world, 4 * TICK_HZ as usize + 1);
        assert!(
            events.contains(&Event::Lifecycle(crate::LifecycleEvent::Respawn {
                id,
                position: home,
            }))
        );
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::ForcedMove {
                actor, kind: crate::ForcedMoveKind::Portal, origin, destination, ..
            }) if *actor == id && *origin == home && *destination == exit
        )));
    }

    #[test]
    fn lyra_bulwark_blocks_enemy_dash_and_blink() {
        let (mut world, _, enemy) = matchup("Lyra");
        let start = Position { x: 31.0, y: 0.0 };
        let goal = Position { x: 27.0, y: 0.0 };
        world.entities.set_position(enemy, start);
        assert!(!world.bulwark_blocks_leap(enemy, goal));
        release(&mut world, AbilitySlot::B, CastTarget::SelfCast);
        assert!(world.bulwark_blocks_leap(enemy, goal));
        for kind in [crate::ForcedMoveKind::Dash, crate::ForcedMoveKind::Blink] {
            let mut events = Vec::new();
            assert!(
                !HeroKitContext::new(&mut world, &mut events, enemy)
                    .move_self_forced(goal, kind, 30.0, 0.0)
            );
            assert_eq!(world.entities.position(enemy), start);
        }
        step_ticks(&mut world, 3 * TICK_HZ as usize + 1);
        assert!(!world.bulwark_blocks_leap(enemy, goal));
    }

    #[test]
    fn petal_munion_is_live_until_combustion_then_drops_new_seed() {
        let (mut world, petal, enemy) = matchup("Petal");
        let origin = world.entities.position(0);
        release(&mut world, AbilitySlot::A, CastTarget::Point(origin));
        assert!(
            world
                .active_combat_children()
                .any(|c| c.template == Child::PetalSeed)
        );
        step_ticks(&mut world, TICK_HZ as usize + 2);
        let munion = world
            .entities
            .iter_views()
            .find(|a| a.owner == Some(petal) && a.type_id == Child::PetalMinion.as_raw())
            .unwrap();
        let id = munion.id;
        let center = munion.position();
        assert_eq!(world.active_combat_children().count(), 0);
        let hp = world.entities.hp(enemy);
        world.entities.set_hp(0, 2000.0);
        let events = release(&mut world, AbilitySlot::C, CastTarget::SelfCast);
        assert!(events.iter().any(|ev| matches!(ev, Event::Lifecycle(crate::LifecycleEvent::Death { id: dead, .. }) if *dead == id)));
        assert!(world.entities.hp(enemy) < hp);
        assert!(world.entities.hp(0) > 2000.0);
        assert!(
            world
                .active_combat_children()
                .any(|c| c.template == Child::PetalSeed && c.position == center)
        );
        assert!(
            !world
                .entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::SummonPet(ref pet) if pet.actor_id == id))
        );
    }

    #[test]
    fn viola_harmony_scales_with_bonus_health_and_caps_each_recipient() {
        for (fortissimo, stacks, amount) in [(false, 2, 78.), (true, 4, 85.8)] {
            let (mut world, _, enemy) = matchup("Viola");
            // Rank 1 grants 50 + 7% of the 400 bonus health in this matchup.
            // Neither the 4000 total health nor the caster's CP enters the formula.
            if fortissimo {
                world.entities.hero_kit_or_insert(0).talent = Some(ActiveTalentState {
                    id: "Talent_Viola_TalentA".into(),
                    level: NonZeroU8::MIN,
                });
            }
            let ally = 2;
            let outside = 4;
            sample(&mut world, ally, 32., 0.);
            sample(&mut world, outside, 28., 2.);
            let aim = CastTarget::Point(Position { x: 28., y: 0. });
            for cast in 1..=stacks + 1 {
                release(&mut world, AbilitySlot::A, aim);
                let expected = amount * cast.min(stacks) as f32;
                for i in [0, ally] {
                    let status = world.entities.status(i);
                    assert!(
                        (status.barrier - expected).abs() < 0.001,
                        "cast {cast} on {i}: {}",
                        status.barrier
                    );
                    assert_eq!(status.barrier_until, world.tick + 10 * TICK_HZ);
                }
                assert_eq!(world.entities.status(outside).barrier, 0.);
                assert_eq!(world.entities.status(enemy).barrier, 0.);
            }
            assert_eq!(world.viola_song_selector(world.entities[0].id), Some(3));
            world.entities.status_mut(ally).barrier = 900.;
            let tick = world.tick;
            world.entities.status_mut(0).barrier_until = tick;
            release(&mut world, AbilitySlot::A, aim);
            assert!((world.entities.status(0).barrier - amount).abs() < 0.001);
            assert_eq!(world.entities.status(ally).barrier, 900.);
        }
    }

    #[test]
    fn viola_three_note_chords_apply_their_own_effects_and_clear_note_buffs() {
        use crate::heroes::engine::BuffStatKind;
        for discord in 0..=3 {
            let (mut world, _, enemy) = matchup("Viola");
            let target = CastTarget::Point(world.entities.position(enemy));
            let before = world.entities.hp(enemy);
            for i in 0..3 {
                if i < discord {
                    release(&mut world, AbilitySlot::B, target);
                } else {
                    release(&mut world, AbilitySlot::A, CastTarget::SelfCast);
                }
            }
            assert_eq!(
                has_buff(&world, 0, SimBuffKind::ViolaHarmonyNotes),
                discord < 3
            );
            assert_eq!(
                has_buff(&world, 0, SimBuffKind::ViolaDiscordNotes),
                discord > 0
            );
            release(&mut world, AbilitySlot::C, CastTarget::SelfCast);
            assert!(!has_buff(&world, 0, SimBuffKind::ViolaHarmonyNotes));
            assert!(!has_buff(&world, 0, SimBuffKind::ViolaDiscordNotes));
            match discord {
                0 => assert!(
                    world
                        .entities
                        .hero_kit(0)
                        .unwrap()
                        .buffs
                        .iter()
                        .any(|b| b.stat == BuffStatKind::MoveSpeedFlat)
                ),
                1 => assert!(
                    world
                        .entities
                        .hero_kit(0)
                        .unwrap()
                        .buffs
                        .iter()
                        .any(|b| b.stat == BuffStatKind::AttackSpeed)
                ),
                2 => assert!(world.entities.hp(enemy) < before),
                _ => {
                    assert!(!has_buff(&world, enemy, SimBuffKind::Sleep));
                    step_ticks(&mut world, 3 * TICK_HZ as usize + 1);
                    assert!(has_buff(&world, enemy, SimBuffKind::Sleep));
                }
            }
        }
    }
    fn aral_varya() -> World {
        let data = GameData::builtin();
        let mut world = World::from_data(77, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.select_hero(0, "Varya", data).unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_position(0, Position { x: 0., y: 4. });
        assert_eq!(world.entities.max_energy(0), 1100.);
        assert_eq!(world.entities.energy(0), 1100.);
        world
    }

    #[test]
    fn stormforged_spear_keeps_the_play_point_and_hits_only_the_first_eligible_enemy() {
        use crate::{CombatEvent, ProjectileDefinition, ProjectileEnd, ProjectileLaunchKind};
        for target in [
            Some(Kind::Hero),
            Some(Kind::Tower),
            Some(Kind::Crystal),
            None,
        ] {
            let mut world = aral_varya();
            let victim = target.map(|kind| {
                let index = world
                    .entities
                    .iter()
                    .position(|e| e.kind == kind && e.team == 1)
                    .unwrap();
                sample(&mut world, index, 6., 4.);
                world.entities[index].id
            });
            world.spawn_lane_minion(
                1,
                crate::ecs::world::Stats::new(
                    halcyon_data::EntityTemplate::RangedMinion,
                    350.,
                    10.,
                    0.,
                    4.5,
                    3.2,
                ),
                Position { x: 2., y: 4. },
                &mut Vec::new(),
            );
            let aim = Position { x: 3., y: 4. };
            let start = release(&mut world, AbilitySlot::A, CastTarget::Point(aim));
            let id = start
                .iter()
                .find_map(|event| match event {
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        projectile,
                        def_override: Some(ProjectileDefinition::VaryaSpear),
                        kind: ProjectileLaunchKind::Point { destination, .. },
                        ..
                    }) if *destination == aim => Some(*projectile),
                    _ => None,
                })
                .expect("040E carries the actual aim, not the end of the ray");
            let events = step_ticks(&mut world, 11);
            let impacts: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::HeroAbility(crate::HeroAbilityEvent::VaryaSpearHit {
                        target,
                        projectile,
                        ..
                    }) => {
                        assert_eq!(*projectile, Some(id));
                        Some(*target)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(impacts, victim.as_slice(), "{target:?}");
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::ProjectileEnded {
                    projectile, target, reason: ProjectileEnd::Arrived, ..
                }) if *projectile == id && *target == victim
            )));
        }
    }

    #[test]
    fn aral_varya_spear_stuns_only_with_the_equipped_talent() {
        // ff8a37e1 #3038 equips slot 0 level 20. #5467..5471 show a
        // spear impact followed by a 0.5s stun with the same source.
        for equipped in [false, true] {
            let mut world = aral_varya();
            if equipped {
                world
                    .set_named_talent(
                        1,
                        Some(("Talent_Varya_TalentA", NonZeroU8::new(20).unwrap())),
                        GameData::builtin(),
                    )
                    .unwrap();
            }
            sample(&mut world, 1, 4., 4.);
            let aim = CastTarget::Point(world.entities.position(1));
            release(&mut world, AbilitySlot::A, aim);
            let events = step_ticks(&mut world, 4);
            assert!(events.iter().any(|event| matches!(
                event,
                Event::HeroAbility(crate::HeroAbilityEvent::VaryaSpearHit {
                    source: 1,
                    target: 2,
                    ..
                })
            )));
            let stuns = events
                .iter()
                .filter_map(|event| match event {
                    Event::Combat(CombatEvent::BuffApplied { buff, .. })
                        if buff.kind == SimBuffKind::Stun && buff.target == 2 =>
                    {
                        Some((buff.source, buff.remaining_seconds))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(stuns, equipped.then_some((1, 0.5)).as_slice());
            assert_eq!(
                world
                    .active_actor_buffs(2)
                    .into_iter()
                    .find(|buff| buff.kind == SimBuffKind::Stun)
                    .map(|buff| buff.source),
                equipped.then_some(1)
            );
        }
    }

    #[test]
    fn varya_storm_tracks_until_warning_and_reduces_only_overlapping_strikes() {
        let mut world = aral_varya();
        let target = world.entities[1].id;
        sample(&mut world, 1, 2., 4.);
        sample(&mut world, 3, 4., 4.);
        sample(&mut world, 5, 12., 4.);
        release(&mut world, AbilitySlot::C, CastTarget::SelfCast);
        step_ticks(&mut world, 10);
        assert_eq!(world.active_combat_children().count(), 0);
        sample(&mut world, 1, 3., 4.);
        step_ticks(&mut world, 3);
        let first = world
            .active_combat_children()
            .filter(|c| c.template == Child::VaryaStrikeA)
            .collect::<Vec<_>>();
        assert_eq!(first.len(), 3);
        assert!(first.iter().any(|c| c.position.x == 3.));
        // Two overlapping warnings. Move well clear after they appear.
        sample(&mut world, 3, 20., 4.);
        let hits = |events: &[Event]| {
            events
                .iter()
                .filter_map(|e| match *e {
                    Event::Combat(CombatEvent::Damage {
                        target: t, amount, ..
                    }) if t == target => Some(amount),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let events = step_ticks(&mut world, 19);
        assert_eq!(world.entities.hp(3), 4000.);
        let first = hits(&events);
        assert_eq!(first.len(), 2);
        assert!((first[1] - first[0] * 0.5).abs() < 0.001);
        assert_eq!(events.iter().filter(|e|matches!(e, Event::HeroAbility(crate::HeroAbilityEvent::VaryaStrikeHit{target:t,..}) if *t==target)).count(),1);
        assert_eq!(hits(&step_ticks(&mut world, 48)), [first[0], first[0]]);
    }

    #[test]
    fn varya_paid_casts_use_the_loaded_energy_curve_once() {
        // ff8a37e1: 21 A plays at 475, 28 at 375, seven B at 200 and
        // C at 300/450. Rank 3 C is only in the delivered ability table.
        for (slot, curve) in [
            (AbilitySlot::A, &[475., 475., 475., 475., 375.][..]),
            (AbilitySlot::B, &[200.; 5][..]),
            (AbilitySlot::C, &[300., 450., 600.][..]),
        ] {
            let mut world = aral_varya();
            let target = if slot == AbilitySlot::A {
                CastTarget::Point(Position { x: 3., y: 4. })
            } else {
                CastTarget::SelfCast
            };
            for (index, &cost) in curve.iter().enumerate() {
                let mut ranks = [0; 3];
                ranks[slot.idx()] = index as u8 + 1;
                world.entities.set_ability_ranks(0, ranks);
                world.entities.set_energy(0, cost - 1.);
                assert!(matches!(
                    world.kit_castable(0, slot, target),
                    Err("insufficient energy")
                ));
                world.entities.set_energy(0, cost);
                let cast = world.kit_castable(0, slot, target).unwrap();
                assert_eq!(cast.energy_spent, Some(cost));
                world.kit_commit_cast(cast, &mut Vec::new()).unwrap();
                assert_eq!(world.entities.energy(0), 0.);
                // A new B after both the recast window and cooldown is paid.
                world.tick = world.entities.cooldown(0)[slot.idx()];
            }
        }
    }

    #[test]
    fn varya_charged_redash_needs_no_second_payment() {
        let mut world = aral_varya();
        world.entities.set_ability_ranks(0, [0, 1, 0]);
        world.entities.set_energy(0, 200.);
        let slot = AbilitySlot::B;
        for (target, paid) in [
            (CastTarget::SelfCast, Some(200.)),
            (CastTarget::Point(Position { x: 2., y: 4. }), None),
            (CastTarget::Point(Position { x: 4., y: 4. }), None),
        ] {
            let cast = world.kit_castable(0, slot, target).unwrap();
            assert_eq!(cast.energy_spent, paid);
            world.kit_commit_cast(cast, &mut Vec::new()).unwrap();
            assert_eq!(world.entities.energy(0), 0.);
            world.tick += TICK_HZ;
        }
        assert_eq!(world.actor_ability_recast_stage(1, slot), None);
    }

    #[test]
    fn varya_arc_recursion_spends_one_or_two_moves_based_on_charge() {
        for fully_charged in [false, true] {
            let (mut world, varya, _) = matchup("Varya");
            release(&mut world, AbilitySlot::B, CastTarget::SelfCast);
            if fully_charged {
                step_ticks(&mut world, TICK_HZ as usize);
            }
            world
                .command(varya, Command::MoveTo(Position { x: 26.0, y: 0.0 }))
                .unwrap();
            let events = world.step();
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::ForcedMove { actor, kind: crate::ForcedMoveKind::Dash, .. }) if *actor == varya
            )));
            assert_eq!(
                world
                    .actor_ability_recast_stage(varya, AbilitySlot::B)
                    .map(|(stage, _)| stage),
                fully_charged.then_some(2)
            );
            if fully_charged {
                world
                    .command(varya, Command::MoveTo(Position { x: 27.0, y: 0.0 }))
                    .unwrap();
                step_ticks(&mut world, 8);
                assert!(
                    world
                        .actor_ability_recast_stage(varya, AbilitySlot::B)
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn warhawk_barrage_waits_for_selected_points_and_impacts_after_launch() {
        let (mut world, _, enemy) = matchup("Warhawk");
        let points = [
            Position { x: 25.0, y: -2.0 },
            Position { x: 27.0, y: 2.0 },
            world.entities.position(enemy),
        ];
        for (index, &position) in points.iter().enumerate() {
            let events = release(&mut world, AbilitySlot::C, CastTarget::Point(position));
            let launches: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        def_override: Some(ProjectileDefinition::WarhawkBarrage),
                        kind: crate::ProjectileLaunchKind::Point { destination, .. },
                        ..
                    }) => Some(*destination),
                    _ => None,
                })
                .collect();
            if index < 2 {
                assert!(launches.is_empty());
            } else {
                assert_eq!(launches, points);
            }
        }
        let before = world.entities.hp(enemy);
        step_ticks(&mut world, 10);
        assert_eq!(world.entities.hp(enemy), before);
        step_ticks(&mut world, 13);
        assert!(world.entities.hp(enemy) < before);
    }
}

mod warrior_captain_mechanics {
    use super::*;
    use crate::{ForcedMoveKind, ProjectileDefinition, SimBuffKind};

    fn matchup(hero: &str) -> (World, u32, usize, usize) {
        let spec = kit_spec_by_hero_id(hero).unwrap();
        let (mut world, caster, ally, enemy) = prepare_hero_matchup(spec, 139);
        let ally = world.index(ally).unwrap();
        let enemy = world.index(enemy).unwrap();
        for i in 0..world.entities.len() {
            world.entities[i].bot = false;
        }
        world.entities.set_position(0, Position { x: 24.0, y: 0.0 });
        world
            .entities
            .set_position(ally, Position { x: 22.0, y: 0.0 });
        world
            .entities
            .set_position(enemy, Position { x: 28.0, y: 0.0 });
        world.entities.set_max_hp(enemy, 4000.0);
        world.entities.set_hp(enemy, 4000.0);
        for slot in [AbilitySlot::A, AbilitySlot::B, AbilitySlot::C] {
            world.command(caster, Command::Learn(slot)).unwrap();
        }
        (world, caster, ally, enemy)
    }

    fn release(world: &mut World, slot: AbilitySlot, target: CastTarget) -> Vec<Event> {
        let mut events = Vec::new();
        world
            .kit_execute_release(0, slot, 1, target, &mut events)
            .unwrap();
        events
    }

    fn has_buff(world: &World, actor: usize, kind: SimBuffKind) -> bool {
        world
            .active_actor_buffs(world.entities[actor].id)
            .iter()
            .any(|buff| buff.kind == kind)
    }

    fn catherine_reflection_matchup(victim_count: usize) -> (World, usize, Vec<usize>) {
        assert!((1..=3).contains(&victim_count));
        let (mut world, caster, _, _) = matchup("Catherine");
        let caster = world.index(caster).unwrap();
        let team = world.entities[caster].team;
        let mut enemies: Vec<_> = world
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == Kind::Hero && e.team != team)
            .map(|(i, _)| i)
            .collect();
        enemies.sort_unstable();
        let victims = enemies.into_iter().take(victim_count).collect::<Vec<_>>();
        for i in 0..world.entities.len() {
            if i == caster {
                continue;
            }
            if let Some(n) = victims.iter().position(|&victim| victim == i) {
                world.entities.set_max_hp(i, 4000.0);
                world.entities.set_hp(i, 4000.0);
                world.entities[i].stats.shield = 0.0;
                world.entities.set_position(
                    i,
                    Position {
                        x: 28.0 + n as f32,
                        y: 0.0,
                    },
                );
            } else {
                world.entities.set_hp(i, 0.0);
            }
        }
        release(&mut world, AbilitySlot::B, CastTarget::SelfCast);
        (world, caster, victims)
    }

    #[test]
    fn hellfire_burn_starts_at_impact_and_expires_after_four_seconds() {
        let (mut world, caster, _, enemy) = matchup("Ringo");
        let target = world.entities[enemy].id;
        release(&mut world, AbilitySlot::C, CastTarget::Entity(target));
        assert!(!has_buff(&world, enemy, SimBuffKind::RingoHellfireBurn));
        let events = step_ticks(&mut world, 2 * crate::TICK_HZ as usize);
        let burns = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::BuffApplied { buff, .. })
                    if buff.kind == SimBuffKind::RingoHellfireBurn && buff.target == target =>
                {
                    Some((buff.source, buff.remaining_seconds))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(burns, [(caster, 4.0)]);
        assert!(has_buff(&world, enemy, SimBuffKind::RingoHellfireBurn));
        step_ticks(&mut world, 4 * crate::TICK_HZ as usize);
        assert!(!has_buff(&world, enemy, SimBuffKind::RingoHellfireBurn));
    }

    #[test]
    fn rona_second_hit_window_is_consumed_only_by_the_followup() {
        for follow_up in [false, true] {
            let (mut world, caster, _, enemy) = matchup("Hero016");
            let target = CastTarget::Entity(world.entities[enemy].id);
            let events = release(&mut world, AbilitySlot::B, target);
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::BuffApplied{ buff, .. })
                    if buff.kind == SimBuffKind::RonaSecondHitAvailable && buff.target == caster
                    && buff.source == caster && buff.remaining_seconds == 3.0)));
            assert!(has_buff(&world, 0, SimBuffKind::RonaSecondHitAvailable));
            assert!(!has_buff(&world, 0, SimBuffKind::MoveSpeedBoost));
            if follow_up {
                step_ticks(&mut world, crate::TICK_HZ as usize);
                release(&mut world, AbilitySlot::B, target);
            } else {
                step_ticks(&mut world, 3 * crate::TICK_HZ as usize + 1);
            }
            assert!(!has_buff(&world, 0, SimBuffKind::RonaSecondHitAvailable));
            assert_eq!(
                has_buff(&world, 0, SimBuffKind::RonaAttackFasterAfterSecondB),
                follow_up
            );
        }
    }

    #[test]
    fn krul_basic_attack_lifesteal_does_not_emit_generic_stat_boost_buff() {
        let (mut world, krul, _, enemy_idx) = matchup("Hero009");
        let k_idx = world.index(krul).unwrap();
        let enemy_id = world.entities[enemy_idx].id;
        world
            .entities
            .set_position(enemy_idx, Position { x: 1.5, y: 0.0 });
        world
            .entities
            .set_position(k_idx, Position { x: 0.0, y: 0.0 });
        world.order(k_idx, Command::Attack(enemy_id)).unwrap();
        step_ticks(&mut world, 20);
        assert!(
            world.entities.hero_kit(k_idx).is_some_and(|k| {
                k.buffs.iter().any(|b| {
                    b.stat == crate::heroes::engine::BuffStatKind::Lifesteal && b.amount > 0.0
                })
            }),
            "Krul basic attack must still grant passive Spectral Smite lifesteal"
        );
        assert!(
            !world
                .active_actor_buffs(krul)
                .iter()
                .any(|b| b.kind == SimBuffKind::StatBoost),
            "Krul passive lifesteal must not fabricate a generic SimBuffKind::StatBoost (def=5) wire buff"
        );
    }

    #[test]
    fn krul_brush_shadows_and_boomerang_hellrazor_scales_by_flight_distance() {
        let data = halcyon_data::GameData::builtin();
        let mut brush_world = World::from_data(23, 6, data).unwrap();
        brush_world.use_six_human_roster().unwrap();
        brush_world.select_hero(0, "Hero009", data).unwrap();
        brush_world.use_aral_lane().unwrap();
        brush_world.install_map_data(data).unwrap();
        brush_world.enable_builtin_hero_kits();
        for i in 0..brush_world.entities.len() {
            brush_world.entities[i].bot = false;
        }
        let open = Position { x: -22.0, y: -1.0 };
        let brush = Position {
            x: -22.94,
            y: -5.37,
        };
        assert!(!brush_world.in_brush(open));
        assert!(brush_world.in_brush(brush));
        // Stationary outside brush does not proc Shadows Empower Me.
        brush_world.entities.set_position(0, open);
        step_ticks(&mut brush_world, 35);
        assert!(!has_buff(
            &brush_world,
            0,
            SimBuffKind::KrulShadowsEmpowerMe
        ));

        // Stationary inside brush for 1.5s procs Shadows Empower Me (470).
        brush_world.entities.set_position(0, brush);
        if let Some(k) = brush_world.entities.hero_kit_mut(0) {
            k.stationary_ticks = 0;
        }
        step_ticks(&mut brush_world, 32);
        assert!(has_buff(&brush_world, 0, SimBuffKind::KrulShadowsEmpowerMe));

        // Cast C away from enemy, then move enemy into the return path so boomerang hits on return.
        let (mut world, krul, _, enemy) = matchup("Hero009");
        world.entities.set_position(0, Position { x: 24.0, y: 0.0 });
        world
            .entities
            .set_position(enemy, Position { x: 24.0, y: 6.0 });
        let before = world.entities.hp(enemy);
        let launch = release(
            &mut world,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 36.0, y: 0.0 }),
        );
        assert!(launch.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                def_override: Some(ProjectileDefinition::KrulHellrazor),
                ..
            }) if *source == krul
        )));
        // Wait for outbound to reach apex (~14 ticks at 18 u/s over 12u), then place enemy in return path.
        step_ticks(&mut world, 15);
        assert_eq!(world.entities.hp(enemy), before);
        world
            .entities
            .set_position(enemy, Position { x: 28.0, y: 0.0 });
        let ret_events = step_ticks(&mut world, 15);
        assert!(world.entities.hp(enemy) < before);
        assert!(world.entities.status(enemy).stun.active(world.tick));
        assert!(has_buff(
            &world,
            enemy,
            SimBuffKind::KrulSpectralSmiteDebuff
        ));
        assert!(ret_events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileEnded { source, .. }) if *source == krul
        )));
    }

    #[test]
    fn glaive_twisted_stroke_resets_attack_cd_and_triggers_crit_cleave() {
        let (mut world, _, _, enemy) = matchup("Glaive");
        let second = (enemy + 1..world.entities.len())
            .find(|&i| {
                world.entities[i].kind == Kind::Hero
                    && world.entities[i].team != world.entities[0].team
            })
            .unwrap();
        world
            .entities
            .set_position(enemy, Position { x: 26.0, y: 0.0 });
        world
            .entities
            .set_position(second, Position { x: 27.5, y: 0.5 });
        world.entities.set_max_hp(second, 4000.0);
        world.entities.set_hp(second, 4000.0);
        world.entities.combat_clock_mut(0).next_attack = world.tick + 20;
        let second_before = world.entities.hp(second);
        let enemy_id = world.entities[enemy].id;
        release(&mut world, AbilitySlot::B, CastTarget::Entity(enemy_id));
        assert_eq!(
            world.entities.combat_clock(0).next_attack,
            world.tick + crate::TICK_HZ / 10
        );
        step_ticks(&mut world, 1);
        assert_eq!(world.entities.hp(second), second_before);
        step_ticks(&mut world, 1);
        assert!(world.entities.hp(second) < second_before);
        assert!(has_buff(&world, 0, SimBuffKind::GlaiveBloodsongStack));
    }

    #[test]
    fn ozo_acrobounce_bounces_with_speed_and_bangarang_flips_behind_ozo() {
        let (mut world, ozo, _, enemy) = matchup("Ozo");
        let enemy_id = world.entities[enemy].id;
        let hop1 = release(&mut world, AbilitySlot::B, CastTarget::Entity(enemy_id));
        assert!(hop1.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: ForcedMoveKind::Bounce,
                height,
                ..
            }) if *actor == ozo && *height > 0.0
        )));
        let _ = release(&mut world, AbilitySlot::B, CastTarget::Entity(enemy_id));
        let _ = release(&mut world, AbilitySlot::B, CastTarget::Entity(enemy_id));
        assert!(has_buff(&world, 0, SimBuffKind::OzoAcrobounceSpeed));

        world.entities.set_position(0, Position { x: 24.0, y: 0.0 });
        world
            .entities
            .set_position(enemy, Position { x: 29.0, y: 0.0 });
        release(&mut world, AbilitySlot::C, CastTarget::Entity(enemy_id));
        assert!(has_buff(&world, 0, SimBuffKind::OzoBangarangRoll));
        assert!(world.entities.status(enemy).stun.active(world.tick));
        assert!(
            world.entities.position(enemy).x < world.entities.position(0).x,
            "Bangarang should flip target behind Ozo: enemy={:?}, ozo={:?}",
            world.entities.position(enemy),
            world.entities.position(0),
        );
    }

    #[test]
    fn ozo_bangarang_flips_the_locked_hero_once_at_full_range() {
        for distance in [5., 9., 10.] {
            let (mut world, ozo, _, enemy) = matchup("Ozo");
            let target_id = world.entities[enemy].id;
            let goal = Position {
                x: 24. + distance,
                y: 0.,
            };
            world.entities.set_position(enemy, goal);
            let events = release(&mut world, AbilitySlot::C, CastTarget::Entity(target_id));
            assert_eq!(world.entities.position(0), goal);
            assert!(events.iter().any(|event| matches!(
                event,
                Event::Combat(CombatEvent::ForcedMove {
                    actor, kind: ForcedMoveKind::Dash, speed, duration_seconds, ..
                }) if *actor == ozo && *speed == 20. && *duration_seconds == distance / 20.
            )));
            let hits = events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        Event::Combat(CombatEvent::Damage { source, target, .. })
                            if *source == ozo && *target == target_id
                    )
                })
                .count();
            assert_eq!(hits, 1, "primary damage at {distance}");
            assert!(world.entities.status(enemy).stun.active(world.tick));
            assert_eq!(
                world.entities.position(enemy),
                Position {
                    x: goal.x - 2.5,
                    y: 0.
                }
            );
            assert!(
                world
                    .actor_ability_recast_stage(ozo, AbilitySlot::C)
                    .is_none()
            );
        }
    }

    #[test]
    fn ozo_bangarang_only_deflects_enemies_intersecting_the_roll() {
        let (mut world, _, _, enemy) = matchup("Ozo");
        let target_id = world.entities[enemy].id;
        world
            .entities
            .set_position(enemy, Position { x: 34., y: 0. });
        let others: Vec<_> = world
            .entities
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                *i != enemy && e.kind == Kind::Hero && e.team == world.entities[enemy].team
            })
            .map(|(i, _)| i)
            .collect();
        let positions = [(25., 0.5), (33., -0.5), (29., 3.)];
        for (&i, (x, y)) in others.iter().zip(positions) {
            world.entities.set_position(i, Position { x, y });
            world.entities.set_max_hp(i, 4000.);
            world.entities.set_hp(i, 4000.);
        }
        release(&mut world, AbilitySlot::C, CastTarget::Entity(target_id));
        for (&i, (x, y)) in others.iter().zip(positions).take(2) {
            assert!(world.entities.hp(i) < 4000.);
            assert_eq!(
                world.entities.position(i),
                Position {
                    x,
                    y: y + y.signum() * 2.5
                }
            );
            assert!(!world.entities.status(i).stun.active(world.tick));
        }
        assert_eq!(world.entities.hp(others[2]), 4000.);
    }

    #[test]
    fn ozo_bangarang_cannot_flip_an_escaped_or_missing_target() {
        let (mut world, _, _, enemy) = matchup("Ozo");
        let target = world.entities[enemy].id;
        let escaped = Position { x: 37., y: 0. };
        world.entities.set_position(enemy, escaped);
        release(&mut world, AbilitySlot::C, CastTarget::Entity(target));
        assert_eq!(world.entities.position(enemy), escaped);
        assert_eq!(world.entities.hp(enemy), 4000.);
        assert!(!world.entities.status(enemy).stun.active(world.tick));
        let origin = world.entities.position(0);
        release(&mut world, AbilitySlot::C, CastTarget::Entity(u32::MAX));
        assert_eq!(world.entities.position(0), origin);
    }

    #[test]
    fn joule_rocket_leap_stuns_center_knocks_back_outer_and_thunder_strike_crits() {
        let (mut world, joule, _, inner) = matchup("Joule");
        let outer = (inner + 1..world.entities.len())
            .find(|&i| {
                world.entities[i].kind == Kind::Hero
                    && world.entities[i].team != world.entities[0].team
            })
            .unwrap();
        let goal = Position { x: 28.0, y: 0.0 };
        world
            .entities
            .set_position(inner, Position { x: 28.5, y: 0.0 });
        world
            .entities
            .set_position(outer, Position { x: 31.2, y: 0.0 });
        world.entities.set_max_hp(outer, 4000.0);
        world.entities.set_hp(outer, 4000.0);
        let outer_before_x = world.entities.position(outer).x;
        let events = release(&mut world, AbilitySlot::A, CastTarget::Point(goal));
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: ForcedMoveKind::Bounce,
                ..
            }) if *actor == joule
        )));
        assert!(world.entities.status(inner).stun.active(world.tick));
        assert!(world.entities.position(outer).x > outer_before_x + 1.0);

        // Thunder Strike B scales with crit chance (0% vs 100% crit).
        let (mut w_no_crit, _, _, e0) = matchup("Joule");
        let (mut w_crit, _, _, e1) = matchup("Joule");
        w_crit.entities[0].item_stats.crit_chance = 1.0;
        let hp0_before = w_no_crit.entities.hp(e0);
        let hp1_before = w_crit.entities.hp(e1);
        let p0 = w_no_crit.entities.position(e0);
        let p1 = w_crit.entities.position(e1);
        release(&mut w_no_crit, AbilitySlot::B, CastTarget::Point(p0));
        release(&mut w_crit, AbilitySlot::B, CastTarget::Point(p1));
        step_ticks(&mut w_no_crit, 8);
        step_ticks(&mut w_crit, 8);
        let d_no = hp0_before - w_no_crit.entities.hp(e0);
        let d_crit = hp1_before - w_crit.entities.hp(e1);
        assert!(d_crit > d_no * 1.4, "no_crit={d_no}, crit={d_crit}");
    }

    #[test]
    fn baptiste_shade_delays_fleeing_until_knockback_lands() {
        let (mut world, _, _, enemy) = matchup("Baptiste");
        let target = world.entities[enemy].id;
        release(
            &mut world,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 35., y: 0. }),
        );
        let landing = (0..20)
            .find_map(|_| {
                world.step().into_iter().find_map(|event| match event {
                    Event::Combat(CombatEvent::ForcedMove {
                        actor,
                        kind: crate::ForcedMoveKind::Knockback,
                        destination,
                        duration_seconds,
                        ..
                    }) if actor == target => {
                        assert_eq!(duration_seconds, 0.25);
                        Some(destination)
                    }
                    _ => None,
                })
            })
            .expect("Fearsome Shade must knock back its target");
        // The simulation places the victim at the destination immediately,
        // but the client is still moving there for five ticks.
        for _ in 0..5 {
            assert_eq!(world.entities.position(enemy), landing);
            world.step();
        }
        assert!(world.entities.position(enemy).x > landing.x);
        assert!(world.entities.hero_kit(enemy).unwrap().fear_until > world.tick);
    }

    #[test]
    fn baptiste_bad_mojo_explodes_at_aim_and_never_splashes_the_primary_twice() {
        let shoot = |x| {
            let (mut world, _, _, enemy) = matchup("Baptiste");
            let enemy_id = world.entities[enemy].id;
            let mut events = release(
                &mut world,
                AbilitySlot::A,
                CastTarget::Point(Position { x, y: 0. }),
            );
            events.extend(step_ticks(&mut world, 9));
            let contacts = events.iter().filter(|ev| {
                matches!(ev, Event::HeroAbility(crate::HeroAbilityEvent::BaptisteMojoHit {target,..}) if *target == enemy_id)
            }).count();
            assert_eq!(events.iter().filter(|ev|{
                matches!(ev, Event::Combat(crate::CombatEvent::Damage{target,..}) if *target==enemy_id)
            }).count(),1);
            (4000. - world.entities.hp(enemy), contacts)
        };
        let (splash, miss) = shoot(26.);
        let (direct, hit) = shoot(30.);
        assert_eq!((miss, hit), (0, 1));
        // Rank 1, 150 CP, 20 shield. The splash has its own CP ratio.
        assert!(
            (direct - (80. + 1.2 * 150.) / 1.2).abs() < 0.01
                && (splash - (40. + 0.62 * 150.) / 1.2).abs() < 0.01,
            "direct {direct}, splash {splash}"
        );
    }

    #[test]
    fn baptiste_ordained_stuns_on_ring_exit_and_shade_launches_once_after_half_a_second() {
        let (mut world, baptiste, _, enemy) = matchup("Baptiste");
        let enemy_id = world.entities[enemy].id;
        release(&mut world, AbilitySlot::B, CastTarget::Entity(enemy_id));
        let before = world.entities.hp(enemy);
        step_ticks(&mut world, 9);
        assert_eq!(before, world.entities.hp(enemy));
        assert!(!has_buff(
            &world,
            enemy,
            SimBuffKind::BaptisteOrdainedTether
        ));
        let center = Position { x: 29., y: 0. };
        world.entities.set_position(enemy, center);
        step_ticks(&mut world, 1);
        assert_eq!(world.ordained_center(baptiste, enemy_id), Some(center));
        let first = world.entities.hp(enemy);
        assert!(first < before);
        assert!(has_buff(&world, enemy, SimBuffKind::BaptisteOrdainedTether));
        assert!(!world.entities.status(enemy).stun.active(world.tick));
        // Move victim outside tether radius (4.0u) -> ring exit triggers stun and clears tether.
        world
            .entities
            .set_position(enemy, Position { x: 34.0, y: 0.0 });
        step_ticks(&mut world, 2);
        let broken = world.entities.hp(enemy);
        assert!(first - broken > before - first);
        assert_eq!(world.ordained_center(baptiste, enemy_id), None);
        assert!(world.entities.status(enemy).stun.active(world.tick));
        assert!(!has_buff(
            &world,
            enemy,
            SimBuffKind::BaptisteOrdainedTether
        ));

        // The projectile starts 0.5s after the cast. Its first contact applies fear.
        world
            .entities
            .set_position(enemy, Position { x: 29.0, y: 0.0 });
        let before_x = world.entities.position(enemy).x;
        let mut before_launch = release(
            &mut world,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 35.0, y: 0.0 }),
        );
        before_launch.extend(step_ticks(&mut world, 9));
        assert!(!before_launch.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                def_override: Some(ProjectileDefinition::BaptisteFearsomeShade),
                ..
            })
        )));
        let launch = world.step();
        assert!(launch.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                def_override: Some(ProjectileDefinition::BaptisteFearsomeShade),
                ..
            }) if *source == baptiste
        )));
        step_ticks(&mut world, 15);
        assert!(
            world
                .entities
                .hero_kit(enemy)
                .is_some_and(|k| k.fear_until > world.tick)
        );
        assert!(world.entities.position(enemy).x > before_x + 0.5);
    }

    #[test]
    fn gythian_wall_keeps_its_declared_knockback_speed() {
        let (mut world, _, _, enemy) = matchup("Lance");
        let actor_id = world.entities[enemy].id;
        let aim = world.entities.position(enemy);
        let events = release(&mut world, AbilitySlot::B, CastTarget::Point(aim));
        // ff8a37e1 i=46617 and i=75887: both long and clipped 0403 moves use 15 u/s.
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ForcedMove {
                actor, kind: ForcedMoveKind::Knockback, origin, destination, speed,
                duration_seconds, ..
            }) if *actor == actor_id && *speed == 15.0
                && (origin.dist(*destination) - duration_seconds * speed).abs() < 1e-5
        )));
    }

    #[test]
    fn grumpjaw_living_armor_sheds_on_hero_hit_and_stuffed_spit_emits_forced_move() {
        let (mut world, _, _, enemy) = matchup("Grumpjaw");
        let enemy_id = world.entities[enemy].id;
        world
            .entities
            .set_position(enemy, Position { x: 26.0, y: 0.0 });
        {
            let mut ev = Vec::new();
            let mut ctx = crate::heroes::engine::HeroKitContext::new(&mut world, &mut ev, 0);
            ctx.add_mark(0, marks::LIVING_ARMOR, 3, 5, 10.0);
        }
        assert_eq!(
            world.kit_mark_stacks(world.entities[0].id, marks::LIVING_ARMOR),
            3
        );
        let mut ev = Vec::new();
        world.hurt(enemy_id, 1, 0, 50.0, crate::DamageSchool::Weapon, &mut ev);
        assert_eq!(
            world.kit_mark_stacks(world.entities[0].id, marks::LIVING_ARMOR),
            2
        );

        release(&mut world, AbilitySlot::C, CastTarget::Entity(enemy_id));
        assert!(has_buff(&world, 0, SimBuffKind::GrumpjawEating));
        assert!(has_buff(&world, enemy, SimBuffKind::GrumpjawEaten));
        world.entities.set_position(0, Position { x: 20.0, y: 0.0 });
        step_ticks(&mut world, 2);
        assert!(
            world
                .entities
                .position(enemy)
                .dist(Position { x: 20.0, y: 0.0 })
                < 0.1
        );

        let spit = release(
            &mut world,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 16.0, y: 0.0 }),
        );
        assert!(!has_buff(&world, 0, SimBuffKind::GrumpjawEating));
        assert!(!has_buff(&world, enemy, SimBuffKind::GrumpjawEaten));
        assert!(spit.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: ForcedMoveKind::Knockback,
                ..
            }) if *actor == enemy_id
        )));
    }

    #[test]
    fn sanfeng_counter_stance_triggers_stun_and_success_buff_when_struck() {
        let (mut world, _, _, enemy) = matchup("Sanfeng");
        world
            .entities
            .set_position(enemy, Position { x: 26.0, y: 0.0 });
        let enemy_id = world.entities[enemy].id;
        let enemy_before = world.entities.hp(enemy);
        release(&mut world, AbilitySlot::A, CastTarget::SelfCast);
        assert!(has_buff(&world, 0, SimBuffKind::SanfengCounterStance));
        assert_eq!(world.entities.hp(enemy), enemy_before);

        let mut ev = Vec::new();
        world.hurt(enemy_id, 1, 0, 100.0, crate::DamageSchool::Weapon, &mut ev);
        assert!(!has_buff(&world, 0, SimBuffKind::SanfengCounterStance));
        assert!(has_buff(&world, 0, SimBuffKind::SanfengCounterSuccess));
        assert!(world.entities.hp(enemy) < enemy_before);
        assert!(world.entities.status(enemy).stun.active(world.tick));
    }

    #[test]
    fn leo_cyclone_knocks_back_and_stuns_and_catherine_reflects_with_opd_15() {
        let (mut w_leo, _, _, e_leo) = matchup("Leo");
        w_leo
            .entities
            .set_position(e_leo, Position { x: 26.0, y: 0.0 });
        let before_x = w_leo.entities.position(e_leo).x;
        release(
            &mut w_leo,
            AbilitySlot::C,
            CastTarget::Point(Position { x: 28.0, y: 0.0 }),
        );
        assert!(w_leo.entities.position(e_leo).x > before_x + 1.0);
        assert!(w_leo.entities.status(e_leo).stun.active(w_leo.tick));
        assert!(has_buff(&w_leo, 0, SimBuffKind::LeoEmpowered));

        let (mut w_cat, cat, _, e_cat) = matchup("Catherine");
        let e_cat_id = w_cat.entities[e_cat].id;
        let e_before = w_cat.entities.hp(e_cat);
        release(&mut w_cat, AbilitySlot::B, CastTarget::SelfCast);
        assert!(has_buff(&w_cat, 0, SimBuffKind::CatherineStormguard));
        let mut ev = Vec::new();
        w_cat.hurt(e_cat_id, 1, 0, 600.0, crate::DamageSchool::Crystal, &mut ev);
        assert!(w_cat.entities.hp(e_cat) < e_before);
        assert!(ev.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                def_override: Some(ProjectileDefinition::CatherineReflectShot),
                ..
            }) if *source == cat
        )));
    }

    #[test]
    fn catherine_stormguard_uses_base_health_threshold_and_spends_one_proc_tick_loss() {
        let (mut world, caster, victims) = catherine_reflection_matchup(1);
        let victim = victims[0];
        let source = world.entities[victim].id;
        let base_max_hp = world.entities.max_hp(caster) - world.entities.bonus_hp(caster);
        let threshold = base_max_hp * 0.075;
        let hp_before = world.entities.hp(caster);
        let victim_before = world.entities.hp(victim);
        let timer_before = world.entities.hero_kit(caster).unwrap().timers[0];
        let mut events = Vec::new();

        world.hurt(
            source,
            world.entities[victim].team,
            caster,
            threshold,
            crate::DamageSchool::Crystal,
            &mut events,
        );
        assert!((world.entities.hp(caster) - (hp_before - threshold)).abs() < 0.001);
        assert_eq!(world.entities.hp(victim), victim_before);
        assert_eq!(
            world.entities.hero_kit(caster).unwrap().timers[0],
            timer_before
        );

        world.hurt(
            source,
            world.entities[victim].team,
            caster,
            threshold + 20.0,
            crate::DamageSchool::Crystal,
            &mut events,
        );
        assert!((world.entities.hp(caster) - (hp_before - threshold * 2.0)).abs() < 0.001);
        assert!(
            (victim_before - world.entities.hp(victim) - 20.0).abs() < 0.001,
            "single reflection loss={} hp_before={} hp_after={}",
            victim_before - world.entities.hp(victim),
            victim_before,
            world.entities.hp(victim)
        );
        assert_eq!(
            world.entities.hero_kit(caster).unwrap().timers[0],
            timer_before - 4,
        );
    }

    #[test]
    fn catherine_stormguard_splits_reflection_across_one_to_three_targets() {
        for victim_count in 1..=3 {
            let (mut world, caster, victims) = catherine_reflection_matchup(victim_count);
            let source = world.entities[victims[0]].id;
            let team = world.entities[victims[0]].team;
            let base_max_hp = world.entities.max_hp(caster) - world.entities.bonus_hp(caster);
            let threshold = base_max_hp * 0.075;
            let reflected = 300.0;
            let mut events = Vec::new();
            let before: Vec<_> = victims.iter().map(|&i| world.entities.hp(i)).collect();
            world.hurt(
                source,
                team,
                caster,
                threshold + reflected,
                crate::DamageSchool::Crystal,
                &mut events,
            );
            for (before, &victim) in before.iter().zip(&victims) {
                let loss = *before - world.entities.hp(victim);
                assert!(
                    (loss - reflected / victim_count as f32).abs() < 0.001,
                    "victims={} loss={} expected={} hp_before={} hp_after={}",
                    victim_count,
                    loss,
                    reflected / victim_count as f32,
                    before,
                    world.entities.hp(victim)
                );
            }
        }
    }

    #[test]
    fn adagio_hot_burn_bonus_and_fortress_wolf_six_stack_bleed_burst() {
        let (mut w_ad, _, ally, enemy) = matchup("Adagio");
        w_ad.entities.set_hp(ally, 1000.0);
        w_ad.entities.set_max_hp(ally, 4000.0);
        w_ad.entities
            .set_position(enemy, Position { x: 24.5, y: 0.0 });
        let ally_id = w_ad.entities[ally].id;
        release(&mut w_ad, AbilitySlot::A, CastTarget::Entity(ally_id));
        let hp_after_burst = w_ad.entities.hp(ally);
        assert!(has_buff(&w_ad, enemy, SimBuffKind::AdagioArcaneFire));
        step_ticks(&mut w_ad, 25);
        assert!(w_ad.entities.hp(ally) > hp_after_burst);

        release(&mut w_ad, AbilitySlot::B, CastTarget::SelfCast);
        assert!(has_buff(&w_ad, 0, SimBuffKind::AdagioAgentOfWrath));
        let hp_burn_before = w_ad.entities.hp(enemy);
        let mut ev = Vec::new();
        w_ad.kit_on_basic_attack(0, enemy, 50.0, false, &mut ev);
        let burn_hit = hp_burn_before - w_ad.entities.hp(enemy);
        // Clear Arcane Fire and compare against non-burning hit.
        w_ad.entities
            .hero_kit_mut(enemy)
            .unwrap()
            .marks
            .remove(&marks::ARCANE_FIRE);
        let hp_plain_before = w_ad.entities.hp(enemy);
        w_ad.kit_on_basic_attack(0, enemy, 50.0, false, &mut ev);
        let plain_hit = hp_plain_before - w_ad.entities.hp(enemy);
        assert!(burn_hit > plain_hit, "burn={burn_hit}, plain={plain_hit}");

        // Fortress C wolves apply FortressBleeding (557) and trigger 6-stack burst + Mortal Wound.
        let (mut w_ft, _, _, e_ft) = matchup("Fortress");
        w_ft.entities
            .set_position(e_ft, Position { x: 25.0, y: 0.0 });
        release(&mut w_ft, AbilitySlot::C, CastTarget::SelfCast);
        step_ticks(&mut w_ft, 25);
        assert!(
            has_buff(&w_ft, e_ft, SimBuffKind::FortressBleeding)
                || w_ft
                    .entities
                    .hero_kit(e_ft)
                    .is_some_and(|k| k.mortal_wound_until > w_ft.tick)
        );
    }

    #[test]
    fn grace_ult_shields_during_channel_and_yates_hook_and_ally_ult_stun_knockback() {
        let (mut w_gr, grace, ally, _) = matchup("Grace");
        let ally_id = w_gr.entities[ally].id;
        w_gr.command(
            grace,
            Command::Cast {
                slot: AbilitySlot::C,
                target: CastTarget::Entity(ally_id),
            },
        )
        .unwrap();
        w_gr.step();
        assert!(has_buff(&w_gr, 0, SimBuffKind::GraceChannelingUlt));
        assert!(has_buff(&w_gr, ally, SimBuffKind::GraceHolyShield));

        let (mut w_yt, yates, y_ally, y_enemy) = matchup("Yates");
        let y_ally_id = w_yt.entities[y_ally].id;
        w_yt.entities
            .set_position(y_enemy, Position { x: 30.0, y: 0.0 });
        let launch_a = release(
            &mut w_yt,
            AbilitySlot::A,
            CastTarget::Point(Position { x: 32.0, y: 0.0 }),
        );
        assert!(launch_a.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                def_override: Some(ProjectileDefinition::YatesWolfHands),
                ..
            }) if *source == yates
        )));
        let hook_events = step_ticks(&mut w_yt, 12);
        assert!(hook_events.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ProjectileSpawned {
                source,
                def_override: Some(ProjectileDefinition::YatesWolfHandsReturn),
                ..
            }) if *source == yates
        )));
        assert!(w_yt.entities.position(y_enemy).x < 28.0);

        // Yates C targeting ally hero -> barrier + bounce + landing stun & knockback.
        w_yt.entities
            .set_position(y_ally, Position { x: 35.0, y: 0.0 });
        w_yt.entities
            .set_position(y_enemy, Position { x: 37.0, y: 0.0 });
        let enemy_x_before = w_yt.entities.position(y_enemy).x;
        let ult = release(&mut w_yt, AbilitySlot::C, CastTarget::Entity(y_ally_id));
        assert!(ult.iter().any(|e| matches!(
            e,
            Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: ForcedMoveKind::Bounce,
                ..
            }) if *actor == yates
        )));
        assert!(has_buff(&w_yt, y_ally, SimBuffKind::YatesLandingBarrier));
        assert!(w_yt.entities.status(y_enemy).stun.active(w_yt.tick));
        assert!(w_yt.entities.position(y_enemy).x > enemy_x_before + 1.0);
    }
}

#[test]
fn lance_impale_resolves_at_landing_and_recovers_for_two_or_fourteen_ticks() {
    use crate::heroes::engine::KitEffect;
    use crate::{CombatFeedback, FeedbackEffect, ForcedMoveKind};
    for miss in [true, false] {
        let (mut world, id, _, enemy) =
            prepare_hero_matchup(kit_spec_by_hero_id("Lance").unwrap(), 511);
        let j = world.index(enemy).unwrap();
        let origin = world.entities.position(0);
        let aim = world.entities.position(j);
        let hp = world.entities.hp(j);
        let mut events = vec![];
        world
            .kit_execute_release(0, AbilitySlot::A, 1, CastTarget::Point(aim), &mut events)
            .unwrap();
        assert_eq!(world.entities.position(0), origin);
        assert!(events.iter().any(|e| matches!(e,
            Event::Combat(CombatEvent::ForcedMove { actor, kind: ForcedMoveKind::Dash, speed, duration_seconds, destination, .. })
                if *actor == id && *duration_seconds == 0.7 && (*speed - 6.428572).abs() < 0.00001 && destination.x == 28.5
        )));
        for tick in 1..=14 {
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Event::Combat(CombatEvent::Feedback { .. })))
            );
            assert_eq!(world.entities.hp(j), hp);
            assert_eq!(world.command(id, Command::MoveTo(aim)), Err("recovering"));
            world.tick = tick;
            if tick == 10 && miss {
                world.entities.set_position(j, Position { x: 32., y: 0. });
            }
            world.advance_spell_family::<KitEffect>(&mut events);
            let x = origin.x + 4.5 * tick as f32 / 14.;
            assert!((world.entities.position(0).x - x).abs() < 0.0001);
        }
        let misses = events
            .iter()
            .filter(|event| {
                matches!(event,
            Event::Combat(CombatEvent::Feedback { actor, feedback: CombatFeedback::Timed {
                effect: FeedbackEffect::LanceRecovery, show_text: true, ..
            }}) if *actor == id)
            })
            .count();
        assert_eq!(misses, usize::from(miss));
        assert_eq!(world.entities.status(0).stun.until(), 0);
        assert_eq!(world.entities.hp(j) < hp, !miss);
        assert_eq!(
            world.entities.status(j).root.source(),
            (!miss).then_some(id)
        );
        let end = if miss { 28 } else { 16 };
        world.tick = end - 1;
        assert_eq!(world.command(id, Command::Attack(enemy)), Err("recovering"));
        world.tick = end;
        world.command(id, Command::MoveTo(aim)).unwrap();
    }
}

#[test]
fn lance_roll_moves_for_twelve_ticks_then_empowers_and_waits_to_regenerate() {
    use crate::SimBuffKind;
    use crate::heroes::engine::KitEffect;
    let (mut w, id, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Lance").unwrap(), 514);
    let k = w.entities.hero_kit_or_insert(0);
    k.resource = 75.;
    k.resource_initialized = true;
    let aim = Position { x: 25., y: 0. };
    let mut events = vec![];
    w.kit_execute_release(0, AbilitySlot::C, 1, CastTarget::Point(aim), &mut events)
        .unwrap();
    assert_eq!(w.entities.position(0).x, 24.);
    assert!(events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::ForcedMove {
        actor, speed, duration_seconds, destination, ..
    }) if *actor == id && *duration_seconds == 0.6 && (*speed - 8.333333).abs() < 0.00001 && destination.x == 29.)));
    for t in 1..=40 {
        w.tick = t;
        w.tick_hero_kits(&mut events);
        w.advance_spell_family::<KitEffect>(&mut events);
        let buffs = w.active_actor_buffs(id);
        assert_eq!(
            buffs
                .iter()
                .any(|b| b.kind == SimBuffKind::LanceStaminaPause),
            t < 38
        );
        assert_eq!(
            buffs.iter().any(|b| b.kind == SimBuffKind::EmpowerAttacks),
            t >= 12
        );
        assert_eq!(
            w.kit_resource(id),
            match t {
                0..38 => 75.,
                38..40 => 77.5,
                _ => 80.,
            }
        );
        let x = 24. + 5. * t.min(12) as f32 / 12.;
        assert!((w.entities.position(0).x - x).abs() < 0.0001);
        if t == 12 {
            assert_eq!(w.entities.hero_kit(0).unwrap().empowered_until, 52);
            w.command(id, Command::MoveTo(aim)).unwrap();
        }
    }
}

#[test]
fn lance_guard_resumes_half_rate_until_a_valid_movement_order() {
    use crate::SimBuffKind;
    let (mut w, id, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Lance").unwrap(), 515);
    let k = w.entities.hero_kit_or_insert(0);
    k.resource = 40.;
    k.resource_initialized = true;
    k.timers[super::LANCE_STAMINA_PAUSE] = 42;
    let aim = Position { x: 25., y: 0. };
    let mut events = vec![];
    w.kit_execute_release(0, AbilitySlot::B, 1, CastTarget::Point(aim), &mut events)
        .unwrap();
    w.tick = 2;
    w.tick_hero_kits(&mut events);
    assert_eq!(w.kit_resource(id), 41.25);
    assert!(w.command(id, Command::Attack(id)).is_err());
    assert!(
        w.active_actor_buffs(id)
            .iter()
            .any(|b| b.kind == SimBuffKind::LanceGuard)
    );
    w.command(id, Command::MoveTo(aim)).unwrap();
    assert!(
        !w.active_actor_buffs(id)
            .iter()
            .any(|b| b.kind == SimBuffKind::LanceGuard)
    );
    w.tick = 4;
    w.tick_hero_kits(&mut events);
    assert_eq!(w.kit_resource(id), 43.75);
}

#[test]
fn caine_only_displays_reload_on_repeated_empty_attacks_inside_the_window() {
    use crate::{CombatFeedback, FeedbackEffect};
    let (mut world, id, _, target) =
        prepare_hero_matchup(kit_spec_by_hero_id("Caine").unwrap(), 512);
    let mut events = vec![];
    for _ in 0..6 {
        assert!(super::caine_fire_basic(
            &mut HeroKitContext::new(&mut world, &mut events, 0),
            target
        ));
    }
    assert_eq!(world.kit_ammo(id, AbilitySlot::A), 0);
    let mut progression = world.entities.progression(0);
    progression.ability_ranks = [1; 3];
    world.entities.set_progression(0, progression);
    let aim = CastTarget::Point(Position { x: 26., y: 0. });
    for slot in [AbilitySlot::A, AbilitySlot::C] {
        assert_eq!(
            world.kit_castable(0, slot, aim).err(),
            Some("no ammunition")
        );
    }
    assert!(world.kit_castable(0, AbilitySlot::B, aim).is_ok());

    for (tick, show) in [(1, false), (24, true), (64, false)] {
        events.clear();
        world.tick = tick;
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        // Keep the clip empty for this attempt, independent of auto-refill.
        ctx.kit_or_insert()
            .caine
            .as_mut()
            .unwrap()
            .control
            .as_mut()
            .unwrap()
            .until = tick + 1;
        assert!(!super::caine_fire_basic(&mut ctx, target));
        assert!(
            matches!(events.as_slice(), [Event::Combat(CombatEvent::CaineDryFire {source, target: aimed}), Event::Combat(CombatEvent::Feedback {
            actor, feedback: CombatFeedback::Timed {
                effect: FeedbackEffect::CaineDryFire, show_text, ..
            }
        })] if *source == id && *aimed == target && *actor == id && *show_text == show)
        );
    }
    world.tick += 1;
    events.clear();
    assert!(super::caine_fire_basic(
        &mut HeroKitContext::new(&mut world, &mut events, 0),
        target
    ));
    assert!(matches!(
        events.as_slice(),
        [
            Event::Combat(CombatEvent::CaineAmmo {
                change: crate::CaineAmmo::Load { .. },
                ..
            }),
            Event::Combat(CombatEvent::CaineAmmo {
                change: crate::CaineAmmo::Fire { remaining: 5, .. },
                ..
            }),
        ]
    ));
}

#[test]
fn blocked_feedback_is_per_attempt_and_does_not_imply_stun() {
    use crate::CombatFeedback;
    let (mut world, _, ally, enemy) =
        prepare_hero_matchup(kit_spec_by_hero_id("Lance").unwrap(), 513);
    let j = world.index(enemy).unwrap();
    let a = world.index(ally).unwrap();
    for target in [j, a] {
        world.entities.status_mut(target).spell_shield_up = true;
    }
    let mut events = vec![];
    {
        let mut ctx = HeroKitContext::new(&mut world, &mut events, 0);
        assert!(ctx.target_blocks_debuffs(j));
        ctx.apply_stun_ticks(a, 10);
        ctx.apply_stun_ticks(j, 0);
        ctx.apply_slow_ticks(j, 0., 10);
        ctx.apply_stun_ticks(j, 10);
        ctx.apply_slow_ticks(j, 0.5, 10);
        ctx.apply_root_ticks(j, 10);
        ctx.apply_silence_ticks(j, 10);
        ctx.apply_taunt(j, 1.);
        ctx.apply_fear(j, 1.);
        ctx.apply_sleep_ticks(j, 10, false);
    }
    assert_eq!(
        events,
        vec![
            Event::Combat(CombatEvent::Feedback {
                actor: enemy,
                feedback: CombatFeedback::DebuffBlocked
            });
            7
        ]
    );
    assert_eq!(world.entities.status(j).stun.until(), 0);
    assert_eq!(world.entities.status(j).root.until(), 0);
    assert_eq!(world.entities.status(j).silence.until(), 0);
    world.entities.status_mut(j).spell_shield_up = false;
    events.clear();
    HeroKitContext::new(&mut world, &mut events, 0).apply_root_ticks(j, 10);
    assert_eq!(world.entities.status(j).root.until(), 10);
    assert!(events.is_empty());
}

#[test]
fn dash_interrupted_by_a_new_bulwark_stops_once_and_never_lands() {
    use crate::heroes::engine::KitEffect;
    for (hero, slot) in [
        ("Lance", AbilitySlot::A),
        ("Lance", AbilitySlot::C),
        ("Petal", AbilitySlot::B),
    ] {
        let (mut world, id, _, enemy) =
            prepare_hero_matchup(kit_spec_by_hero_id(hero).unwrap(), 516);
        let other = world.index(enemy).unwrap();
        world.entities[other].type_id = kit_spec_by_hero_id("Lyra").unwrap().type_id;
        let mut events = vec![];
        let aim = CastTarget::Point(world.entities.position(other));
        world
            .kit_execute_release(0, slot, 1, aim, &mut events)
            .unwrap();
        for tick in 1..=3 {
            world.tick = tick;
            world.advance_spell_family::<KitEffect>(&mut events);
        }
        let stopped = world.entities.position(0);
        assert!(stopped.x > 24.);
        world
            .kit_execute_release(other, AbilitySlot::B, 1, CastTarget::SelfCast, &mut events)
            .unwrap();
        events.clear();
        for tick in 4..=16 {
            world.tick = tick;
            world.advance_spell_family::<KitEffect>(&mut events);
            assert_eq!(world.entities.position(0), stopped);
        }
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e,
                    Event::Combat(CombatEvent::ForcedMoveInterrupted {
                        actor, position, reason: crate::ForcedMoveInterruption::BrightBulwark,
                    }) if *actor == id && *position == stopped
                ))
                .count(),
            1
        );
        assert!(!events.iter().any(|e| matches!(e,
            Event::Combat(CombatEvent::Damage{source,..}) if *source==id
        )));
        assert!(world.entities.hero_kit(0).unwrap().forced_move_lock_until <= 4);
    }
}

// ff8a37e1 #9297..9299 (Idris) and #23959..23961 (Alpha). None of the other 25
// knockbacks in that match hit a dashing hero, and none carries the marker.
#[test]
fn knockback_reports_the_dash_it_breaks_and_nothing_else() {
    use crate::heroes::engine::KitEffect;
    use crate::{ForcedMoveInterruption, ForcedMoveKind};
    let interrupted =
        |e: &Event| matches!(e, Event::Combat(CombatEvent::ForcedMoveInterrupted { .. }));
    for (hero, slot) in [("Idris", AbilitySlot::A), ("Alpha", AbilitySlot::B)] {
        // Knocked back in flight, after landing, and without any dash.
        for (dashes, waited, broken) in [(true, 1, true), (true, 60, false), (false, 1, false)] {
            let (mut world, id, _, enemy) =
                prepare_hero_matchup(kit_spec_by_hero_id(hero).unwrap(), 516);
            let lance = world.index(enemy).unwrap();
            world.entities[lance].type_id = kit_spec_by_hero_id("Lance").unwrap().type_id;
            // The weapon path would turn Shroudstep into a blink.
            world.entities[0].item_stats.bonus_weapon = 0.;
            let mut events = vec![];
            if dashes {
                let far = Position { x: 29.5, y: 0. };
                world.entities.set_position(lance, far);
                let aim = match slot {
                    AbilitySlot::B => CastTarget::Entity(enemy),
                    _ => CastTarget::Point(far),
                };
                world
                    .kit_execute_release(0, slot, 1, aim, &mut events)
                    .unwrap();
                assert!(events.iter().any(|e| matches!(e,
                    Event::Combat(CombatEvent::ForcedMove { actor, kind: ForcedMoveKind::Dash, .. })
                        if *actor == id
                )), "{hero}: {events:?}");
            }
            for tick in 1..=waited {
                world.tick = tick;
                world.advance_spell_family::<KitEffect>(&mut events);
            }
            assert!(!events.iter().any(interrupted));
            events.clear();
            let origin = world.entities.position(0);
            let from = Position {
                x: origin.x + 1.,
                ..origin
            };
            HeroKitContext::new(&mut world, &mut events, lance).knockback_with_speed(
                0,
                from,
                3.,
                0.,
                Some(20.),
            );
            let push = events
                .iter()
                .position(|e| {
                    matches!(e,
                        Event::Combat(CombatEvent::ForcedMove {
                            actor, kind: ForcedMoveKind::Knockback, ..
                        }) if *actor == id
                    )
                })
                .expect("knockback");
            assert_eq!(
                matches!(events.get(push + 1),
                    Some(Event::Combat(CombatEvent::ForcedMoveInterrupted {
                        actor, position, reason: ForcedMoveInterruption::Knockback,
                    })) if *actor == id && *position == origin
                ),
                broken,
                "{hero} dashes={dashes} after {waited}"
            );
            // The broken dash neither reports again nor drags the hero back.
            let pushed = world.entities.position(0);
            for tick in waited + 1..=waited + 20 {
                world.tick = tick;
                world.advance_spell_family::<KitEffect>(&mut events);
                assert_eq!(world.entities.position(0), pushed, "{hero}");
            }
            assert_eq!(
                events.iter().filter(|e| interrupted(e)).count(),
                usize::from(broken)
            );
        }
    }
}

#[test]
fn short_core_charge_can_be_knocked_back_after_the_first_step() {
    use crate::heroes::engine::{FixedDashKind, KitEffect, flight::Travel};
    let data = GameData::builtin();
    let mut world = World::from_data(517, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Alpha", data).unwrap();
    world.use_aral_lane().unwrap();
    world.enable_builtin_hero_kits();
    let target = 1;
    let [id, enemy] = [0, target].map(|i| world.entities[i].id);
    let start = Position::default();
    let from = Position { x: 1.8, y: 0. };
    world.entities.set_position(0, start);
    world.entities.set_position(target, from);
    let mut events = vec![];
    // Core Charge stops 1.6 m short of the target, with a two-tick floor.
    Travel::dash(start, Position { x: 0.2, y: 0. }, 16., 2).launch(
        &mut HeroKitContext::new(&mut world, &mut events, 0),
        FixedDashKind::CoreCharge {
            rank: 1,
            target: enemy,
        },
    );
    assert!(events.iter().any(|event| matches!(event,
        Event::Combat(CombatEvent::ForcedMove { actor, duration_seconds, .. })
        if *actor == id && *duration_seconds > 0. && *duration_seconds < 1. / crate::TICK_HZ as f32)));
    world.tick += 1;
    world.advance_spell_family::<KitEffect>(&mut events);
    HeroKitContext::new(&mut world, &mut events, target).knockback_with_speed(
        0,
        from,
        3.,
        0.,
        Some(20.),
    );
    assert!(events.iter().any(|event| matches!(event,
        Event::Combat(CombatEvent::ForcedMoveInterrupted { actor, reason: crate::ForcedMoveInterruption::Knockback, .. }) if *actor == id)));
    let pushed = world.entities.position(0);
    world.tick += 1;
    world.advance_spell_family::<KitEffect>(&mut events);
    assert_eq!(world.entities.position(0), pushed);
}

#[test]
fn knockback_ends_amael_sweep_after_its_first_contact() {
    let data = GameData::builtin();
    for interrupt in [false, true] {
        let mut w = World::from_data(77, 3, data).unwrap();
        w.assign_teams(&[0, 1, 1]).unwrap();
        w.enable_builtin_hero_kits();
        w.select_hero(0, "Amael", data).unwrap();
        for (i, x) in [24., 25., 31.].into_iter().enumerate() {
            w.entities[i].bot = false;
            w.entities.set_position(i, Position { x, y: 0. });
        }
        w.entities.set_ability_ranks(0, [0, 1, 0]);
        let [source, near, far] = [0, 1, 2].map(|i| w.entities[i].id);
        w.command(
            source,
            Command::Cast {
                slot: AbilitySlot::B,
                target: CastTarget::Point(Position { x: 31., y: 0. }),
            },
        )
        .unwrap();
        let hits = |events: &[Event], id| {
            events.iter().filter(|event| matches!(event,
            Event::Combat(CombatEvent::Damage { source: a, target: b, .. }) if *a == source && *b == id)).count()
        };
        let mut events = Vec::new();
        for _ in 0..20 {
            events.extend(w.step());
            if hits(&events, near) > 0 {
                break;
            }
        }
        assert_eq!(hits(&events, near), 1);
        assert_eq!(hits(&events, far), 0);
        if interrupt {
            let origin = w.entities.position(0);
            HeroKitContext::new(&mut w, &mut events, 1).knockback_with_speed(
                0,
                Position {
                    x: origin.x,
                    y: -1.,
                },
                4.,
                0.,
                Some(20.),
            );
            assert!(events.iter().any(|event| matches!(event,
                Event::Combat(CombatEvent::ForcedMoveInterrupted { actor, .. }) if *actor == source)));
        }
        events.extend(step_ticks(&mut w, 10));
        assert_eq!(hits(&events, near), 1);
        assert_eq!(hits(&events, far), usize::from(!interrupt));
    }
}

#[test]
fn caine_triple_tap_spends_at_launch_and_reduces_once_more_only_on_hit() {
    use crate::heroes::engine::KitEffect;
    use crate::{CaineAmmo, CaineImpact, ProjectileDefinition};
    for hit in [true, false] {
        let (mut world, actor, _, enemy) =
            prepare_hero_matchup(kit_spec_by_hero_id("Caine").unwrap(), 517);
        let aim = CastTarget::Point(Position {
            x: if hit { 28. } else { 20. },
            y: 0.,
        });
        let mut events = vec![];
        world.entities.cooldown_mut(0)[AbilitySlot::B.idx()] = 200;
        world
            .kit_execute_release(0, AbilitySlot::A, 1, aim, &mut events)
            .unwrap();
        let first = world.caine_magazine(actor).unwrap().instance;
        let mut flights = Vec::new();
        let mut rounds = Vec::new();
        let mut impacts = Vec::new();
        for tick in 0..=13 {
            if tick != 0 {
                world.tick = tick;
                world.advance_spell_family::<KitEffect>(&mut events);
            }
            for event in events.drain(..) {
                match event {
                    Event::Combat(CombatEvent::CaineAmmo {
                        change:
                            CaineAmmo::Fire {
                                instance,
                                remaining,
                                ..
                            },
                        ..
                    }) => {
                        assert_eq!(instance, first);
                        rounds.push((tick, remaining));
                    }
                    Event::Combat(CombatEvent::ProjectileSpawned {
                        def_override: Some(ProjectileDefinition::CaineTripleTap),
                        ..
                    }) => flights.push(tick),
                    Event::Combat(CombatEvent::CaineImpact {
                        source,
                        target,
                        effect,
                    }) => {
                        assert_eq!((source, target), (actor, enemy));
                        impacts.push((tick, effect));
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(flights, [0, 2, 4]);
        assert_eq!(rounds, [(0, 5), (2, 4), (4, 3)]);
        assert_eq!(
            world.entities.cooldown(0)[AbilitySlot::B.idx()],
            if hit { 140 } else { 200 }
        );
        assert_eq!(impacts.len(), if hit { 6 } else { 0 });
        for (pair, launch) in impacts.as_chunks::<2>().0.iter().zip(flights) {
            assert!(pair[0].0 > launch);
            assert_eq!(pair[0].0, pair[1].0);
            assert!(matches!(pair[0].1, CaineImpact::Slow { ticks: 40, .. }));
            assert_eq!(pair[1].1, CaineImpact::OnceMoreReduction { seconds: 1. });
        }
        world.tick = 44;
        world.tick_hero_kits(&mut events);
        let clip = world.caine_magazine(actor).unwrap();
        assert_eq!(clip.remaining, 6);
        assert_eq!(clip.instance, first);
        assert!(clip.control.is_none());
    }
}

#[test]
fn caine_triple_tap_deals_full_weapon_damage_to_the_first_unprotected_turret() {
    use crate::heroes::engine::KitEffect;
    use crate::{ARAL_FIRST_STATIC_ACTOR, ARAL_SIDE_SLOTS, CaineImpact, ImpactEffect};

    // Per-side ARAL slots: the outer turret guards the next one inward.
    const OUTER_TURRET: u32 = 7;
    const GUARDED_TURRET: u32 = 6;
    // 8033dd36 #11185 and #14849: 162.5 on a bare minion, 123.11 on turret
    // 2015 with 32 armor.
    const TURRET_ARMOR: f32 = 32.;

    // Damage and slow count of one volley along x, by victim.
    let volley = |aimed_at: u32, armor: f32, offset: f32, behind_x: f32| {
        let data = GameData::builtin();
        let mut world = World::from_data(915, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.select_hero(0, "Caine", data).unwrap();
        world.enable_builtin_hero_kits();
        let caine = world.entities[0].id;
        world.start_aral_caine(caine).unwrap();
        // Past the two-second opening reload.
        world.tick = 60;
        world.entities[0].item_stats.bonus_weapon = 100.;
        let target = world.index(aimed_at).unwrap();
        world.entities[target].stats.armor = armor;
        // Empty space, one structure or hero in front of Caine and another
        // enemy hero in line behind it.
        let behind = (1..6)
            .rev()
            .find(|&i| world.entities[i].team != 0 && world.entities[i].id != aimed_at)
            .unwrap();
        world.entities[behind].stats.armor = 0.;
        for (index, x, y) in [
            (0, 0., 30.),
            (target, 3., 30. + offset),
            (behind, behind_x, 30.),
        ] {
            world.entities.set_position(index, Position { x, y });
        }
        let behind = world.entities[behind].id;
        let mut events = vec![];
        world
            .kit_execute_release(
                0,
                AbilitySlot::A,
                1,
                CastTarget::Point(Position { x: 8., y: 30. }),
                &mut events,
            )
            .unwrap();
        for _ in 0..20 {
            world.tick += 1;
            world.advance_spell_family::<KitEffect>(&mut events);
        }
        let hits: Vec<_> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    amount,
                    effect,
                    ..
                }) if source == caine => {
                    assert_eq!(effect, ImpactEffect::CaineBullet);
                    Some((target, amount))
                }
                _ => None,
            })
            .collect();
        let slows: Vec<_> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::CaineImpact {
                    source,
                    target,
                    effect: CaineImpact::Slow { ticks: 40, .. },
                }) if source == caine => Some(target),
                _ => None,
            })
            .collect();
        (hits, slows, behind)
    };

    let first_enemy = ARAL_FIRST_STATIC_ACTOR + u32::from(ARAL_SIDE_SLOTS);
    let enemy_hero = {
        let world = World::new(915, 6);
        world.entities.iter().find(|e| e.team == 1).unwrap().id
    };
    let (bare, slows, _) = volley(enemy_hero, 0., 0., 6.);
    assert_eq!(slows, [enemy_hero; 3]);
    let raw = bare[0].1;
    assert_eq!(bare, [(enemy_hero, raw); 3]);

    let turret = first_enemy + OUTER_TURRET;
    // At 1 m off center the shot misses the generic 0.85 m contact radius.
    // At 1.9 m both contacts fall in the second sweep (x = 1.25..2.5).
    // The hero's center is closer to the sweep start, but the turret edge is first.
    for (offset, behind_x) in [(0., 6.), (1., 6.), (1.9, 3.1)] {
        let (hits, slows, behind) = volley(turret, TURRET_ARMOR, offset, behind_x);
        assert!(
            !hits.iter().any(|&(target, _)| target == behind),
            "{offset}: {hits:?}"
        );
        assert_eq!(slows, [turret; 3]);
        assert_eq!(hits.len(), 3, "{hits:?}");
        for (target, amount) in hits {
            assert_eq!(target, turret);
            assert!((amount - raw / 1.32).abs() < 0.01, "{amount}");
        }
    }

    // A guarded turret neither takes nor blocks the bullets.
    let (hits, slows, behind) = volley(first_enemy + GUARDED_TURRET, TURRET_ARMOR, 0., 6.);
    assert_eq!(hits, [(behind, raw); 3]);
    assert_eq!(slows, [behind; 3]);
}

#[test]
fn caine_short_volleys_finish_on_their_last_bullet_and_an_emptied_clip_does_not() {
    use crate::CaineAmmo;
    use crate::heroes::engine::KitEffect;
    // Rounds left at the cast, a competing shot at tick 1, the finish tick.
    for (rounds, steal, expected) in [
        (1, false, Some(0)),
        (2, false, Some(2)),
        (6, false, Some(4)),
        (2, true, None),
    ] {
        let (mut world, actor, _, _) =
            prepare_hero_matchup(kit_spec_by_hero_id("Caine").unwrap(), 520);
        let mut events = vec![];
        let shoot = |world: &mut World, events: &mut Vec<Event>| {
            assert!(super::caine::fire(&mut HeroKitContext::new(
                world, events, 0
            )));
        };
        for _ in rounds..6 {
            shoot(&mut world, &mut events);
        }
        events.clear();
        let aim = CastTarget::Point(Position { x: 20., y: 0. });
        world
            .kit_execute_release(0, AbilitySlot::A, 1, aim, &mut events)
            .unwrap();
        let mut finished = Vec::new();
        for tick in 0..=10 {
            if tick != 0 {
                world.tick = tick;
                if steal && tick == 1 {
                    shoot(&mut world, &mut events);
                }
                world.advance_spell_family::<KitEffect>(&mut events);
            }
            for event in events.drain(..) {
                if let Event::Combat(CombatEvent::CaineAmmo {
                    actor: source,
                    change:
                        CaineAmmo::TripleTapFinished {
                            cancel_fast_cast, ..
                        },
                }) = event
                {
                    assert_eq!((source, cancel_fast_cast), (actor, None));
                    finished.push(tick);
                }
            }
        }
        assert_eq!(finished, Vec::from_iter(expected), "{rounds} rounds");
    }
}

#[test]
fn caine_aral_spawns_and_equips_with_a_two_second_reload_and_marks_low_enemies() {
    use crate::{CAINE_RELOAD_TICKS, CaineAmmo};
    let data = GameData::builtin();
    let mut w = World::from_data(518, 6, data).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.select_hero(0, "Caine", data).unwrap();
    w.use_aral_lane().unwrap();
    w.enable_builtin_hero_kits();
    let mut prog = w.entities.progression(0);
    prog.level = 6;
    prog.ability_ranks = [1, 1, 0];
    w.entities.set_progression(0, prog);
    let aim = CastTarget::Point(Position { x: 0., y: 0. });
    let mut events = vec![];
    for rounds in [6, 12] {
        let old = w.caine_magazine(1);
        if rounds == 12 {
            w.set_named_talent(
                1,
                Some(("Talent_Caine_TalentC", NonZeroU8::new(5).unwrap())),
                data,
            )
            .unwrap();
        }
        events.clear();
        w.tick += 1;
        w.tick_hero_kits(&mut events);
        assert!(
            events
                .iter()
                .any(|e| matches!(e,Event::Combat(CombatEvent::CaineAmmo{
            actor:1, change: CaineAmmo::BeginReload{opening,replaced,..}
        }) if *opening == old.is_none() && *replaced==old.map(|s|s.instance)))
        );
        assert_eq!(w.kit_ammo(1, AbilitySlot::A), 0);
        assert_eq!(
            w.kit_castable(0, AbilitySlot::A, aim).err(),
            Some("no ammunition")
        );
        assert!(w.kit_castable(0, AbilitySlot::B, aim).is_ok());
        w.tick += CAINE_RELOAD_TICKS - 1;
        w.tick_hero_kits(&mut events);
        assert_eq!(w.kit_ammo(1, AbilitySlot::A), 0);
        w.tick += 1;
        w.tick_hero_kits(&mut events);
        assert_eq!(w.kit_ammo(1, AbilitySlot::A), rounds);
        assert!(w.caine_markers(1).is_empty());
    }
    prog.ability_ranks[2] = 1;
    w.entities.set_progression(0, prog);
    w.entities.set_max_hp(3, 1000.);
    w.entities.set_hp(3, 149.);
    w.tick_hero_kits(&mut events);
    let markers = w.caine_markers(1);
    assert_eq!(
        markers.iter().map(|m| m.target).collect::<Vec<_>>(),
        [6, 4, 2]
    );
    let first = markers[1];
    assert!(first.indicator.is_some());
    for hp in [130., 0.] {
        w.entities.set_hp(3, hp);
        w.tick_hero_kits(&mut events);
        assert_eq!(w.caine_markers(1)[1], first);
    }
    w.entities.set_hp(3, 300.);
    w.tick_hero_kits(&mut events);
    assert_eq!(w.caine_markers(1)[1].indicator, None);
    w.entities.set_hp(3, 130.);
    w.tick_hero_kits(&mut events);
    let next = w.caine_markers(1)[1];
    assert_eq!(next.instance, first.instance);
    assert!(next.indicator.is_some() && next.indicator != first.indicator);
}

#[test]
fn caine_once_more_moves_six_ticks_and_reloads_at_release() {
    use crate::heroes::engine::KitEffect;
    let (mut w, hero, _, _) = prepare_hero_matchup(kit_spec_by_hero_id("Caine").unwrap(), 519);
    let mut events = vec![];
    let origin = w.entities.position(0);
    let target = CastTarget::Point(Position {
        x: origin.x - 0.5,
        y: origin.y,
    });
    for _ in 0..3 {
        assert!(super::caine::fire(&mut HeroKitContext::new(
            &mut w,
            &mut events,
            0
        )));
    }
    w.kit_execute_release(0, AbilitySlot::B, 1, target, &mut events)
        .unwrap();
    assert_eq!(w.kit_ammo(hero, AbilitySlot::A), 5);
    assert_eq!(w.entities.position(0), origin);
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Combat(CombatEvent::ForcedMove {
        actor, kind:crate::ForcedMoveKind::Dash, speed, duration_seconds, ..
    }) if *actor == hero && (*speed-13.).abs() < 0.001 && *duration_seconds==0.3))
    );
    for tick in 1..=6 {
        w.tick = tick;
        w.advance_spell_family::<KitEffect>(&mut events);
        let pos = w.entities.position(0);
        assert!(
            (pos.x - (origin.x - 0.65 * tick as f32)).abs() < 0.001,
            "{tick} {pos:?}"
        );
        assert_eq!(pos.y, origin.y);
    }
}

mod shimmer_strike {
    use super::*;
    use crate::{DamageSchool, HeroAbilityEvent as Action, ImpactEffect};

    fn game() -> (World, u32, u32, u32) {
        let (mut w, h, a, e) =
            prepare_hero_matchup(kit_spec_by_hero_id("Idris").unwrap(), 0x1d21_5000);
        w.command(h, Command::Learn(AbilitySlot::C)).unwrap();
        (w, h, a, e)
    }
    fn cast(w: &mut World, target: CastTarget) -> Vec<Event> {
        let mut events = Vec::new();
        w.kit_execute_release(0, AbilitySlot::C, 1, target, &mut events)
            .unwrap();
        events
    }
    fn hits(events: &[Event], effect: ImpactEffect) -> Vec<(u32, f32)> {
        events
            .iter()
            .filter_map(|ev| match *ev {
                Event::Combat(CombatEvent::Damage {
                    effect: fx,
                    target,
                    amount,
                    ..
                }) if fx == effect => Some((target, amount)),
                _ => None,
            })
            .collect()
    }
    const BLINK: usize = (crate::TICK_HZ / 5) as usize;
    #[test]
    fn hostile_latch_follows_the_host_and_hits_on_detach_then_sweeps_before_the_dash() {
        let (mut w, h, _, e) = game();
        let j = w.index(e).unwrap();
        let origin = w.entities.position(0);
        let events = cast(&mut w, CastTarget::Entity(e));
        assert!(events.iter().any(|ev|matches!(ev,Event::HeroAbility(Action::IdrisBlink{host,hostile:true,..})if *host==e)));
        step_ticks(&mut w, BLINK - 1);
        assert_eq!(w.entities.position(0), origin);
        assert!(!w.is_untargetable(0));
        let at = w.step();
        assert_eq!(hits(&at, ImpactEffect::IdrisLatch), [(e, 1.)]);
        assert!(w.is_untargetable(0));
        assert_eq!(w.entities.position(0), w.entities.position(j));
        assert!(w.command(h, Command::Attack(e)).is_err());
        assert!(w.command(h, Command::MoveTo(origin)).is_err());
        let hp = w.entities.hp(0);
        w.hurt(
            e,
            w.entities[j].team,
            0,
            300.,
            DamageSchool::True,
            &mut Vec::new(),
        );
        assert_eq!(w.entities.hp(0), hp);
        let center = Position { x: 31., y: 0. };
        w.entities.set_position(j, center);
        let during = step_ticks(&mut w, BLINK * 2);
        assert_eq!(w.entities.position(0), center);
        let damage = hits(&during, ImpactEffect::IdrisPulse);
        assert_eq!(damage.len(), 1);
        assert!(damage[0].1 > 0.);
        assert_eq!(w.entities.cooldown(0)[2], 0);
        let exit = cast(&mut w, CastTarget::Point(Position { x: 31.5, y: 0. }));
        assert!(!w.is_untargetable(0));
        assert!(hits(&exit, ImpactEffect::IdrisPulse).is_empty());
        assert!(hits(&exit, ImpactEffect::IdrisSweep).is_empty());
        assert_eq!(w.entities.cooldown(0)[2], w.tick + 110 * crate::TICK_HZ);
        step_ticks(&mut w, BLINK - 1);
        assert_eq!(w.entities.position(0), center);
        let launch = w.step();
        assert!(
            hits(&launch, ImpactEffect::IdrisSweep)
                .iter()
                .any(|&(target, _)| target == e)
        );
        assert!(launch.iter().any(|ev| matches!(*ev,Event::Combat(CombatEvent::ForcedMove{actor,origin,destination,speed,..})
            if actor==h && origin==center && (destination.x-37.).abs()<0.001 && (speed-12.).abs()<0.001)));
        assert!(
            w.entities
                .hero_kit(0)
                .is_none_or(|k| k.shimmer_strike.is_none())
        );
    }
    #[test]
    fn allied_latch_only_heals_with_the_talent_and_times_out_toward_origin() {
        for talent in [false, true] {
            let (mut w, h, a, _) = game();
            let j = w.index(a).unwrap();
            w.entities[0].item_stats.crystal = 0.;
            w.entities[0].item_stats.bonus_weapon = 0.;
            if talent {
                w.entities.hero_kit_or_insert(0).talent = Some(ActiveTalentState {
                    id: "Talent_Idris_ShimmerHeal".into(),
                    level: NonZeroU8::new(5).unwrap(),
                });
            }
            let origin = w.entities.position(0);
            w.entities.set_hp(j, 3900.);
            let target = w.entities.position(j);
            cast(&mut w, CastTarget::Entity(a));
            let attach = step_ticks(&mut w, BLINK);
            let shown: Vec<_> = attach
                .iter()
                .filter_map(|ev| match *ev {
                    Event::HeroAbility(Action::IdrisHeal {
                        source,
                        target,
                        amount,
                    }) if source == h => Some((target, amount)),
                    _ => None,
                })
                .collect();
            assert!(hits(&attach, ImpactEffect::IdrisLatch).is_empty());
            if talent {
                assert_eq!(shown.len(), 2);
                assert_eq!((shown[0].0, shown[1].0), (a, h));
                assert!(shown.iter().all(|(_, amt)| (*amt - 2800.).abs() < 0.001));
                assert_eq!(w.entities.hp(j), 4000.);
                let restored: f32 = attach
                    .iter()
                    .filter_map(|ev| match *ev {
                        Event::Combat(CombatEvent::Heal {
                            kind: crate::HealKind::ShimmerStrike,
                            amount,
                            ..
                        }) => Some(amount),
                        _ => None,
                    })
                    .sum();
                assert!((restored - 100.).abs() < 1.);
            } else {
                assert!(shown.is_empty());
                assert!(w.entities.hp(j) < 4000.);
            }
            let until = w.entities.hero_kit(0).unwrap().recast_until[2];
            let steps = (until - w.tick) as usize;
            let wait = step_ticks(&mut w, steps - 1);
            assert!(w.is_untargetable(0));
            assert!(hits(&wait, ImpactEffect::IdrisPulse).is_empty());
            let timeout = w.step();
            assert!(
                timeout.iter().any(|e| matches!(
                    e,
                    Event::HeroAbility(Action::IdrisDetach { aim: None, .. })
                ))
            );
            assert!(!w.is_untargetable(0));
            let flight = step_ticks(&mut w, BLINK * 3);
            let p = w.entities.position(0);
            assert!(
                (p.dist(target) - 3.5).abs() < 0.001 && p.x < origin.x,
                "{flight:?} {p:?}"
            );
        }
    }
    #[test]
    fn a_lost_host_clears_the_window_without_fabricating_a_player_release() {
        for attached in [false, true] {
            let (mut w, h, a, _) = game();
            let slot = AbilitySlot::C;
            let action = |target| Command::Cast { slot, target };
            assert!(w.command(h, action(CastTarget::Entity(h))).is_err());
            assert!(w.command(h, action(CastTarget::SelfCast)).is_err());
            cast(&mut w, CastTarget::Entity(a));
            if attached {
                step_ticks(&mut w, BLINK);
            }
            let j = w.index(a).unwrap();
            let foe = w
                .entities
                .iter()
                .position(|e| e.team != w.entities[j].team && e.kind == Kind::Hero)
                .unwrap();
            w.hurt(
                w.entities[foe].id,
                w.entities[foe].team,
                j,
                10000.,
                DamageSchool::True,
                &mut Vec::new(),
            );
            assert!(w.entities.respawn_tick(j) > w.tick + (BLINK * 3) as u64);
            let after = step_ticks(&mut w, BLINK * 3);
            assert!(!w.is_untargetable(0));
            assert_eq!(
                after
                    .iter()
                    .filter(|ev| matches!(
                        ev,
                        Event::HeroAbility(Action::IdrisDetach { aim: None, .. })
                    ))
                    .count(),
                1
            );
            assert!(!after.iter().any(
                |ev| matches!(ev,Event::Combat(CombatEvent::CastReleased{source,..})if *source==h)
            ));
            assert_eq!(
                after
                    .iter()
                    .any(|ev| matches!(ev, Event::HeroAbility(Action::IdrisSweep { .. }))),
                attached
            );
            assert!(w.entities.cooldown(0)[2] > w.tick);
        }
    }
}

#[test]
fn kit_slots_match_native_ability_table_metadata() {
    use halcyon_data::ability_table::native_ability;

    let mut checked = 0usize;
    for spec in all_specs() {
        let mut slots = vec![&spec.a, &spec.b, &spec.c];
        if spec.hero_id == "Malene" {
            for v in spec.variants {
                slots.push(&v.spec);
            }
        }
        for ab in slots {
            checked += 1;
            let meta = native_ability(ab.ability_id)
                .unwrap_or_else(|| panic!("missing native_ability for {}", ab.ability_id));
            if ab
                .cooldown
                .var_name
                .is_some_and(|v| v.eq_ignore_ascii_case("Cooldown"))
            {
                assert_eq!(
                    Some(ab.cooldown.ranks),
                    meta.cooldowns,
                    "{} cooldown mismatch",
                    ab.ability_id
                );
            }
            if let (Some(var), Some(costs)) = (meta.energy_cost_var, meta.energy_costs) {
                assert_eq!(
                    ab.cost.var_name,
                    Some(var),
                    "{} energy cost var mismatch",
                    ab.ability_id
                );
                assert_eq!(
                    ab.cost.ranks, costs,
                    "{} energy cost curve mismatch",
                    ab.ability_id
                );
            }
            if let (Some(var), Some(range)) = (meta.range_var, meta.range)
                && (var.eq_ignore_ascii_case("range") || var.eq_ignore_ascii_case("effectradius"))
            {
                assert_eq!(
                    ab.range.var_name,
                    Some(var),
                    "{} range var mismatch",
                    ab.ability_id
                );
                assert_eq!(
                    ab.range.ranks, range,
                    "{} range curve mismatch",
                    ab.ability_id
                );
            }
        }
    }
    assert_eq!(checked, 186);
}

fn fold_hero_duel(hero: &str) -> World {
    let data = GameData::builtin();
    let mut world = World::from_data(440, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
    world.select_hero(0, hero, data).unwrap();
    world.select_hero(3, "Fortress", data).unwrap();
    world.use_blitz().unwrap();
    world.install_map_data(data).unwrap();
    world.enable_builtin_hero_kits();
    world.entities.set_position(0, Position { x: 0., y: 3. });
    world.entities.set_position(3, Position { x: 3., y: 3. });
    world
}

#[test]
fn fold_grumpjaw_swallow_announces_the_victims_jump() {
    check_grumpjaw_swallow(fold_hero_duel("Grumpjaw"), 3);
}

#[test]
fn rise_grumpjaw_swallow_announces_the_victims_jump() {
    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(3, 10, data).unwrap();
    world.select_hero(0, "Grumpjaw", data).unwrap();
    world.use_sovereigns_rise_5v5(Some(data)).unwrap();
    world.enable_builtin_hero_kits();
    world.set_external_bot_driver(true);
    world.tick = 60 * crate::TICK_HZ;
    world.entities.set_position(0, Position { x: 0., y: 0. });
    world.entities.set_position(5, Position { x: 4., y: 0. });
    check_grumpjaw_swallow(world, 5);
}

fn check_grumpjaw_swallow(mut world: World, index: usize) {
    let victim = world.entities[index].id;
    let mut events = vec![];
    world
        .kit_execute_release(
            0,
            AbilitySlot::C,
            1,
            CastTarget::Entity(victim),
            &mut events,
        )
        .unwrap();
    let events = world.step();
    let belly = world.entities.position(0);
    assert!(events.iter().any(|event| matches!(event,
        crate::Event::Combat(CombatEvent::ForcedMove {
            actor,
            kind: crate::ForcedMoveKind::Blink,
            destination,
            ..
        }) if *actor == victim && destination.dist(belly) < 0.5)));
}

mod hydrated_casts {
    mod contacts;
    mod fields;
    mod measures;
    mod projectiles;
    mod reach;
    mod releases;

    // Each unscaled CE parameter must follow the loaded rank (including
    // overdrive), and recover the same curve if a partial book omits the row.

    fn check_ranked_curve(hero: &HeroKitSpec, slot: AbilitySlot, key: &'static str, ranks: &[f32]) {
        let (mut world, ..) = matchup(hero, slot, &[]);
        let ability = match slot {
            A => hero.a.ability_id,
            B => hero.b.ability_id,
            C => hero.c.ability_id,
        };
        let read = |world: &mut World, expected: &[f32]| {
            let mut events = Vec::new();
            let ctx = HeroKitContext::new(world, &mut events, 0);
            for (i, &value) in expected.iter().enumerate() {
                let rank = u8::try_from(i + 1).unwrap();
                assert_eq!(
                    ctx.vars(ability, rank).ranked(key),
                    value,
                    "{ability} {key} rank {rank}"
                );
            }
        };
        read(&mut world, ranks);
        let mut edited = ranks.to_vec();
        edited[1] += 0.125;
        change_curve(&mut world, hero, slot, key, ranks, edited[1]);
        read(&mut world, &edited);
        std::sync::Arc::make_mut(&mut world.abilities)
            .hero_kits
            .as_mut()
            .unwrap()
            .heroes
            .get_mut(hero.hero_id)
            .unwrap()
            .abilities
            .get_mut(ability)
            .unwrap()
            .vars
            .remove(key)
            .unwrap();
        read(&mut world, ranks);
        std::sync::Arc::make_mut(&mut world.abilities).hero_kits = None;
        read(&mut world, ranks);
    }

    #[test]
    fn native_windows_and_costs_follow_the_selected_rank() {
        for (hero, slot, key, ranks) in [
            (&SAMUEL, A, "Cooldown", &[4., 4., 4., 4., 3.][..]),
            (&RONA, C, "RageCostPerSecond", &[25.; 3]),
            (&RONA, B, "BonusASPDStrength", &[0.15, 0.2, 0.25, 0.3, 0.4]),
            (&ISHTAR, C, "C_DURATION", &[8., 10., 12.]),
        ] {
            check_ranked_curve(hero, slot, key, ranks);
        }
    }

    macro_rules! curves {
    ($hero:ident, $slot:ident, $($test:ident, $key:literal, $ranks:expr;)+) => {
        $(
            #[test]
            fn $test() {
                check_ranked_curve(&$hero, $slot, $key, &$ranks);
            }
        )+
    };
}

    mod combat;
    mod motion;
    mod supports;
    mod warriors;

    use super::super::{ADAGIO, CHURNWALKER, HERO057, KESTREL, KOSHKA, OZO, SILVERNAIL};
    use super::super::{ALPHA, AMAEL, BLACKFEATHER, LORELAI, SAMUEL, SKAARF, VIOLA};
    use super::super::{ANKA, BARON, FORTRESS, RONA, SANFENG, SAW, YLVA};
    use super::super::{
        CATHERINE, GRACE, GRUMPJAW, IDRIS, JOULE, KENSEI, KRUL, LANCE, LEO, PHINN, REZA, SHIN,
        TAKA, TONY, YATES,
    };
    use super::super::{FLICKER, GLAIVE, INARA, ISHTAR, PETAL, REIM, RINGO};
    use super::super::{GWEN, LANCEBALL_LANCE};
    use super::*;
    use crate::heroes::engine::BuffStatKind;
    use crate::heroes::engine::{HomingImpact, LanceLanding, ProjectileImpact};
    use crate::heroes::engine::{KitEffect, KitEffectKind};
    use crate::heroes::talents::TalentSpecial;
    use AbilitySlot::{A, B, C};

    // Change only rank two in the loaded data. All other ranks must
    // still match the independent abilities.json row.
    fn release(
        hero: &HeroKitSpec,
        slot: AbilitySlot,
        vars: &[(&str, f32, f32)],
    ) -> (World, usize, usize) {
        release_at(hero, slot, vars, None)
    }

    fn release_at(
        hero: &HeroKitSpec,
        slot: AbilitySlot,
        vars: &[(&str, f32, f32)],
        aim: Option<Position>,
    ) -> (World, usize, usize) {
        let (mut w, ally, enemy) = matchup(hero, slot, vars);
        let ab = match slot {
            A => &hero.a,
            B => &hero.b,
            C => &hero.c,
        };
        let target = match ab.targeting {
            CastTargeting::TargetAllyOrSelf => CastTarget::Entity(ally),
            CastTargeting::TargetEnemy => CastTarget::Entity(enemy),
            CastTargeting::InstantSelf => CastTarget::SelfCast,
            _ => CastTarget::Point(aim.unwrap_or_else(|| w.entities.position(0))),
        };
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(ab.custom_exec.unwrap()(&mut ctx, slot, 2, target).unwrap());
        let friend = w.entities.gameplay_index(ally).unwrap();
        let victim = w.entities.gameplay_index(enemy).unwrap();
        (w, friend, victim)
    }

    fn matchup(
        hero: &HeroKitSpec,
        slot: AbilitySlot,
        vars: &[(&str, f32, f32)],
    ) -> (World, u32, u32) {
        let ab = match slot {
            A => &hero.a,
            B => &hero.b,
            C => &hero.c,
        };
        let mut book = HeroKitBook::load(GameData::builtin()).unwrap().unwrap();
        let loaded = book
            .heroes
            .get_mut(hero.hero_id)
            .unwrap()
            .abilities
            .get_mut(ab.ability_id)
            .unwrap();
        for &(name, native, replacement) in vars {
            let row = loaded.vars.get_mut(name).unwrap();
            assert_eq!(
                row.ranks,
                vec![native; usize::from(loaded.max_rank)],
                "{name}"
            );
            row.ranks[1] = replacement;
        }
        let (mut w, _, ally, enemy) = prepare_hero_matchup(hero, 117);
        std::sync::Arc::make_mut(&mut w.abilities).hero_kits = Some(book);
        w.entities.set_ability_ranks(0, [2; 3]);
        (w, ally, enemy)
    }

    const EAST: Position = Position { x: 32., y: 0. };

    fn measured_cast(
        hero: &HeroKitSpec,
        slot: AbilitySlot,
        key: &str,
        ranks: &[f32],
        value: f32,
    ) -> World {
        let (mut w, ..) = matchup(hero, slot, &[]);
        change_curve(&mut w, hero, slot, key, ranks, value);
        let target = match slot {
            A => hero.a.targeting,
            B => hero.b.targeting,
            C => hero.c.targeting,
        };
        let aim = if matches!(target, CastTargeting::InstantSelf) {
            CastTarget::SelfCast
        } else {
            CastTarget::Point(EAST)
        };
        w.kit_execute_release(0, slot, 2, aim, &mut vec![]).unwrap();
        w
    }

    fn blast_radius(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, ranks: &[f32]) {
        let w = measured_cast(hero, slot, key, ranks, 0.75);
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::DelayedBlast { radius: 0.75, .. }))
        );
    }

    #[test]
    fn porcupine_mortar_preserves_a_subunit_blast() {
        blast_radius(&BARON, A, "AOE Radius", &[3.; 5]);
    }
    #[test]
    fn orbital_strike_uses_ranked_outer_radius() {
        blast_radius(&BARON, C, "Damage Radius", &[5.; 3]);
    }
    #[test]
    fn chill_winds_uses_the_loaded_range_for_impact() {
        blast_radius(&REIM, B, "Range", &[4.5; 5]);
    }
    #[test]
    fn holy_nova_respects_the_loaded_stun_area() {
        blast_radius(&GRACE, B, "IMPACT_RADIUS", &[3.5; 5]);
    }
    #[test]
    fn binding_light_preserves_a_subunit_field() {
        let w = measured_cast(&FLICKER, A, "FieldRadius", &[2.; 5], 0.5);
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 0.5, .. }))
        );
    }
    #[test]
    fn overwhelm_uses_independent_zone_and_haste_rows() {
        let (mut w, ..) = matchup(
            &YATES,
            B,
            &[("RADIUS", 3.5, 0.75), ("EFFECT_DURATION", 1.5, 0.25)],
        );
        w.kit_execute_release(0, B, 2, CastTarget::Point(EAST), &mut vec![])
            .unwrap();
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::GroundZone { radius: 0.75, .. }))
        );
        short_buffs(&w, &[BuffStatKind::MoveSpeedFlat]);
    }

    fn short_buffs(w: &World, stats: &[BuffStatKind]) {
        let buffs = &w.entities.hero_kit(0).unwrap().buffs;
        for stat in stats {
            assert!(
                buffs
                    .iter()
                    .any(|b| b.stat == *stat && b.until == w.tick + 5),
                "{stat:?}: {buffs:?}"
            );
        }
    }
    #[test]
    fn twirling_silver_expires_both_speed_bonuses_together() {
        let w = measured_cast(&RINGO, B, "SpeedBuffDuration", &[4.; 5], 0.25);
        short_buffs(
            &w,
            &[BuffStatKind::AttackSpeed, BuffStatKind::MoveSpeedFlat],
        );
    }
    #[test]
    fn demonic_judgment_expires_lifesteal_and_speed_on_the_ranked_tick() {
        let w = measured_cast(&ISHTAR, C, "C_DURATION", &[8., 10., 12.], 0.25);
        short_buffs(&w, &[BuffStatKind::Lifesteal, BuffStatKind::MoveSpeedFlat]);
    }
    #[test]
    fn trampoline_uses_one_ranked_window_for_all_three_bonuses() {
        let w = measured_cast(&PETAL, B, "DURATION", &[5.; 5], 0.25);
        short_buffs(
            &w,
            &[
                BuffStatKind::AttackRange,
                BuffStatKind::CrystalPowerPct,
                BuffStatKind::WeaponPowerPct,
            ],
        );
    }
    #[test]
    fn attack_of_the_pack_preserves_fractional_duration() {
        let w = measured_cast(&FORTRESS, C, "Duration", &[10., 12., 14.], 0.25);
        short_buffs(&w, &[BuffStatKind::AttackSpeed]);
    }
    #[test]
    fn mooncloak_uses_the_loaded_window_for_the_whole_team() {
        let w = measured_cast(&FLICKER, C, "StealthDuration", &[8., 10., 12.], 0.75);
        for i in 0..10 {
            if w.entities[i].team == w.entities[0].team {
                assert_eq!(w.entities.hero_kit(i).unwrap().stealth_until, w.tick + 15);
            }
        }
    }
    #[test]
    fn scorcher_preserves_a_slow_projectile() {
        let w = measured_cast(&REZA, A, "SHOT_SPEED", &[15.; 5], 4.);
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::Projectile {
                speed_per_tick: 0.2,
                ..
            }
        )));
    }
    #[test]
    fn big_red_button_splits_damage_over_the_loaded_pulse_count() {
        let mut w = measured_cast(&JOULE, C, "TICKS_PER_SECOND", &[6.; 3], 2.);
        let i = w
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != w.entities[0].team)
            .unwrap();
        w.entities[i].stats.shield = 0.;
        let mut hits = vec![];
        for t in 1..=31 {
            w.tick += 1;
            let mut events = vec![];
            w.advance_spell_family::<KitEffect>(&mut events);
            for e in events {
                if let Event::Combat(CombatEvent::Damage { target, amount, .. }) = e
                    && target == w.entities[i].id
                {
                    hits.push((t, amount));
                }
            }
        }
        // Rank two DPS is 900 + 2.2 * 150 CP, spread over two pulses/s.
        assert_eq!(hits, [(1, 615.), (11, 615.), (21, 615.)]);
    }
    #[test]
    fn gythian_wall_stance_uses_ranked_lock_distance_and_time() {
        let (mut w, _, enemy) = matchup(
            &LANCE,
            B,
            &[
                ("Passive Lock On Duration", 4.4, 1.25),
                ("Passive Lock On Max Distance", 7., 3.),
            ],
        );
        let until = w.tick + w.lance_lock_ticks(0);
        assert_eq!(until, w.tick + 25);
        let k = w.entities.hero_kit_or_insert(0);
        k.lock_target_id = enemy;
        k.lock_target_until = until;
        w.update_lance_lock(0, &mut vec![]);
        assert_eq!(w.entities.hero_kit(0).unwrap().lock_target_id, enemy);
        let i = w.entities.gameplay_index(enemy).unwrap();
        w.entities.set_position(i, Position { x: 27.25, y: 0. });
        w.update_lance_lock(0, &mut vec![]);
        assert_eq!(w.entities.hero_kit(0).unwrap().lock_target_id, 0);
    }
    #[test]
    fn inara_rally_second_cast_travels_only_its_loaded_range() {
        let (mut w, ..) = matchup(&INARA, C, &[]);
        let ab = &INARA.variants[1].spec;
        let book = std::sync::Arc::make_mut(&mut w.abilities)
            .hero_kits
            .as_mut()
            .unwrap();
        let row = book
            .heroes
            .get_mut(INARA.hero_id)
            .unwrap()
            .abilities
            .get_mut(ab.ability_id)
            .unwrap()
            .vars
            .get_mut("RANGE")
            .unwrap();
        assert_eq!(row.ranks, [8.; 5]);
        row.ranks[1] = 2.;
        w.kit_execute_release(0, C, 2, CastTarget::SelfCast, &mut vec![])
            .unwrap();
        w.tick += 2 * crate::TICK_HZ;
        let mut events = Vec::new();
        w.kit_execute_release(0, C, 2, CastTarget::Point(EAST), &mut events)
            .unwrap();
        let dash = horizontal_dashes(&events, w.entities[0].id);
        assert_eq!(dash, [(24., 26., 10., 0.2)]);
        for _ in 0..4 {
            w.tick += 1;
            w.advance_spell_family::<KitEffect>(&mut events);
        }
        assert_eq!(w.entities.position(0), Position { x: 26., y: 0. });
    }
    #[test]
    fn acrobounce_excludes_bystanders_outside_the_loaded_first_hop() {
        let (mut w, ally, enemy) = matchup(&OZO, B, &[("BounceRadius", 2., 0.75)]);
        let i = w.entities.gameplay_index(enemy).unwrap();
        let hp = w.entities.hp(i);
        w.kit_execute_release(0, B, 2, CastTarget::Entity(ally), &mut vec![])
            .unwrap();
        assert_eq!(w.entities.hp(i), hp);
        assert_eq!(w.entities.status(i).generic_slow_until(), 0);
    }

    #[test]
    fn lanceball_thrust_locks_until_loaded_arrival() {
        dash(&LANCEBALL_LANCE, A, ("TRAVEL_TIME", 0.7, 0.5));
    }

    #[test]
    fn lanceball_sweep_uses_its_own_knockback_speed() {
        displacement(&LANCEBALL_LANCE, B, "KNOCKBACK_SPEED", 28.);
    }

    #[test]
    fn lanceball_roll_locks_until_loaded_arrival() {
        dash(&LANCEBALL_LANCE, C, ("TRAVEL_TIME", 0.6, 0.5));
    }

    #[test]
    fn skedaddle_resumes_the_ranked_passive_after_the_damage_lock() {
        let (mut w, ..) = matchup(
            &GWEN,
            B,
            &[
                ("Passive Speed Boost", 0.6, 1.25),
                ("No Travel Duration", 5., 1.),
            ],
        );
        w.entities.hero_kit_or_insert(0).last_damaged_tick = 10;
        let mut events = Vec::new();
        for tick in [29, 30] {
            w.tick = tick;
            GWEN.perk.on_tick.unwrap()(&mut HeroKitContext::new(&mut w, &mut events, 0));
            let speed = w
                .entities
                .hero_kit(0)
                .unwrap()
                .buffs
                .iter()
                .find(|b| b.stat == BuffStatKind::MoveSpeedFlat);
            assert_eq!(speed.map(|b| b.amount), (tick == 30).then_some(1.25));
        }
    }

    #[test]
    fn guard_rejects_a_hit_outside_the_loaded_half_angle() {
        let (mut w, _, enemy) = matchup(&LANCE, B, &[("Guard Arc Degrees", 120., 60.)]);
        let mut events = Vec::new();
        super::super::lance::raise_guard(
            &mut HeroKitContext::new(&mut w, &mut events, 0),
            1.,
            0.,
            2.,
        );
        assert!(w.lance_guard_multiplier(0, enemy, &mut events) < 1.);
        let victim = w.entities.gameplay_index(enemy).unwrap();
        w.entities.set_position(victim, Position { x: 26., y: 2. });
        assert_eq!(w.lance_guard_multiplier(0, enemy, &mut events), 1.);
    }

    #[test]
    fn red_mist_checks_minimum_rage_without_spending_the_threshold() {
        let (mut w, ..) = matchup(&RONA, C, &[("Minimum_Rage_Needed", 50., 65.)]);
        w.set_kit_resource(0, 64., 0., &mut Vec::new());
        assert!(matches!(
            w.kit_castable(0, C, CastTarget::SelfCast),
            Err("insufficient resource")
        ));
        w.set_kit_resource(0, 65., 0., &mut Vec::new());
        assert!(w.kit_castable(0, C, CastTarget::SelfCast).is_ok());
        assert_eq!(w.kit_resource(1), 65.);
    }

    #[test]
    fn law_of_the_claw_opens_the_loaded_bleed_window_before_the_first_basic() {
        let (w, _, victim) = release(&FORTRESS, B, &[("BLEED_DURATION", 5., 1.25)]);
        assert_eq!(
            w.entities.hero_kit(victim).unwrap().marks[&marks::LAW_OF_THE_CLAW].until,
            w.tick + 25
        );
    }

    #[test]
    fn hellrazor_snapshots_slow_strength_independently_of_travel() {
        let (w, ..) = release_at(&KRUL, C, &[("Slow Magnitude", 0.45, 0.25)], Some(EAST));
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::Projectile {
                impact: ProjectileImpact::KrulHellrazor {
                    slow_magnitude: 0.25,
                    slow_duration: 3.3,
                    ..
                },
                ..
            }
        )));
    }

    #[test]
    fn active_camo_ignores_short_damage_locks_before_tick_rounding() {
        let (mut w, ..) = matchup(
            &KESTREL,
            B,
            &[
                ("DisableOnTakeDamage", 2.5, 1.5),
                ("IgnoreDisablesLessThan", 0.5, 1.),
            ],
        );
        w.entities.hero_kit_or_insert(0).last_damaged_tick = 10;
        w.entities[0].item_stats.bonus_weapon = 50.;
        w.tick = 29;
        assert!(matches!(
            w.kit_castable(0, B, CastTarget::SelfCast),
            Err("recently damaged")
        ));
        w.tick = 30;
        assert!(w.kit_castable(0, B, CastTarget::SelfCast).is_ok());
        w.tick = 11;
        w.entities[0].item_stats.bonus_weapon = 51.;
        assert!(w.kit_castable(0, B, CastTarget::SelfCast).is_ok());
    }

    #[test]
    fn glimmershot_refunds_the_camouflage_rank_on_a_hero_hit() {
        let (mut w, _, enemy) = matchup(&KESTREL, B, &[("CooldownRefundOnAttack", 1.5, 0.75)]);
        w.entities.set_ability_ranks(0, [1, 2, 1]);
        w.entities.cooldown_mut(0)[1] = 100;
        let mut events = vec![];
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        KESTREL.a.custom_exec.unwrap()(&mut ctx, A, 1, CastTarget::Point(EAST)).unwrap();
        assert!(step_ticks(&mut w, 4).iter().any(
            |e| matches!(e, Event::Combat(CombatEvent::Damage { source: 1, target, .. }) if *target == enemy)
        ));
        assert_eq!(w.entities.cooldown(0)[1], 85);
    }

    fn empowered_leo(slot: AbilitySlot, boost: f32) -> (World, f32) {
        let (mut w, _, enemy) = matchup(&LEO, C, &[("A_BLEED_DURATION", 3., 1.25)]);
        change_curve(&mut w, &LEO, C, "EMPOWERED_BOOST", &[0.1, 0.15, 0.2], boost);
        w.entities.set_ability_ranks(0, [1, 1, 2]);
        let victim = w.entities.gameplay_index(enemy).unwrap();
        let before = w.entities.hp(victim);
        let mut events = vec![];
        let aim = CastTarget::Point(w.entities.position(victim));
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        ctx.add_mark(0, marks::LEO_EMPOWERED, 1, 1, 6.);
        let ab = if slot == A { &LEO.a } else { &LEO.b };
        ab.custom_exec.unwrap()(&mut ctx, slot, 1, aim).unwrap();
        let damage = before - w.entities.hp(victim);
        (w, damage)
    }

    #[test]
    fn crushing_strike_inherits_lions_might_bleed_and_boost() {
        let (w, damage) = empowered_leo(A, 0.5);
        assert!(damage > empowered_leo(A, 0.).1);
        assert!(
            w.entities.spells::<KitEffect>().any(
                |e| matches!(e.kind, KitEffectKind::OverTime(dot) if dot.end() == w.tick + 25)
            )
        );
    }

    #[test]
    fn jet_cyclone_inherits_lions_might_boost_without_bleed() {
        let (w, damage) = empowered_leo(B, 0.5);
        assert!(damage > empowered_leo(B, 0.).1);
        assert!(
            !w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::OverTime(_)))
        );
    }

    #[test]
    fn binding_mine_loses_the_owners_ranked_duration_on_a_basic_hit() {
        let (loaded, ..) = matchup(&YLVA, C, &[("TrapDurationLostPerHit", 20., 7.)]);
        let data = GameData::builtin();
        let mut w = World::from_data(117, 6, data).unwrap();
        w.use_six_human_roster().unwrap();
        w.select_hero(0, "Ylva", data).unwrap();
        w.select_hero(1, "Ringo", data).unwrap();
        w.use_aral_lane().unwrap();
        w.abilities = loaded.abilities.clone();
        w.entities.set_ability_ranks(0, [1, 1, 2]);
        w.entities.set_ability_ranks(1, [1, 1, 1]);
        let center = Position { x: 0., y: 4. };
        w.entities.set_position(0, center);
        w.entities.set_position(1, Position { x: 1., ..center });
        let mut events = vec![];
        YLVA.c.custom_exec.unwrap()(
            &mut HeroKitContext::new(&mut w, &mut events, 0),
            C,
            2,
            CastTarget::Point(center),
        )
        .unwrap();
        let mine = w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| e.child?.actor)
            .unwrap();
        w.entities.combat_clock_mut(1).winding = Some((w.tick, mine));
        assert!(w.advance_ylva_mine_attack(1, mine, &mut events));
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::TrapZone { end_tick, .. }
                    if end_tick == w.tick + 53 * crate::TICK_HZ && e.child.unwrap().until == end_tick))
        );
    }

    #[test]
    fn shattered_fang_inherits_the_mine_rank_at_departure() {
        let (mut w, _, enemy) = matchup(
            &YLVA,
            C,
            &[
                ("TrapDuration", 60., 30.),
                ("TrapTriggerRadius", 2.5, 1.5),
                ("ExplosionRadius", 6., 4.),
            ],
        );
        change_curve(&mut w, &YLVA, C, "RootDuration", &[1.6, 1.8, 2.], 1.25);
        let talent = ALL_TALENTS
            .iter()
            .find(|t| t.special == TalentSpecial::YlvaDropMineOnB)
            .unwrap();
        w.entities.hero_kit_or_insert(0).talent = Some(ActiveTalentState {
            id: talent.id.to_owned(),
            level: NonZeroU8::new(1).unwrap(),
        });
        let mut events = vec![];
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        YLVA.b.custom_exec.unwrap()(&mut ctx, B, 1, CastTarget::Entity(enemy)).unwrap();
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::TrapZone {
                    trigger_radius: 1.5, blast_radius: 4., root_ticks: 25, end_tick, reveals: true, ..
                } if end_tick == w.tick + 600))
        );
    }

    #[test]
    fn anka_blink_takes_speed_from_the_dagger_rank() {
        let (mut w, _, enemy) = matchup(
            &ANKA,
            A,
            &[("Speed Amount", 3., 1.5), ("Speed Duration", 2., 1.25)],
        );
        let victim = w.entities.gameplay_index(enemy).unwrap();
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        ctx.add_mark(victim, marks::ANKA_MARKED, 1, 1, 2.8);
        assert!(
            ANKA.variants[0].spec.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Entity(enemy))
                .unwrap()
        );
        let speed = w
            .entities
            .hero_kit(0)
            .unwrap()
            .buffs
            .iter()
            .find(|b| b.stat == BuffStatKind::MoveSpeedFlat)
            .unwrap();
        assert_eq!((speed.amount, speed.until), (1.5, w.tick + 25));
    }

    #[test]
    fn ion_cannon_separates_the_center_edge_and_reveal() {
        let (w, ..) = release(
            &BARON,
            C,
            &[
                ("Center Radius", 2.8, 2.),
                ("Percent Damage At Edge", 0.65, 0.25),
                ("Reveal Duration", 3., 1.5),
            ],
        );
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::DelayedBlast {
                inner_radius: 2.,
                outer_mult: 0.25,
                reveal_ticks: 30,
                radius: 5.,
                ..
            }
        )));
    }

    #[test]
    fn fortress_bleed_threshold_and_wound_have_independent_durations() {
        let (mut w, _, enemy) = matchup(
            &FORTRESS,
            B,
            &[
                ("NUMBER_OF_ATTACKS_TO_PROC", 6., 2.),
                ("BLEED_DURATION", 5., 1.),
                ("MORTAL_WOUND_DURATION", 5., 3.),
            ],
        );
        let victim = w.entities.gameplay_index(enemy).unwrap();
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert_eq!(
            super::super::fortress_apply_bleed_stack(&mut ctx, victim),
            0.
        );
        assert_eq!(
            ctx.room.entities.hero_kit(victim).unwrap().marks[&marks::FORTRESS_MARK].until,
            ctx.tick + 20
        );
        assert_eq!(
            super::super::fortress_apply_bleed_stack(&mut ctx, victim),
            400.
        );
        let kit = w.entities.hero_kit(victim).unwrap();
        assert!(!kit.marks.contains_key(&marks::FORTRESS_MARK));
        assert_eq!(kit.mortal_wound_until, w.tick + 60);
    }

    #[test]
    fn foesplitter_basic_refund_shortens_only_b() {
        let (mut w, _, enemy) = matchup(&RONA, B, &[("Cooldown_Drop_Per_Basic", 1., 0.25)]);
        let victim = w.entities.gameplay_index(enemy).unwrap();
        *w.entities.cooldown_mut(0) = [100; 3];
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        RONA.perk.on_basic_attack.unwrap()(&mut ctx, victim, 50., false);
        assert_eq!(w.actor_cooldowns(w.entities[0].id).unwrap(), [100, 95, 100]);
    }

    #[test]
    fn tiger_bridge_counter_bonus_scales_the_return_hit() {
        let damage = |factor| {
            let (mut w, _, victim) = release(&SANFENG, A, &[("COUNTER_BONUS", 1.5, factor)]);
            let before = w.entities.hp(victim);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            SANFENG.perk.on_take_damage.unwrap()(
                &mut ctx,
                Some(victim),
                50.,
                crate::DamageSchool::Weapon,
            );
            before - w.entities.hp(victim)
        };
        assert!(damage(2.) > damage(1.));
        assert_eq!(damage(0.), 0.);
    }

    #[test]
    fn suppressing_fire_counts_pulses_across_the_whole_channel() {
        let (mut w, ..) = release_at(
            &SAW,
            B,
            &[
                ("TicksDuringChannel", 6., 4.),
                ("MINION_DAMAGE_REDUCTION", 0.5, 0.25),
            ],
            Some(EAST),
        );
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::ChannelBeam {
                minion_mult: 0.75,
                structure_mult: 0.25,
                ..
            }
        )));
        let pulses: Vec<_> = (1..=40)
            .filter(|_| {
                w.step().iter().any(|e| {
                    matches!(
                        e,
                        Event::Combat(CombatEvent::ChannelPulse {
                            source: 1,
                            slot: B,
                            ..
                        })
                    )
                })
            })
            .collect();
        assert_eq!(pulses, [1, 11, 21, 31]);
    }

    #[test]
    fn jawbreaker_target_reach_tracks_the_punch_distance() {
        let (w, ..) = matchup(&TONY, A, &[("DASH_DISTANCE", 3.5, 2.)]);
        let reach = |rank| {
            TONY.a.range.resolve(
                w.abilities.hero_kits.as_ref(),
                TONY.type_id,
                TONY.a.ability_id,
                rank,
                Default::default(),
            )
        };
        assert_eq!([reach(1), reach(2), reach(3)], [3.5, 2., 3.5]);
    }

    #[test]
    fn binding_mine_replaces_only_the_oldest_trap_at_the_loaded_capacity() {
        let (mut w, ..) = release(&YLVA, C, &[("TrapLimit", 1., 2.)]);
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        for x in [26., 28.] {
            assert!(
                YLVA.c.custom_exec.unwrap()(
                    &mut ctx,
                    C,
                    2,
                    CastTarget::Point(Position { x, y: 0. })
                )
                .unwrap()
            );
        }
        let mut traps: Vec<_> = w
            .entities
            .spells::<KitEffect>()
            .filter_map(|e| {
                matches!(e.kind, KitEffectKind::TrapZone { .. }).then_some(e.position.x)
            })
            .collect();
        traps.sort_by(f32::total_cmp);
        assert_eq!(traps, [26., 28.]);
    }

    #[test]
    fn gift_of_fire_healing_and_burn_keep_separate_deadlines() {
        let (w, ..) = release(&ADAGIO, A, &[("HealDuration", 3., 1.25)]);
        let ends: BTreeSet<_> = w
            .entities
            .spells::<KitEffect>()
            .filter_map(|e| match e.kind {
                KitEffectKind::OverTime(timer) => Some(timer.end() - w.tick),
                _ => None,
            })
            .collect();
        assert_eq!(ends, BTreeSet::from([25, 110]));
    }

    #[test]
    fn guard_caps_the_loaded_crystal_scaled_reduction() {
        let scaled = 0.25_f32 + 150. * 0.0015;
        for (cap, expected) in [(0.4, 0.4), (0.75, scaled)] {
            let (w, ..) = release(
                &LANCE,
                B,
                &[
                    ("Active Damage Reduction", 0.6, 0.25),
                    ("Active Damage Reduction Cap", 0.9, cap),
                ],
            );
            let guard = w
                .entities
                .hero_kit(0)
                .unwrap()
                .buffs
                .iter()
                .find(|b| b.stat == BuffStatKind::LanceGuard)
                .unwrap();
            assert_eq!(guard.amount, expected);
        }
    }

    #[test]
    fn cloud_uses_its_own_lifetime_and_pulse_frequency() {
        let (w, ..) = release(
            &HERO057,
            C,
            &[("CLOUD_DURATION", 5., 2.), ("Ticks_Per_Second", 2., 4.)],
        );
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(e.kind,
            KitEffectKind::GroundZone { ticks_interval: 5, next_tick, end_tick, .. }
            if next_tick == w.tick + 5 && end_tick == w.tick + 40)));
        assert!(
            w.entities
                .hero_kit(0)
                .unwrap()
                .buffs
                .iter()
                .any(|b| b.stat == BuffStatKind::AttackSpeed && b.until == w.tick + 100)
        );
    }

    #[test]
    fn kensho_empowerment_expires_independently_of_decaying_speed() {
        let (w, ..) = release(&KENSEI, B, &[("ABIL_EMP_DURATION", 2.5, 1.)]);
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.marks[&marks::KENSHO_STANCE].until, w.tick + 20);
        assert!(
            kit.buffs
                .iter()
                .any(|b| b.stat == BuffStatKind::MoveSpeedFlat && b.until == w.tick + 50)
        );
    }

    #[test]
    fn acrobounce_uses_loaded_slow_on_the_first_hop() {
        let (w, _, victim) = release(&OZO, B, &[("SlowDuration", 1., 1.25)]);
        assert_eq!(w.entities.status(victim).generic_slow_until(), w.tick + 25);
    }

    #[test]
    fn catnip_frenzy_tracks_at_the_loaded_range() {
        let (w, ..) = release(&KOSHKA, C, &[("Range", 6., 4.)]);
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::ChannelBeam { range: 4., .. }))
        );
    }

    #[test]
    fn netherform_speed_can_end_before_fortification() {
        let (w, ..) = release(&REZA, C, &[("DECAYING_SPEED_DURATION", 6., 2.)]);
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.timers[1], w.tick + 120);
        assert!(
            kit.buffs
                .iter()
                .any(|b| b.stat == BuffStatKind::MoveSpeedFlat && b.until == w.tick + 40)
        );
    }

    #[test]
    fn tripwire_replaces_the_oldest_stake_at_the_loaded_limit() {
        let (mut w, ..) = release_at(
            &SILVERNAIL,
            A,
            &[("TRIPWIRE_MAX_ALLOWED", 3., 1.)],
            Some(EAST),
        );
        let mut events = Vec::new();
        let next = Position { x: 25., y: 1. };
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(
            SILVERNAIL.a.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Point(next)).unwrap()
        );
        let stakes: Vec<_> = w
            .entities
            .spells::<KitEffect>()
            .filter_map(|e| {
                matches!(e.kind, KitEffectKind::SegmentBarrier { .. }).then_some(e.position)
            })
            .collect();
        assert_eq!(stakes, [next]);
    }

    #[test]
    fn amael_super_kick_lands_at_loaded_range() {
        let (w, ..) = release_at(&AMAEL, C, &[("Range", 7., 2.)], Some(EAST));
        assert_eq!(w.entities.position(0), Position { x: 26., y: 0. });
    }

    #[test]
    fn discord_projectile_ends_at_loaded_range() {
        let (w, ..) = release_at(&VIOLA, B, &[("Range", 11., 4.)], Some(EAST));
        let bolt = w
            .entities
            .spells::<KitEffect>()
            .find(|e| matches!(e.kind, KitEffectKind::Projectile { .. }))
            .unwrap();
        assert_eq!(bolt.goal, Position { x: 28., y: 0. });
    }

    #[test]
    fn shin_shortens_the_fire_shot_before_checking_victims() {
        for (range, hit) in [(2.5, true), (6., false)] {
            let (w, _, victim) = release_at(&SHIN, B, &[("Range", 6., range)], Some(EAST));
            assert_eq!(w.entities.hp(victim) < 4000., hit);
        }
    }

    #[test]
    fn on_point_reads_barrier_ratio_and_duration_on_a_hero_hit() {
        let (w, _, victim) = release_at(
            &BLACKFEATHER,
            B,
            &[
                ("BarrierHealthRatio", 0.05, 0.25),
                ("BARRIER_DURATION", 2., 1.5),
            ],
            Some(EAST),
        );
        assert!(w.entities.hp(victim) < 4000.);
        assert_eq!(w.entities.status(0).barrier, 200. + 400. * 0.25);
        assert_eq!(
            w.entities.status(0).barrier_until,
            w.tick + 3 * crate::TICK_HZ / 2
        );
    }

    #[test]
    fn prime_directive_uses_the_loaded_slow_duration_after_landing() {
        let (w, _, victim) = release_at(&ALPHA, A, &[("Slow Duration", 1.5, 2.25)], Some(EAST));
        assert_eq!(
            w.entities.status(victim).generic_slow_until(),
            w.tick + 9 * crate::TICK_HZ / 4
        );
    }

    #[test]
    fn fish_food_caps_the_scaled_stun_before_impact() {
        for (cap, ticks) in [(0.75, 15), (1.5, 25)] {
            let (w, ..) = release(
                &LORELAI,
                A,
                &[
                    ("STUN_DURATION_RATIO", 0.0002, 0.005),
                    ("STUN_DURATION_CAP", 1., cap),
                ],
            );
            assert!(w.entities.spells::<KitEffect>().any(|e| matches!(e.kind, KitEffectKind::DelayedBlast { stun_ticks, .. } if stun_ticks == ticks)));
        }
    }

    #[test]
    fn drifting_dark_converts_the_loaded_reduction_to_damage_retained() {
        let (w, ..) = release(&SAMUEL, B, &[("MINION_DAMAGE_REDUCTION", 0.5, 0.25)]);
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::GroundZone {
                minion_mult: 0.75,
                ..
            }
        )));
    }

    #[test]
    fn dragon_breath_keeps_structure_and_nonhero_scaling_separate() {
        let (w, ..) = release_at(
            &SKAARF,
            C,
            &[("Nonhero_Damage_Reduction", 0.5, 0.125)],
            Some(EAST),
        );
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::ChannelBeam {
                minion_mult: 0.875,
                structure_mult: 0.2,
                ..
            }
        )));
    }

    #[test]
    fn leo_and_shin_stop_at_the_loaded_travel_limit() {
        for (hero, slot, native) in [(&LEO, B, 8.), (&SHIN, C, 7.)] {
            let (w, ..) = release_at(
                hero,
                slot,
                &[("RANGE", native, 2.)],
                Some(Position { x: 30., y: 0. }),
            );
            assert_eq!(w.entities.position(0), Position { x: 26., y: 0. });
        }
    }

    #[test]
    fn lotus_strike_uses_separate_recast_delay_and_expiration() {
        let (w, ..) = release_at(
            &KENSEI,
            A,
            &[
                ("RANGE", 3.1, 1.5),
                ("ABILITY_TIMEOUT", 7.5, 4.),
                ("COOLDOWN_OVERRIDE", 0.1, 0.25),
            ],
            Some(Position { x: 30., y: 0. }),
        );
        assert_eq!(w.entities.position(0).x, 25.5);
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.recast_ready_at[0], w.tick + crate::TICK_HZ / 4);
        assert_eq!(kit.recast_until[0], w.tick + 4 * crate::TICK_HZ);
    }

    #[test]
    fn dead_mans_rush_uses_the_loaded_barrier_time() {
        let (w, ..) = release(&KRUL, A, &[("BARRIER_TIME", 2., 1.25)]);
        assert_eq!(
            w.entities.status(0).barrier_until,
            w.tick + 5 * crate::TICK_HZ / 4
        );
    }

    #[test]
    fn grumpjaw_spit_window_tracks_the_eating_duration() {
        let (w, _, enemy) = release(&GRUMPJAW, C, &[("Eating Duration", 3., 2.)]);
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.recast_target[2], w.entities[enemy].id);
        assert_eq!(kit.recast_until[2], w.tick + 2 * crate::TICK_HZ);
    }

    #[test]
    fn tony_caps_weapon_power_before_capping_taunt_duration() {
        for (cap, ticks) in [(2., 34), (1.5, 30)] {
            let (w, _, enemy) = release(
                &TONY,
                B,
                &[
                    ("DURATION_WEAPONRATIO", 0.004, 0.01),
                    ("DURATION_WEAPONRATIO_CAP", 200., 50.),
                    ("DURATION_CAP", 2., cap),
                ],
            );
            assert_eq!(
                w.entities.hero_kit(enemy).unwrap().taunt_until,
                w.tick + ticks
            );
        }
    }

    #[test]
    fn wall_uses_loaded_guard_time() {
        let (w, ..) = release(&LANCE, B, &[("GuardTime", 2., 1.5)]);
        let guard = w
            .entities
            .hero_kit(0)
            .unwrap()
            .buffs
            .iter()
            .find(|b| b.stat == BuffStatKind::LanceGuard)
            .unwrap();
        assert_eq!(guard.until, w.tick + 3 * crate::TICK_HZ / 2);
    }

    #[test]
    fn x_retsu_uses_the_loaded_dash_speed_for_the_movement_lock() {
        let (w, ..) = release(&TAKA, C, &[("DashSpeed", 80., 5.)]);
        assert_eq!(
            w.entities.hero_kit(0).unwrap().forced_move_lock_until,
            w.tick + crate::TICK_HZ / 2
        );
    }

    #[test]
    fn netherform_detonator_resolves_speed_separately_from_duration() {
        let (w, ..) = release(&REZA, C, &[("DECAYING_SPEED_AFTER_CAST", 1., 1.5)]);
        let speed = w
            .entities
            .hero_kit(0)
            .unwrap()
            .buffs
            .iter()
            .find(|b| b.stat == BuffStatKind::MoveSpeedFlat)
            .unwrap();
        assert_eq!(
            (speed.amount, speed.until),
            (1.5, w.tick + 6 * crate::TICK_HZ)
        );
    }

    #[test]
    fn shroudstep_barrier_and_attack_have_distinct_loaded_deadlines() {
        let (w, ..) = release(
            &IDRIS,
            A,
            &[
                ("Barrier Duration", 2., 1.),
                ("Empowered Available Duration", 4., 5.),
            ],
        );
        assert_eq!(w.entities.status(0).barrier_until, w.tick + crate::TICK_HZ);
        assert_eq!(
            w.entities.hero_kit(0).unwrap().empowered_until,
            w.tick + 5 * crate::TICK_HZ
        );
    }

    #[test]
    fn reza_hidden_time_does_not_change_the_fortification_window() {
        let (w, ..) = release(&REZA, C, &[("TELEPORT_HIDDEN_TIME", 0.6, 0.25)]);
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.untargetable_until, w.tick + crate::TICK_HZ / 4);
        assert_eq!(kit.fortified_until, w.tick + 6 * crate::TICK_HZ);
    }

    #[test]
    fn merciless_pursuit_uses_loaded_attack_reach() {
        let (w, ..) = release(&CATHERINE, A, &[("BonusBasicAttackRange", 1., 2.5)]);
        assert_eq!(w.kit_bonus_stats(0).attack_range, 2.5);
    }

    #[test]
    fn benediction_uses_loaded_durations_and_crystal_scaling() {
        let (w, ally, _) = release(
            &GRACE,
            A,
            &[
                ("SELF_DURATION", 3., 4.),
                ("ALLY_DURATION", 2., 1.),
                ("ACTIVE_DR", 0.4, 0.25),
            ],
        );
        let buff = |i| {
            w.entities
                .hero_kit(i)
                .unwrap()
                .buffs
                .iter()
                .find(|b| b.stat == BuffStatKind::DamageReduction)
                .unwrap()
        };
        assert_eq!(buff(0).until, w.tick + 4 * crate::TICK_HZ);
        assert_eq!(buff(0).amount, 0.25);
        assert_eq!(
            w.kit_bonus_stats(0).damage_reduction,
            0.25 + (0.08 + 150. * 0.0005)
        );
        assert_eq!(
            buff(ally).until,
            w.tick + crate::heroes::engine::seconds_to_ticks(1. + 150. * 0.006)
        );
    }

    #[test]
    fn intervention_applies_the_loaded_channel_window_to_both_recipients() {
        let (w, ally, _) = release(&GRACE, C, &[("CHANNEL_DURATION", 1.8, 1.25)]);
        for i in [0, ally] {
            assert!(
                w.entities
                    .hero_kit(i)
                    .unwrap()
                    .buffs
                    .iter()
                    .any(|b| b.stat == BuffStatKind::DamageReduction && b.until == w.tick + 25)
            );
        }
    }

    #[test]
    fn polite_company_adds_the_loaded_health_and_defense_shares() {
        let (w, ..) = release(
            &PHINN,
            B,
            &[
                ("MaxHealthScaling", 0.05, 0.1),
                ("DefenseFinnStatScaling", 0.18, 0.25),
            ],
        );
        let stats = &w.entities[0].stats;
        let expected = 125. + w.entities.max_hp(0) * 0.1 + (stats.armor + stats.shield) * 0.25;
        assert_eq!(w.entities.shield_state(0).fortified_health, expected);
    }

    #[test]
    fn yates_landing_barrier_and_slow_have_independent_loaded_timers() {
        let (w, ally, enemy) = release(
            &YATES,
            C,
            &[("BARRIER_DURATION", 3., 2.), ("SLOW_DURATION", 3., 1.)],
        );
        for i in [0, ally] {
            assert_eq!(
                w.entities.status(i).barrier_until,
                w.tick + 2 * crate::TICK_HZ
            );
            assert_eq!(
                w.entities.hero_kit(i).unwrap().marks[&marks::YATES_LANDING_BARRIER].until,
                w.tick + 2 * crate::TICK_HZ
            );
        }
        assert_eq!(
            w.entities.status(enemy).generic_slow_until(),
            w.tick + crate::TICK_HZ
        );
    }

    #[test]
    fn grumpy_swipe_checks_the_loaded_radius_before_applying_slow() {
        for (radius, hit) in [(2., false), (3., true)] {
            let (w, _, enemy) = release(
                &GRUMPJAW,
                A,
                &[
                    ("Damage Radius", 3.5, radius),
                    ("Victim Slow Amount", 0.65, 0.25),
                ],
            );
            assert_eq!(w.entities.hp(enemy) < 4000., hit);
            if hit {
                assert_eq!(w.entities.status(enemy).active_slow_factor(w.tick), 0.75);
            }
        }
    }

    #[test]
    fn rocket_leap_uses_loaded_inner_and_outer_rings() {
        let damage = |inner, outer| {
            let (w, _, enemy) = release(
                &JOULE,
                A,
                &[
                    ("Pop Up Range", 2.3, inner),
                    ("KNOCK_AWAY_RANGE", 3.9, outer),
                    ("KNOCK_AWAY_DAMAGE", 0.5, 0.25),
                ],
            );
            4000. - w.entities.hp(enemy)
        };
        assert_eq!(damage(1., 2.), 0.);
        let full = damage(3., 4.);
        assert!(full > 0.);
        assert!((damage(2., 4.) - full * 0.25).abs() < 0.001);
    }

    #[test]
    fn kensho_duration_scales_both_capacity_and_expiry() {
        let (w, ..) = release(&KENSEI, B, &[("FORT_HEALTH_GEN_DURATION", 4., 2.)]);
        assert_eq!(
            w.entities.hero_kit(0).unwrap().fortified_until,
            w.tick + 2 * crate::TICK_HZ
        );
        assert_eq!(
            w.entities.shield_state(0).fortified_health,
            (50. + w.entities[0].weapon_power() * 0.5) * 2.
        );
    }

    fn change_curve(
        world: &mut World,
        hero: &HeroKitSpec,
        slot: AbilitySlot,
        key: &str,
        expected: &[f32],
        second: f32,
    ) {
        let ab = match slot {
            A => &hero.a,
            B => &hero.b,
            C => &hero.c,
        };
        let book = std::sync::Arc::make_mut(&mut world.abilities)
            .hero_kits
            .as_mut()
            .unwrap();
        let row = book
            .heroes
            .get_mut(hero.hero_id)
            .unwrap()
            .abilities
            .get_mut(ab.ability_id)
            .unwrap()
            .vars
            .get_mut(key)
            .unwrap();
        assert_eq!(row.ranks, expected, "{key}");
        row.ranks[1] = second;
    }

    #[test]
    fn feint_applies_the_ranked_heartthrob_count_on_landing() {
        let (mut w, _, enemy) = matchup(&BLACKFEATHER, A, &[]);
        change_curve(
            &mut w,
            &BLACKFEATHER,
            A,
            "NumHeartThrobStacksApplied",
            &[1., 2., 3., 4., 5.],
            4.,
        );
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(
            BLACKFEATHER.a.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Entity(enemy)).unwrap()
        );
        assert_eq!(w.kit_mark_stacks(enemy, marks::HEARTTHROB), 4);
    }

    #[test]
    fn spectral_smite_caps_weakness_and_scales_the_matching_lifesteal() {
        let (mut w, _, enemy) =
            matchup(&KRUL, B, &[("MAX_STACKS", 8., 2.), ("DURATION", 4., 1.25)]);
        change_curve(
            &mut w,
            &KRUL,
            B,
            "LIFESTEAL_PER_STACK",
            &[0.05, 0.05, 0.05, 0.05, 0.075],
            0.125,
        );
        let victim = w.entities.gameplay_index(enemy).unwrap();
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(KRUL.a.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Entity(enemy)).unwrap());
        for _ in 0..2 {
            KRUL.perk.on_basic_attack.unwrap()(&mut ctx, victim, 50., false);
        }
        let mark = w.entities.hero_kit(victim).unwrap().marks[&marks::WEAKNESS];
        // Krul B +3360 adds 0.005 seconds per crystal power, including
        // the matchup's 150 CP on top of the replacement 1.25 seconds.
        assert_eq!((mark.stacks, mark.until), (2, w.tick + 40));
        assert!(
            w.entities
                .hero_kit(0)
                .unwrap()
                .buffs
                .iter()
                .any(|b| b.stat == BuffStatKind::Lifesteal
                    && b.amount == 0.25
                    && b.until == mark.until)
        );
    }

    #[test]
    fn grumpy_charge_reduces_only_lane_minion_damage() {
        let damage = |kind, multiplier| {
            let (mut w, _, enemy) = matchup(
                &GRUMPJAW,
                A,
                &[("Minion Damage Multiplier", 0.5, multiplier)],
            );
            let victim = w.entities.gameplay_index(enemy).unwrap();
            w.entities[victim].kind = kind;
            let before = w.entities.hp(victim);
            let target = CastTarget::Point(w.entities.position(victim));
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            assert!(GRUMPJAW.a.custom_exec.unwrap()(&mut ctx, A, 2, target).unwrap());
            before - w.entities.hp(victim)
        };
        let native = damage(Kind::Minion, 0.5);
        assert!(native > 0.);
        assert!((damage(Kind::Minion, 0.25) * 2. - native).abs() < 0.001);
        assert_eq!(damage(Kind::Hero, 0.5), damage(Kind::Hero, 0.25));
    }

    #[test]
    fn three_ring_circus_reduces_only_nonhero_healing() {
        let heal = |kind| {
            let (mut w, _, enemy) = matchup(&OZO, A, &[("HERO_VS_NON_HEROES", 0.3, 0.5)]);
            let victim = w.entities.gameplay_index(enemy).unwrap();
            w.entities[victim].kind = kind;
            w.entities.set_hp(0, 1000.);
            let mut events = Vec::new();
            let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
            assert!(OZO.a.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Entity(enemy)).unwrap());
            w.entities.hp(0) - 1000.
        };
        let hero = heal(Kind::Hero);
        assert!(hero > 0.);
        assert!((heal(Kind::Minion) * 2. - hero).abs() < 0.001);
    }

    #[test]
    fn acrobounce_final_hop_caps_both_speed_and_lifetime() {
        let (mut w, _, enemy) = matchup(
            &OZO,
            B,
            &[
                ("Speed_Boost_Cap", 4.5, 1.25),
                ("SpeedBoostDurationCap", 2.5, 1.),
            ],
        );
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        ctx.kit_or_insert().step_stage[B.idx()] = 2;
        assert!(OZO.b.custom_exec.unwrap()(&mut ctx, B, 2, CastTarget::Entity(enemy)).unwrap());
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.marks[&marks::OZO_BOUNCE_SPEED].until, w.tick + 20);
        assert!(
            kit.buffs
                .iter()
                .any(|b| b.stat == BuffStatKind::MoveSpeedFlat
                    && b.amount == 1.25
                    && b.until == w.tick + 20)
        );
    }

    #[test]
    fn shroudstep_uses_the_ranked_weapon_amplifier() {
        let (mut w, ..) = matchup(&IDRIS, A, &[]);
        change_curve(
            &mut w,
            &IDRIS,
            A,
            "Empowered Damage Amp",
            &[0.3, 0.3, 0.3, 0.3, 0.5],
            0.75,
        );
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(IDRIS.a.custom_exec.unwrap()(&mut ctx, A, 2, CastTarget::Point(EAST)).unwrap());
        assert_eq!(
            w.entities.hero_kit(0).unwrap().empowered_bonus_damage,
            w.entities[0].weapon_power() * 0.75
        );
    }

    #[test]
    fn troublemaker_full_dash_takes_the_loaded_duration() {
        let (w, ..) = release_at(&REZA, B, &[("DASH_DURATION", 0.2, 0.5)], Some(EAST));
        assert_eq!(w.entities.position(0).x, 30.);
        assert_eq!(
            w.entities.hero_kit(0).unwrap().forced_move_lock_until,
            w.tick + 10
        );
    }

    #[test]
    fn bad_mojo_snapshots_minion_damage_after_reduction() {
        let (w, ..) = release_at(
            &super::super::BAPTISTE,
            A,
            &[("MINION_DAMAGE_REDUCTION", 0.5, 0.125)],
            Some(EAST),
        );
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::Projectile {
                minion_mult: 0.875,
                ..
            }
        )));
    }

    #[test]
    fn forward_barrage_caps_both_the_channel_and_shot_budget() {
        let (w, ..) = release_at(
            &super::super::SKYE,
            A,
            &[("MAX_DURATION", 3., 1.5)],
            Some(EAST),
        );
        let kit = w.entities.hero_kit(0).unwrap();
        assert_eq!(kit.recast_until[A.idx()], w.tick + 30);
        assert_eq!(kit.counters[0], 14);
    }

    #[test]
    fn bloodsong_locks_through_the_last_enabled_swing() {
        let (w, ..) = release(&super::super::GLAIVE, C, &[("NumberOfSwings", 3., 2.)]);
        let end = w.tick + 8;
        assert_eq!(w.entities.combat_clock(0).next_attack, end);
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(&e.kind, KitEffectKind::Bloodsong(song) if song.end == end))
        );
    }

    #[test]
    fn gauntlet_opening_shortens_blood_for_blood_to_the_loaded_time() {
        let (mut w, ..) = matchup(&super::super::ARDAN, C, &[("BCooldownSetTo", 0., 1.5)]);
        w.entities.cooldown_mut(0)[B.idx()] = 100;
        let mut events = Vec::new();
        let pos = w.entities.position(0);
        super::super::gauntlet::land(&mut HeroKitContext::new(&mut w, &mut events, 0), pos, 2);
        let mut field = w
            .entities
            .spells::<KitEffect>()
            .find_map(|e| match &e.kind {
                KitEffectKind::Gauntlet(field) => Some(field.clone()),
                _ => None,
            })
            .unwrap();
        w.tick += 2;
        assert!(field.advance(&mut HeroKitContext::new(&mut w, &mut events, 0), pos));
        assert_eq!(w.entities.cooldown(0)[B.idx()], w.tick + 30);
    }

    #[test]
    fn red_mist_debits_the_loaded_rate_at_each_pulse() {
        let (mut w, ..) = matchup(
            &RONA,
            C,
            &[("RageCostPerSecond", 25., 32.), ("TickPerSecond", 2., 4.)],
        );
        w.set_kit_resource(0, 50., 0., &mut Vec::new());
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(RONA.c.custom_exec.unwrap()(&mut ctx, C, 2, CastTarget::SelfCast).unwrap());
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::GroundZone {
                ticks_interval: 5,
                ..
            }
        )));
        let mut due = w.tick + 5;
        w.tick = due;
        assert!(super::super::red_mist::pulse(
            &mut HeroKitContext::new(&mut w, &mut events, 0),
            &mut due,
            1.9
        ));
        assert_eq!((due, w.kit_resource(1)), (w.tick + 5, 42.));
    }

    // Exercise the release hook itself. Cast admission alone does not prove
    // the projectile uses the same hydrated curve or its native fallback.
    fn shot_range(hero: &HeroKitSpec, slot: AbilitySlot, variable: &str, native: &[f32]) {
        let (mut w, ..) = matchup(hero, slot, &[]);
        change_curve(&mut w, hero, slot, variable, native, 3.);
        let ability = match slot {
            A => &hero.a,
            B => &hero.b,
            C => &hero.c,
        };
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(ability.custom_exec.unwrap()(&mut ctx, slot, 2, CastTarget::Point(EAST)).unwrap());
        let mut shots = w.entities.spells::<KitEffect>().peekable();
        assert!(shots.peek().is_some());
        for shot in shots {
            assert!(
                (shot.position.dist(shot.goal) - 3.).abs() < 0.00001,
                "{shot:?}"
            );
        }
    }

    #[test]
    fn karas_a_uses_the_loaded_shot_range() {
        shot_range(
            &super::super::KARAS,
            A,
            "Range",
            &[7.0, 7.5, 8.0, 8.5, 10.0],
        );
    }

    #[test]
    fn karas_c_uses_the_loaded_shot_range() {
        shot_range(&super::super::KARAS, C, "Range", &[10.0, 10.0, 10.0]);
    }

    #[test]
    fn magnus_a_uses_the_loaded_shot_range() {
        shot_range(
            &super::super::MAGNUS,
            A,
            "RANGE",
            &[10.0, 10.0, 10.0, 10.0, 12.0],
        );
    }

    #[test]
    fn magnus_b_uses_the_loaded_shot_range() {
        shot_range(
            &super::super::MAGNUS,
            B,
            "RANGE",
            &[10.0, 10.0, 10.0, 10.0, 10.0],
        );
    }

    #[test]
    fn magnus_c_uses_the_loaded_shot_range() {
        shot_range(&super::super::MAGNUS, C, "RANGE", &[22.0, 22.0, 22.0]);
    }

    #[test]
    fn malene_a1_uses_the_loaded_shot_range() {
        shot_range(
            &super::super::MALENE,
            A,
            "RANGE",
            &[9.0, 9.0, 9.0, 9.0, 9.0],
        );
    }

    #[test]
    fn anka_a_uses_the_loaded_shot_range() {
        shot_range(
            &super::super::ANKA,
            A,
            "Range",
            &[10.0, 10.0, 10.0, 10.0, 12.0],
        );
    }

    #[test]
    fn anka_b_uses_the_loaded_shot_range() {
        shot_range(&super::super::ANKA, B, "Range", &[8.0, 8.0, 8.0, 8.0, 8.0]);
    }

    #[test]
    fn caine_c_uses_the_loaded_shot_range() {
        shot_range(&super::super::CAINE, C, "RANGE", &[10.0, 10.0, 10.0]);
    }

    #[test]
    fn gwen_c_uses_the_loaded_shot_range() {
        shot_range(&super::super::GWEN, C, "Range", &[14.0, 14.0, 14.0]);
    }

    #[test]
    fn kinetic_a_uses_the_loaded_shot_range() {
        shot_range(
            &super::super::KINETIC,
            A,
            "RANGE",
            &[11.0, 11.0, 11.0, 11.0, 11.0],
        );
    }

    #[test]
    fn twister_respects_the_dash_cap_inside_the_cast_range() {
        let (mut w, ..) = release_at(
            &super::super::KARAS,
            B,
            &[("FORWARD_DASH_DISTANCE", 7., 3.)],
            Some(EAST),
        );
        let start = w.entities.position(0);
        for _ in 0..7 {
            w.step();
        }
        assert_eq!(w.entities.position(0).dist(start), 3.);
    }

    // Both an enemy target and a directional cast travel 2.5 units here.
    // The mutated speed (5 units/s) or time (0.5s) extends the order
    // lock past the original 0403 slide without changing its speed.
    fn dash(hero: &HeroKitSpec, slot: AbilitySlot, row: (&str, f32, f32)) {
        let (mut w, _, enemy) = matchup(hero, slot, &[row]);
        let ability = match slot {
            A => &hero.a,
            B => &hero.b,
            C => &hero.c,
        };
        let aim = Position { x: 26.5, y: 0. };
        if hero.type_id == LEO.type_id && slot == C {
            // Lion's Might displaces nearby enemies instead of dashing.
            let victim = w.entities.gameplay_index(enemy).unwrap();
            w.entities.set_position(victim, EAST);
        }
        let target = if matches!(ability.targeting, CastTargeting::TargetEnemy) {
            CastTarget::Entity(enemy)
        } else {
            CastTarget::Point(aim)
        };
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(ability.custom_exec.unwrap()(&mut ctx, slot, 2, target).unwrap());
        let moves: Vec<_> = events
            .iter()
            .filter_map(|e| match *e {
                Event::Combat(CombatEvent::ForcedMove {
                    actor,
                    speed,
                    duration_seconds,
                    destination,
                    ..
                }) if actor == w.entities[0].id => Some((speed, duration_seconds, destination)),
                _ => None,
            })
            .collect();
        assert_eq!(moves, [(16., 2.5 / 16., aim)]);
        assert_eq!(
            w.entities.hero_kit(0).unwrap().forced_move_lock_until,
            w.tick + 10
        );
    }

    #[test]
    fn grumpy_uses_loaded_dash_speed() {
        dash(&GRUMPJAW, A, ("Dash Speed", 14., 5.));
    }

    #[test]
    fn hangry_uses_loaded_dash_speed() {
        dash(&GRUMPJAW, B, ("Dash Speed", 16., 5.));
    }

    #[test]
    fn jet_cyclone_uses_loaded_dash_speed() {
        dash(&LEO, B, ("DASH_SPEED", 25., 5.));
    }

    #[test]
    fn lions_might_uses_loaded_dash_speed() {
        dash(&LEO, C, ("DASH_SPEED", 30., 5.));
    }

    #[test]
    fn dead_mans_rush_uses_loaded_dash_speed() {
        dash(&KRUL, A, ("Travel Speed", 8., 5.));
    }

    #[test]
    fn pouncy_fun_uses_loaded_dash_speed() {
        dash(&KOSHKA, A, ("TravelSpeed", 20., 5.));
    }

    #[test]
    fn lotus_strike_uses_loaded_dash_time() {
        dash(&KENSEI, A, ("DASH_DURATION", 0.1, 0.5));
    }

    #[test]
    fn path_of_the_ronin_uses_loaded_dash_time() {
        dash(&KENSEI, C, ("DASH_DURATION", 0.2, 0.5));
    }

    #[test]
    fn trespass_uses_loaded_dash_time() {
        dash(&CHURNWALKER, C, ("TravelTime", 0.3, 0.5));
    }

    #[test]
    fn crimson_fang_uses_loaded_dash_time() {
        dash(&YLVA, B, ("DashTravelTime", 0.3, 0.5));
    }

    #[test]
    fn stormguard_resolves_threshold_range_and_proc_cost_from_the_bubble_rank() {
        let (mut w, _, enemy) = release(
            &CATHERINE,
            B,
            &[
                ("Base_Health_Threshold", 0.075, 0.125),
                ("DamageReflectRange", 10., 2.),
                ("Duration_Loss_Per_Proc", 0.2, 0.5),
            ],
        );
        let source = w.entities[enemy].id;
        let team = w.entities[enemy].team;
        let mut events = Vec::new();
        // 4000 - 400 bonus = 3600 base HP. Exactly 450 does not trigger.
        w.hurt(
            source,
            team,
            0,
            450.,
            crate::DamageSchool::Crystal,
            &mut events,
        );
        assert_eq!(w.entities.hero_kit(0).unwrap().timers[0], w.tick + 80);
        w.hurt(
            source,
            team,
            0,
            600.,
            crate::DamageSchool::Crystal,
            &mut events,
        );
        assert_eq!(w.entities.hp(0), 3100.);
        assert_eq!(w.entities.hero_kit(0).unwrap().timers[0], w.tick + 70);
        assert_eq!(w.entities.hp(enemy), 4000.);
    }

    fn displacement(hero: &HeroKitSpec, slot: AbilitySlot, key: &str, native: f32) {
        let (mut w, _, enemy) = matchup(hero, slot, &[(key, native, 10.)]);
        let victim = w.entities.gameplay_index(enemy).unwrap();
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        if hero.hero_id == "Churnwalker" {
            super::super::churnwalker_hook_impact(&mut ctx, victim, 0.2, 10.);
        }
        let ab = match slot {
            A => &hero.a,
            B => &hero.b,
            C => &hero.c,
        };
        let aim = CastTarget::Point(ctx.caster_pos());
        assert!(ab.custom_exec.unwrap()(&mut ctx, slot, 2, aim).unwrap());
        let speeds: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Combat(CombatEvent::ForcedMove { actor, speed, .. }) if *actor == enemy => {
                    Some(*speed)
                }
                _ => None,
            })
            .collect();
        assert_eq!(speeds, [10.]);
    }

    #[test]
    fn torment_pulls_the_hooked_target_at_the_loaded_speed() {
        displacement(&CHURNWALKER, B, "PullInSpeed", 12.);
    }

    #[test]
    fn polite_company_uses_ranked_pull_speed() {
        displacement(&PHINN, B, "PullInSpeed", 12.);
    }

    #[test]
    fn rocket_leap_outer_ring_uses_loaded_knockaway_speed() {
        displacement(&JOULE, A, "Knockaway Speed", 8.);
    }

    #[test]
    fn badaboom_uses_loaded_knockaway_speed() {
        displacement(&TONY, C, "KNOCKAWAY_SPEED", 15.);
    }

    #[test]
    fn wolfs_maw_carries_pull_speed_independently_of_shot_speed() {
        let (w, ..) = release_at(&YATES, A, &[("PULL_SPEED", 35., 22.)], Some(EAST));
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::Projectile {
                impact: ProjectileImpact::YatesHook {
                    pull_speed: 22.,
                    ..
                },
                ..
            }
        )));
    }

    #[test]
    fn forced_accord_retains_the_loaded_return_duration() {
        let (w, ..) = release_at(&PHINN, C, &[("PullDuration", 0.41, 0.75)], Some(EAST));
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::PhinnHook {
                pull_duration: 0.75,
                ..
            }
        )));
    }

    #[test]
    fn caustic_blessing_bursts_at_the_loaded_flight_deadline() {
        let (w, ..) = release_at(
            &SILVERNAIL,
            B,
            &[("SHOT_TRAVEL_TIME", 0.6, 0.75)],
            Some(EAST),
        );
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(e.kind,
            KitEffectKind::DelayedBlast {release_tick,..} if release_tick == w.tick + 15)));
    }

    #[test]
    fn one_shot_one_kill_uses_ranked_collision_radius() {
        let (w, ..) = release_at(&KESTREL, C, &[("ShotRadius", 1., 0.75)], Some(EAST));
        assert!(
            w.entities
                .spells::<KitEffect>()
                .any(|e| matches!(e.kind, KitEffectKind::Projectile { radius: 0.75, .. }))
        );
    }

    #[test]
    fn dance_of_leaves_expires_the_slow_on_the_loaded_tick() {
        let (w, _, victim) = release(&INARA, A, &[("SLOW_DURATION", 1.5, 0.75)]);
        assert_eq!(
            w.entities.status(victim).ability_slows[0].until,
            w.tick + 15
        );
    }

    #[test]
    fn afterburn_scales_the_motion_lock_with_dash_speed() {
        let (mut w, ..) = matchup(&GLAIVE, A, &[("DashSpeed", 30., 16.)]);
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        ctx.exec_primitives(
            GLAIVE.a.ability_id,
            A,
            2,
            CastTarget::Point(EAST),
            GLAIVE.a.effects,
        );
        assert_eq!(
            w.entities.hero_kit(0).unwrap().forced_move_lock_until,
            w.tick + 10
        );
    }

    #[test]
    fn guard_applies_loaded_turret_mitigation_after_the_active_cap() {
        let (mut w, _, enemy) = matchup(
            &LANCE,
            B,
            &[
                ("Turret Mitigation", 0.5, 0.25),
                ("Active Damage Reduction Cap", 0.9, 0.5),
            ],
        );
        let victim = w.entities.gameplay_index(enemy).unwrap();
        w.entities[victim].kind = Kind::Tower;
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        super::super::lance::raise_guard(&mut ctx, 1., 0., 2.);
        assert_eq!(w.lance_guard_multiplier(0, enemy, &mut events), 0.875);
    }

    #[test]
    fn impale_uses_loaded_recovery_only_on_whiff() {
        let (mut w, ..) = matchup(&LANCE, A, &[("Recovery Time (Whiff)", 0.7, 0.5)]);
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        super::super::land_lance_dash(
            &mut ctx,
            Position { x: 22., y: 0. },
            LanceLanding::Impale {
                rank: 2,
                damage: 50.,
                root_ticks: 10,
            },
        );
        assert_eq!(
            w.entities.hero_kit(0).unwrap().forced_move_lock_until,
            w.tick + 10
        );
    }

    #[test]
    fn hellfire_snapshots_the_loaded_burn_frequency() {
        let (w, ..) = release(&RINGO, C, &[("TicksPerSecond", 1., 4.)]);
        assert!(w.entities.spells::<KitEffect>().any(|e| matches!(
            e.kind,
            KitEffectKind::Homing {
                impact: HomingImpact::RingoHellfire { interval: 5, .. },
                ..
            }
        )));
    }

    fn hook_speed(hero: &HeroKitSpec, key: &str, native: f32) {
        let (w, ..) = release_at(hero, A, &[(key, native, 10.)], Some(EAST));
        let speeds: Vec<_> = w
            .entities
            .spells::<KitEffect>()
            .filter_map(|shot| match shot.kind {
                KitEffectKind::Projectile { speed_per_tick, .. } => Some(speed_per_tick),
                _ => None,
            })
            .collect();
        assert_eq!(speeds, [0.5]);
    }

    #[test]
    fn hook_and_chain_uses_loaded_shot_speed() {
        hook_speed(&CHURNWALKER, "Shot Speed", 22.);
    }

    #[test]
    fn wolfs_maw_uses_loaded_shot_speed() {
        hook_speed(&YATES, "SHOT_SPEED", 28.);
    }

    #[test]
    fn active_camo_starts_the_loaded_ready_window_after_arming() {
        let (mut w, ..) = matchup(&KESTREL, B, &[("TrapArmDuration", 1.2, 0.5)]);
        change_curve(
            &mut w,
            &KESTREL,
            B,
            "TrapReadyDuration",
            &[4., 5., 6., 7., 8.],
            2.,
        );
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        assert!(KESTREL.b.custom_exec.unwrap()(&mut ctx, B, 2, CastTarget::SelfCast).unwrap());
        let trap = w.entities.spells::<KitEffect>().find_map(|e| match e.kind {
            KitEffectKind::TrapZone {
                armed_at, end_tick, ..
            } => Some((armed_at, end_tick)),
            _ => None,
        });
        // Half a second to arm, then two seconds plus 0.01 per crystal power.
        assert_eq!(w.entities[0].item_stats.crystal, 150.);
        assert_eq!(trap, Some((w.tick + 10, w.tick + 80)));
    }
}
