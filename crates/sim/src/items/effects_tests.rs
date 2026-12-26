//! Comprehensive deterministic tests covering all T2/T3 active & passive items and consumables.

use crate::items::actives::{HEALING_FLASK_COOLDOWN_KEY, STORMGUARD_COOLDOWN_KEY};
use crate::items::vision_devices::VisionDeviceKind;
use crate::{
    AbilitySlot, BasicItem, CastTarget, Command, Event, ItemTarget, Kind, Position, TICK_HZ, World,
};
use crate::{CombatEvent, ItemEvent, NativeItemStat, ProgressionEvent};
use halcyon_data::GameData;
use halcyon_data::items::StoreSettings;

fn sim_room(seed: u64) -> World {
    let mut w = World::new(seed, 6);
    w.use_six_human_roster().ok();
    for idx in 0..w.entities.len() {
        if w.entities[idx].kind == Kind::Hero {
            w.entities.set_gold(idx, 50_000);
            let mut v = w.entities.vitals(idx);
            v.max_hp = 2000.;
            v.hp = 2000.;
            v.max_energy = 1000.;
            v.energy = 1000.;
            w.entities.set_vitals(idx, v);
            let e = &mut w.entities[idx];
            e.stats.armor = 0.;
            e.stats.shield = 0.;
        }
    }
    w
}

fn enable_all_store(w: &mut World) {
    w.shop.enable_all_store_for_test();
}

fn aral_room(seed: u64) -> World {
    let mut w = World::new(seed, 6);
    w.use_six_human_roster().unwrap();
    w.use_aral_lane().unwrap();
    enable_all_store(&mut w);
    for idx in 0..w.entities.len() {
        if w.entities[idx].kind == Kind::Hero {
            w.entities.set_gold(idx, 50_000);
        }
    }
    w
}

fn park_away_other_heroes(w: &mut World, active_ids: &[u32]) {
    for idx in 0..w.entities.len() {
        let e = &w.entities[idx];
        if e.kind == Kind::Hero && !active_ids.contains(&e.id) {
            w.entities.set_position(idx, Position { x: 950., y: 950. });
        }
    }
}

fn step_ticks(w: &mut World, ticks: u64) -> Vec<Event> {
    let mut out = Vec::new();
    for _ in 0..ticks {
        out.extend(w.step());
    }
    out
}

#[test]
fn ozo_amplifies_an_ally_equipped_fountain_and_crucible_but_excludes_passive_regeneration() {
    let data = GameData::builtin();
    let mut world = World::from_data(137, 2, data).unwrap();
    world.assign_teams(&[0, 0]).unwrap();
    world.enable_builtin_hero_kits();
    world.select_hero(0, "Ozo", data).unwrap();
    world.select_hero(1, "Baptiste", data).unwrap();
    let ozo = world.entities[0].id;
    let ally = world.entities[1].id;
    enable_all_store(&mut world);
    for index in 0..2 {
        world.entities.set_gold(index, 50_000);
    }
    world.purchase(ozo, BasicItem::Lifespring).unwrap();
    let fountain = world
        .purchase(ally, BasicItem::FountainOfRenewal)
        .unwrap()
        .granted;
    let crucible = world.purchase(ally, BasicItem::Crucible).unwrap().granted;

    for index in 0..2 {
        world.entities.set_level(index, 12);
        world
            .entities
            .set_position(index, Position { x: 25., y: 0. });
        let mut stats = world.entities[index].stats.physiology.unwrap();
        stats.hp_regen = 20.;
        stats.hp_regen_growth = 0.;
        world.entities[index].stats.physiology = Some(stats);
        let mut vitals = world.entities.vitals(index);
        vitals.max_hp = 4000.;
        vitals.hp = 2000.;
        world.entities.set_vitals(index, vitals);
    }

    let lifespring = world.shop.effect_rules.passive.lifespring_heal_pct;
    let events = world.step();
    let expected_regen = 1. + 1999. * lifespring / TICK_HZ as f32;
    for index in 0..2 {
        assert!((world.entities.hp(index) - 2000. - expected_regen).abs() < 0.001);
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::Combat(CombatEvent::Heal { .. })))
            .count(),
        2
    );

    let tick = world.tick;
    for index in 0..2 {
        world
            .entities
            .item_runtime_or_insert(index)
            .last_hero_combat_tick = Some(tick);
    }
    for instance in [crucible.instance, fountain.instance] {
        world
            .command(
                ally,
                Command::ActivateItem {
                    instance,
                    target: ItemTarget::SelfCast,
                },
            )
            .unwrap();
    }
    let ally_barrier = world.entities.shield_state(1).barrier;
    assert!(ally_barrier > 0.);
    assert!((world.entities.shield_state(0).barrier - ally_barrier * 1.30).abs() < 0.001);

    let healed = world.step();
    let received = |recipient| {
        healed
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::Heal {
                    source,
                    target,
                    amount,
                    ..
                }) if *source == ally && *target == recipient => Some(*amount),
                _ => None,
            })
            .unwrap()
    };
    assert!(received(ally) > 0.);
    assert!((received(ozo) - received(ally) * 1.30).abs() < 0.001);
}

#[test]
fn fountain_of_renewal_team_missing_hp_hot_capacitor_amp_and_range() {
    let mut w = sim_room(1);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 3, 5]);
    // Put heroes 1, 3, 5 (all Team 0 -> even indices 0, 2, 4 in Validation)
    let caster_pos = w.entities.position(0);
    w.entities.set_position(
        2,
        Position {
            x: caster_pos.x + 6.,
            y: caster_pos.y,
        },
    );
    w.entities.set_position(
        4,
        Position {
            x: caster_pos.x + 25.,
            y: caster_pos.y,
        },
    );

    let fountain = w.purchase(1, BasicItem::FountainOfRenewal).unwrap().granted;
    w.purchase(1, BasicItem::CapacitorPlate).unwrap();

    // Missing 50% HP on caster (id=1, max 2400+450? update based on current max_hp).
    let max0 = w.entities.max_hp(0);
    let max2 = w.entities.max_hp(2);
    let max4 = w.entities.max_hp(4);
    w.entities.set_hp(0, max0 * 0.5);
    w.entities.set_hp(2, max2 * 0.5);
    w.entities.set_hp(4, max4 * 0.5);
    // Mark in-combat so Lifespring does not mask Fountain HoT.
    w.entities.item_runtime_or_insert(0).last_hero_combat_tick = Some(w.tick);
    w.entities.item_runtime_or_insert(2).last_hero_combat_tick = Some(w.tick);
    w.entities.item_runtime_or_insert(4).last_hero_combat_tick = Some(w.tick);

    w.command(
        1,
        Command::ActivateItem {
            instance: fountain.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();

    // Capacitor Plate should grant ally #3 (+1.5 MS for 3.0s) immediately on heal/shield application.
    assert!(
        w.entities
            .item_runtime(2)
            .is_some_and(|rt| rt.capacitor_ms_bonus == 1.5)
    );

    // Cooldown prevents second activation right away.
    assert!(
        w.command(
            1,
            Command::ActivateItem {
                instance: fountain.instance,
                target: ItemTarget::SelfCast,
            },
        )
        .is_err()
    );

    let events = step_ticks(&mut w, 75);
    assert!(w.entities.hp(0) > max0 * 0.65);
    assert!(w.entities.hp(2) > max2 * 0.65);
    // Hero 5 was out of 12m range and stayed at 50%.
    assert!((w.entities.hp(4) - max4 * 0.5).abs() < 1e-3);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::Heal {
            source: 1,
            target: 3,
            ..
        })
    )));
}

#[test]
fn crucible_and_aegis_barriers_cc_immunity_and_distinct_cooldowns() {
    let mut w = sim_room(2);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 3, 5]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        2,
        Position {
            x: p0.x + 8.,
            y: p0.y,
        },
    );
    w.entities.set_position(
        4,
        Position {
            x: p0.x + 20.,
            y: p0.y,
        },
    );

    let crucible = w.purchase(1, BasicItem::Crucible).unwrap().granted;
    w.command(
        1,
        Command::ActivateItem {
            instance: crucible.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert!(w.entities.status(0).blocks_debuffs(w.tick));
    assert!(w.entities.status(2).blocks_debuffs(w.tick));
    assert!(!w.entities.status(4).blocks_debuffs(w.tick));
    assert!(
        w.command(
            1,
            Command::ActivateItem {
                instance: crucible.instance,
                target: ItemTarget::SelfCast,
            },
        )
        .is_err()
    );

    // Clear reflex and test Aegis 45s cooldown vs ReflexBlock 90s cooldown.
    w.entities.status_mut(0).reflex = None;
    let aegis = w.purchase(1, BasicItem::Aegis).unwrap().granted;
    w.command(
        1,
        Command::ActivateItem {
            instance: aegis.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert!(w.entities.status(0).blocks_debuffs(w.tick));
    assert!(
        w.entities
            .status(0)
            .reflex
            .is_some_and(|r| r.barrier >= 100.)
    );
    assert_eq!(
        w.entities[0].item_stats.reflex_ready,
        Some(w.tick + 45 * TICK_HZ)
    );

    w.tick = 45 * TICK_HZ;
    w.command(
        1,
        Command::ActivateItem {
            instance: aegis.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
}

#[test]
fn aral_war_treads_accelerates_living_allied_lane_units_in_range() {
    let mut w = aral_room(44);
    park_away_other_heroes(&mut w, &[1]);
    let team = w.entities[0].team;
    let pos = w.entities.position(0);
    let outside = Position {
        x: pos.x + 15.,
        ..pos
    };
    let boots = w.purchase(1, BasicItem::WarTreads).unwrap().granted;
    let ally = w.spawn_with_stats(team, Kind::Minion, w.stats[4], pos, false);
    let enemy = w.spawn_with_stats(1 - team, Kind::Minion, w.stats[4], pos, false);
    let distant = w.spawn_with_stats(team, Kind::Minion, w.stats[4], outside, false);
    let dead = w.spawn_with_stats(team, Kind::Minion, w.stats[4], pos, false);
    let dead_index = w.index(dead).unwrap();
    w.entities.set_hp(dead_index, 0.);
    let speed = |w: &World, id| w.actor_move_speed_snapshot(w.index(id).unwrap()).effective;
    let normal = speed(&w, ally);
    w.command(
        1,
        Command::ActivateItem {
            instance: boots.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert!(speed(&w, ally) > normal);
    for id in [enemy, distant, dead] {
        assert_eq!(speed(&w, id), normal);
    }
    let buffs: Vec<_> = w
        .step()
        .into_iter()
        .filter_map(|event| match event {
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == crate::SimBuffKind::WarTreadsSpeed =>
            {
                Some((buff.target, buff.source, buff.remaining_seconds))
            }
            _ => None,
        })
        .collect();
    assert_eq!(buffs, [(ally, 1, 3.), (1, 1, 3.)]);
    w.tick = 3 * TICK_HZ;
    assert_eq!(speed(&w, ally), normal);
}

#[test]
fn atlas_pauldron_delays_then_slows_attack_speed_and_reduces_wp_unless_blocked() {
    let mut w = sim_room(3);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2, 4]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        1,
        Position {
            x: p0.x + 3.0,
            y: p0.y,
        },
    );
    w.entities.set_position(
        3,
        Position {
            x: p0.x + 3.0,
            y: p0.y,
        },
    );
    // Give hero 4 active Reflex Block during detonation.
    w.entities.status_mut(3).reflex = Some(crate::heroes::native::reflex::Active {
        until: 40,
        barrier: 200.,
        effect: 0,
    });
    w.entities.sync_shield_state(3, w.tick);
    w.entities[1].stats.weapon = 100.;
    let base_interval = w.basic_attack_interval(1, 0.);

    let atlas = w.purchase(1, BasicItem::AtlasPauldron).unwrap().granted;
    w.command(
        1,
        Command::ActivateItem {
            instance: atlas.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    // Before 0.8s (16 ticks), Atlas has not detonated yet.
    step_ticks(&mut w, 15);
    assert_eq!(w.basic_attack_interval(1, 0.), base_interval);

    // After 0.8s detonation, hero 2 is debuffed, hero 4 blocked it.
    step_ticks(&mut w, 2);
    assert!(w.basic_attack_interval(1, 0.) >= base_interval * 2);
    assert_eq!(w.basic_attack_interval(3, 0.), base_interval);

    // WP damage from hero 2 is reduced by 30%.
    let mut events = Vec::new();
    let hp_before = w.entities.hp(0);
    w.hurt_basic(
        2,
        1,
        0,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut events,
    );
    assert!((hp_before - w.entities.hp(0) - 70.).abs() < 1e-3);
}

#[test]
fn a_second_war_treads_wearer_replaces_the_first_sprint() {
    let mut w = sim_room(4);
    let mut events = Vec::new();
    for source in [1, 3] {
        let buff = w.apply_item_sprint(
            0,
            source,
            crate::SimBuffKind::WarTreadsSpeed,
            3.,
            3 * TICK_HZ,
        );
        w.emit_sim_buff_applied(buff, &mut events);
        w.tick += TICK_HZ;
    }
    assert!(matches!(events.as_slice(), [
        Event::Combat(CombatEvent::BuffApplied { buff:first, .. }),
        Event::Combat(CombatEvent::BuffRemoved { timed_out:false, .. }),
        Event::Combat(CombatEvent::BuffApplied { buff:second, .. })
    ] if first.source == 1 && second.source == 3 && second.remaining_seconds == 3.));
}

#[test]
fn overlapping_boot_sprints_retain_both_sources_and_expire_independently() {
    use crate::SimBuffKind;
    let mut world = sim_room(4);
    enable_all_store(&mut world);
    let boots = world.purchase(1, BasicItem::JourneyBoots).unwrap().granted;
    let treads = world.purchase(3, BasicItem::WarTreads).unwrap().granted;
    let pos = world.entities.position(0);
    world.entities.set_position(2, pos);
    let activate = |instance| Command::ActivateItem {
        instance,
        target: ItemTarget::SelfCast,
    };
    world.command(1, activate(boots.instance)).unwrap();
    world.tick += 1;
    world.command(3, activate(treads.instance)).unwrap();
    let active = |world: &World| {
        world
            .active_actor_buffs(1)
            .into_iter()
            .filter(|b| {
                matches!(
                    b.kind,
                    SimBuffKind::JourneyBootsSprint | SimBuffKind::WarTreadsSpeed
                )
            })
            .collect::<Vec<_>>()
    };
    let snapshot = active(&world);
    assert_eq!(snapshot.len(), 2);
    assert_ne!(snapshot[0].instance, snapshot[1].instance);
    assert_eq!(
        (snapshot[0].kind, snapshot[0].source),
        (SimBuffKind::JourneyBootsSprint, 1)
    );
    assert_eq!(
        (snapshot[1].kind, snapshot[1].source),
        (SimBuffKind::WarTreadsSpeed, 3)
    );
    assert_eq!(snapshot[0].remaining_seconds, 1.95);
    assert_eq!(snapshot[1].remaining_seconds, 3.0);
    assert_eq!(
        world.entities[0].item_stats.active_sprint_speed(world.tick),
        3.0
    );
    world.tick = 2 * TICK_HZ;
    let remaining = active(&world);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].instance, snapshot[1].instance);
    assert_eq!(remaining[0].remaining_seconds, 1.05);
    world.tick = 3 * TICK_HZ + 1;
    assert!(active(&world).is_empty());
}

#[test]
fn boots_actives_travel_passive_journey_combat_cd_war_treads_and_teleport_boots() {
    let mut w = sim_room(4);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2, 3, 5]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        2,
        Position {
            x: p0.x + 5.,
            y: p0.y,
        },
    );
    w.entities.set_position(
        4,
        Position {
            x: p0.x + 20.,
            y: p0.y,
        },
    );

    // Travel Boots: +0.3 base + +0.5 out-of-combat Travel passive.
    let travel = w.purchase(1, BasicItem::TravelBoots).unwrap().granted;
    assert_eq!(w.entities[0].item_stats.boot_speed, 0.3);
    assert_eq!(
        crate::items::actives::extra_move_speed(
            &w.entities[0],
            w.entities.item_runtime(0),
            &w.shop,
            w.tick
        ),
        0.5
    );
    // Enemy hero damage cancels Travel passive for 5s.
    w.hurt(
        2,
        1,
        0,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert_eq!(
        crate::items::actives::extra_move_speed(
            &w.entities[0],
            w.entities.item_runtime(0),
            &w.shop,
            w.tick
        ),
        0.0
    );
    w.tick += 5 * TICK_HZ;
    assert_eq!(
        crate::items::actives::extra_move_speed(
            &w.entities[0],
            w.entities.item_runtime(0),
            &w.shop,
            w.tick
        ),
        0.5
    );

    // Halcyon Chargers active sprint.
    w.sell_item(1, travel.instance).unwrap();
    let halcyon = w.purchase(1, BasicItem::HalcyonChargers).unwrap().granted;
    w.command(
        1,
        Command::ActivateItem {
            instance: halcyon.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert_eq!(w.entities[0].item_stats.sprint_speed, 3.0);
    assert_eq!(w.entities[0].item_stats.sprint_until, w.tick + 3 * TICK_HZ);

    // Journey Boots combat cooldown cap to 30s on enemy hero damage.
    w.tick += 50 * TICK_HZ;
    w.sell_item(1, halcyon.instance).unwrap();
    let journey = w.purchase(1, BasicItem::JourneyBoots).unwrap().granted;
    w.command(
        1,
        Command::ActivateItem {
            instance: journey.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert_eq!(w.entities[0].item_stats.sprint_ready, w.tick + 60 * TICK_HZ);
    w.entities.set_position(1, p0);
    w.hurt(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert_eq!(w.entities[0].item_stats.sprint_ready, w.tick + 30 * TICK_HZ);

    // War Treads grants +3.0 MS to nearby allies in 12m.
    w.sell_item(1, journey.instance).unwrap();
    let treads = w.purchase(1, BasicItem::WarTreads).unwrap().granted;
    w.command(
        1,
        Command::ActivateItem {
            instance: treads.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert!(w.entities[2].item_stats.sprint_until > w.tick);
    assert_eq!(w.entities[2].item_stats.sprint_speed, 3.0);
    assert!(w.entities[4].item_stats.sprint_until <= w.tick);

    // Teleport Boots channels 2.5s, shields allied structure 600, teleports + grants speed, cancels on MoveTo.
    w.sell_item(1, treads.instance).unwrap();
    let tp = w.purchase(1, BasicItem::TeleportBoots).unwrap().granted;
    let tower_idx = w
        .entities
        .iter()
        .position(|e| e.team == 0 && e.kind == Kind::Tower)
        .unwrap();
    let tower_id = w.entities[tower_idx].id;
    let tower_pos = w.entities.position(tower_idx);
    w.entities.set_position(0, Position { x: p0.x, y: p0.y });
    w.command(
        1,
        Command::ActivateItem {
            instance: tp.instance,
            target: ItemTarget::Entity(tower_id),
        },
    )
    .unwrap();
    assert_eq!(w.entities.status(tower_idx).barrier, 600.);
    // Move order cancels teleport channel cleanly.
    w.command(
        1,
        Command::MoveTo(Position {
            x: p0.x + 1.,
            y: p0.y,
        }),
    )
    .unwrap();
    assert!(
        w.entities
            .item_runtime(0)
            .is_some_and(|rt| rt.teleport_channel.is_none())
    );

    // Wait cooldown and finish full channel.
    w.tick += 150 * TICK_HZ;
    w.command(
        1,
        Command::ActivateItem {
            instance: tp.instance,
            target: ItemTarget::Entity(tower_id),
        },
    )
    .unwrap();
    step_ticks(&mut w, 50);
    assert_eq!(w.entities.position(0), tower_pos);
    assert!(w.entities[0].item_stats.sprint_until > w.tick);
}

#[test]
fn capacitor_plate_protector_contract_and_rooks_decree() {
    let mut w = sim_room(5);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2, 3]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        1,
        Position {
            x: p0.x + 1.5,
            y: p0.y,
        },
    );
    w.entities.set_position(
        2,
        Position {
            x: p0.x + 4.0,
            y: p0.y,
        },
    );

    w.purchase(1, BasicItem::ProtectorContract).unwrap();
    w.purchase(1, BasicItem::CapacitorPlate).unwrap();
    w.entities.set_energy(0, 1000.);
    w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
    w.command(
        1,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(2),
        },
    )
    .unwrap();
    step_ticks(&mut w, 12);
    // Next basic hit on enemy hero grants 150 * 1.15 = 172.5 barrier to nearby allies.
    w.basic_hit(
        1,
        0,
        1,
        20.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((w.entities.status(2).barrier - 172.5).abs() < 1e-2);
    assert!(
        w.entities
            .item_runtime(2)
            .is_some_and(|rt| rt.capacitor_ms_bonus == 1.5)
    );

    // Upgrade to Rook's Decree: grants (150 + 0.15 * bonus_hp) * 1.15 barrier on 10s cd.
    w.purchase(1, BasicItem::RooksDecree).unwrap();
    w.tick += 15 * TICK_HZ;
    *w.entities.cooldown_mut(0) = [0; 3];
    w.entities.set_energy(0, 1000.);
    {
        let s2 = w.entities.status_mut(2);
        s2.barrier = 0.;
        s2.barrier_until = 0;
    }
    w.entities.sync_shield_state(2, w.tick);
    w.command(
        1,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(2),
        },
    )
    .unwrap();
    step_ticks(&mut w, 12);
    let expected = (150. + 0.15 * w.entities.bonus_hp(0)) * 1.15;
    w.basic_hit(
        1,
        0,
        1,
        20.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((w.entities.status(2).barrier - expected).abs() < 1e-1);
}

#[test]
fn attack_form_matches_all_base_profiles_including_both_spears_and_the_beam() {
    use halcyon_data::{EntityTemplate, HERO_BASIC_ATTACKS};
    let mut w = sim_room(6);
    let data = GameData::builtin();
    for profile in HERO_BASIC_ATTACKS {
        let id = profile.template.as_raw();
        let unit = data
            .combat_content()
            .units()
            .find(|unit| unit.entity_type_id == Some(id))
            .unwrap_or_else(|| panic!("missing range for {:?}", profile.template));
        w.entities[0].type_id = id;
        w.entities[0].stats.range = unit.range;
        assert_eq!(
            w.uses_ranged_basic(0),
            profile.projectile.is_some() || profile.template == EntityTemplate::Varya,
            "{:?}",
            profile.template
        );
    }
}

#[test]
fn active_and_passive_slows_share_the_attack_form_and_keep_their_source() {
    for (name, factor) in [
        ("Lance", 0.65),
        ("Leo", 0.65),
        ("Varya", 0.8),
        ("Ringo", 0.8),
    ] {
        for item in [BasicItem::DragonbloodContract, BasicItem::Shiversteel] {
            let mut w = sim_room(6);
            enable_all_store(&mut w);
            w.select_hero(0, name, GameData::builtin()).unwrap();
            let instance = w.purchase(1, item).unwrap().granted.instance;
            let origin = w.entities.position(0);
            w.entities.set_position(
                1,
                Position {
                    x: origin.x + 1.,
                    y: origin.y,
                },
            );
            let check = |w: &World| {
                let active = w.entities.status(1).generic_slow(w.tick).unwrap();
                assert_eq!(active.source, 1);
                assert!((active.factor - factor).abs() < 1e-5, "{name} {item:?}");
                assert_eq!(w.entities.status(1).generic_slow(active.until), None);
            };
            w.basic_hit(1, 0, 1, 10., crate::DamageSchool::Weapon, &mut Vec::new());
            check(&w);
            if item == BasicItem::Shiversteel {
                w.entities.status_mut(1).clear_slow();
                w.command(
                    1,
                    Command::ActivateItem {
                        instance,
                        target: ItemTarget::Entity(2),
                    },
                )
                .unwrap();
                check(&w);
            }
        }
    }
}

#[test]
fn shiversteel_and_dragonblood_contract_slows() {
    let mut w = sim_room(6);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        1,
        Position {
            x: p0.x + 2.0,
            y: p0.y,
        },
    );
    w.entities[0].stats.range = 2.0; // Melee

    let dbc = w
        .purchase(1, BasicItem::DragonbloodContract)
        .unwrap()
        .granted;
    w.basic_hit(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((w.entities.status(1).active_slow_factor(w.tick) - 0.65).abs() < 1e-5);

    // Dragonblood Contract has 6s cooldown.
    w.tick += 2 * TICK_HZ;
    w.entities.status_mut(1).clear_slow();
    w.basic_hit(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.status(1).generic_slow_until(), 0);

    // Shiversteel slows on every basic hit with no cooldown + supports active slow.
    w.sell_item(1, dbc.instance).unwrap();
    let shiver = w.purchase(1, BasicItem::Shiversteel).unwrap().granted;
    w.basic_hit(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((w.entities.status(1).active_slow_factor(w.tick) - 0.65).abs() < 1e-5);
    w.tick += 2 * TICK_HZ;
    w.basic_hit(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!(w.entities.status(1).generic_slow_until() > w.tick);

    w.entities.status_mut(1).clear_slow();
    w.command(
        1,
        Command::ActivateItem {
            instance: shiver.instance,
            target: ItemTarget::Entity(2),
        },
    )
    .unwrap();
    assert!(w.entities.status(1).generic_slow_until() > w.tick);
}

#[test]
fn vision_items_flare_flaregun_contraption_pak_tuff_superscout_and_trap_damage() {
    let mut w = aral_room(7);
    let p0 = w.entities.position(0);
    let flare_spot = Position {
        x: p0.x + 5.,
        y: p0.y,
    };
    w.entities.set_position(1, flare_spot);

    // ScoutPak (+1 max charge, -30s cooldown) + ScoutTuff (+1 hit, +30s lifespan) + SuperScout2000.
    let pak = w.purchase(1, BasicItem::ScoutPak).unwrap().granted;
    let cam = Command::DeployVisionTotem {
        instance: 2001,
        point: p0,
    };
    // One adjusted ARAL charge plus one from Scout Pak.
    w.command(1, cam).unwrap();
    w.command(1, cam).unwrap();
    assert!(w.command(1, cam).is_err());

    // SuperScout2000 (+3 charges, -60s cd, +3 hits, +60s life) + ScoutTrap reveal + Flare.
    w.sell_item(1, pak.instance).unwrap();
    let super_scout = w.purchase(1, BasicItem::SuperScout2000).unwrap().granted;
    w.tick += 110 * TICK_HZ; // The first charge uses the Scout Pak period.
    w.command(1, cam).unwrap();
    let cam_id = w.vision_devices().last().unwrap().id;
    // Extra 3 hits => takes 8 hits total to destroy before stealth (40 ticks)!
    let enemy_ids = [2u32, 4, 6];
    for &eid in &enemy_ids {
        let idx = w.index(eid).unwrap();
        w.entities.set_position(idx, p0);
    }
    for hit in 0..8 {
        if hit == 3 || hit == 6 {
            w.tick += 19;
        }
        let eid = enemy_ids[hit % 3];
        w.command(eid, Command::HitScoutCam { device: cam_id })
            .unwrap();
        if hit < 7 {
            assert!(w.vision_devices().any(|v| v.id == cam_id));
        }
    }
    assert!(!w.vision_devices().any(|v| v.id == cam_id));
    let e1 = &w.entities[1];
    let e1_home = w.layout.home(e1.id, e1.team, e1.kind);
    w.entities.set_position(1, e1_home);

    // Enemy buys ScoutTrap at base, walks to flare_spot, places it, and Hero 1 fires SuperScout2000 Flare.
    let trap = w.purchase(2, BasicItem::ScoutTrap).unwrap().granted;
    w.entities.set_position(1, flare_spot);
    w.command(
        2,
        Command::DeployScoutTrap {
            instance: trap.instance,
        },
    )
    .unwrap();
    w.command(
        1,
        Command::ActivateItem {
            instance: super_scout.instance,
            target: ItemTarget::Point(flare_spot),
        },
    )
    .unwrap();
    assert!(
        w.vision_devices()
            .any(|v| v.kind == VisionDeviceKind::Flare)
    );
    assert!(
        w.vision_devices()
            .any(|v| v.kind == VisionDeviceKind::ScoutTrap && v.revealed)
    );
    assert!(w.entities.status(1).reveal_until > w.tick);

    // Contraption places ScoutTrap on SelfCast and Flare at range.
    let contraption = w.purchase(1, BasicItem::Contraption).unwrap().granted;
    let traps_before = w
        .vision_devices()
        .filter(|v| v.kind == VisionDeviceKind::ScoutTrap && v.team == 0)
        .count();
    w.command(
        1,
        Command::ActivateItem {
            instance: contraption.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    let traps_after = w
        .vision_devices()
        .filter(|v| v.kind == VisionDeviceKind::ScoutTrap && v.team == 0)
        .count();
    assert_eq!(traps_after, traps_before + 1);

    w.tick += 5 * TICK_HZ;
    let flares_before = w
        .vision_devices()
        .filter(|v| v.kind == VisionDeviceKind::Flare)
        .count();
    w.command(
        1,
        Command::ActivateItem {
            instance: contraption.instance,
            target: ItemTarget::Point(flare_spot),
        },
    )
    .unwrap();
    assert_eq!(
        w.vision_devices()
            .filter(|v| v.kind == VisionDeviceKind::Flare)
            .count(),
        flares_before + 1
    );

    // Consumable Flare, FlareLoader, Flaregun, and ScoutTuff.
    let mut non_aral = sim_room(8);
    enable_all_store(&mut non_aral);
    let np0 = non_aral.entities.position(0);
    let fl = non_aral.purchase(1, BasicItem::Flare).unwrap().granted;
    non_aral
        .command(
            1,
            Command::ActivateItem {
                instance: fl.instance,
                target: ItemTarget::Point(Position {
                    x: np0.x + 8.,
                    y: np0.y,
                }),
            },
        )
        .unwrap();
    assert!(non_aral.entities[0].inventory.is_empty());

    let loader = non_aral
        .purchase(1, BasicItem::FlareLoader)
        .unwrap()
        .granted;
    non_aral.tick += 10 * TICK_HZ;
    non_aral
        .command(
            1,
            Command::ActivateItem {
                instance: loader.instance,
                target: ItemTarget::Point(Position {
                    x: np0.x + 4.,
                    y: np0.y,
                }),
            },
        )
        .unwrap();
    let gun = non_aral.purchase(1, BasicItem::Flaregun).unwrap().granted;
    non_aral.tick += 10 * TICK_HZ;
    non_aral
        .command(
            1,
            Command::ActivateItem {
                instance: gun.instance,
                target: ItemTarget::Point(Position {
                    x: np0.x + 5.,
                    y: np0.y,
                }),
            },
        )
        .unwrap();
    let tuff = non_aral.purchase(1, BasicItem::ScoutTuff).unwrap().granted;
    non_aral.tick += 10 * TICK_HZ;
    non_aral
        .command(
            1,
            Command::ActivateItem {
                instance: tuff.instance,
                target: ItemTarget::Point(Position {
                    x: np0.x + 6.,
                    y: np0.y,
                }),
            },
        )
        .unwrap();
}

#[test]
fn aral_power_items_publish_grouped_decay_and_only_clear_the_last_copy_on_sale() {
    use crate::ecs::score::DamageSchool;
    for (kind, power, delay, drop) in [
        (BasicItem::BreakingPoint, 5., 3, 5),
        (BasicItem::DragonsEye, 10., 5, 3),
    ] {
        let mut w = aral_room(89);
        let target = (1..6)
            .find(|&i| w.entities[i].team != w.entities[0].team)
            .unwrap();
        w.entities[0].stats.range = 2.;
        let mut hp = w.entities.vitals(target);
        hp.max_hp = 50_000.;
        hp.hp = hp.max_hp;
        w.entities.set_vitals(target, hp);
        let first = w.purchase(1, kind).unwrap().granted;
        let second = w.purchase(1, kind).unwrap().granted;
        let stacks = |events: &[Event]| {
            events
                .iter()
                .filter_map(|ev| match *ev {
                    Event::Item(ItemEvent::EquipmentStacks {
                        actor: 1,
                        kind: item,
                        count,
                        delta,
                    }) if item == kind => Some((count, delta)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for k in 0..8 {
            let mut events = vec![];
            w.tick = u64::from(k) * TICK_HZ;
            if kind == BasicItem::BreakingPoint {
                w.basic_hit(
                    1,
                    0,
                    target,
                    100. + 5. * f32::from(k),
                    DamageSchool::Weapon,
                    &mut events,
                );
            } else {
                w.hurt(1, 0, target, 50., DamageSchool::Crystal, &mut events);
            }
            assert_eq!(stacks(&events), [(k + 1, power)], "{kind:?}");
        }
        assert_eq!(w.item_power_stacks(1, kind), 8);
        assert_eq!(
            w.sell_item(1, first.instance).unwrap().removed_power_stacks,
            None
        );
        let mut events = w.apply_true_damage(1, 1_000_000.);
        assert_eq!(w.entities.hp(0), 0.);
        assert_eq!(w.item_power_stacks(1, kind), 8);
        assert!(stacks(&events).is_empty());
        w.tick += delay * TICK_HZ - 1;
        super::passives::advance_passives(&mut w, &mut events);
        assert!(stacks(&events).is_empty());
        w.tick += 1;
        super::passives::advance_passives(&mut w, &mut events);
        assert_eq!(stacks(&events), [(8 - drop, -f32::from(drop) * power)]);
        w.tick += TICK_HZ - 1;
        super::passives::advance_passives(&mut w, &mut events);
        assert_eq!(stacks(&events).len(), 1);
        assert_eq!(w.item_power_stacks(1, kind), 8 - drop);
        let sale = w.sell_item(1, second.instance).unwrap();
        assert_eq!(sale.removed_power_stacks.unwrap().get(), 8 - drop);
        // The sale carries the removal; a stack event too would subtract it twice.
        assert!(stacks(&w.pending_item_events).is_empty());
        assert_eq!(w.item_power_stacks(1, kind), 0);
    }
}

#[test]
fn breaking_point_uses_melee_steps_for_lances_spear_and_ranged_steps_for_varyas_beam() {
    for (name, stacks) in [("Lance", 2), ("Varya", 1)] {
        let mut w = sim_room(6);
        enable_all_store(&mut w);
        w.select_hero(0, name, GameData::builtin()).unwrap();
        w.purchase(1, BasicItem::BreakingPoint).unwrap();
        // Two stacks cost 100 + 105 melee or 100 + 110 ranged.
        w.basic_hit(1, 0, 1, 205., crate::DamageSchool::Weapon, &mut Vec::new());
        assert_eq!(
            w.entities.item_runtime(0).unwrap().bp_stacks,
            stacks,
            "{name}"
        );
    }
}

#[test]
fn breaking_point_and_dragons_eye_stacking_decay_and_sale_cleanup() {
    let mut w = sim_room(9);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2]);
    {
        let mut v = w.entities.vitals(1);
        v.max_hp = 20_000.;
        v.hp = 20_000.;
        w.entities.set_vitals(1, v);
    }
    w.entities[0].stats.range = 2.0; // Melee: 100 + 5*k per stack

    let bp = w.purchase(1, BasicItem::BreakingPoint).unwrap().granted;
    let base_wp = w.entities[0].stats.weapon;
    // 205 damage gains 2 stacks (100 + 105 = 205 => +10 WP).
    w.basic_hit(
        1,
        0,
        1,
        205.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.item_runtime(0).unwrap().bp_stacks, 2);
    assert!((w.entities[0].stats.weapon - (base_wp + 10.)).abs() < 1e-3);

    // Wait 3.0s decay start + 0.4s (decays 2 stacks at 5/sec).
    step_ticks(&mut w, 68);
    assert_eq!(w.entities.item_runtime(0).unwrap().bp_stacks, 0);
    assert!((w.entities[0].stats.weapon - base_wp).abs() < 1e-3);

    // Re-stack then sell removes WP bonus cleanly.
    w.basic_hit(
        1,
        0,
        1,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.item_runtime(0).unwrap().bp_stacks, 1);
    w.sell_item(1, bp.instance).unwrap();
    assert_eq!(w.entities.item_runtime(0).unwrap().bp_stacks, 0);
    assert!((w.entities[0].stats.weapon - (base_wp - 50.)).abs() < 1e-3);

    // Dragon's Eye: +10 CP/sec up to 15 stacks, holds 5s, decays 3/sec.
    let de = w.purchase(1, BasicItem::DragonsEye).unwrap().granted;
    let base_cp = w.entities[0].item_stats.crystal;
    for sec in 0..3 {
        w.tick = (100 + sec) * TICK_HZ;
        w.hurt(
            1,
            0,
            1,
            50.,
            crate::ecs::score::DamageSchool::Crystal,
            &mut Vec::new(),
        );
    }
    assert_eq!(w.entities.item_runtime(0).unwrap().de_stacks, 3);
    assert!((w.entities[0].item_stats.crystal - (base_cp + 30.)).abs() < 1e-3);

    // After 5s hold + 1s decay => loses 3 stacks.
    step_ticks(&mut w, 6 * TICK_HZ);
    assert_eq!(w.entities.item_runtime(0).unwrap().de_stacks, 0);
    assert!((w.entities[0].item_stats.crystal - base_cp).abs() < 1e-3);

    w.hurt(
        1,
        0,
        1,
        50.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.item_runtime(0).unwrap().de_stacks, 1);
    w.sell_item(1, de.instance).unwrap();
    assert_eq!(w.entities[0].item_stats.crystal, 0.);
}

#[test]
fn aftershock_spellfire_frostburn_and_clockwork_ability_passives() {
    let mut w = sim_room(10);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        1,
        Position {
            x: p0.x + 2.,
            y: p0.y,
        },
    );
    {
        let mut v = w.entities.vitals(1);
        v.max_hp = 2000.;
        v.hp = 2000.;
        w.entities.set_vitals(1, v);
    }

    w.purchase(1, BasicItem::Aftershock).unwrap();
    w.purchase(1, BasicItem::Spellfire).unwrap();
    w.purchase(1, BasicItem::Frostburn).unwrap();
    w.purchase(1, BasicItem::Clockwork).unwrap();

    // Put slot B & C on 20s cooldown to verify Clockwork 10% cooldown reduction (2s).
    let tick = w.tick;
    let cds = w.entities.cooldown_mut(0);
    cds[1] = tick + 20 * TICK_HZ;
    cds[2] = tick + 20 * TICK_HZ;
    w.command(1, Command::Learn(AbilitySlot::A)).unwrap();
    w.entities.set_hp(0, 1000.);
    w.command(
        1,
        Command::Cast {
            slot: AbilitySlot::A,
            target: CastTarget::Entity(2),
        },
    )
    .unwrap();
    step_ticks(&mut w, 12);

    // Aftershock should be armed; Frostburn slow & Spellfire Mortal Wounds/burn active; Clockwork refunded 2s.
    assert!(w.entities.item_runtime(0).unwrap().aftershock_armed_until > w.tick);
    assert!(w.entities.status(1).generic_slow_until() > w.tick);
    // Ringo A applies its own stronger slow; verify Frostburn's exact 25% slow (factor 0.75) on a non-slowing ability hit.
    w.entities.status_mut(1).clear_slow();
    w.hurt(
        1,
        0,
        1,
        50.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert!(w.entities.status(1).generic_slow_until() > w.tick);
    assert!((w.entities.status(1).active_slow_factor(w.tick) - 0.75).abs() < 1e-4);
    assert!(w.entities.item_runtime(1).unwrap().mortal_wounds_until > w.tick);
    assert!(w.entities.item_runtime(1).unwrap().spellfire_burn.is_some());
    assert!(w.entities.cooldown(0)[1] <= w.tick + 18 * TICK_HZ);

    // Trigger Aftershock next basic: 10% target max HP (200 crystal damage) + 25% lifesteal (50 HP).
    let hp_before = w.entities.hp(1);
    let atk_before = w.entities.hp(0);
    w.basic_hit(
        1,
        0,
        1,
        0.01,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    let delta_target = hp_before - w.entities.hp(1);
    assert!((delta_target - 200.).abs() < 1.0);
    assert!(w.entities.hp(0) > atk_before + 45.);

    // Spellfire burn ticks over 3s.
    let pre_burn = w.entities.hp(1);
    step_ticks(&mut w, 3 * TICK_HZ + 5);
    assert!(w.entities.hp(1) < pre_burn - 50.);

    // Verify Spellfire ignores lane minions.
    let minion = w.spawn_with_stats(1, Kind::Minion, w.stats[4], p0, false);
    let m_idx = w.index(minion).unwrap();
    w.hurt(
        1,
        0,
        m_idx,
        50.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert!(w.entities.item_runtime(m_idx).is_none());
}

#[test]
fn aral_capacitor_barriers_amplify_self_and_gate_each_ally_from_the_last_speed_grant() {
    use crate::heroes::engine::HeroKitContext;
    let mut world = World::new(95, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_aral_lane().unwrap();
    enable_all_store(&mut world);
    world.entities.set_gold(0, 50_000);
    let plate = world
        .purchase(1, BasicItem::CapacitorPlate)
        .unwrap()
        .granted;
    let raw = 1773.92 * 0.625;
    let shield = |world: &mut World, target| {
        HeroKitContext::new(world, &mut vec![], 0).grant_barrier(target, raw, 2., None);
        world.entities.status(target).barrier
    };
    assert!((shield(&mut world, 0) - 1275.0051).abs() < 0.001);
    assert!(world.capacitor_barrier(1, 1).is_none());
    // Every ally barrier in ARAL 00, timed from #11047 at 20 Hz. The
    // failures at #26806 and #26809 do not extend either lockout.
    let mut speeds = 0;
    for (tick, id, expected) in [
        (0, 5, true),
        (0, 3, true),
        (1233, 5, true),
        (1233, 3, true),
        (1433, 5, false),
        (1433, 3, false),
        (1699, 5, true),
        (1699, 3, true),
        (2314, 5, true),
        (2314, 3, true),
        (3375, 5, true),
        (3766, 3, true),
        (4058, 3, false),
        (4252, 5, true),
        (4442, 5, false),
        (5890, 5, true),
        (5890, 3, true),
        (6063, 5, false),
        (6063, 3, false),
        (6364, 5, true),
        (7319, 5, true),
        (7319, 3, true),
        (7524, 5, false),
        (7524, 3, false),
        (7741, 5, true),
        (7741, 3, true),
        (7913, 5, false),
        (7913, 3, false),
        (8263, 3, true),
    ] {
        world.tick = tick;
        let index = (id - 1) as usize;
        assert!((shield(&mut world, index) - 1275.0051).abs() < 0.001);
        let proc = world.capacitor_barrier(1, id).unwrap();
        assert_eq!(proc.lockout_ticks, 15 * TICK_HZ);
        assert_eq!(proc.speed_ticks, expected.then_some(3 * TICK_HZ));
        let active = world
            .entities
            .item_runtime(index)
            .is_some_and(|rt| rt.capacitor_ms_until > tick && rt.capacitor_ms_bonus == 1.5);
        assert_eq!(active, expected);
        speeds += usize::from(active);
    }
    assert_eq!(speeds, 19);
    world.tick += 16 * TICK_HZ;
    world.sell_item(1, plate.instance).unwrap();
    assert_eq!(shield(&mut world, 2), raw);
    assert_eq!(world.capacitor_barrier(1, 3), None);
}

#[test]
fn aral_stormcrown_upgrade_delivers_true_damage_before_marker_and_weapon_vamp() {
    use crate::{AttackItem, AttackItemState, DamageSchool, ImpactEffect};
    for kind in [Kind::Hero, Kind::Minion, Kind::Tower, Kind::Crystal] {
        let mut w = aral_room(100);
        let victim = (1..6)
            .find(|&i| w.entities[i].team != w.entities[0].team)
            .unwrap();
        w.entities[victim].kind = kind;
        w.entities.set_max_hp(victim, 5000.);
        w.entities.set_hp(victim, 5000.);
        w.entities.set_level(0, 12);
        w.purchase(1, BasicItem::StormguardBanner).unwrap();
        let mut out = Vec::new();
        let strike = |world: &mut World, out: &mut Vec<Event>| {
            world.basic_hit(1, 0, victim, 100., DamageSchool::Weapon, out)
        };
        strike(&mut w, &mut out);
        assert_eq!(w.entities.hp(victim), 4900.);
        assert_eq!(w.aral_attack_items(1).count(), 0);
        let crown = w.purchase(1, BasicItem::Stormcrown).unwrap().granted;
        w.purchase(1, BasicItem::SerpentMask).unwrap();
        w.entities.set_hp(0, 100.);
        out.clear();
        strike(&mut w, &mut out);
        let mut hits = Vec::new();
        let mut numbers = Vec::new();
        for ev in &out {
            match *ev {
                Event::Item(ItemEvent::AttackItem { change, .. })
                    if change.item == AttackItem::Stormcrown =>
                {
                    hits.push(match change.state {
                        AttackItemState::Cooldown { remaining_ticks }
                            if remaining_ticks == 6 * TICK_HZ =>
                        {
                            "set"
                        }
                        AttackItemState::Spent {
                            target,
                            hit_effect: Some(id),
                        } if id == change.instance && target == w.entities[victim].id => "334",
                        _ => panic!("{change:?}"),
                    });
                }
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    effect: ImpactEffect::StormguardHit,
                    amount,
                    ..
                }) => {
                    hits.push("true");
                    assert_eq!(amount.to_bits(), 0x433b_7fcf);
                }
                Event::Combat(CombatEvent::Damage { source: 1, .. }) => hits.push("weapon"),
                Event::Combat(CombatEvent::Heal {
                    target: 1, amount, ..
                }) => {
                    hits.push("heal");
                    numbers.push(amount);
                }
                _ => {}
            }
        }
        if matches!(kind, Kind::Hero | Kind::Minion) {
            assert_eq!(hits, ["set", "weapon", "true", "heal", "334", "heal"]);
            assert!((numbers[0] - 28.12489).abs() < 0.001);
            assert!((numbers[1] - if kind == Kind::Hero { 40. } else { 15. }).abs() < 0.001);
        } else {
            assert_eq!(hits, ["set", "weapon", "true", "334"]);
        }
        let initial = w.aral_attack_items(1).next().unwrap();
        w.tick += 6 * TICK_HZ - 1;
        out.clear();
        strike(&mut w, &mut out);
        assert!(
            !out.iter()
                .any(|ev| matches!(ev, Event::Item(ItemEvent::AttackItem { .. })))
        );
        assert_eq!(
            w.aral_attack_items(1).next().unwrap().state,
            AttackItemState::Cooldown { remaining_ticks: 1 }
        );
        w.tick += 1;
        strike(&mut w, &mut out);
        assert_ne!(
            w.aral_attack_items(1).next().unwrap().instance,
            initial.instance
        );
        w.sell_item(1, crown.instance).unwrap();
        assert_eq!(w.aral_attack_items(1).count(), 0);
    }
}

#[test]
fn aral_vamp_uses_the_highest_rate_once_and_spends_only_the_matching_hero_meter() {
    use crate::DamageSchool::{Crystal, True, Weapon};
    use BasicItem::{BarbedNeedle, BookOfEulogies, EveOfHarvest, PoisonedShiv, SerpentMask};
    for (items, base) in [
        (&[BookOfEulogies][..], 5.),
        (&[BarbedNeedle], 10.),
        (&[PoisonedShiv], 10.),
        (&[EveOfHarvest], 15.),
        (&[SerpentMask], 15.),
        (&[EveOfHarvest, SerpentMask], 15.),
    ] {
        let mut w = aral_room(89);
        let victim = (1..6)
            .find(|&i| w.entities[i].team != w.entities[0].team)
            .unwrap();
        for &item in items {
            w.purchase(1, item).unwrap();
        }
        for kind in [Kind::Hero, Kind::Minion, Kind::Tower, Kind::Crystal] {
            w.entities[victim].kind = kind;
            for (school, via_item) in [
                (Weapon, false),
                (Crystal, false),
                (True, true),
                (Crystal, true),
            ] {
                w.tick += 1;
                w.entities.set_hp(0, 100.);
                w.entities.set_hp(victim, w.entities.max_hp(victim));
                let mut out = Vec::new();
                if via_item {
                    w.hurt_item(1, 0, victim, 100., school, &mut out);
                } else {
                    w.hurt(1, 0, victim, 100., school, &mut out);
                }
                let expected = match (kind, school) {
                    (Kind::Hero, Weapon) if items.contains(&SerpentMask) => Some(SerpentMask),
                    (Kind::Hero, Crystal) if items.contains(&EveOfHarvest) => Some(EveOfHarvest),
                    _ => None,
                };
                let meters: Vec<_> = out
                    .iter()
                    .filter_map(|ev| match *ev {
                        Event::Item(ItemEvent::EquipmentCapacity { actor: 1, kind, .. }) => {
                            Some(kind)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(meters, expected.as_slice(), "{items:?} {kind:?} {school:?}");
                let amount = if matches!(kind, Kind::Hero | Kind::Minion) {
                    base + if expected.is_some() { 25. } else { 0. }
                } else {
                    0.
                };
                assert!(
                    (w.entities.hp(0) - 100. - amount).abs() < 1e-3,
                    "{items:?} {kind:?} {school:?} {out:?}"
                );
            }
        }
    }
}

#[test]
fn aral_book_last_hit_heal_precedes_the_weapon_and_independent_vamp() {
    for (kind, range, flat, rate) in [
        (BasicItem::BookOfEulogies, 6., 10., 0.05),
        (BasicItem::BarbedNeedle, 2., 30., 0.1),
        (BasicItem::PoisonedShiv, 6., 10., 0.1),
        (BasicItem::SerpentMask, 2., 30., 0.15),
    ] {
        let mut w = aral_room(85);
        let victim = (1..6)
            .find(|&i| w.entities[i].team != w.entities[0].team)
            .unwrap();
        w.purchase(1, kind).unwrap();
        w.entities[0].stats.range = range;
        w.entities.set_hp(0, 100.);
        w.entities[victim].kind = Kind::Minion;
        w.entities.set_hp(victim, 90.);
        let mut out = Vec::new();
        w.basic_hit(1, 0, victim, 168.3, crate::DamageSchool::Weapon, &mut out);
        let hits: Vec<_> = out
            .iter()
            .filter_map(|ev| match *ev {
                Event::Combat(CombatEvent::Damage {
                    source: 1, amount, ..
                }) => Some((None, amount)),
                Event::Combat(CombatEvent::Heal {
                    source: 1,
                    target: 1,
                    kind,
                    amount,
                    ..
                }) => Some((Some(kind), amount)),
                _ => None,
            })
            .collect();
        assert_eq!(hits.len(), 3, "{kind:?} {out:?}");
        assert_eq!(
            hits[0],
            (
                Some(crate::HealKind::Equipment(crate::EquipmentHeal::LastHit)),
                flat
            )
        );
        assert_eq!(hits[1], (None, 90.));
        assert_eq!(
            hits[2].0,
            Some(crate::HealKind::Equipment(crate::EquipmentHeal::Vampirism))
        );
        assert!((hits[2].1 - 90. * rate).abs() < 1e-3);
    }
}

#[test]
fn aral_vamp_capacity_recharges_in_whole_pulses_and_survives_only_while_equipped() {
    use crate::ecs::score::DamageSchool;
    for kind in [BasicItem::SerpentMask, BasicItem::EveOfHarvest] {
        let mut w = aral_room(56);
        let victim = (1..6)
            .find(|&i| w.entities[i].team != w.entities[0].team)
            .unwrap();
        w.entities.set_level(0, 6);
        let purchase = w.purchase(1, kind).unwrap();
        assert_eq!(w.vamp_maximum(kind), Some(800));
        assert_eq!(purchase.initial_vamp_capacity, Some(581));
        let check = |events: &[Event], expected: &[u16]| {
            let values = events
                .iter()
                .filter_map(|ev| match *ev {
                    Event::Item(ItemEvent::EquipmentCapacity {
                        actor: 1,
                        kind: k,
                        count,
                        ..
                    }) if k == kind => Some(count),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(values, expected, "{kind:?}");
        };
        let hit = |world: &mut World, amount: f32, events: &mut Vec<Event>| {
            if kind == BasicItem::SerpentMask {
                world.basic_hit(1, 0, victim, amount, DamageSchool::Weapon, events);
            } else {
                world.hurt(1, 0, victim, amount, DamageSchool::Crystal, events);
            }
        };
        let mut events = vec![];
        w.tick = TICK_HZ - 1;
        super::passives::advance_passives(&mut w, &mut events);
        check(&events, &[]);
        w.tick += 1;
        super::passives::advance_passives(&mut w, &mut events);
        // ARAL 06 #21729..31, #21776. The 101.25 hit spends 101 and
        // heals 40.5. The next second restores four points at level six.
        w.entities.set_hp(0, 100.);
        hit(&mut w, 101.25, &mut events);
        assert!((w.entities.hp(0) - 140.5).abs() < 1e-3);
        w.tick += TICK_HZ;
        super::passives::advance_passives(&mut w, &mut events);
        check(&events, &[581, 480, 484]);
        w.entities.set_level(0, 7);
        w.tick += 40 * TICK_HZ;
        events.clear();
        super::passives::advance_passives(&mut w, &mut events);
        // b98d3255 #26452..65. Both results are relative to 618.
        hit(&mut w, f32::from_bits(0x432a_1222), &mut events);
        hit(&mut w, f32::from_bits(0x41c4_38d3), &mut events);
        w.tick += TICK_HZ;
        super::passives::advance_passives(&mut w, &mut events);
        check(&events, &[618, 448, 594, 599]);
        w.entities.set_hp(0, w.entities.max_hp(0));
        events.clear();
        hit(&mut w, 100., &mut events);
        check(&events, &[599]);
        w.apply_true_damage(1, 1_000_000.);
        w.tick += TICK_HZ;
        super::passives::advance_passives(&mut w, &mut events);
        check(&events, &[599, 604]);
        w.sell_item(1, purchase.granted.instance).unwrap();
        assert_eq!(w.vamp_capacity(1, kind), None);
        w.tick += TICK_HZ;
        events.clear();
        super::passives::advance_passives(&mut w, &mut events);
        check(&events, &[]);
        assert_eq!(
            w.purchase(1, kind).unwrap().initial_vamp_capacity,
            Some(618)
        );
    }
}

#[test]
fn poisoned_shiv_eve_of_harvest_serpent_mask_mortal_wounds_and_pools() {
    let mut w = sim_room(11);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2]);
    {
        let mut v = w.entities.vitals(1);
        v.max_hp = 5000.;
        v.hp = 5000.;
        w.entities.set_vitals(1, v);
    }
    w.entities.set_hp(0, 500.);

    // Poisoned Shiv: every 2nd hit (per items_full.json Hits_To_Proc=2.0) applies Mortal Wounds.
    let shiv = w.purchase(1, BasicItem::PoisonedShiv).unwrap().granted;
    w.basic_hit(
        1,
        0,
        1,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!(w.entities.item_runtime(1).is_none()); // hit 1
    w.basic_hit(
        1,
        0,
        1,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!(w.entities.item_runtime(1).unwrap().mortal_wounds_until > w.tick); // hit 2

    // Mortal Wounds cuts healing to 67%.
    w.entities.set_hp(1, 1000.);
    w.heal(2, 1, 100., &mut Vec::new());
    assert!((w.entities.hp(1) - 1067.).abs() < 1e-2);

    // Serpent Mask: 15% base + 25% pool (= 40% on first 400 HP dmg vs hero at lvl 1).
    w.tick += 5 * TICK_HZ;
    w.sell_item(1, shiv.instance).unwrap();
    let mask = w.purchase(1, BasicItem::SerpentMask).unwrap().granted;
    w.entities.set_hp(0, 500.);
    w.basic_hit(
        1,
        0,
        1,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((w.entities.hp(0) - 540.).abs() < 1e-2);
    assert!((w.entities.item_runtime(0).unwrap().serpent_pool - 300.).abs() < 1e-2);

    // Eve of Harvest: 15% omni + 25% pool (= 40% on crystal ability dmg vs hero).
    w.sell_item(1, mask.instance).unwrap();
    w.purchase(1, BasicItem::EveOfHarvest).unwrap();
    w.entities.set_hp(0, 500.);
    w.hurt(
        1,
        0,
        1,
        100.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert!((w.entities.hp(0) - 540.).abs() < 1e-2);
    assert!((w.entities.item_runtime(0).unwrap().eve_pool - 300.).abs() < 1e-2);
}

#[test]
fn aral_frostburn_refreshes_the_real_caster_and_cleanse_removes_both_slows() {
    let mut w = World::from_data(42, 6, GameData::builtin()).unwrap();
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    w.use_aral_lane().unwrap();
    w.entities.set_gold(0, 50_000);
    let frost = w.purchase(1, BasicItem::Frostburn).unwrap().granted;
    let hit = |w: &mut World| {
        let mut events = Vec::new();
        w.hurt(1, 0, 1, 10., crate::DamageSchool::Crystal, &mut events);
        events
    };
    let mut events = Vec::new();
    w.hurt_basic(1, 0, 1, 10., crate::DamageSchool::Weapon, &mut events);
    w.hurt_item(1, 0, 1, 10., crate::DamageSchool::Crystal, &mut events);
    w.hurt(1, 0, 2, 10., crate::DamageSchool::Crystal, &mut events);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Item(ItemEvent::EquipmentSlow { .. })))
    );
    let first = hit(&mut w);
    let slow = first
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::Item(ItemEvent::EquipmentSlow {
                    source: 1,
                    target: 2,
                    item: crate::ItemSlow::Frostburn,
                    duration_ticks: 30,
                    ..
                })
            )
        })
        .unwrap();
    let damage = first
        .iter()
        .position(|e| matches!(e, Event::Combat(CombatEvent::Damage { .. })))
        .unwrap();
    assert!(slow < damage);
    assert_eq!(w.entities.status(1).active_slow_factor(0), 0.75);
    assert!(
        !w.active_actor_buffs(2)
            .iter()
            .any(|b| b.kind == crate::SimBuffKind::Slow)
    );
    w.tick = 6;
    hit(&mut w);
    assert_eq!(w.aral_item_slows(2).count(), 1);
    assert_ne!(
        first[slow],
        Event::Item(w.aral_item_slows(2).next().unwrap())
    );
    w.entities.status_mut(1).slow_from(1, 0.4, 12, 6);
    assert_eq!(w.entities.status(1).active_slow_factor(6), 0.4);
    assert_eq!(w.entities.status(1).generic_slow_remaining(6), 6);
    assert_eq!(w.entities.status(1).active_slow_factor(12), 0.75);
    w.tick = 35;
    assert_eq!(w.entities.status(1).active_slow_remaining(35), 1);
    w.step();
    assert!(w.aral_item_slows(2).next().is_none());
    assert_eq!(w.entities.status(1).active_slow_factor(36), 1.);
    hit(&mut w);
    w.apply_item_slow(3, 1, crate::ItemSlow::Pulseweave, 0.45, &mut events);
    assert_eq!(w.aral_item_slows(2).count(), 2);
    w.sell_item(1, frost.instance).unwrap();
    assert_eq!(w.aral_item_slows(2).count(), 2);
    w.release_skedaddle(1, 0, &mut events);
    assert_eq!(w.entities.status(1).active_slow_factor(36), 1.);
    assert!(w.aral_item_slows(2).next().is_none());
    let count = events.len();
    w.apply_item_slow(3, 1, crate::ItemSlow::Pulseweave, 0.45, &mut events);
    assert_eq!(events.len(), count);
    assert!(w.aral_item_slows(2).next().is_none());
}

#[test]
fn aral_shroud_repeated_hit_markers_share_one_immunity_window_and_cooldown() {
    let mut w = aral_room(41);
    let shroud = w.purchase(1, BasicItem::SeraphicShell).unwrap().granted;
    let hit = |w: &mut World| {
        let mut events = Vec::new();
        let before = w.entities.hp(0);
        let enemy = w.entities[1].team;
        // Isolate Shroud from the platform pulse and return to the
        // shop between probes so the sale uses a valid location.
        let shop = w.entities.position(0);
        w.entities.set_position(0, Position::default());
        w.hurt(2, enemy, 0, 10., crate::DamageSchool::Crystal, &mut events);
        w.entities.set_position(0, shop);
        let ids: Vec<_> = events
            .into_iter()
            .filter_map(|e| match e {
                Event::Item(ItemEvent::DefenseTriggered {
                    actor: 1,
                    item: crate::DefensiveItem::SeraphicShell,
                    instance,
                    cooldown_ticks,
                    duration_ticks,
                }) => {
                    assert_eq!(
                        (cooldown_ticks, duration_ticks),
                        (35 * TICK_HZ, TICK_HZ / 2)
                    );
                    Some(instance)
                }
                _ => None,
            })
            .collect();
        (before - w.entities.hp(0), ids)
    };
    let (delta, ids) = hit(&mut w);
    assert_eq!((delta, ids.len()), (0., 1));
    let (_, second) = hit(&mut w);
    assert_eq!(second, [ids[0] + 1]);
    w.tick = TICK_HZ / 2 - 1;
    assert_eq!(hit(&mut w), (0., vec![]));
    assert!(
        matches!(w.aral_defenses(1).next(), Some(ItemEvent::DefenseTriggered {
        duration_ticks: 1, instance, ..}) if instance == second[0])
    );
    w.step();
    assert_eq!(hit(&mut w), (10., vec![]));
    assert!(
        matches!(w.aral_defenses(1).next(), Some(ItemEvent::DefenseTriggered {
        duration_ticks: 0, cooldown_ticks, ..}) if cooldown_ticks == 35 * TICK_HZ - TICK_HZ / 2)
    );
    w.tick = 35 * TICK_HZ - 1;
    assert_eq!(hit(&mut w), (10., vec![]));
    w.step();
    assert_eq!(hit(&mut w).1.len(), 1);
    w.sell_item(1, shroud.instance).unwrap();
    assert!(w.aral_defenses(1).next().is_none());
    assert_eq!(hit(&mut w), (10., vec![]));
}

#[test]
fn aral_pulseweave_emits_before_every_opening_hit_but_detonates_once() {
    let mut w = aral_room(43);
    let pulse = w.purchase(1, BasicItem::Pulseweave).unwrap().granted;
    let enemy = w.entities[1].team;
    let mut events = Vec::new();
    for _ in 0..3 {
        w.hurt_basic(2, enemy, 0, 10., crate::DamageSchool::Weapon, &mut events);
    }
    let mut previous = 0;
    let mut count = 0;
    for (i, e) in events.iter().enumerate() {
        if let Event::Item(ItemEvent::DefenseTriggered {
            actor: 1,
            item: crate::DefensiveItem::Pulseweave,
            instance,
            cooldown_ticks,
            duration_ticks,
        }) = *e
        {
            assert!(instance > previous);
            previous = instance;
            count += 1;
            assert_eq!(
                (cooldown_ticks, duration_ticks),
                (45 * TICK_HZ, 3 * TICK_HZ)
            );
            assert!(matches!(
                events[i + 1],
                Event::Combat(CombatEvent::Damage {
                    source: 2,
                    target: 1,
                    ..
                })
            ));
        }
    }
    assert_eq!(count, 3);
    w.tick = 3 * TICK_HZ - 1;
    events.clear();
    w.hurt_basic(2, enemy, 0, 10., crate::DamageSchool::Weapon, &mut events);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Item(ItemEvent::DefenseTriggered { .. })))
    );
    let origin = w.entities.position(0);
    w.entities.set_position(1, origin);
    let bursts = step_ticks(&mut w, 2)
        .into_iter()
        .filter(|e| {
            matches!(
                e,
                Event::Combat(CombatEvent::Damage {
                    source: 1,
                    target: 2,
                    ..
                })
            )
        })
        .count();
    assert_eq!(bursts, 1);
    assert!(
        matches!(w.aral_defenses(1).next(), Some(ItemEvent::DefenseTriggered {
        duration_ticks: 0, cooldown_ticks, ..}) if cooldown_ticks == 42 * TICK_HZ-1)
    );
    w.sell_item(1, pulse.instance).unwrap();
    assert!(w.aral_defenses(1).next().is_none());
}

#[test]
fn slumbering_husk_seraphic_shell_metal_jacket_and_warmail() {
    let mut w = sim_room(12);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2]);

    // Slumbering Husk: 25% HP burst within 1s fortifies remaining HP for 3s (50% reduction).
    let husk = w.purchase(1, BasicItem::SlumberingHusk).unwrap().granted;
    w.entities[0].stats.armor = 0.;
    w.entities[0].stats.shield = 0.;
    let max_hp = w.entities.max_hp(0);
    w.hurt_basic(
        2,
        1,
        0,
        max_hp * 0.26,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!(w.entities.item_runtime(0).unwrap().slumbering_fortify_until > w.tick);
    let hp_mid = w.entities.hp(0);
    w.hurt_basic(
        2,
        1,
        0,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((hp_mid - w.entities.hp(0) - 50.).abs() < 1e-3);
    w.tick += 4 * TICK_HZ; // Wait for Slumbering Husk fortify window (3s) to expire.
    w.sell_item(1, husk.instance).unwrap();

    // Seraphic Shell (Celestial Shroud): blocks enemy hero ability damage & debuffs, not basics, 35s cd.
    let shroud = w.purchase(1, BasicItem::SeraphicShell).unwrap().granted;
    w.entities[0].stats.shield = 0.;
    w.entities[0].stats.armor = 0.;
    assert!(w.entities.status(0).blocks_debuffs(w.tick));
    let before = w.entities.hp(0);
    w.hurt(
        2,
        1,
        0,
        300.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.hp(0), before); // Blocked!
    // Basic attack is NOT blocked by Celestial Shroud.
    w.hurt_basic(
        2,
        1,
        0,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.hp(0), before - 100.);
    // After 0.5s window (10 ticks), shield enters 35s cooldown.
    step_ticks(&mut w, 12);
    assert!(!w.entities.status(0).blocks_debuffs(w.tick));
    let hp2 = w.entities.hp(0);
    w.hurt(
        2,
        1,
        0,
        200.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert_eq!(w.entities.hp(0), hp2 - 200.);
    w.sell_item(1, shroud.instance).unwrap();

    // Metal Jacket reduces BasicAttack by 15% and leaves abilities full damage.
    let jacket = w.purchase(1, BasicItem::MetalJacket).unwrap().granted;
    w.entities[0].stats.armor = 0.;
    w.entities[0].stats.shield = 0.;
    let hp3 = w.entities.hp(0);
    w.hurt_basic(
        2,
        1,
        0,
        100.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((hp3 - w.entities.hp(0) - 85.).abs() < 1e-3);
    let hp4 = w.entities.hp(0);
    w.hurt(
        2,
        1,
        0,
        100.,
        crate::ecs::score::DamageSchool::Crystal,
        &mut Vec::new(),
    );
    assert!((hp4 - w.entities.hp(0) - 100.).abs() < 1e-3);
    w.sell_item(1, jacket.instance).unwrap();

    // Warmail grants Armor + Shield cleanly.
    w.entities[0].stats.armor = 0.;
    w.entities[0].stats.shield = 0.;
    w.purchase(1, BasicItem::Warmail).unwrap();
    assert_eq!(w.entities[0].stats.armor, 30.);
    assert_eq!(w.entities[0].stats.shield, 30.);
}

/// `(amount, energy after)` for each discrete restore reported for `actor`.
fn energy_receipts(events: &[Event], actor: u32) -> Vec<(f32, f32)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Progression(ProgressionEvent::EnergyRestored { id, amount, energy })
                if *id == actor =>
            {
                Some((*amount, *energy))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn spellsword_stormcrown_banner_bonesaw_pulseweave_tornado_lifespring_and_minions_foot() {
    let mut w = sim_room(13);
    enable_all_store(&mut w);
    park_away_other_heroes(&mut w, &[1, 2]);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        1,
        Position {
            x: p0.x + 1.5,
            y: p0.y,
        },
    );
    {
        let mut v = w.entities.vitals(1);
        v.max_hp = 5000.;
        v.hp = 5000.;
        w.entities.set_vitals(1, v);
    }
    w.entities[1].stats.armor = 100.;

    // Spellsword: +12 energy vs hero, +4 vs minion.
    let ss = w.purchase(1, BasicItem::Spellsword).unwrap().granted;
    w.entities.set_energy(0, 100.);
    let mut hero_hit = Vec::new();
    w.basic_hit(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut hero_hit,
    );
    assert_eq!(w.entities.energy(0), 112.);
    assert_eq!(energy_receipts(&hero_hit, 1), [(12., 112.)]);
    let minion = w.spawn_with_stats(1, Kind::Minion, w.stats[4], p0, false);
    let m_idx = w.index(minion).unwrap();
    let mut minion_hit = Vec::new();
    w.basic_hit(
        1,
        0,
        m_idx,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut minion_hit,
    );
    assert_eq!(w.entities.energy(0), 116.);
    assert_eq!(energy_receipts(&minion_hit, 1), [(4., 116.)]);
    let mut full_hit = Vec::new();
    let full = w.entities.max_energy(0);
    w.entities.set_energy(0, full);
    w.basic_hit(
        1,
        0,
        m_idx,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut full_hit,
    );
    assert!(
        energy_receipts(&full_hit, 1).is_empty(),
        "a full pool restores nothing"
    );
    w.sell_item(1, ss.instance).unwrap();

    // StormguardBanner + Stormcrown (non-stacking, Stormcrown wins, 25% vs hero, 100% vs Neutral, cooldown key 0xdb161949).
    let banner = w.purchase(1, BasicItem::StormguardBanner).unwrap().granted;
    w.purchase(1, BasicItem::Stormcrown).unwrap(); // consumes banner or upgrades
    let _ = banner;
    let mut events = Vec::new();
    let hp_before = w.entities.hp(1);
    w.basic_hit(
        1,
        0,
        1,
        0.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut events,
    );
    // Level 1 Stormcrown vs Hero: 500 * 0.25 = 125 true damage.
    assert!((hp_before - w.entities.hp(1) - 125.).abs() < 1e-2);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Item(ItemEvent::ItemCooldownUpdated {
            actor: 1,
            key: STORMGUARD_COOLDOWN_KEY,
            ..
        })
    )));
    // Neutral jungle monster gets full 100% (500 true damage).
    w.tick += 6 * TICK_HZ;
    let neutral = w.spawn_with_stats(2, Kind::Neutral, w.stats[5], p0, false);
    let n_idx = w.index(neutral).unwrap();
    {
        let mut v = w.entities.vitals(n_idx);
        v.max_hp = 3000.;
        v.hp = 3000.;
        w.entities.set_vitals(n_idx, v);
    }
    w.basic_hit(
        1,
        0,
        n_idx,
        0.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((3000. - w.entities.hp(n_idx) - 500.).abs() < 1e-2);

    // Bonesaw shreds 10% armor/stack up to 5 stacks.
    w.purchase(1, BasicItem::Bonesaw).unwrap();
    w.tick += 6 * TICK_HZ;
    for _ in 0..6 {
        w.basic_hit(
            1,
            0,
            1,
            10.,
            crate::ecs::score::DamageSchool::Weapon,
            &mut Vec::new(),
        );
    }
    assert_eq!(w.entities.item_runtime(1).unwrap().armor_shred_stacks, 5);
    assert!(
        (crate::items::actives::armor_with_shred(
            &w.entities[1],
            w.entities.item_runtime(1),
            w.tick
        ) - 50.)
            .abs()
            < 1e-3
    );

    // Tornado Trigger grants +0.1 MS for 1.2s.
    w.purchase(1, BasicItem::TornadoTrigger).unwrap();
    w.basic_hit(
        1,
        0,
        1,
        10.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!((w.entities.item_runtime(0).unwrap().tornado_ms_bonus - 0.1).abs() < 1e-5);

    // Lifespring heals 1.5% missing HP/sec out of combat (non-stacking with Pulseweave).
    w.purchase(1, BasicItem::Lifespring).unwrap();
    let pw = w.purchase(1, BasicItem::Pulseweave).unwrap().granted;
    w.tick += 10 * TICK_HZ;
    let max0 = w.entities.max_hp(0);
    w.entities.set_hp(0, max0 * 0.5);
    let pre_regen = w.entities.hp(0);
    step_ticks(&mut w, TICK_HZ);
    assert!(w.entities.hp(0) > pre_regen);

    // Pulseweave burst on enemy hero hit: +2.0 MS for 3s then AoE burst + slow.
    w.hurt(
        2,
        1,
        0,
        50.,
        crate::ecs::score::DamageSchool::Weapon,
        &mut Vec::new(),
    );
    assert!(
        w.entities
            .item_runtime(0)
            .unwrap()
            .pulseweave_burst
            .is_some()
    );
    assert!(
        crate::items::actives::extra_move_speed(
            &w.entities[0],
            w.entities.item_runtime(0),
            &w.shop,
            w.tick
        ) >= 2.0
    );
    w.entities.status_mut(1).clear_slow();
    let hp_pre_pw = w.entities.hp(1);
    step_ticks(&mut w, 3 * TICK_HZ + 1);
    assert!(w.entities.hp(1) < hp_pre_pw - 20.);
    assert!(w.entities.status(1).generic_slow_until() > w.tick);
    w.sell_item(1, pw.instance).unwrap();

    // Minion's Foot guarantees crit on first basic vs enemy hero after purchase.
    w.purchase(1, BasicItem::MinionsFoot).unwrap();
    assert!(w.entities.item_runtime(0).unwrap().minions_foot_ready);
    w.entities[0].stats.range = 6.0;
    w.entities.set_order(0, Command::Attack(2));
    let tick = w.tick;
    let clock = w.entities.combat_clock_mut(0);
    clock.winding = Some((tick, 2));
    clock.next_attack = tick;
    let _ = w.step();
    assert!(!w.entities.item_runtime(0).unwrap().minions_foot_ready);
}

#[test]
fn state_digest_determinism_and_healing_flask_cooldown_event() {
    fn run_match(seed: u64) -> String {
        let mut w = aral_room(seed);
        let p0 = w.entities.position(0);
        w.entities.set_position(
            1,
            Position {
                x: p0.x + 2.,
                y: p0.y,
            },
        );
        let aegis = w.purchase(1, BasicItem::Aegis).unwrap().granted;
        w.purchase(1, BasicItem::Spellfire).unwrap();
        w.command(
            1,
            Command::ActivateItem {
                instance: aegis.instance,
                target: ItemTarget::SelfCast,
            },
        )
        .unwrap();
        w.command(1, Command::ActivateHealingFlask { instance: 2000 })
            .unwrap();
        let evs = step_ticks(&mut w, 80);
        assert!(evs.iter().any(|e| matches!(
            e,
            Event::Item(ItemEvent::ItemCooldownUpdated {
                actor: 1,
                key: HEALING_FLASK_COOLDOWN_KEY,
                ..
            })
        )));
        w.state_digest()
    }
    assert_eq!(run_match(777), run_match(777));
    // Non-hero entities retain `item_runtime: None` cleanly in default rooms.
    let mut plain = World::new(0, 0);
    step_ticks(&mut plain, 40);
    assert!(
        (0..plain.entities.len())
            .filter(|&i| plain.entities[i].kind != Kind::Hero)
            .all(|i| plain.entities.item_runtime(i).is_none())
    );
}

#[test]
fn catalog_loaded_rules_match_all_80_store_items_and_items_full() {
    let data = GameData::builtin();
    let mut w = World::from_data(1, 6, data).unwrap();
    w.use_catalog_store(StoreSettings::Five);
    assert!(w.shop.effect_rules.active.aegis_cooldown == 45 * TICK_HZ);
    assert!(w.shop.effect_rules.active.fountain_cooldown == 75 * TICK_HZ);
    assert!(w.shop.effect_rules.active.atlas_delay == 16);
    assert!(w.shop.effect_rules.passive.bp_max_stacks == 35);
    assert!(w.shop.effect_rules.passive.de_max_stacks == 15);
    assert!(w.shop.effect_rules.passive.shiv_hits_to_proc == 2);
    assert!(w.shop.effect_rules.passive.seraphic_cooldown == 35 * TICK_HZ);
    assert!((w.shop.effect_rules.passive.stormcrown_per_level - 22.727).abs() < 1e-3);

    // Every one of the 80 ordinary store items in catalog can be purchased & sold cleanly.
    w.shop.enable_all_store_for_test();
    for kind in crate::items::shop::Shop::all_kinds() {
        w.entities.set_gold(0, 50_000);
        let resolved = BasicItem::from_template(kind.template()).unwrap();
        assert_eq!(resolved, kind);
        let receipt = w.purchase(1, resolved).unwrap();
        let _ = w.sell_item(1, receipt.granted.instance).unwrap();
    }
    assert!(w.entities[0].inventory.is_empty());

    // Verify all 5 item stores (`Standard_5v5`, `Standard_3v3`, `Blitz_3v3_Revamp`,
    // `Tutorial2`, `Tutorial3`) plus `Practice_5v5` store resolution accept and sell
    // every positive-cost store entry cleanly.
    let catalog = data.item_catalog().unwrap();
    assert_eq!(
        data.store_for_settings(StoreSettings::Practice.key()),
        data.store_for_settings(StoreSettings::Five.key())
    );
    for store_key in [
        "ItemStore_Standard_5v5",
        "ItemStore_Standard_3v3",
        "ItemStore_Blitz_3v3_Revamp",
        "ItemStore_Tutorial2",
        "ItemStore_Tutorial3",
    ] {
        let entries = catalog.stores().get(store_key).unwrap();
        let mut store_world = World::from_data(3, 6, data).unwrap();
        store_world.use_item_store(entries);
        let mut count = 0usize;
        for kind in crate::items::shop::Shop::all_kinds() {
            store_world.entities[0].inventory.clear();
            store_world.entities.set_gold(0, 50_000);
            if let Ok(Some(receipt)) = store_world.try_purchase(1, kind) {
                let sale = store_world.sell_item(1, receipt.granted.instance).unwrap();
                assert!(sale.refund > 0);
                count += 1;
            }
        }
        let expected_buyable = entries
            .iter()
            .filter(|id| {
                *id != "Item_Template"
                    && catalog
                        .item(id.as_str())
                        .is_some_and(|item| item.cost_a.is_some_and(|c| c > 0))
            })
            .count();
        assert_eq!(
            count, expected_buyable,
            "store {store_key} item count mismatch"
        );
    }
}

#[test]
fn all_80_store_items_buy_upgrade_sell_and_clear_stale_runtime() {
    let mut w = sim_room(19);
    enable_all_store(&mut w);
    let mut count = 0usize;
    for kind in crate::items::shop::Shop::all_kinds() {
        let tmpl = kind.template();
        assert_eq!(BasicItem::from_template(tmpl), Some(kind));
        w.entities.set_gold(0, 50_000);
        let receipt = w.try_purchase(1, kind).unwrap().unwrap();
        assert_eq!(receipt.granted.kind, kind);
        assert_eq!(w.entities[0].inventory, [receipt.granted]);
        let sale = w.sell_item(1, receipt.granted.instance).unwrap();
        assert!(sale.refund > 0);
        assert!(w.entities[0].inventory.is_empty());
        count += 1;
    }
    assert_eq!(count, 80);

    // Store restrictions across 5v5, Practice, Halcyon Fold (3v3), Blitz, and ARAL (`None`).
    let mut modes = World::new(23, 6);
    modes.use_six_human_roster().unwrap();
    modes.use_aral_lane().unwrap();
    modes.entities.set_gold(0, 50_000);
    assert!(modes.try_purchase(1, BasicItem::FlareLoader).is_err());
    assert!(modes.try_purchase(1, BasicItem::Stormcrown).is_ok());

    modes.use_catalog_store(StoreSettings::BlitzRevamp);
    assert!(modes.try_purchase(1, BasicItem::StormguardBanner).is_err());
    assert!(modes.try_purchase(1, BasicItem::Stormcrown).is_err());
    assert!(modes.try_purchase(1, BasicItem::Contraption).is_err());
    assert!(modes.try_purchase(1, BasicItem::CrystalInfusion).is_err());
    assert!(modes.try_purchase(1, BasicItem::Shiversteel).is_ok());

    modes.use_catalog_store(StoreSettings::HalcyonFold);
    assert!(modes.try_purchase(1, BasicItem::Contraption).is_ok());
    assert!(modes.try_purchase(1, BasicItem::Flaregun).is_ok());
    assert!(modes.try_purchase(1, BasicItem::SuperScout2000).is_err());

    for settings in [StoreSettings::Five, StoreSettings::Practice] {
        modes.use_catalog_store(settings);
        modes.entities[0].inventory.clear();
        if let Some(aral) = modes.entities[0].aral_inventory.as_deref_mut() {
            *aral = crate::AralInventory::starting();
        }
        assert!(modes.try_purchase(1, BasicItem::FlareLoader).is_ok());
        assert!(modes.try_purchase(1, BasicItem::TeleportBoots).is_ok());
        assert!(modes.try_purchase(1, BasicItem::Stormcrown).is_ok());
        assert!(modes.try_purchase(1, BasicItem::Flaregun).is_err());
        assert!(modes.try_purchase(1, BasicItem::Contraption).is_err());
    }

    // Selling / upgrading clears stale armed/channel/burst/pending-atlas state while preserving cooldowns.
    let mut rt_check = sim_room(31);
    enable_all_store(&mut rt_check);
    let aftershock = rt_check.purchase(1, BasicItem::Aftershock).unwrap().granted;
    let contract = rt_check
        .purchase(1, BasicItem::ProtectorContract)
        .unwrap()
        .granted;
    let pulse = rt_check.purchase(1, BasicItem::Pulseweave).unwrap().granted;
    let tp = rt_check
        .purchase(1, BasicItem::TeleportBoots)
        .unwrap()
        .granted;
    let atlas = rt_check
        .purchase(1, BasicItem::AtlasPauldron)
        .unwrap()
        .granted;
    let reflex = rt_check
        .purchase(1, BasicItem::ReflexBlock)
        .unwrap()
        .granted;

    let tick = rt_check.tick;
    let rt = rt_check.entities.item_runtime_or_insert(0);
    rt.aftershock_armed_until = tick + 50;
    rt.contract_armed_until = tick + 50;
    rt.pulseweave_burst = Some(crate::items::actives::PulseweaveBurst {
        detonate_tick: tick + 60,
        ms_bonus: 2.0,
    });
    rt.teleport_channel = Some(crate::items::actives::TeleportChannel {
        target_id: 3,
        complete_tick: tick + 50,
    });
    rt.pending_atlas_tick = Some(tick + 16);
    rt_check
        .command(
            1,
            Command::ActivateReflexBlock {
                instance: reflex.instance,
            },
        )
        .unwrap();

    for held in [aftershock, contract, pulse, tp, atlas, reflex] {
        rt_check.sell_item(1, held.instance).unwrap();
    }
    let rt = rt_check.entities.item_runtime(0).unwrap();
    assert_eq!(rt.aftershock_armed_until, 0);
    assert_eq!(rt.contract_armed_until, 0);
    assert!(rt.pulseweave_burst.is_none());
    assert!(rt.teleport_channel.is_none());
    assert!(rt.pending_atlas_tick.is_none());
    assert!(rt_check.entities[0].item_stats.reflex_ready.is_some());
}

#[test]
fn ironguard_contract_ambient_regen_and_nearby_ally_kill_sustain_gold_share() {
    let mut w = sim_room(41);
    park_away_other_heroes(&mut w, &[1, 3]);
    w.purchase(1, BasicItem::IronguardContract).unwrap();

    // Hero 1 (holder) and Hero 3 (allied killer) start injured with spent energy at same position.
    let spot = w.entities.position(0);
    w.entities.set_position(
        2,
        Position {
            x: spot.x + 3.0,
            y: spot.y,
        },
    );
    {
        let mut v = w.entities.vitals(0);
        v.hp = 1000.;
        v.energy = 200.;
        w.entities.set_vitals(0, v);
    }
    {
        let mut v = w.entities.vitals(2);
        v.hp = 1000.;
        v.energy = 200.;
        w.entities.set_vitals(2, v);
    }
    let gold_holder_before = w.entities.gold(0);

    // 1 second of ambient regen increases Hero 1 HP & energy cleanly.
    step_ticks(&mut w, TICK_HZ);
    assert!(w.entities.hp(0) > 1000.);
    assert!(w.entities.energy(0) > 200.);

    // Ally (Hero 3) kills an enemy jungle monster within 14m -> both gain 75 HP + 10 energy + holder gets 15g share.
    let neutral_id = w.spawn(
        2,
        Kind::Neutral,
        4,
        Position {
            x: spot.x + 5.0,
            y: spot.y,
        },
        false,
    );
    let neutral_idx = w.index(neutral_id).unwrap();
    w.entities.set_hp(neutral_idx, 50.0);
    let hp1_before = w.entities.hp(0);
    let en1_before = w.entities.energy(0);
    let hp3_before = w.entities.hp(2);
    let en3_before = w.entities.energy(2);
    let mut kill_events = Vec::new();
    w.hurt(
        w.entities[2].id,
        0,
        neutral_idx,
        100.0,
        crate::ecs::score::DamageSchool::Weapon,
        &mut kill_events,
    );
    assert!((w.entities.hp(0) - (hp1_before + 75.0)).abs() < 1e-2);
    assert!((w.entities.energy(0) - (en1_before + 10.0)).abs() < 1e-2);
    assert!((w.entities.hp(2) - (hp3_before + 75.0)).abs() < 1e-2);
    assert!((w.entities.energy(2) - (en3_before + 10.0)).abs() < 1e-2);
    for (index, before) in [(0, en1_before), (2, en3_before)] {
        let [(amount, energy)] = energy_receipts(&kill_events, w.entities[index].id)[..] else {
            panic!("the kill restores each recipient's energy once");
        };
        assert!((amount - 10.).abs() < 1e-2);
        assert!((energy - (before + 10.)).abs() < 1e-2);
    }
    assert_eq!(w.entities.gold(0), gold_holder_before + 15);
    assert!(kill_events.iter().any(|e| matches!(
        e,
        Event::Progression(ProgressionEvent::GoldAward { id, amount, .. }) if *id == w.entities[0].id && *amount == 15
    )));
}

#[test]
fn minion_candy_consumes_and_empowers_nearby_allied_minions_and_expires() {
    let mut w = sim_room(42);
    let candy = w.purchase(1, BasicItem::MinionCandy).unwrap().granted;
    let p0 = w.entities.position(0);
    let mid = w.spawn(
        0,
        Kind::Minion,
        4,
        Position {
            x: p0.x + 4.0,
            y: p0.y,
        },
        false,
    );
    let far_id = w.spawn(
        0,
        Kind::Minion,
        4,
        Position {
            x: p0.x + 25.0,
            y: p0.y,
        },
        false,
    );
    let m_idx = w.index(mid).unwrap();
    let f_idx = w.index(far_id).unwrap();
    let (base_wp, base_armor, base_shield, base_speed) = (
        w.entities[m_idx].stats.weapon,
        w.entities[m_idx].stats.armor,
        w.entities[m_idx].stats.shield,
        w.entities[m_idx].stats.speed,
    );

    w.command(
        1,
        Command::ActivateItem {
            instance: candy.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert!(w.entities[0].inventory.is_empty());
    assert!((w.entities[m_idx].stats.weapon - base_wp * 1.25).abs() < 1e-3);
    assert_eq!(w.entities[m_idx].stats.armor, base_armor + 33.0);
    assert_eq!(w.entities[m_idx].stats.shield, base_shield + 33.0);
    assert!((w.entities[m_idx].stats.speed - (base_speed + 0.5)).abs() < 1e-3);
    assert_eq!(w.entities[f_idx].stats.armor, base_armor);

    // Advance past 60s expiry -> empowered minion returns to baseline stats.
    w.tick += 60 * TICK_HZ;
    let events = w.step();
    let deltas: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Combat(CombatEvent::DynamicStatDelta {
                actor, stat, delta, ..
            }) if *actor == mid => Some((*stat, *delta)),
            _ => None,
        })
        .collect();
    let granted = [
        (NativeItemStat::WeaponPower, base_wp * 0.25),
        (NativeItemStat::Armor, 33.),
        (NativeItemStat::Shield, 33.),
        (NativeItemStat::MoveSpeedFlat, 0.5),
    ];
    let removed = granted.map(|(stat, delta)| (stat, -delta));
    assert_eq!(deltas, [granted, removed].concat());
    assert!((w.entities[m_idx].stats.weapon - base_wp).abs() < 1e-3);
    assert_eq!(w.entities[m_idx].stats.armor, base_armor);
    assert_eq!(w.entities[m_idx].stats.shield, base_shield);
    assert!((w.entities[m_idx].stats.speed - base_speed).abs() < 1e-3);
}

#[test]
fn nullwave_gauntlet_silences_enemy_active_items_for_4s_and_deals_crystal_damage() {
    let mut w = sim_room(43);
    park_away_other_heroes(&mut w, &[1, 2]);
    let gaun = w.purchase(1, BasicItem::NullwaveGauntlet).unwrap().granted;
    assert_eq!(w.entities.max_hp(0), 2400.0);
    assert!((w.entities[0].item_stats.cooldown - 0.15).abs() < 1e-5);
    assert!((w.entities[0].item_stats.energy_regen - 1.0).abs() < 1e-5);

    // Enemy hero 2 buys Crucible so they have an active item to be silenced.
    let enemy_crucible = w.purchase(2, BasicItem::Crucible).unwrap().granted;
    // Place both heroes in mid lane away from Team 0's base tower at x=12.
    w.entities.set_position(0, Position { x: 25.0, y: 0.0 });
    w.entities.set_position(1, Position { x: 33.0, y: 0.0 });
    let hp_before = w.entities.hp(1);

    w.command(
        1,
        Command::ActivateItem {
            instance: gaun.instance,
            target: ItemTarget::Entity(2),
        },
    )
    .unwrap();
    // Cannot recast while on 35s cooldown.
    assert!(
        w.command(
            1,
            Command::ActivateItem {
                instance: gaun.instance,
                target: ItemTarget::Entity(2),
            }
        )
        .is_err()
    );

    // Before EMP countdown finishes (~1.5s), item not yet silenced and damage not yet applied.
    step_ticks(&mut w, 10);
    assert_eq!(w.entities.hp(1), hp_before);

    // After projectile + 1.0s countdown (total <= 35 ticks), EMP explodes: deals crystal damage & 4s item silence.
    step_ticks(&mut w, 30);
    assert!(
        w.entities.hp(1) < hp_before - 200.0,
        "Nullwave EMP must deal 50 + 15% max HP crystal damage (remaining hp: {})",
        w.entities.hp(1)
    );
    assert!(
        w.command(
            2,
            Command::ActivateItem {
                instance: enemy_crucible.instance,
                target: ItemTarget::SelfCast,
            }
        )
        .is_err(),
        "Enemy must be item-silenced for 4s after Nullwave EMP explosion"
    );

    // After 4s silence expires, enemy can activate items again.
    step_ticks(&mut w, 4 * TICK_HZ);
    w.command(
        2,
        Command::ActivateItem {
            instance: enemy_crucible.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
}

#[test]
fn halcyon_potion_consumes_grants_burst_and_hot_health_and_energy() {
    let mut w = sim_room(44);
    let potion = w.purchase(1, BasicItem::HalcyonPotion).unwrap().granted;
    {
        let mut v = w.entities.vitals(0);
        v.hp = 1000.0;
        v.energy = 200.0;
        w.entities.set_vitals(0, v);
    }

    w.command(
        1,
        Command::ActivateItem {
            instance: potion.instance,
            target: ItemTarget::SelfCast,
        },
    )
    .unwrap();
    assert!(w.entities[0].inventory.is_empty());
    assert!((w.entities.hp(0) - 1080.0).abs() < 1e-2);
    assert!((w.entities.energy(0) - 235.0).abs() < 1e-2);
    assert_eq!(
        energy_receipts(&w.pending_item_events, 1),
        [(35., 235.)],
        "the burst reports its energy apart from the HoT"
    );

    // Over 8 seconds, HoT restores additional ~160 HP and ~80 Energy (+ base regen).
    step_ticks(&mut w, 8 * TICK_HZ);
    assert!(
        w.entities.hp(0) >= 1239.0,
        "expected burst+HoT >= 240 HP (got {})",
        w.entities.hp(0) - 1000.0
    );
    assert!(
        w.entities.energy(0) >= 314.0,
        "expected burst+HoT >= 115 Energy (got {})",
        w.entities.energy(0) - 200.0
    );
}

#[test]
fn warmail_passive_retaliates_on_cooldown_and_heals_holder() {
    let mut w = sim_room(45);
    park_away_other_heroes(&mut w, &[1, 2]);
    w.purchase(1, BasicItem::Warmail).unwrap();
    w.entities.set_hp(0, 1500.0);
    let p0 = w.entities.position(0);
    w.entities.set_position(
        1,
        Position {
            x: p0.x + 2.0,
            y: p0.y,
        },
    );
    let attacker_hp_before = w.entities.hp(1);
    let mut events = Vec::new();
    w.hurt(
        2,
        1,
        0,
        100.0,
        crate::ecs::score::DamageSchool::Weapon,
        &mut events,
    );
    // Warmail deals 12% of attacker max_hp (240 <= 300 max) crystal damage & heals holder by 50% (120 HP).
    assert!((w.entities.hp(1) - (attacker_hp_before - 240.0)).abs() < 1e-2);
    assert!((w.entities.hp(0) - (1500.0 - 100.0 + 120.0)).abs() < 1e-2);

    // Immediate follow-up hit within 1.5s cooldown does not trigger Warmail again.
    let attacker_hp_mid = w.entities.hp(1);
    w.hurt(
        2,
        1,
        0,
        50.0,
        crate::ecs::score::DamageSchool::Weapon,
        &mut events,
    );
    assert_eq!(w.entities.hp(1), attacker_hp_mid);

    // After 1.5s (30 ticks), Warmail retaliation triggers again.
    w.tick += 3 * TICK_HZ / 2;
    w.hurt(
        2,
        1,
        0,
        50.0,
        crate::ecs::score::DamageSchool::Weapon,
        &mut events,
    );
    assert!(w.entities.hp(1) < attacker_hp_mid - 200.0);
}
