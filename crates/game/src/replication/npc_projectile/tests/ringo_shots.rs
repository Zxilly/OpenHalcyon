use super::*;
use crate::replication::npc_attack;
use halcyon_protocol::PlayTargetAbilityBody;
use halcyon_sim::{AbilitySlot, CastTarget, Command, HeroAbilityEvent, Position, ProjectileId};

#[tokio::test]
async fn double_down_spends_only_the_granted_instance_even_after_rejoining() {
    use crate::modes::aral;
    use crate::replication::aral_tests::{connect, room_with_six_seats};
    use halcyon_protocol::{BuffDefinition as Def, Fields, Opcode};

    let shared = room_with_six_seats();
    let mut room = shared.lock().unwrap();
    room.world.entities[0].type_id = halcyon_data::EntityTemplate::Ringo.as_raw();
    room.phase(crate::RoomPhase::Running);
    for seat in [0, 3, 4] {
        room.world.entities.set_position(
            seat,
            Position {
                x: seat as f32,
                y: 3.,
            },
        );
    }
    let opening = aral::opening(&mut room, 0, None);
    let _streams = [0, 1].map(|seat| {
        room.scene_views[seat].declarations(&opening);
        connect(&mut room, seat)
    });
    let transition = |instance, attack_target| {
        Event::HeroAbility(HeroAbilityEvent::DoubleDown {
            source: 1,
            instance,
            attack_target,
        })
    };
    let grant = |m: &Message| match m.fields().ok()? {
        Fields::BuffApplication(v)
            if v.prefix.definition == Def::RingoDoubleDownCritNext.as_raw() =>
        {
            Some(v.prefix.instance)
        }
        _ => None,
    };
    for (mut events, grants, spent, remaining) in [
        (
            vec![
                transition(990, None),
                transition(990, Some(4)),
                transition(991, None),
            ],
            vec![2489, 2490],
            2489u32,
            Some(2490),
        ),
        (
            vec![
                transition(991, Some(4)),
                transition(992, None),
                transition(991, Some(4)),
            ],
            vec![2491],
            2490,
            Some(2491),
        ),
        (
            vec![transition(992, Some(4)), transition(992, Some(4))],
            vec![],
            2491,
            None,
        ),
    ] {
        let projectile = ProjectileId::Hero(u64::from(spent));
        let attack = CombatEvent::Attack {
            source: 1,
            target: 4,
            projectile: Some(projectile),
        };
        let secondary = Some(halcyon_sim::CastProjectile {
            id: ProjectileId::Hero(u64::from(spent) + 100),
            target: CastTarget::Entity(5),
        });
        let shot = HeroAbilityEvent::RingoBasicShot {
            source: 1,
            projectile,
            critical: true,
            twirling: true,
            double_down: Some(spent - 1499),
            split: secondary,
        };
        events.push(
            CombatEvent::BasicProjectile {
                projectile,
                source: 1,
                target: 4,
                release_tick: room.world.tick,
                secondary,
            }
            .into(),
        );
        let at = usize::from(grants.first() == Some(&spent));
        events.splice(at..at, [Event::Combat(attack), Event::HeroAbility(shot)]);
        let mut frames = room.build_replication_frames(
            &events,
            &Default::default(),
            &[vec![], vec![]],
            &[],
            &[],
        );
        collect_into_frames(&mut room, &events, &[], &mut frames);
        for (seat, frame) in frames.iter().take(2).enumerate() {
            assert!(frame.phase3_cast_launch.iter().all(|m| grant(m).is_none()));
            let batch = frame.clone().into_combined();
            let cancel = batch.iter().position(|m| m.is(Opcode::CancelBuff)).unwrap();
            let first = cancel + 5;
            let operands = batch[first..first + 2]
                .iter()
                .map(|m| {
                    let Fields::Projectile(ProjectileAction::FireTracked(shot)) =
                        m.fields().unwrap()
                    else {
                        panic!("expected shot after Double Down")
                    };
                    shot.operand
                })
                .collect::<Vec<_>>();
            assert_eq!(operands, [89, 92]);
            if at == 1 {
                assert!(batch.iter().position(|m| grant(m) == Some(spent)).unwrap() < cancel);
            }
            assert_eq!(batch.iter().filter_map(grant).collect::<Vec<_>>(), grants);
            let cancels = batch
                .iter()
                .filter(|m| m.is(Opcode::CancelBuff))
                .filter_map(|m| m.buff_mutation())
                .map(|m| m.instance)
                .collect::<Vec<_>>();
            assert_eq!(cancels, [spent], "seat {seat}");
            let clears = batch
                .iter()
                .filter(|m| m.is(Opcode::ClearAbilityOverride))
                .map(|m| {
                    halcyon_protocol::ClearAbilityOverrideBody::read_padded_zero(&m.body)
                        .unwrap()
                        .key
                })
                .collect::<Vec<_>>();
            assert_eq!(clears, [3, 8, 9, 10]);
            assert_eq!(room.scene_views[seat].ringo_effects[0], remaining);
        }
        let mut joined = opening.clone();
        room.ability_wire
            .append_reconnect_frames(&room.world, 0, &mut joined);
        assert_eq!(
            joined.iter().filter_map(grant).collect::<Vec<_>>(),
            remaining.into_iter().collect::<Vec<_>>()
        );
        let mut view = View::default();
        view.declarations_at(&joined, room.world.tick);
        assert_eq!(view.ringo_effects[0], remaining);
        room.scene_views[1] = view;
    }
}

fn aral_ringo() -> World {
    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(3, 6, data).unwrap();
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.select_hero(0, "Ringo", data).unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_position(0, Position { x: 0., y: 2. });
    world.entities.set_position(1, Position { x: 2., y: 2. });
    world
}

fn release(talent: bool, twirling: bool, second_x: f32, start: u32) -> (World, Vec<Shot>) {
    let mut world = aral_ringo();
    world.enable_builtin_hero_kits();
    world.entities.set_ability_ranks(0, [1, 3, 0]);
    world
        .entities
        .set_position(3, Position { x: second_x, y: 2. });
    if talent {
        world
            .set_named_talent(
                1,
                Some((
                    "Talent_Ringo_BulletSplit",
                    std::num::NonZeroU8::new(10).unwrap(),
                )),
                halcyon_data::GameData::builtin(),
            )
            .unwrap();
    }
    if twirling {
        world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..3 {
            world.step();
        }
    }
    world.command(1, Command::Attack(2)).unwrap();
    let mut state = crate::abilities::AbilityWireState::default();
    state.projectile_ids = ProjectileIds(start);
    for _ in 0..15 {
        let events = world.step();
        for event in &events {
            if let Some((mut primary, extra)) =
                weapon::collect(&world, &mut state, &[], event, false, &events)
                && primary.source == 1
            {
                assert!(matches!(
                    event,
                    Event::Combat(CombatEvent::BasicProjectile { .. })
                ));
                let secondary = extra
                    .and_then(|shot| primary.ringo_split(&world, shot, &mut state.projectile_ids));
                world.command(1, Command::Stop).unwrap();
                return (world, secondary.into_iter().chain([primary]).collect());
            }
        }
    }
    panic!("Ringo did not fire");
}
#[test]
fn ringo_split_needs_the_talent_buff_and_second_target() {
    for (talent, twirling, x) in [(false, true, 5.), (true, false, 5.), (true, true, 20.)] {
        let (_, shots) = release(talent, twirling, x, 30_000);
        assert_eq!(shots.len(), 1);
    }
}

#[test]
fn ringo_split_shots_are_adjacent_only_for_visible_registered_targets() {
    for (start, first) in [
        (30_000, 30_000),
        (60_000, 60_000),
        (ProjectileIds::LAST - 1, ProjectileIds::LAST - 1),
        (ProjectileIds::LAST, ProjectileIds::FIRST),
    ] {
        let (_, shots) = release(true, true, 5., start);
        assert_eq!(shots.len(), 2);
        let mut view = View::default();
        register(&mut view, 1, 21);
        register(&mut view, 2, 18);
        assert_eq!(batch(&shots, &view, |_| true).len(), 1);
        register(&mut view, 4, 20);
        assert!(batch(&shots, &view, |id| id != 1).is_empty());
        assert!(batch(&shots, &view, |id| id != 2).is_empty());
        let messages = batch(&shots, &view, |_| true);
        assert_eq!(messages.len(), 2);
        assert_eq!(batch(&shots, &view, |id| id != 4), messages[1..]);
        for (message, (id, muzzle, operand, slot)) in messages.iter().zip([
            (first, 0x3e32_70a0, 89, 20),
            (first + 1, 0x0ba9_5d6b, 91, 18),
        ]) {
            assert!(recordable(message));
            let halcyon_protocol::Fields::Projectile(ProjectileAction::FireTracked(f)) =
                message.fields().unwrap()
            else {
                panic!("expected a tracked shot");
            };
            assert_eq!(
                (f.projectile, f.profile_word, f.operand),
                (id, muzzle, operand)
            );
            assert_eq!(f.slots, [21, 21, slot]);
        }
    }
}

#[test]
fn ringo_split_arrives_once_and_survives_loss_of_primary() {
    for lost in [None, Some(2), Some(4)] {
        let (mut world, shots) = release(true, true, 5., 30_000);
        assert_eq!(shots.len(), 2);
        assert_ne!(shots[0].projectile, shots[1].projectile);
        if let Some(id) = lost {
            world.entities.set_hp(id - 1, 0.);
            world.entities.set_respawn(id - 1, u64::MAX);
        }
        let mut hits = Vec::new();
        let mut ended = Vec::new();
        for _ in 0..12 {
            for event in world.step() {
                match event {
                    Event::Combat(CombatEvent::Damage {
                        source: 1,
                        target: 4,
                        projectile,
                        presentation: Some(presentation),
                        ..
                    }) => hits.push((projectile, presentation.school)),
                    Event::Combat(CombatEvent::ProjectileEnded {
                        source: 1,
                        projectile,
                        reason,
                        ..
                    }) => ended.push((world.tick, projectile, reason)),
                    _ => {}
                }
            }
        }
        assert_eq!(ended.len(), 2, "{ended:?}");
        assert!(ended[0].0 < ended[1].0, "{ended:?}");
        assert_eq!(Some(ended[0].1), shots[1].projectile);
        assert_eq!(Some(ended[1].1), shots[0].projectile);
        assert_eq!(
            ended[0].2 == halcyon_sim::ProjectileEnd::TargetLost,
            lost == Some(2)
        );
        if lost == Some(4) {
            assert!(hits.is_empty());
            assert_eq!(ended[1].2, halcyon_sim::ProjectileEnd::TargetLost);
        } else {
            // Both components of the same secondary arrive even when
            // the original target was lost (ARAL 02 #5678 and #5680).
            assert_eq!(
                hits,
                [
                    (shots[0].projectile, halcyon_sim::DamageSchool::Crystal),
                    (shots[0].projectile, halcyon_sim::DamageSchool::Weapon),
                ]
            );
            assert_eq!(ended[1].2, halcyon_sim::ProjectileEnd::Arrived);
        }
    }
}

#[test]
fn ringo_aral_main_projectile_matches_b98d3255() {
    let world = aral_ringo();
    let mut view = View::default();
    register(&mut view, 1, 21);
    register(&mut view, 2, 16);
    let projectile = ProjectileId::Hero(7);
    let attack = CombatEvent::Attack {
        source: 1,
        target: 2,
        projectile: Some(projectile),
    }
    .into();
    // Independent 0415/040D pairs, actor 1505. Only the main projectile
    // is guaranteed. An optional split precedes it on another target.
    for (selector, twirling, muzzle, operand) in [
        (8, false, 0x9721_0b3e, 89),
        (9, false, 0xc9c3_8069, 89),
        (10, false, 0xed96_4c1a, 90),
        (3, false, 0xed96_4c1a, 90),
        (8, true, 0x0ba9_5d6b, 91),
        (9, true, 0xe5b8_daaa, 91),
        (10, true, 0x4f80_3393, 92),
        (3, true, 0x4f80_3393, 92),
    ] {
        let events = vec![
            HeroAbilityEvent::RingoBasicShot {
                source: 1,
                projectile: ProjectileId::Hero(6),
                critical: true,
                twirling: !twirling,
                double_down: Some(456),
                split: None,
            }
            .into(),
            HeroAbilityEvent::RingoBasicShot {
                source: 1,
                projectile,
                critical: selector == 10 || selector == 3,
                twirling,
                double_down: (selector == 3).then_some(123),
                split: None,
            }
            .into(),
        ];
        let alt = selector != 8;
        let play = npc_attack::release(&world, &attack, alt, &events, |_| true).unwrap();
        assert_eq!(
            PlayTargetAbilityBody::read_body(&play.body)
                .unwrap()
                .selector,
            selector
        );
        let mut state = crate::abilities::AbilityWireState::default();
        assert!(weapon::collect(&world, &mut state, &[], &attack, alt, &events).is_none());
        let fired = CombatEvent::BasicProjectile {
            source: 1,
            target: 2,
            projectile,
            release_tick: world.tick,
            secondary: None,
        }
        .into();
        let (shot, _) = weapon::collect(&world, &mut state, &[], &fired, !alt, &[]).unwrap();
        assert!(shot.project(&view, &|id| id == 1).is_none());
        let message = shot.project(&view, &|_| true).unwrap();
        assert!(recordable(&message));
        let halcyon_protocol::Fields::Projectile(ProjectileAction::FireTracked(f)) =
            message.fields().unwrap()
        else {
            panic!("expected tracked Ringo shot");
        };
        assert_eq!((f.profile_word, f.operand), (muzzle, operand));
        assert_eq!(f.slots, [21, 21, 16]);
        assert_eq!(f.values, [0.]);
        assert_eq!(f.padding, [0; 5]);
    }
}

#[test]
fn ringo_aral_twirling_silver_expires_and_crit_follows_release() {
    for critical in [false, true] {
        let mut world = aral_ringo();
        world.entities[0].item_stats.crit_chance = if critical { 1. } else { 0. };
        world.entities.set_ability_ranks(0, [1, 3, 0]);
        world.entities.set_max_hp(1, 100_000.);
        world.entities.set_hp(1, 100_000.);
        world
            .command(
                1,
                Command::Cast {
                    slot: AbilitySlot::B,
                    target: CastTarget::SelfCast,
                },
            )
            .unwrap();
        for _ in 0..3 {
            world.step();
        }
        world.command(1, Command::Attack(2)).unwrap();
        let mut observed = Vec::new();
        let mut state = crate::abilities::AbilityWireState::default();
        for _ in 0..7 * halcyon_sim::TICK_HZ {
            let events = world.step();
            for event in &events {
                if let Some((shot, _)) =
                    weapon::collect(&world, &mut state, &[], event, false, &events)
                    && let Event::Combat(CombatEvent::BasicProjectile {
                        source: 1,
                        target: 2,
                        release_tick,
                        ..
                    }) = event
                {
                    observed.push((*release_tick, shot.operand));
                }
            }
        }
        let expected = if critical { 92 } else { 91 };
        assert!(
            observed
                .iter()
                .any(|(tick, operand)| *tick < 80 && *operand == expected),
            "{observed:?}"
        );
        assert!(
            observed
                .iter()
                .any(|(tick, operand)| *tick > 84 && *operand == expected - 2),
            "{observed:?}"
        );
    }
}
