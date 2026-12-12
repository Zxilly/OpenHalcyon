use super::*;
use crate::replication::npc_attack;
use halcyon_protocol::PlayTargetAbilityBody;
use halcyon_sim::{AbilitySlot, CastTarget, Command, HeroAbilityEvent, Position, ProjectileId};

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
        let mut events = vec![
            HeroAbilityEvent::RingoBasicShot {
                source: 1,
                projectile: ProjectileId::Hero(6),
                critical: true,
                twirling: !twirling,
            }
            .into(),
            HeroAbilityEvent::RingoBasicShot {
                source: 1,
                projectile,
                critical: selector == 10,
                twirling,
            }
            .into(),
        ];
        if selector == 3 {
            events.push(
                HeroAbilityEvent::DoubleDown {
                    source: 1,
                    instance: 123,
                    attack_target: Some(2),
                }
                .into(),
            );
        }
        let alt = selector != 8;
        let play = npc_attack::release(&world, &attack, alt, &events, |_| true).unwrap();
        assert_eq!(
            PlayTargetAbilityBody::read_body(&play.body)
                .unwrap()
                .selector,
            selector
        );
        let mut next = 30_000;
        let shot = Shot::from_hero_attack(&world, &attack, alt, &events, &mut next).unwrap();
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
        for _ in 0..7 * halcyon_sim::TICK_HZ {
            let events = world.step();
            for event in &events {
                if matches!(
                    event,
                    Event::Combat(CombatEvent::Attack {
                        source: 1,
                        target: 2,
                        ..
                    })
                ) {
                    let mut next = 30_000;
                    let shot =
                        Shot::from_hero_attack(&world, event, false, &events, &mut next).unwrap();
                    observed.push((world.tick, shot.operand));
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
