//! Synthetic controls for visibility and one-to-one release ownership.
use super::*;
use crate::{
    abilities::hero_wire::contacts,
    replication::{Batch, SeatTickFrame, aral_tests, npc_projectile},
};
use halcyon_protocol::{BuffDefinition as Def, Fields, HeroSpawnBody};
use halcyon_sim::{ProjectileId, World};

fn attack(id: u64) -> Event {
    CombatEvent::Attack {
        source: 1,
        target: 4,
        projectile: Some(ProjectileId::Hero(id)),
    }
    .into()
}

fn declare(room: &mut crate::Room, index: usize) {
    let actor = room.world.entities.view(index);
    let mut spawn = HeroSpawnBody::new(
        actor.type_id.into(),
        0,
        wire_id(actor.id).into(),
        actor.team.into(),
        16 + index as u8,
    );
    spawn.hp = actor.hp();
    spawn.max_hp = actor.max_hp();
    room.scene_views[0].declarations_at(&[spawn.encode()], room.world.tick);
    room.visible[0].insert(actor.id);
}

fn grant(batch: &Batch) -> Vec<u16> {
    batch
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::BuffApplication(b) => Some(b.prefix.definition),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn repeated_target_pairs_keep_their_own_shot_and_grants() {
    let shared = aral_tests::room_with_six_seats();
    let r = &mut *shared.lock().unwrap();
    r.world.use_aral_lane().unwrap();
    r.world.entities[0].type_id = EntityTemplate::Ringo.as_raw();
    r.world.tick = 520;
    let _rx = aral_tests::connect(r, 0);
    declare(r, 0);
    declare(r, 3);
    let events = [attack(100), attack(101)];
    let plan = contacts::Plan::prepare(r, &events);
    let sight = [AttackReveal {
        actor: 1,
        instance: 5301,
        release: Some(AttackReleaseEffects {
            event: 1,
            global: Some(5302),
            baron_charge: None,
        }),
    }];
    let attacks = Releases::prepare(r, &plan, &[false, true], &sight);
    let mut frame = SeatTickFrame::default();
    let audience = Audience {
        world: &r.world,
        facing: &[None; aral::SEATS],
        visible: true,
        reveal: true,
    };
    let view = &mut r.scene_views[0];
    let seat = &r.seats[0];
    let generation = seat.gameplay_peer().unwrap().generation;
    for index in [0, 1] {
        attacks.get(index).unwrap().seat(
            Recipient {
                seat,
                view,
                frame: &mut frame,
            },
            &audience,
            Timing::Normal,
        );
        assert!(!view.saw_projectile(ProjectileId::Hero(100), generation));
        assert!(!view.saw_projectile(ProjectileId::Hero(101), generation));
        assert!(!view.saw_projectile(ProjectileId::Hero(100), generation + 1));
        let out = std::mem::take(&mut frame.phase3_cast_launch);
        assert_eq!(actors(&out[0]), Some((1, 4)));
        if index == 0 {
            assert!(grant(&out).is_empty())
        } else {
            assert_eq!(
                grant(&out),
                [Def::Revealed.as_raw(), Def::GloballyVisible.as_raw()]
            )
        }
    }
    attacks.finish(|_| true, &mut frame.phase3_cast_launch);
    assert!(frame.phase3_cast_launch.is_empty());
    let mut frames = vec![SeatTickFrame::default(); r.seats.len()];
    npc_projectile::collect_into_frames(r, &events, &[false, true], &mut frames);
    assert!(frames[0].phase3_cast_launch.is_empty());
    let release_tick = r.world.tick;
    // A different launch order cannot swap hands or authorize the other shot.
    for (id, muzzle) in [(101, 0xc9c3_8069), (100, 0x9721_0b3e)] {
        r.world.tick += 2;
        let fire = CombatEvent::BasicProjectile {
            source: 1,
            target: 4,
            projectile: ProjectileId::Hero(id),
            release_tick,
            secondary: None,
        }
        .into();
        npc_projectile::collect_into_frames(r, &[fire], &[], &mut frames);
        let out = std::mem::take(&mut frames[0].phase3_cast_launch);
        assert_eq!(out.len(), 1);
        let Ok(Fields::Projectile(halcyon_protocol::ProjectileAction::FireTracked(actual))) =
            out[0].fields()
        else {
            panic!("missing tracked attack")
        };
        assert_eq!(actual.profile_word, muzzle);
        let view = &r.scene_views[0];
        assert!(view.saw_projectile(ProjectileId::Hero(101), generation));
        assert_eq!(
            view.saw_projectile(ProjectileId::Hero(100), generation),
            id == 100
        );
        assert!(!view.saw_projectile(ProjectileId::Hero(id), generation + 1));
    }
}

#[tokio::test]
async fn a_zero_delay_shot_follows_its_displaced_play_without_granting_sight_early() {
    let shared = aral_tests::room_with_six_seats();
    let r = &mut *shared.lock().unwrap();
    r.world.use_aral_lane().unwrap();
    r.world.entities[0].type_id = EntityTemplate::Ringo.as_raw();
    let _rx = aral_tests::connect(r, 0);
    declare(r, 0);
    declare(r, 3);
    let id = ProjectileId::Hero(99);
    let generation = r.seats[0].gameplay_peer().unwrap().generation;
    let events = [
        attack(99),
        CombatEvent::BasicProjectile {
            projectile: id,
            source: 1,
            target: 4,
            release_tick: r.world.tick,
            secondary: None,
        }
        .into(),
    ];
    let plan = contacts::Plan::prepare(r, &events);
    let releases = Releases::prepare(r, &plan, &[], &[]);
    let mut frames = vec![SeatTickFrame::default(); r.seats.len()];
    releases.get(0).unwrap().seat(
        Recipient {
            seat: &r.seats[0],
            view: &mut r.scene_views[0],
            frame: &mut frames[0],
        },
        &Audience {
            world: &r.world,
            facing: &[None; aral::SEATS],
            visible: true,
            reveal: true,
        },
        Timing::AfterDisplacement,
    );
    assert!(!r.scene_views[0].saw_projectile(id, generation));
    npc_projectile::collect_into_frames(r, &events, &[], &mut frames);
    let frame = &frames[0];
    assert!(r.scene_views[0].saw_projectile(id, generation));
    assert!(frame.phase3_cast_launch.is_empty());
    assert_eq!(actors(&frame.phase4_impacts_health[0]), Some((1, 4)));
    assert!(matches!(
        frame.phase4_impacts_health.last().unwrap().fields(),
        Ok(Fields::Projectile(
            halcyon_protocol::ProjectileAction::FireTracked(_)
        ))
    ));
}

#[tokio::test]
async fn aral_last_shot_requires_sight_and_release_before_death() {
    // 8033dd36 +701. Ylva's muzzle at 184.50 precedes her death.
    // Caine takes the resulting projectile two ticks later.
    for (visible, before_death) in [(true, true), (false, true), (true, false)] {
        let shared = aral_tests::room_with_six_seats();
        let r = &mut *shared.lock().unwrap();
        r.world.use_aral_lane().unwrap();
        r.world.entities[0].type_id = EntityTemplate::Ylva.as_raw();
        let _rx = aral_tests::connect(r, 0);
        declare(r, 0);
        declare(r, 3);
        let mut frames = vec![SeatTickFrame::default(); r.seats.len()];
        let generation = r.seats[0].gameplay_peer().unwrap().generation;
        let projectile = ProjectileId::Hero(224);
        let release_tick = r.world.tick;
        npc_projectile::collect_into_frames(r, &[attack(224)], &[], &mut frames);
        r.world.tick += 2;
        let mut events = [
            CombatEvent::BasicProjectile {
                projectile,
                source: 1,
                target: 4,
                release_tick,
                secondary: None,
            }
            .into(),
            Event::Lifecycle(halcyon_sim::LifecycleEvent::Death { id: 1, killer: 4 }),
        ];
        if !before_death {
            events.swap(0, 1);
        }
        if !visible {
            r.visible[0].remove(&1);
        }
        r.world.entities.set_hp(0, 0.);
        let plan = contacts::Plan::prepare(r, &events);
        let releases = Releases::prepare(r, &plan, &[], &[]);
        r.visible[0].remove(&1);
        releases.collect_projectiles(r, &events, &[], &mut frames);
        assert!(!r.visible[0].contains(&1));
        assert_eq!(
            r.scene_views[0].saw_projectile(projectile, generation),
            visible && before_death
        );
        assert!(!r.scene_views[0].saw_projectile(projectile, generation + 1));
        assert_eq!(
            frames[0]
                .phase3_cast_launch
                .iter()
                .filter(|m| matches!(
                    m.fields(),
                    Ok(Fields::Projectile(
                        halcyon_protocol::ProjectileAction::FireTracked(_)
                    ))
                ))
                .count(),
            usize::from(visible && before_death)
        );
    }
}

#[tokio::test]
async fn separate_muzzles_grant_sight_only_when_visible_to_that_connection() {
    let data = halcyon_data::GameData::builtin();
    for hero in ["Gwen", "Kestrel", "Ringo", "Lyra", "Baron"] {
        let shared = aral_tests::room_with_six_seats();
        let r = &mut *shared.lock().unwrap();
        let mut world = World::from_data(71, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 0, 0, 1, 1, 1]).unwrap();
        world.enable_builtin_hero_kits();
        world.select_hero(0, hero, data).unwrap();
        world.use_blitz().unwrap();
        r.world = world;
        let _rx = aral_tests::connect(r, 0);
        declare(r, 0);
        declare(r, 3);
        let events = [attack(71)];
        let plan = contacts::Plan::prepare(r, &events);
        let releases = Releases::prepare(r, &plan, &[], &[]);
        let mut frames = vec![SeatTickFrame::default(); r.seats.len()];
        let source = 1;
        let target = 4;
        let id = ProjectileId::Hero(71);
        let peer = r.seats[0].gameplay_peer().unwrap().generation;
        releases.get(0).unwrap().seat(
            Recipient {
                seat: &r.seats[0],
                view: &mut r.scene_views[0],
                frame: &mut frames[0],
            },
            &Audience {
                world: &r.world,
                facing: &[None; aral::SEATS],
                visible: true,
                reveal: true,
            },
            Timing::Normal,
        );
        npc_projectile::collect_into_frames(r, &events, &[], &mut frames);
        assert_eq!(
            actors(&frames[0].phase3_cast_launch[0]),
            Some((source, target))
        );
        assert!(!r.scene_views[0].saw_projectile(id, peer), "{hero} at play");
        let projectile = Some(id);
        let release_tick = r.world.tick;
        let fire = match EntityTemplate::from_raw(r.world.entities[0].type_id).unwrap() {
            EntityTemplate::Gwen => CombatEvent::GwenProjectile {
                source,
                target,
                projectile,
                charged: false,
                release_tick,
                perk_recharge_seconds: None,
            },
            EntityTemplate::Kestrel => CombatEvent::KestrelProjectile {
                source,
                target,
                projectile,
                release_tick,
            },
            EntityTemplate::Ringo => CombatEvent::RingoProjectile {
                source,
                target,
                projectile,
                release_tick,
            },
            EntityTemplate::Baron => CombatEvent::BaronProjectile {
                source,
                target,
                projectile,
                release_tick,
            },
            EntityTemplate::Lyra => CombatEvent::LyraProjectile {
                source,
                target,
                projectile: id,
                heavy: None,
            },
            _ => unreachable!(),
        };
        r.world.tick += 4;
        npc_projectile::collect_into_frames(r, &[fire.into()], &[], &mut frames);
        assert!(
            r.scene_views[0].saw_projectile(id, peer),
            "{hero} at muzzle"
        );
        assert!(
            !r.scene_views[0].saw_projectile(id, peer + 1),
            "{hero} after reconnect"
        );
    }
}
