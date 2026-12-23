use super::{Batch, messages::wire_id, slots::tower_aggro::View};
use halcyon_protocol::{
    AttributeChange, BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, LevelUpBody,
    Message,
};
use halcyon_sim::TurretEffect;
use halcyon_sim::{Kind, TICK_HZ, World};

pub(crate) fn append(world: &World, view: &View, out: &mut Batch) {
    if !world.aral_turret_level_tick() {
        return;
    }
    // The original sends each side in ascending static slot order, away first.
    // Destroyed towers retain their declarations. No hero XP update accompanies 0434.
    for team in [1, 0] {
        for tower in world
            .entities
            .iter()
            .filter(|e| e.team == team && e.kind == Kind::Tower)
        {
            if let Some(slot) = world.aral_structure_slot(tower.id)
                && view.registered(tower.id, slot)
            {
                out.push(
                    LevelUpBody {
                        actor: u32::from(wire_id(tower.id)),
                        operand: 1,
                    }
                    .encode_padded(),
                );
            }
        }
    }
}

// ARAL 06 #7554..7557 and #9392..9393. These are additive
// damage modifiers, separate from weapon and crystal power.
const DAMAGE_MODIFIERS: [u8; 2] = [13, 14];

pub(crate) fn effect(
    out: &mut Batch,
    tower: u32,
    change: TurretEffect,
    visible: &impl Fn(u32) -> bool,
) {
    if !visible(tower) {
        return;
    }
    let actor = u32::from(wire_id(tower));
    let grant = |target: u32, instance: u32, definition: Def, seconds: f32| {
        BuffApplication {
            prefix: BuffPrefix {
                target,
                source: actor,
                instance: instance + u32::from(wire_id(0)),
                definition: definition.as_raw(),
                duration_bits: BuffPrefix::truncated_duration_bits(seconds),
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .expect("turret contact")
    };
    let delta = match change {
        TurretEffect::Attackable {
            attacker,
            instance,
            ticks,
        } => {
            if visible(attacker) {
                out.push(grant(
                    u32::from(wire_id(attacker)),
                    instance,
                    Def::TurretAttackableTarget,
                    ticks as f32 / TICK_HZ as f32,
                ));
            }
            return;
        }
        TurretEffect::Amplify {
            instance,
            ticks,
            delta,
            ..
        } => {
            out.push(grant(
                actor,
                instance,
                Def::TurretDamageAmp,
                ticks as f32 / TICK_HZ as f32,
            ));
            delta
        }
        TurretEffect::Reset { delta } => delta,
        TurretEffect::Fall { instance } => {
            out.push(grant(actor, instance, Def::Revealed, 2.2));
            return;
        }
    };
    damage_modifiers(out, actor, delta);
}

pub(crate) fn damage_modifiers(out: &mut Batch, actor: u32, delta: f32) {
    if delta != 0. {
        out.extend(DAMAGE_MODIFIERS.map(|index| {
            AttributeChange {
                actor,
                source: u32::MAX,
                value: delta,
                index,
                layer: 1,
                set_mode: 0,
            }
            .message()
        }));
    }
}

pub(crate) fn resume(world: &World, view: &View, visible: &impl Fn(u32) -> bool, out: &mut Batch) {
    for (id, change) in world.active_turret_effects() {
        // Rise allocates its structure slots per scene.
        let declared = match world.aral_structure_slot(id) {
            Some(slot) => view.registered(id, slot),
            None => view.slot(id).is_some(),
        };
        if !declared {
            continue;
        }
        if let TurretEffect::Amplify {
            instance,
            ticks,
            delta,
            stacks,
        } = change
        {
            let actor = u32::from(wire_id(id));
            out.push(active_ramp(actor, instance, ticks, stacks));
            damage_modifiers(out, actor, delta);
        } else {
            effect(out, id, change, &|actor| actor == id || visible(actor));
        }
    }
}

/// c65272bb checkpoints 60.015, 80.028 and 100.029: one 043F per ramp, with
/// the first live instance, the remaining time and the stack count.
fn active_ramp(actor: u32, instance: u32, ticks: u64, stacks: u8) -> Message {
    BuffApplication {
        prefix: BuffPrefix::timed_self(
            actor,
            instance + u32::from(wire_id(0)),
            Def::TurretDamageAmp,
            ticks as f32 / TICK_HZ as f32,
        ),
        extras: Some(BuffExtras {
            stacks: u16::from(stacks),
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("active turret ramp")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::modes::aral;
    use crate::protocol_invariants_tests::confirm_solo_room;
    use crate::transport::recording::is_recordable_message;
    use halcyon_data::EntityTemplate;
    use halcyon_protocol::{EntitySpawnBody, Opcode};

    const TOWERS: [u32; 10] = [2011, 2012, 2013, 2014, 2015, 2003, 2004, 2005, 2006, 2007];

    fn aral_world() -> World {
        let mut world = World::new(2, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world
    }

    fn actors(messages: &[Message]) -> Vec<u32> {
        messages
            .iter()
            .map(|m| {
                assert!(m.is(Opcode::LevelUp));
                assert_eq!(&m.body[4..], &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
                assert!(is_recordable_message(m.clone()));
                u32::from_be_bytes(m.body[..4].try_into().unwrap())
            })
            .collect()
    }

    #[test]
    fn a_rise_tower_answers_each_hero_hit_with_an_independent_marker() {
        use halcyon_sim::{CombatEvent, Event};
        // Solo #16567: 000005ef 000007d9 4200 000029a0 00c5, padded to 20 bytes.
        let mut world = World::new(2, 10);
        world.use_sovereigns_rise_5v5(None).unwrap();
        let (hero, tower) = (1, 510);
        let hit = |instance, visible: &dyn Fn(u32) -> bool| {
            let mut out = Batch::new();
            let change = TurretEffect::Attackable {
                attacker: hero,
                instance,
                ticks: 3 * TICK_HZ,
            };
            crate::replication::messages::append_combat(
                &mut out,
                &world,
                &Event::Combat(CombatEvent::AralTurret { tower, change }),
                visible,
            );
            out
        };
        for instance in [700_u32, 701] {
            let out = hit(instance, &|_| true);
            let [mark] = &out[..] else { panic!("{out:?}") };
            assert!(mark.is(Opcode::ApplyBuffCompact));
            assert_eq!(mark.body[..4], u32::from(wire_id(hero)).to_be_bytes());
            assert_eq!(mark.body[4..8], u32::from(wire_id(tower)).to_be_bytes());
            assert_eq!(mark.body[8..10], 0x4200_u16.to_be_bytes());
            assert_eq!(mark.body[10..14], (instance + 1499).to_be_bytes());
            assert_eq!(mark.body[14..16], 197_u16.to_be_bytes());
        }
        assert!(hit(702, &|id| id != tower).is_empty());
        assert!(hit(703, &|id| id != hero).is_empty());
    }

    fn rise_tower(world: &mut World) -> (u32, halcyon_sim::Position, halcyon_sim::Position) {
        world.tick = halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS + 1;
        let team = world.entities[0].team;
        let index = world
            .entities
            .iter()
            .position(|e| {
                e.kind == Kind::Tower
                    && e.team != team
                    && e.type_id == EntityTemplate::OuterTurret5v5.as_raw()
            })
            .unwrap();
        let tower = world.entities[index].id;
        let lane = world.entities.position(0);
        let mut near = world.entities.position(index);
        near.x += 3. * (lane.x - near.x).signum();

        (tower, lane, near)
    }

    /// Stop one tick after the second hit, with the hero back out of range.
    pub(crate) fn active_rise_ramp(
        world: &mut World,
        mut observe: impl FnMut(u64, &[Message]),
    ) -> u32 {
        let (tower, home, near) = rise_tower(world);
        let mut hits = 0;
        for _ in 0..10 * TICK_HZ {
            let full = world.entities.max_hp(0);
            world.entities.set_position(0, near);
            world.entities.set_hp(0, full);
            for event in world.step() {
                if let halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::AralTurret {
                    tower: id,
                    change: TurretEffect::Amplify { .. },
                }) = event
                    && id == tower
                {
                    let mut batch = Batch::new();
                    crate::replication::messages::append_combat(&mut batch, world, &event, |_| {
                        true
                    });
                    observe(world.tick, &batch);
                    hits += 1;
                }
            }
            if hits == 2 {
                world.entities.set_position(0, home);
                world.step();
                return u32::from(wire_id(tower));
            }
        }
        panic!("expected two hits from tower {tower}, saw {hits}");
    }

    pub(crate) fn ramp_changes(batch: &[Message], tower: u32) -> Vec<(u8, f32)> {
        batch
            .iter()
            .filter_map(AttributeChange::read)
            .filter(|c| c.actor == tower && DAMAGE_MODIFIERS.contains(&c.index))
            .map(|c| (c.index, c.value))
            .collect()
    }

    #[test]
    fn rise_tower_shots_on_heroes_publish_and_resume_the_recorded_ramp() {
        // Solo #12579..12581, #13127..13129 and #16038..16039, tower 2009.
        let ramp = |tower: u32, instance: u32, ticks: u64| {
            let mut body = tower.to_be_bytes().repeat(2);
            let seconds = ticks as f32 / TICK_HZ as f32;
            body.extend(BuffPrefix::truncated_duration_bits(seconds).to_be_bytes());
            body.extend((instance + 1499).to_be_bytes());
            body.extend(193_u16.to_be_bytes());
            body
        };
        let modifiers = |tower: u32, value: f32| {
            [13, 14].map(|index| {
                let mut body = tower.to_be_bytes().to_vec();
                body.extend(u32::MAX.to_be_bytes());
                body.extend(value.to_be_bytes());
                body.extend([index, 1, 0]);
                body
            })
        };
        assert_eq!(ramp(2009, 0, 4 * TICK_HZ)[8..10], [0x44, 0]);

        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(2, 10, data).unwrap();
        world.use_sovereigns_rise_5v5(Some(data)).unwrap();
        let (tower, lane, near) = rise_tower(&mut world);
        let wire = u32::from(wire_id(tower));

        // Any registered slot will do: borrow an ARAL declaration.
        let aral = aral_world();
        let sample = aral
            .entities
            .iter_views()
            .find_map(|e| aral::spawn::structure(&aral, e))
            .unwrap();
        let mut spawn = EntitySpawnBody::read_body(&sample.body).unwrap();
        spawn.actor = wire;
        let mut view = View::default();
        let hidden = View::default();
        view.declarations(&[spawn.encode()]);

        let mut hits = 0_u8;
        let mut last = 0;
        let mut first = None;
        for _ in 0..20 * TICK_HZ {
            if hits < 3 {
                world.entities.set_position(0, near);
                let full = world.entities.vitals(0).max_hp;
                world.entities.set_hp(0, full);
            } else {
                world.entities.set_position(0, lane);
            }
            let events = world.step();
            let effects: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    halcyon_sim::Event::Combat(halcyon_sim::CombatEvent::AralTurret {
                        tower: source,
                        change,
                    }) if *source == tower => Some((event, *change)),
                    _ => None,
                })
                .collect();
            let Some((event, change)) = effects.first() else {
                continue;
            };
            assert_eq!(effects.len(), 1);
            let mut out = Batch::new();
            crate::replication::messages::append_combat(&mut out, &world, event, |_| true);
            assert!(out.iter().all(|m| is_recordable_message(m.clone())));
            let bodies: Vec<_> = out.iter().map(|m| &m.body[..]).collect();
            let mut resumed = Batch::new();
            resume(&world, &hidden, &|_| true, &mut resumed);
            assert!(resumed.is_empty());
            resume(&world, &view, &|_| true, &mut resumed);
            match *change {
                TurretEffect::Amplify { instance, .. } => {
                    hits += 1;
                    last = world.tick;
                    let grant = ramp(wire, instance, 4 * TICK_HZ);
                    assert!(bodies[0].starts_with(&grant));
                    // The third hit only refreshes the capped ramp.
                    assert_eq!(bodies.len(), if hits < 3 { 3 } else { 1 });
                    for (body, change) in bodies[1..].iter().zip(modifiers(wire, 0.625)) {
                        assert!(body.starts_with(&change));
                    }
                    // The checkpoint names the first hit, not the latest.
                    let first = *first.get_or_insert(instance);
                    assert_eq!(instance == first, hits == 1);
                    let mut active = ramp(wire, first, 4 * TICK_HZ);
                    active.extend(u16::from(hits.min(2)).to_be_bytes());
                    active.extend([0; 16]);
                    assert!(resumed[0].is(Opcode::ApplyBuffExtended));
                    assert_eq!(resumed[0].body, active);
                    assert!(is_recordable_message(resumed[0].clone()));
                    let total = 0.625 * f32::from(hits.min(2));
                    assert_eq!(resumed.len(), 3);
                    for (m, change) in resumed[1..].iter().zip(modifiers(wire, total)) {
                        assert!(m.body.starts_with(&change));
                    }
                }
                TurretEffect::Reset { .. } => {
                    assert_eq!((hits, world.tick - last), (3, 4 * TICK_HZ));
                    assert_eq!(bodies.len(), 2);
                    for (body, change) in bodies.iter().zip(modifiers(wire, -1.25)) {
                        assert!(body.starts_with(&change));
                    }
                    assert!(resumed.is_empty());
                    return;
                }
                other => panic!("{other:?}"),
            }
        }
        panic!("{hits} hits and no reset");
    }

    #[test]
    fn every_recorded_tower_fall_reproduces_team_gold_and_defender_refresh_order() {
        use crate::modes::aral::fixtures;
        use crate::replication::{hero_progress, messages};
        use halcyon_sim::{
            CombatEvent, CombatFeedback, Command, Event, ProgressionEvent, RewardSource,
        };
        let base = u32::from(wire_id(0));
        let mut counts = [0; 3];
        for line in include_str!("../modes/aral/fixtures/aral_towers.tsv")
            .lines()
            .skip(1)
        {
            let cols = line.split_whitespace().collect::<Vec<_>>();
            let [_, _, teams, target, killer, reveal, gold, timers] = cols[..] else {
                panic!("{line}")
            };
            let teams = teams.bytes().map(|t| t - b'1').collect::<Vec<_>>();
            let mut world = World::new(7, 6);
            world.use_six_human_roster().unwrap();
            world.assign_teams(&teams).unwrap();
            world.use_aral_lane().unwrap();
            let id = target.parse::<u32>().unwrap() - base;
            let i = world.entities.gameplay_index(id).unwrap();
            let side = world.entities[i].team;
            let local = world.aral_structure_slot(id).unwrap() % 8;
            // Replay with the observed hero when available. A minion last
            // hit pays the same roster, so use a living team member there.
            let src = killer
                .parse::<u32>()
                .unwrap()
                .checked_sub(base)
                .filter(|id| (1..=6).contains(id))
                .unwrap_or_else(|| (1..=6).find(|&h| teams[h as usize - 1] != side).unwrap());
            for j in 6..world.entities.len() {
                let e = &world.entities[j];
                if e.team == side
                    && e.kind == Kind::Tower
                    && world.aral_structure_slot(e.id).unwrap() % 8 > local
                {
                    world.entities.set_hp(j, 0.);
                }
            }
            let defenders = timers
                .split(',')
                .filter(|s| *s != "-")
                .map(|s| s.parse::<u32>().unwrap() - base)
                .collect::<Vec<_>>();
            for &defender in &defenders {
                let j = world.entities.gameplay_index(defender).unwrap();
                world.entities.set_hp(j, 0.);
                world.entities.set_respawn(j, 800);
            }
            let position = world.entities.position(i);
            world.entities.set_position(src as usize - 1, position);
            world.entities.set_hp(i, 0.1);
            world.command(src, Command::Attack(id)).unwrap();
            let mut out = Vec::new();
            let mut actual_timers = Vec::new();
            for _ in 0..80 {
                let events = world.step();
                for event in events {
                    match event {
                        Event::Combat(
                            CombatEvent::Feedback {
                                actor,
                                feedback: CombatFeedback::DeathReveal { .. },
                            }
                            | CombatEvent::AralTurret {
                                tower: actor,
                                change: TurretEffect::Fall { .. },
                            },
                        ) if actor == id => {
                            messages::append_combat(&mut out, &world, &event, |_| true);
                        }
                        Event::Progression(ProgressionEvent::GoldAward {
                            reward: RewardSource::TowerTeam,
                            ..
                        }) => {
                            hero_progress::append_declared_award(&world, &mut out, &event);
                        }
                        Event::Progression(ProgressionEvent::RespawnTimer { id, .. }) => {
                            actual_timers.push(id)
                        }
                        _ => {}
                    }
                }
                if world.entities.hp(i) == 0. {
                    break;
                }
            }
            assert_eq!(actual_timers, defenders, "{line}");
            assert_eq!(out.len(), 4, "{line}");
            let mut expected = fixtures::bytes(reveal);
            assert!(out[0].is(Opcode::ApplyBuffCompact));
            out[0].pad_transport_body();
            // The local scene allocator chooses its own fresh instance.
            expected[10..14].copy_from_slice(&out[0].body[10..14]);
            assert_eq!(out[0].body, expected);
            counts[0] += 1;
            for (m, expected) in out.iter_mut().skip(1).zip(gold.split(',')) {
                m.pad_transport_body();
                assert_eq!(m.body, fixtures::bytes(expected), "{line}");
                counts[1] += 1;
            }
            counts[2] += actual_timers.len();
        }
        assert_eq!(counts, [35, 105, 29]);
    }

    #[test]
    fn aral_rejoined_structure_declarations_include_all_completed_level_pulses() {
        let mut w = aral_world();
        for (tick, level) in [
            (4801, 1.),
            (4802, 2.),
            (7202, 3.),
            (9602, 4.),
            (12002, 5.),
            (14402, 5.),
        ] {
            w.tick = tick - 1;
            w.step();
            let mut towers = 0;
            for e in w.entities.iter_views().filter(|e| e.kind == Kind::Tower) {
                let declaration = aral::spawn::structure(&w, e).unwrap();
                let body = EntitySpawnBody::read_body(&declaration.body).unwrap();
                assert_eq!(body.stat_level(), level, "{tick}");
                towers += 1;
            }
            assert_eq!(towers, 10);
        }
    }

    #[test]
    fn only_observed_ticks_emit_the_ten_towers_in_wire_order_including_fallen_ones() {
        let mut world = aral_world();
        let mut view = View::default();
        let opening: Batch = world
            .entities
            .iter_views()
            .filter_map(|e| aral::spawn::structure(&world, e))
            .collect();
        view.declarations(&opening);
        // The first batch includes these three towers after their 0430 deaths.
        for slot in [7, 6, 15] {
            let idx = world
                .entities
                .iter()
                .position(|e| world.aral_structure_slot(e.id) == Some(slot))
                .unwrap();
            world.entities.set_hp(idx, 0.);
        }
        let mut out = Batch::new();
        let mut ticks = Vec::new();
        for tick in 0..=14_500 {
            world.tick = tick;
            append(&world, &view, &mut out);
            if !out.is_empty() {
                ticks.push(tick);
                assert_eq!(actors(&out), TOWERS);
                out.clear();
            }
        }
        assert_eq!(ticks, [4802, 7202, 9602, 12002]);
    }

    #[tokio::test]
    async fn a_crystal_hit_after_the_shooters_death_reaches_both_teams_that_saw_the_shot() {
        use crate::replication::aral_tests::{connect, room_with_six_seats};
        use crate::transport::Delivery;
        use halcyon_protocol::ImpactBody;
        use halcyon_sim::{
            CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Event, ImpactEffect,
            ProjectileId,
        };
        // 8033dd36 local reproduction. 1500 shoots at 684.70 and falls
        // at 684.95. The other team still needs the 399 damage at 685.20.
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.world.entities[0].type_id = halcyon_data::EntityTemplate::Caine.as_raw();
        room.phase(crate::RoomPhase::Running);
        let opening = aral::opening(&mut room, 0, None);
        let mut streams = [0, 3, 4].map(|seat| {
            room.scene_views[seat].declarations(&opening);
            connect(&mut room, seat)
        });
        let source = 1;
        let target = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + 9;
        let slot = room.world.entities.gameplay_index(target).unwrap();
        assert_eq!(room.world.entities[slot].kind, Kind::Crystal);
        let pos = room.world.entities.position(slot);
        room.world.entities.set_position(0, pos);
        room.world.entities.set_position(1, pos);
        let id = ProjectileId::Hero(14);
        let projectile = Some(id);
        let play = [CombatEvent::Attack {
            source,
            target,
            projectile,
        }
        .into()];
        let release_tick = room.world.tick;
        room.replicate(&play);
        crate::replication::npc_projectile::publish(&mut room, &play, &[false]);
        for rx in &mut streams {
            assert!(
                std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .any(|m| crate::replication::npc_attack::actors(&m) == Some((source, target)))
            );
        }
        for seat in [0, 3, 4] {
            let generation = room.seats[seat].gameplay_peer().unwrap().generation;
            assert!(!room.scene_views[seat].saw_projectile(id, generation));
        }
        room.world.tick += 2;
        let fire = CombatEvent::BasicProjectile {
            projectile: id,
            source,
            target,
            release_tick,
            secondary: None,
        };
        crate::replication::npc_projectile::publish(&mut room, &[fire.into()], &[false]);
        for (seat, rx) in [0, 3, 4].into_iter().zip(&mut streams) {
            let generation = room.seats[seat].gameplay_peer().unwrap().generation;
            assert!(room.scene_views[seat].saw_projectile(id, generation));
            assert_eq!(
                std::iter::from_fn(|| rx.try_recv().ok())
                    .flat_map(Delivery::into_records)
                    .filter(|m| matches!(
                        m.fields(),
                        Ok(halcyon_protocol::Fields::Projectile(
                            halcyon_protocol::ProjectileAction::FireTracked(_)
                        ))
                    ))
                    .count(),
                1
            );
        }
        room.world.tick += 3;
        let death = room.world.apply_true_damage(source, f32::MAX);
        room.replicate(&death);
        room.seats[4].peers[0].as_mut().unwrap().generation += 1;
        room.world.tick += 5;
        let impact = Event::Combat(CombatEvent::Damage {
            source,
            target,
            amount: 399.,
            hp: 500.,
            projectile,
            effect: ImpactEffect::Standard,
            presentation: Some(DamagePresentation {
                origin: DamageOrigin::BasicAttack,
                school: DamageSchool::Weapon,
                source_kind: Some(Kind::Hero),
                critical: false,
                basic_projectile_release_tick: Some(release_tick),
                unclamped_hp_damage: 399.,
                absorbed: 0.,
                shield_before: Default::default(),
                shield_after: Default::default(),
            }),
        });
        room.replicate(&[impact]);
        for (seat, (rx, expected)) in [0, 3, 4].into_iter().zip(streams.iter_mut().zip([1, 1, 0])) {
            let hits = std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .filter(|m| {
                    m.is(Opcode::HealthImpact)
                        && ImpactBody::read_body(&m.body).is_ok_and(|i| {
                            i.target == u32::from(wire_id(target))
                                && i.source == 1500
                                && i.operand == -399.
                        })
                })
                .count();
            assert_eq!(hits, expected, "seat {seat}");
        }
    }

    #[tokio::test]
    async fn lethal_minion_arrow_after_shooter_death_reaches_witnesses_before_tower_fall() {
        use crate::replication::aral_tests::{connect, room_with_six_seats};
        use crate::transport::Delivery;
        use halcyon_protocol::{HealthImpactType, ImpactBody};
        use halcyon_sim::{
            CombatEvent, DamageOrigin, DamagePresentation, DamageSchool, Event, ImpactEffect,
            LifecycleEvent, ProjectileId,
        };
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.phase(crate::RoomPhase::Running);
        let opening = aral::opening(&mut room, 0, None);
        let target = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + 7;
        let source = 835;
        let seat = 0;
        room.scene_views[seat].declarations(&opening);
        let mut rx = connect(&mut room, seat);
        let death = Event::Lifecycle(LifecycleEvent::Death {
            id: source,
            killer: target,
        });
        aral::death::schedule(&mut room, &[death]);
        let world = &room.world;
        let index = world.entities.gameplay_index(target).unwrap();
        let mut pending = std::mem::take(&mut room.dead_actors);
        aral::death::witness(&mut pending, source, 0, &room.seats, &room.world);
        room.dead_actors = pending;
        room.visible[0].insert(target);
        room.world.entities.set_hp(index, 0.);
        let hit = |from, amount, hp| {
            Event::Combat(CombatEvent::Damage {
                projectile: Some(ProjectileId::Npc(from)),
                source: from,
                target,
                amount,
                hp,
                effect: ImpactEffect::Standard,
                presentation: Some(DamagePresentation {
                    origin: DamageOrigin::Ability,
                    school: DamageSchool::Weapon,
                    source_kind: Some(Kind::Minion),
                    critical: false,
                    basic_projectile_release_tick: None,
                    unclamped_hp_damage: 31.,
                    absorbed: 0.,
                    shield_before: Default::default(),
                    shield_after: Default::default(),
                }),
            })
        };
        let last = 17.3215;
        room.replicate(&[
            hit(1, 31., last),
            hit(source, last, 0.),
            Event::Lifecycle(LifecycleEvent::Death {
                id: target,
                killer: source,
            }),
        ]);
        let rows = std::iter::from_fn(|| rx.try_recv().ok())
            .flat_map(Delivery::into_records)
            .filter(|m| m.is(Opcode::HealthImpact) || m.is(Opcode::ActorDeath))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3, "{rows:?}");
        let a = ImpactBody::read_body(&rows[0].body).unwrap();
        let b = ImpactBody::read_body(&rows[1].body).unwrap();
        // The second hit removes only the remaining HP, but 041E still
        // displays the full amount (also true for arrows already in flight).
        assert_eq!((a.operand, b.operand), (-31., -31.));
        let target = u32::from(wire_id(target));
        let source = u32::from(wire_id(source));
        assert_eq!(
            (b.target, b.source, b.impact_type()),
            (target, source, HealthImpactType::Minion)
        );
        assert_eq!(rows[2], Message::actor_death(target, source));
    }

    #[tokio::test]
    async fn tower_awards_and_dead_defender_timers_reach_both_teams_once_before_unlock() {
        use crate::replication::aral_tests::{connect, room_with_six_seats};
        use crate::transport::Delivery;
        use halcyon_protocol::{ActorResource, ResourceChange, RespawnTimerBody};
        use halcyon_sim::{Command, Event, LifecycleEvent};
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.world.entities[0].type_id = halcyon_data::EntityTemplate::Ringo.as_raw();
        room.phase(crate::RoomPhase::Running);
        let opening = aral::opening(&mut room, 0, None);
        let mut streams = [0, 3].map(|seat| {
            room.scene_views[seat].declarations(&opening);
            room.scene_views[seat].accept_guard_links(&opening);
            assert!((1..=6).all(|id| room.scene_views[seat].knows(id)));
            connect(&mut room, seat)
        });
        let read = |rx: &mut tokio::sync::mpsc::Receiver<Delivery>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .flat_map(Delivery::into_records)
                .collect::<Vec<_>>()
        };
        let tower = halcyon_sim::ARAL_FIRST_STATIC_ACTOR + 15;
        let idx = room.world.entities.gameplay_index(tower).unwrap();
        let position = room.world.entities.position(idx);
        room.world.entities.set_position(0, position);
        room.world.entities.set_hp(idx, 0.1);
        room.tick();
        for rx in &mut streams {
            read(rx);
        }
        for dead in [2, 4, 5] {
            room.world.entities.set_hp(dead, 0.);
            room.world.entities.set_respawn(dead, 200);
        }
        room.world.command(1, Command::Attack(tower)).unwrap();
        let rewards = |batch: &[Message]| {
            batch
                .iter()
                .filter_map(ResourceChange::read)
                .filter(|r| r.index == ActorResource::SpendableGold.raw() && r.value == 300.)
                .map(|r| r.actor)
                .collect::<Vec<_>>()
        };
        for _ in 0..80 {
            let events = room.tick_capturing_events();
            let frames = streams.each_mut().map(&read);
            if !events.iter().any(
                |e| matches!(e, Event::Lifecycle(LifecycleEvent::Death { id, .. }) if *id == tower),
            ) {
                continue;
            }
            let refreshed = events
                .iter()
                .filter_map(|e| match e {
                    Event::Progression(halcyon_sim::ProgressionEvent::RespawnTimer {
                        id, ..
                    }) => Some(*id),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(refreshed, [6, 5]);
            for batch in &frames {
                assert_eq!(rewards(batch), [1502, 1501, 1500]);
                let timers = batch
                    .iter()
                    .filter(|m| m.is(Opcode::ActorRespawnTimer))
                    .map(|m| RespawnTimerBody::read_padded_zero(&m.body).unwrap().actor)
                    .collect::<Vec<_>>();
                assert_eq!(timers, [1505, 1504]);
                let index = |opcode| batch.iter().position(|m| m.is(opcode)).unwrap();
                let award = batch
                    .iter()
                    .position(|m| ResourceChange::read(m).is_some_and(|r| r.value == 300.))
                    .unwrap();
                assert!(index(Opcode::ActorDeath) < award);
                assert_eq!(award + 3, index(Opcode::ActorRespawnTimer));
                let perk = index(Opcode::ActorRespawnTimer) + 2;
                assert!(
                    matches!(batch[perk].fields(), Ok(halcyon_protocol::Fields::BuffApplication(b))
                    if b.prefix.definition == Def::RingoDoubleDownCritNext.as_raw() && b.prefix.target == 1500)
                );
                for (m, expected) in batch[perk + 1..perk + 4].iter().zip([8, 9, 10]) {
                    assert!(m.is(Opcode::OverrideAbility));
                    let ov =
                        halcyon_protocol::OverrideAbilityBody::read_padded_zero(&m.body).unwrap();
                    assert_eq!((ov.actor, ov.key, ov.replacement), (1500, expected, 3));
                }
                assert_eq!(perk + 4, index(Opcode::DecrementBuffStack));
            }
            for batch in &frames {
                let death = batch.iter().position(|m| m.is(Opcode::ActorDeath)).unwrap();
                let marker = |def: Def| {
                    batch.iter().position(|m|matches!(m.fields(),Ok(halcyon_protocol::Fields::BuffApplication(b)) if b.prefix.source==u32::from(wire_id(tower)) && b.prefix.definition==def.as_raw()))
                };
                assert!(marker(Def::TurretAttackableTarget).is_some_and(|i| i < death));
                assert!(marker(Def::Revealed).is_some_and(|i| i > death));
            }
            let mut joined = connect(&mut room, 1);
            room.tick();
            for rx in &mut streams {
                assert!(rewards(&read(rx)).is_empty());
            }
            assert!(rewards(&read(&mut joined)).is_empty());
            // The already declared corpse remains the source of a single
            // delayed impact on both sides. No shot or new ramp is emitted.
            let mut blasts = [Vec::new(), Vec::new()];
            for age in 2..=3 * TICK_HZ {
                room.world.entities.set_position(0, position);
                room.tick();
                for (seat, rx) in streams.iter_mut().enumerate() {
                    for message in read(rx) {
                        if message.is(Opcode::HealthImpact) {
                            let b = halcyon_protocol::ImpactBody::read_body(&message.body).unwrap();
                            if b.source == u32::from(wire_id(tower))
                                && b.target == 1500
                                && b.word == 10
                            {
                                assert!(b.operand < 0.);
                                blasts[seat].push((age, b.byte));
                            }
                        }
                    }
                }
                read(&mut joined);
            }
            assert_eq!(blasts, [vec![(46, 3)], vec![(46, 3)]]);
            return;
        }
        panic!("outer turret did not fall");
    }

    #[test]
    fn tower_modifiers_follow_original_contact_and_expiry_orders() {
        use halcyon_protocol::Fields;
        use std::collections::{BTreeMap, VecDeque};
        let fixture =
            aral::fixtures::indexed(include_str!("../modes/aral/fixtures/tower_contacts.tsv"));
        let base = u32::from(wire_id(0));
        let mut previous = VecDeque::new();
        let mut stacks = BTreeMap::<(u8, u32), u8>::new();
        let mut falling = BTreeMap::new();
        let mut dead = std::collections::BTreeSet::new();
        let mut late = 0;
        let mut counts = [0usize; 5];
        for (game, index, expected) in fixture {
            let mut batch = Vec::new();
            if let Ok(Fields::BuffApplication(buff)) = expected.fields() {
                assert!(previous.is_empty());
                let prefix = buff.prefix;
                let tower = prefix.source - base;
                let instance = prefix.instance - base;
                let key = (game, tower);
                let change = match prefix.definition {
                    x if x == Def::TurretAttackableTarget.as_raw() => {
                        counts[0] += 1;
                        TurretEffect::Attackable {
                            attacker: prefix.target - base,
                            instance,
                            ticks: 3 * TICK_HZ,
                        }
                    }
                    x if x == Def::TurretDamageAmp.as_raw() => {
                        counts[1] += 1;
                        let delta = if dead.contains(&key) {
                            late += 1;
                            0.
                        } else if stacks.get(&key) == Some(&2) {
                            0.
                        } else {
                            *stacks.entry(key).or_default() += 1;
                            0.625
                        };
                        TurretEffect::Amplify {
                            instance,
                            ticks: 4 * TICK_HZ,
                            delta,
                            stacks: stacks.get(&key).copied().unwrap_or(2),
                        }
                    }
                    x if x == Def::Revealed.as_raw() => {
                        counts[2] += 1;
                        let death = falling.remove(&key).unwrap();
                        assert!((1..=4).contains(&(index - death)));
                        assert!(!stacks.contains_key(&key));
                        TurretEffect::Fall { instance }
                    }
                    _ => panic!(),
                };
                effect(&mut batch, tower, change, &|_| true);
            } else if let Some(change) = AttributeChange::read(&expected) {
                counts[3] += 1;
                if previous.is_empty() {
                    let tower = change.actor - base;
                    let stack = stacks.remove(&(game, tower)).unwrap();
                    effect(
                        &mut batch,
                        tower,
                        TurretEffect::Reset {
                            delta: -0.625 * f32::from(stack),
                        },
                        &|_| true,
                    );
                    counts[4] += 1;
                }
            } else if expected.is(Opcode::ActorDeath) {
                let death = halcyon_protocol::DeathBody::read_body(&expected.body).unwrap();
                assert!(dead.insert((game, death.victim - base)));
                falling.insert((game, death.victim - base), index);
                continue;
            } else {
                assert!(expected.is(Opcode::HealthImpact));
                continue;
            }
            previous.extend(batch);
            let mut emitted = previous.pop_front().unwrap();
            emitted.pad_transport_body();
            assert_eq!(emitted, expected, "game {game} #{index}");
            assert!(is_recordable_message(emitted));
        }
        assert!(previous.is_empty() && falling.is_empty() && stacks.is_empty());
        assert_eq!(late, 2);
        assert_eq!(counts, [52, 139, 35, 384, 77]);
    }

    #[test]
    fn each_view_requires_the_original_actor_and_slot() {
        let mut world = aral_world();
        world.tick = 4802;
        let tower = world
            .entities
            .iter_views()
            .find(|e| world.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        let declaration = aral::spawn::structure(&world, tower).unwrap();
        let mut view = View::default();
        let mut out = Batch::new();
        append(&world, &view, &mut out);
        assert!(out.is_empty());
        let mut wrong = EntitySpawnBody::read_body(&declaration.body).unwrap();
        wrong.slot = 11;
        view.declarations(&[wrong.encode()]);
        append(&world, &view, &mut out);
        assert!(out.is_empty());
        view.declarations(&[declaration]);
        append(&world, &view, &mut out);
        assert_eq!(actors(&out), [2007]);
    }

    #[tokio::test]
    async fn phase_four_projects_only_aral_towers_without_hero_xp() {
        for mode in [
            "battle_royale_bots_solo",
            "standard_bots_solo",
            "blitz_bots_solo",
            "5v5_bots_solo",
        ] {
            let (_rooms, _, shared, _rx, _) = confirm_solo_room(mode, None, None);
            let mut room = shared.lock().unwrap();
            room.tick();
            for tick in [4802, 7202, 9602, 12002] {
                room.world.tick = tick;
                let frames = room.build_replication_frames(
                    &[],
                    &Default::default(),
                    &[vec![], vec![]],
                    &[],
                    &[],
                );
                let out = &frames[0].phase4_impacts_health;
                if mode == "battle_royale_bots_solo" {
                    assert_eq!(actors(out), TOWERS);
                } else {
                    assert!(!out.iter().any(|m| m.is(Opcode::LevelUp)), "{mode}");
                }
            }
        }
    }
}
