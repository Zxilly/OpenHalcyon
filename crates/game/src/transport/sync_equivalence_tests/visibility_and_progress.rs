//! A seat can see the second half of a combat sequence without witnessing its opening.
use super::*;
use crate::replication::{mirror::ClientActorMirror, slots::point_move};
use halcyon_sim::{ActiveSimBuff, BasicItem, Event, ItemTarget, ProgressionEvent, SimBuffKind};

fn reveal(d: &mut Duel) {
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(d.enemy, Position { x: -18., y: 0. });
    d.seat.step(&[]);
}

fn sprint() -> Duel {
    let (mut d, instance) = opponents_with_setup("Ardan", |w| {
        w.entities.set_gold(1, 5000);
        w.purchase(2, BasicItem::WarTreads)
            .unwrap()
            .granted
            .instance
    });
    hide(&mut d);
    d.seat.step(&[(
        d.victim,
        Command::ActivateItem {
            instance,
            target: ItemTarget::SelfCast,
        },
    )]);
    assert!(active(&d.seat.model, ENEMY, Def::ItemWarTreadsSpeed).is_none());
    d
}

fn sprint_grants(d: &Duel, start: usize) -> Vec<&Message> {
    records(&d.seat, start)
        .into_iter()
        .filter(|m| {
            application(m).is_some_and(|g| {
                g.target == ENEMY && g.definition == Def::ItemWarTreadsSpeed.as_raw()
            })
        })
        .collect()
}

#[tokio::test]
async fn war_treads_last_visible_quarter_second_uses_the_original_deadline() {
    let mut d = sprint();
    let end = d.tick() + 60;
    let start = d.seat.history.len();
    for _ in 0..54 {
        d.seat.step(&[]);
    }
    reveal(&mut d);
    let grants = sprint_grants(&d, start);
    assert_eq!(grants.len(), 1);
    let id = assert_grant(grants[0], Def::ItemWarTreadsSpeed, ENEMY, ENEMY, 0.25);
    let (_, seek) = d.seat.keyframe_models();
    for model in [&d.seat.model, &seek] {
        let g = active(model, ENEMY, Def::ItemWarTreadsSpeed).unwrap();
        assert_eq!((g.prefix.instance, g.expires), (id, Some(end)));
    }
}

#[tokio::test]
async fn war_treads_at_expiry_does_not_restart_on_reveal() {
    let mut d = sprint();
    let start = d.seat.history.len();
    let end = d.tick() + 60;
    for _ in 0..59 {
        d.seat.step(&[]);
    }
    reveal(&mut d);
    assert_eq!(d.tick(), end);
    assert!(sprint_grants(&d, start).is_empty());
    let (_, seek) = d.seat.keyframe_models();
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    for model in [&d.seat.model, &seek, &observer] {
        assert!(active(model, ENEMY, Def::ItemWarTreadsSpeed).is_none());
    }
}

#[tokio::test]
async fn war_treads_visible_halfway_rejoins_once_with_remaining_time() {
    let mut d = sprint();
    let end = d.tick() + 60;
    for _ in 0..29 {
        d.seat.step(&[]);
    }
    reveal(&mut d);
    let speed = Def::ItemWarTreadsSpeed;
    let original = active(&d.seat.model, ENEMY, speed).unwrap();
    assert_eq!(
        (original.prefix.duration_bits, original.expires),
        (0x3e00, Some(end))
    );
    d.checkpoint(&[(ENEMY, speed)]).await;
    let resumed = active(&d.seat.model, ENEMY, speed).unwrap();
    assert_eq!(
        (resumed.prefix.duration_bits, resumed.expires),
        (0x3e00, Some(end))
    );
}

fn lock(target: u32, instance: u32) -> Event {
    CombatEvent::BuffApplied {
        projectile: None,
        buff: ActiveSimBuff {
            source: 1,
            target,
            instance,
            remaining_seconds: 4.,
            stacks: 1,
            kind: SimBuffKind::SkyeTargetLock,
        },
    }
    .into()
}

fn unlock() -> Event {
    CombatEvent::BuffRemoved {
        target: 2,
        instance: 9154,
        timed_out: false,
    }
    .into()
}

fn skye_hidden_mark() -> Duel {
    let mut d = Duel::new(CasualAral, "Skye", 3.);
    hide(&mut d);
    publish(&mut d.seat, vec![lock(2, 9154)]);
    assert!(active(&d.seat.model, ENEMY, Def::SkyeHardLockIndicator).is_none());
    assert_eq!(
        active(&d.seat.model, OWNER, Def::SkyeLockedOnSkye)
            .unwrap()
            .prefix
            .duration_bits,
        0xbc00
    );
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: 3., y: 0. });
    d.seat.step(&[]);
    d
}

fn lock_records(d: &Duel) -> Vec<BuffPrefix> {
    d.seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter_map(application)
        .filter(|g| (601..=604).contains(&g.definition))
        .collect()
}

fn cancellations(d: &Duel) -> Vec<u32> {
    d.seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter(|m| m.is(Opcode::CancelBuff))
        .filter_map(Message::buff_mutation)
        .filter(|m| m.target == ENEMY)
        .map(|m| m.instance)
        .collect()
}

#[tokio::test]
async fn first_visible_refresh_declares_skye_mark_and_indicator_before_self_grants() {
    let mut d = skye_hidden_mark();
    let owner = active(&d.seat.model, OWNER, Def::SkyeLockedOnSkye)
        .unwrap()
        .prefix
        .instance;
    let strafe = active(&d.seat.model, OWNER, Def::SkyeCircleStrafing)
        .unwrap()
        .prefix
        .instance;
    publish(
        &mut d.seat,
        vec![
            CombatEvent::BuffUpdated {
                target: 2,
                instance: 9154,
                remaining_seconds: Some(4.),
                stacks: None,
            }
            .into(),
        ],
    );
    let grants = lock_records(&d);
    assert_eq!(
        grants
            .iter()
            .map(|g| (g.target, g.source, g.definition, g.duration_bits))
            .collect::<Vec<_>>(),
        [
            (ENEMY, OWNER, 602, 0x4400),
            (ENEMY, OWNER, 603, 0xbc00),
            (OWNER, OWNER, 601, 0xbc00),
            (OWNER, OWNER, 604, 0x3f33)
        ]
    );
    assert_eq!(grants[0].instance, 9154);
    let indicator = grants[1].instance;
    assert_ne!(indicator, 9154);
    publish(&mut d.seat, vec![lock(2, 9154)]);
    let next = lock_records(&d);
    assert_eq!(
        next.iter().map(|g| g.definition).collect::<Vec<_>>(),
        [602, 601, 604]
    );
    assert_ne!(next[0].instance, 9154);
    publish(&mut d.seat, vec![unlock()]);
    // 2f7085e8 #13500..05 repeats 601 and 602 on a live range break.
    let cancels: Vec<_> = d
        .seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter(|m| m.is(Opcode::CancelBuff))
        .map(|m| {
            let b = m.buff_mutation().unwrap();
            (b.target, b.instance)
        })
        .collect();
    assert_eq!(
        cancels,
        [
            (OWNER, owner),
            (OWNER, strafe),
            (OWNER, owner),
            (ENEMY, 9154),
            (ENEMY, indicator),
            (ENEMY, 9154)
        ]
    );
    for def in [Def::SkyeLockedOnTarget, Def::SkyeHardLockIndicator] {
        assert!(active(&d.seat.model, ENEMY, def).is_none());
    }
}

#[tokio::test]
async fn visible_target_without_a_witnessed_skye_pair_gets_no_orphan_cancels() {
    let mut d = skye_hidden_mark();
    let owner = active(&d.seat.model, OWNER, Def::SkyeLockedOnSkye).unwrap();
    publish(&mut d.seat, vec![unlock()]);
    assert!(cancellations(&d).is_empty());
    assert!(d.seat.history.last().unwrap().1.iter().any(|m| {
        m.is(Opcode::CancelBuff)
            && m.buff_mutation()
                .is_some_and(|b| b.target == OWNER && b.instance == owner.prefix.instance)
    }));
    assert!(active(&d.seat.model, OWNER, Def::SkyeLockedOnSkye).is_none());
}

#[tokio::test]
async fn skye_same_tick_retarget_cancels_the_pair_declared_in_this_delivery() {
    let mut d = Duel::new(CasualAral, "Skye", 3.);
    publish(&mut d.seat, vec![lock(2, 9154), unlock(), lock(4, 9155)]);
    let g = lock_records(&d);
    assert_eq!(
        g.iter().map(|b| b.definition).collect::<Vec<_>>(),
        [602, 603, 601, 604, 602, 603, 601, 604]
    );
    assert_eq!(
        (g[0].instance, g[4].instance, g[4].target),
        (9154, 9155, OWNER + 3)
    );
    assert_eq!(cancellations(&d), [9154, g[1].instance]);
    assert_ne!(g[1].instance, g[5].instance);
    assert_eq!(
        active(&d.seat.model, OWNER + 3, Def::SkyeHardLockIndicator)
            .unwrap()
            .prefix
            .instance,
        g[5].instance
    );
}

fn point_of_view_energy(before: f32, after: f32) {
    let mut world = halcyon_sim::World::new(3, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    let template = EntityTemplate::Celeste.as_raw();
    world.entities[0].type_id = template;
    world.entities.set_max_energy(0, 986.);
    world.entities.set_energy(0, 25.);
    let mut spawn = HeroSpawnBody::new(template.into(), 0, OWNER, 1, 17);
    (spawn.energy, spawn.max_energy, spawn.hp, spawn.max_hp) = (before, 954., 500., 1000.);
    let opening = spawn.encode();
    let mut mirror = ClientActorMirror::default();
    mirror.observe_declaration(&opening, 0, false);
    let mut model = WireClientModel::default();
    model.ingest(&[opening], 0);
    let level = [LevelUpBody {
        actor: OWNER,
        operand: 1,
    }
    .encode_padded()];
    mirror.observe_frame(&level, 1, 0, Some(&world));
    model.ingest(&level, 1);
    let observed = mirror.get(1).unwrap();
    assert!(!observed.visible);
    assert_eq!(observed.last_known_energy.to_bits(), after.to_bits());
    let hero = &model.actors[&OWNER];
    assert_eq!((hero.energy, hero.full().unwrap().energy), (after, 986.));
    assert_eq!(world.entities.energy(0), 25.);
}

#[test]
fn aral_hidden_half_energy_keeps_its_share_without_sampling_private_regen() {
    point_of_view_energy(477., 493.);
}

#[test]
fn aral_hidden_empty_energy_stays_empty_despite_private_regen() {
    point_of_view_energy(0., 0.);
}

async fn reboot_level(queue: KnownQueue) {
    let mut d = Duel::new(queue, "Alpha", 3.);
    for damage in [50000., 75.] {
        let events = d
            .seat
            .room
            .lock()
            .unwrap()
            .world
            .apply_true_damage(d.source, damage);
        publish(&mut d.seat, events);
    }
    let before = d.seat.model.actors[&OWNER].clone();
    assert!(before.rebooting);
    assert_eq!(before.hp, before.max_alt_hp - 75.);
    let (level, _) = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(1, 1)
        .unwrap();
    publish(
        &mut d.seat,
        vec![ProgressionEvent::Level { id: 1, level }.into()],
    );
    let levels: Vec<_> = d
        .seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter(|m| m.is(Opcode::LevelUp))
        .cloned()
        .collect();
    assert_eq!(
        levels,
        [LevelUpBody {
            actor: OWNER,
            operand: 1
        }
        .encode_padded()]
    );
    assert_eq!(
        d.seat.room.lock().unwrap().scene_views[0]
            .mirror
            .get(1)
            .unwrap()
            .last_known_hp,
        before.hp
    );
    let (live, seek) = d.seat.keyframe_models();
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    for model in [&live, &seek, &d.seat.model, &observer] {
        let a = &model.actors[&OWNER];
        assert!(a.rebooting);
        assert_eq!((a.hp, a.level), (before.hp, before.level + 1.));
        assert_eq!(
            a.full().unwrap().hp,
            before.full().unwrap().hp + hero_growth(a.template).hp
        );
    }
}

#[tokio::test]
async fn blitz_alpha_level_grows_primary_capacity_without_healing_reboot() {
    reboot_level(BlitzBotsSolo).await;
}

#[tokio::test]
async fn fold_alpha_partial_reboot_keeps_observed_damage_across_level_and_rejoin() {
    reboot_level(SoloBotsFold).await;
}

fn rise_damage_sequence(amounts: &[f32], after: f32) {
    let mut d = super::interruptions::rise("Varya");
    let before = d.seat.model.actors[&OWNER].clone();
    let damage = |amount| {
        Event::Combat(CombatEvent::Damage {
            source: 6,
            target: 1,
            projectile: None,
            effect: Default::default(),
            amount,
            hp: before.hp - amount,
            presentation: None,
        })
    };
    let mut events: Vec<_> = amounts.iter().copied().map(damage).collect();
    let (level, _) = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .practice_add_levels(1, 1)
        .unwrap();
    events.push(ProgressionEvent::Level { id: 1, level }.into());
    events.push(
        CombatEvent::CastStarted {
            source: 1,
            slot: AbilitySlot::A,
            selector_override: None,
            target: CastTarget::Point(Position { x: 2., y: 0. }),
            windup_ticks: 10,
            aim_height: None,
            energy_spent: Some(40.),
        }
        .into(),
    );
    events.push(damage(after));
    publish(&mut d.seat, events);
    let mut expected: Vec<_> = amounts
        .iter()
        .map(|a| (Opcode::HealthImpact, -*a))
        .collect();
    expected.extend([(Opcode::LevelUp, 1.), (Opcode::HealthImpact, -after)]);
    let actual: Vec<_> = d
        .seat
        .history
        .last()
        .unwrap()
        .1
        .iter()
        .filter_map(|m| {
            if let Some(h) = hit(m)
                && h.target == OWNER
            {
                assert_eq!(h.source, OWNER + 5);
                return Some((Opcode::HealthImpact, h.operand));
            }
            if m.is(Opcode::LevelUp) {
                let l = LevelUpBody::read_exact_or_padded(&m.body).unwrap();
                assert_eq!(l.actor, OWNER);
                return Some((Opcode::LevelUp, l.operand as f32));
            }
            None
        })
        .collect();
    assert_eq!(actual, expected);
    let hp = before.hp - amounts.iter().sum::<f32>();
    let expected_hp =
        hp + hero_growth(before.template).hp * (hp / before.full().unwrap().hp) - after;
    assert_eq!(
        d.seat.model.actors[&OWNER].hp.to_bits(),
        expected_hp.to_bits()
    );
}

#[tokio::test]
async fn rise_equal_impacts_straddle_one_pre_cast_level() {
    rise_damage_sequence(&[91.63556], 91.63556);
}

#[tokio::test]
async fn rise_two_distinct_hits_reduce_the_old_share_before_cast_growth() {
    rise_damage_sequence(&[80., 45.5], 17.25);
}

async fn roster(queue: KnownQueue, rule: Def) {
    let mut d = if queue == SoloBots {
        super::interruptions::rise("Varya")
    } else {
        Duel::new(queue, "Ringo", 3.)
    };
    let (live, seek) = d.seat.keyframe_models();
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    let heroes: Vec<_> = live.actors.iter().filter(|(_, a)| a.hero).collect();
    assert_eq!(heroes.len(), if queue == SoloBots { 10 } else { 6 });
    for (&id, a) in heroes {
        let g = active(&live, id, rule).unwrap_or_else(|| panic!("missing {rule:?} on {id}"));
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.target,
                g.prefix.duration_bits,
                g.expires
            ),
            (id, id, 0xbc00, None)
        );
        for (path, model) in [
            (Phase::KeyframeSeek, &seek),
            (Phase::Observer, &observer),
            (Phase::PostReconnectSnapshot, &d.seat.model),
        ] {
            let hero = &model.actors[&id];
            assert_eq!(
                (hero.template, hero.team, hero.level, hero.life),
                (a.template, a.team, a.level, a.life),
                "{path:?} {id}"
            );
            let restored =
                active(model, id, rule).unwrap_or_else(|| panic!("{path:?} {rule:?} {id}"));
            let mut expected = g.prefix;
            if path == Phase::Observer {
                expected.instance = g.wire_instance;
            }
            assert_eq!(restored.prefix, expected, "{path:?} {id}");
            assert_eq!(restored.extras, g.extras, "{path:?} {id}");
        }
    }
}

#[tokio::test]
async fn aral_both_teams_keep_the_public_regeneration_controller() {
    roster(CasualAral, Def::AralHeroRegen).await;
}
#[tokio::test]
async fn blitz_masked_roster_keeps_the_public_regeneration_controller() {
    roster(BlitzBotsSolo, Def::BlitzRegeneration).await;
}
#[tokio::test]
async fn fold_paired_impacts_survive_seek_rejoin_and_late_observer() {
    let mut d = Duel::new(SoloBotsFold, "Ringo", 3.);
    let mut expected = Vec::new();
    for (id, damage) in [(1, 75.), (d.victim, 125.)] {
        let actor = u32::from(wire_id(id));
        let before = &d.seat.model.actors[&actor];
        expected.push((actor, before.template, before.team, before.hp - damage));
        let events = d
            .seat
            .room
            .lock()
            .unwrap()
            .world
            .apply_true_damage(id, damage);
        publish(&mut d.seat, events);
        let impacts: Vec<_> = d
            .seat
            .history
            .last()
            .unwrap()
            .1
            .iter()
            .filter_map(hit)
            .filter(|h| h.target == actor)
            .map(|h| h.operand)
            .collect();
        assert_eq!(impacts, [-damage]);
    }
    let (live, seek) = d.seat.keyframe_models();
    let observer = d.observer().await;
    d.seat.disconnect();
    d.seat.connect();
    for model in [&live, &seek, &observer, &d.seat.model] {
        for &(actor, template, team, hp) in &expected {
            let a = &model.actors[&actor];
            assert_eq!((a.template, a.team, a.hp), (template, team, hp));
        }
    }
}
#[tokio::test]
async fn rise_all_ten_slots_retain_their_own_tuning_controller() {
    roster(SoloBots, Def::Standard5v5HeroTuning).await;
}

#[tokio::test]
async fn declared_corpse_retains_talent_but_does_not_recreate_travel() {
    let mut d = Duel::new(CasualAral, "Idris", 3.);
    let events = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(1, 50000.);
    publish(&mut d.seat, events);
    let talent = BuffApplication::talent_extended(
        OWNER,
        8011,
        halcyon_data::talent_buff_definition("Talent_Idris_ShimmerHeal").unwrap(),
        5,
    )
    .to_message()
    .unwrap();
    let travel = grant(Def::ItemTravel, 8012, -1.);
    let records = [
        (d.tick() - 1, vec![talent.clone(), travel]),
        (d.tick(), vec![Message::actor_death(OWNER, ENEMY)]),
    ];
    let snapshot = keyframe::Snapshot::capture(&d.seat.room.lock().unwrap(), 0, d.tick());
    let batch = snapshot.render_timeline(&records);
    let kept: Vec<_> = batch
        .iter()
        .filter(|m| application(m).is_some_and(|g| matches!(g.instance, 8011 | 8012)))
        .cloned()
        .collect();
    assert_eq!(kept, [talent]);
    let mut model = WireClientModel::default();
    model.ingest(&batch, d.tick());
    assert_eq!(model.actors[&OWNER].hp, 0.);
    assert_eq!(
        model.actors[&OWNER].buffs[&8011].extras.unwrap().words,
        [0, 0, 5, 0]
    );
}

#[tokio::test]
async fn blitz_turn_back_into_last_cell_settles_on_the_completed_minion_step() {
    let mut world = halcyon_sim::World::new(7, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_blitz().unwrap();
    for _ in 0..60 * TICK_HZ {
        world.step();
        for unit in world
            .entities
            .iter_views()
            .filter(|u| u.kind == Kind::Minion)
        {
            let Some(from) = unit.walk_origin(world.tick) else {
                continue;
            };
            let step = unit.position();
            if step == from {
                continue;
            }
            let actor = wire_id(unit.id);
            let previous = Position {
                x: from.x.floor() + 0.5 + (step.x - from.x).signum(),
                y: from.y.floor() + 0.5 + (step.y - from.y).signum(),
            };
            let mut mirror = ClientActorMirror::default();
            let spawn = EntitySpawnBody::new(
                unit.type_id.into(),
                EntitySpawnBody::MINION_SKIN,
                actor.into(),
                40,
                unit.team + 1,
            )
            .encode();
            mirror.observe_declaration(&spawn, world.tick, true);
            let mut prior = vec![
                point_move::destination(40, previous),
                Message::position(actor, previous.x, previous.y),
            ];
            mirror.anchor_blitz_settling_steps(&world, &mut prior);
            let mut path = vec![prior[0].clone(), Message::position(actor, from.x, from.y)];
            mirror.anchor_blitz_settling_steps(&world, &mut path);
            assert_eq!(
                path,
                [prior[0].clone(), Message::position(actor, step.x, step.y)]
            );
            let mut model = WireClientModel::default();
            model.ingest(&[spawn], world.tick - 1);
            model.ingest(&prior, world.tick - 1);
            model.ingest(&path, world.tick);
            let a = &model.actors[&u32::from(actor)];
            assert_eq!(
                (a.position[0], a.position[2], a.fixed_at),
                (step.x, step.y, world.tick)
            );
            return;
        }
    }
    panic!("no walking minion")
}

#[tokio::test]
async fn reim_chill_winds_shares_a_single_root_anchor() {
    let (c, start) = replay_client("aral_cast_reim_b_chill_winds_root");
    let batch = records(&c, start);
    let i = batch
        .iter()
        .position(|m| application(m).is_some_and(|b| b.definition == 654))
        .unwrap();
    assert_grant(batch[i], Def::ReimImmobilize, OWNER, ENEMY, 1.);
    assert_eq!(*batch[i + 1], Message::position(ENEMY as u16, 1.8, 0.));
    assert_eq!(batch.iter().filter(|m| ***m == *batch[i + 1]).count(), 1);
}

#[tokio::test]
async fn lyra_arcane_passage_moves_before_the_matching_sight_correction() {
    let mut d = opponents("Lyra");
    hide(&mut d);
    assert!(!d.seat.room.lock().unwrap().world.visible_index(0, 1));
    let start = d.seat.history.len();
    // Enter the already-open passage from fog. The initial cast itself
    // would reveal Lyra before the transit.
    let destination = Position { x: -18., y: 0. };
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, destination);
    publish(
        &mut d.seat,
        vec![
            CombatEvent::ForcedMove {
                actor: 2,
                source: 2,
                kind: halcyon_sim::ForcedMoveKind::Portal,
                origin: Position { x: 40., y: 0. },
                destination,
                speed: 0.,
                height: 0.,
                duration_seconds: 0.,
                lock: None,
            }
            .into(),
        ],
    );
    assert!(d.seat.room.lock().unwrap().world.visible_index(0, 1));
    let moves: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(|m| {
            if m.is(Opcode::TeleportTo) {
                let b = TeleportToBody::read_exact_or_padded(&m.body).unwrap();
                if b.actor == ENEMY {
                    assert_eq!(b.flag, 0);
                    return Some((Opcode::TeleportTo, b.position[0], b.position[2]));
                }
            } else if m.is(Opcode::MoveToCorrection) {
                let p = PositionBody::read_body(&m.body).unwrap();
                if p.actor == ENEMY {
                    return Some((Opcode::MoveToCorrection, p.x, p.y));
                }
            }
            None
        })
        .collect();
    assert_eq!(
        moves,
        [
            (Opcode::TeleportTo, -18., 0.),
            (Opcode::MoveToCorrection, -18., 0.)
        ]
    );
}

fn adjustments(d: &Duel, start: usize) -> Vec<(u32, f32)> {
    records(&d.seat, start)
        .into_iter()
        .filter(|m| m.is(Opcode::ModifyCooldown))
        .filter_map(|m| {
            let b = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
            (b.owner == OWNER && b.mode == 0 && b.value < 0.).then_some((b.key, b.value))
        })
        .collect()
}

#[tokio::test]
async fn baron_follow_up_attacks_each_cut_jump_jets_once() {
    let mut d = Duel::new(BlitzBotsSolo, "Baron", 3.);
    d.order(Command::Cast {
        slot: AbilitySlot::B,
        target: CastTarget::Point(Position { x: 1., y: 0. }),
    });
    for _ in 0..40 {
        d.seat.step(&[]);
    }
    let start = d.seat.history.len();
    d.order(Command::Attack(d.victim));
    for _ in 0..18 {
        d.seat.step(&[]);
    }
    assert_eq!(adjustments(&d, start), [(0x855ebf2f, -1.5); 2]);
    let impacts: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(hit)
        .filter(|h| h.source == OWNER && h.target == u32::from(wire_id(d.victim)))
        .collect();
    assert_eq!(impacts.len(), 2, "{impacts:?}");
}

fn clockwork(queue: KnownQueue) {
    let (mut d, _) = Duel::with_setup(queue, "Gwen", 3., |world| {
        world.entities.set_gold(0, 10000);
        world.purchase(1, BasicItem::Clockwork).unwrap()
    });
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    d.order(Command::Cast {
        slot: AbilitySlot::A,
        target: CastTarget::Point(Position { x: 5., y: 0. }),
    });
    for _ in 0..25 {
        d.seat.step(&[]);
    }
    // Ten percent of the remaining boosted cooldown rounds to eleven ticks.
    assert_eq!(
        adjustments(&d, start),
        [(0x35421f5b, -11. / TICK_HZ as f32)]
    );
    let batch = records(&d.seat, start);
    let cut = batch
        .iter()
        .position(|m| {
            m.is(Opcode::ModifyCooldown)
                && ModifyCooldownBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|b| b.key == 0x35421f5b && b.mode == 0)
        })
        .unwrap();
    let first_hit = batch
        .iter()
        .position(|m| {
            hit(m).is_some_and(|h| h.source == OWNER && h.target == u32::from(wire_id(d.victim)))
        })
        .unwrap();
    assert!(cut < first_hit);
}

#[tokio::test]
async fn blitz_clockwork_cuts_buckshot_once_for_both_damage_components() {
    clockwork(BlitzBotsSolo);
}
#[tokio::test]
async fn fold_clockwork_cuts_buckshot_once_for_both_damage_components() {
    clockwork(SoloBotsFold);
}

fn tiny_pool(item: Option<BasicItem>) -> (Vec<(f32, f32)>, Vec<f32>) {
    let (mut d, command) = Duel::with_setup(SoloBotsFold, "Celeste", 3., |world| {
        world.entities.set_gold(0, 5000);
        if let Some(item) = item {
            let instance = world.purchase(1, item).unwrap().granted.instance;
            Command::ActivateItem {
                instance,
                target: ItemTarget::SelfCast,
            }
        } else {
            // Fold normally starts without a flask. Supply the native starter
            // inventory while keeping Fold's per-tick restoration schedule.
            let mut starter = halcyon_sim::World::new(7, 6);
            starter.use_six_human_roster().unwrap();
            starter.use_aral_lane().unwrap();
            world.entities[0].aral_inventory = starter.entities[0].aral_inventory.take();
            Command::ActivateHealingFlask { instance: 2000 }
        }
    });
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world.entities.set_max_energy(0, 1.);
        r.world.entities.set_energy(0, 0.);
    }
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    let mut receipts = Vec::new();
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .command(1, command)
        .unwrap();
    for _ in 0..2 {
        let mut r = d.seat.room.lock().unwrap();
        for e in r.tick_capturing_events() {
            if let Event::Progression(ProgressionEvent::EnergyRestored {
                id: 1,
                amount,
                energy,
            }) = e
            {
                receipts.push((amount, energy));
            }
        }
        let tick = r.world.tick;
        drop(r);
        d.seat.drain(tick);
    }
    let changes = records(&d.seat, start)
        .into_iter()
        .filter_map(ResourceChange::read)
        .filter(|c| c.actor == OWNER && c.resource() == ActorResource::Energy)
        .map(|c| {
            assert_eq!(c.set_mode, 0);
            c.value
        })
        .collect();
    (receipts, changes)
}

#[tokio::test]
async fn fold_flask_reports_each_fraction_below_the_wire_increment_threshold() {
    let gain = 0.3_f32 / 100.;
    assert_eq!(
        tiny_pool(None),
        (vec![(gain, gain), (gain, gain * 2.)], vec![])
    );
}

#[tokio::test]
async fn fold_halcyon_potion_reports_only_the_unfilled_point() {
    assert_eq!(
        tiny_pool(Some(BasicItem::HalcyonPotion)),
        (vec![(1., 1.)], vec![1.])
    );
}

#[tokio::test]
async fn ranged_bot_arrival_faces_the_hero_before_play_without_a_second_stop() {
    let mut d = opponents("Celeste");
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(1, Position { x: -11., y: 0. });
    d.seat.step(&[(2, Command::Attack(1))]);
    {
        let mut r = d.seat.room.lock().unwrap();
        let tick = r.world.tick;
        r.world.entities[1].bot = true;
        r.world
            .entities
            .set_position(1, Position { x: -18., y: 0. });
        r.scene_views[0]
            .mirror
            .observe_sent(&Message::position(ENEMY as u16, -18., 0.), tick);
    }
    let start = d.seat.history.len();
    d.seat.step(&[(2, Command::Attack(1))]);
    let sequence: Vec<_> = records(&d.seat, start)
        .into_iter()
        .filter_map(|m| match m.known_opcode()? {
            Opcode::StopActor => {
                let b = StopActorBody::read_exact_or_padded(&m.body).unwrap();
                (b.actor == ENEMY).then_some((Opcode::StopActor, 0))
            }
            Opcode::MoveAndFace => {
                let b = MoveAndFaceBody::read_exact_or_padded(&m.body).unwrap();
                (b.actor == ENEMY).then_some((Opcode::MoveAndFace, b.reference))
            }
            Opcode::PlayTargetAbility => {
                let b = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
                (b.actor == ENEMY).then_some((Opcode::PlayTargetAbility, b.target))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        sequence,
        [
            (Opcode::MoveAndFace, OWNER),
            (Opcode::PlayTargetAbility, OWNER)
        ]
    );
}

#[tokio::test]
async fn reim_root_on_a_swinging_lane_minion_pins_only_after_the_grant() {
    let mut d = Duel::new(CasualAral, "Reim", 6.);
    let minion = {
        let mut r = d.seat.room.lock().unwrap();
        let w = &mut r.world;
        w.practice_spawn_wave();
        let i = w
            .entities
            .iter()
            .position(|u| u.kind == Kind::Minion && u.team != w.entities[0].team)
            .unwrap();
        w.entities[i].type_id = EntityTemplate::LeadMinion.as_raw();
        w.entities.set_position(i, Position { x: 1., y: 0. });
        w.entities[i].bot = false;
        w.entities[i].id
    };
    d.seat.step(&[]);
    let actor = u32::from(wire_id(minion));
    assert!(d.seat.model.actors.contains_key(&actor));
    publish(
        &mut d.seat,
        vec![
            CombatEvent::Attack {
                source: minion,
                target: 1,
                projectile: None,
            }
            .into(),
            halcyon_sim::HeroAbilityEvent::ChillWindsRoot {
                source: 1,
                target: minion,
                instance: 8000,
                movement_instance: 8001,
                duration: 1.,
            }
            .into(),
        ],
    );
    let b = &d.seat.history.last().unwrap().1;
    let play = b
        .iter()
        .position(|m| {
            m.is(Opcode::PlayTargetAbility)
                && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|p| p.actor == actor && p.target == OWNER)
        })
        .unwrap();
    let root = b
        .iter()
        .position(|m| application(m).is_some_and(|g| g.target == actor && g.definition == 654))
        .unwrap();
    assert!(play < root);
    assert_eq!(
        assert_grant(&b[root], Def::ReimImmobilize, OWNER, actor, 1.),
        8000 + u32::from(wire_id(0))
    );
    let anchors: Vec<_> = b
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            if !m.is(Opcode::MoveToCorrection) {
                return None;
            }
            let p = PositionBody::read_body(&m.body).unwrap();
            (p.actor == actor).then_some((i, p.x, p.y))
        })
        .collect();
    assert_eq!(anchors, [(root + 1, 1., 0.)]);
    let a = &d.seat.model.actors[&actor];
    assert_eq!(
        (a.position[0], a.position[2], a.fixed_at),
        (1., 0., d.tick())
    );
}

fn assert_treads_paths(models: [WireClientModel; 4], durations: [u16; 4]) {
    for ((m, bits), wire) in models
        .iter()
        .zip(durations)
        .zip([7028, 4194921, 7028, 7028])
    {
        let g = active(m, ENEMY, Def::ItemWarTreadsSpeed).unwrap();
        assert_eq!(
            (
                g.prefix.source,
                g.prefix.target,
                g.prefix.duration_bits,
                g.wire_instance,
                g.stacks,
                g.expires
            ),
            (ENEMY, ENEMY, bits, wire, 1, Some(763))
        );
    }
}

#[tokio::test]
async fn war_treads_revealed_after_one_second_has_one_seat_handle() {
    let mut d = sprint();
    continuity_edges::walk(&mut d, 19);
    reveal(&mut d);
    let grants = sprint_grants(&d, 0);
    assert_eq!(grants.len(), 1);
    assert_eq!(
        assert_grant(grants[0], Def::ItemWarTreadsSpeed, ENEMY, ENEMY, 2.),
        4194921
    );
    assert_treads_paths(continuity_edges::snapshots(&mut d).await, [0x4000; 4]);
}

#[tokio::test]
async fn second_reveal_keeps_the_first_sprint_and_restores_only_its_final_second() {
    let mut d = sprint();
    continuity_edges::walk(&mut d, 19);
    reveal(&mut d);
    d.seat.disconnect();
    d.seat.connect();
    let start = d.seat.history.len();
    hide(&mut d);
    continuity_edges::walk(&mut d, 18);
    reveal(&mut d);
    assert!(sprint_grants(&d, start).is_empty());
    assert_treads_paths(
        continuity_edges::snapshots(&mut d).await,
        [0x4000, 0x3c00, 0x3c00, 0x3c00],
    );
}
