//! Synthetic guards around the recorded strikes in the hero kits.
use super::*;
use crate::heroes::engine::HeroKitContext;
use crate::{
    ARAL_FIRST_STATIC_ACTOR, CombatEvent, LifecycleEvent, Position, ProjectileId, TICK_HZ, World,
};
use halcyon_data::EntityTemplate;

const BONUS: ImpactEffect = ImpactEffect::FoesplitterCrystal;

fn setup(aral: bool) -> World {
    let mut w = World::new(46, 6);
    w.use_six_human_roster().unwrap();
    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    if aral {
        w.use_aral_lane().unwrap();
    }
    w.entities[0].type_id = EntityTemplate::Rona.as_raw();
    w.tick = 30 * TICK_HZ;
    w
}

fn minion(w: &mut World, hp: f32) -> usize {
    let stats = crate::ecs::world::Stats::new(EntityTemplate::RangedMinion, hp, 0., 0., 0., 0.);
    let id = w.spawn_with_stats(1, Kind::Minion, stats, Position::default(), false);
    w.index(id).unwrap()
}

fn weapon(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    ctx.deal_damage_with_effect(
        victim,
        60.,
        DamageSchool::Weapon,
        0.,
        true,
        ImpactEffect::FoesplitterWeapon,
    );
}

fn crystal(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    ctx.deal_damage_with_effect(victim, 25., DamageSchool::Crystal, 0., false, BONUS);
}

fn pair(ctx: &mut HeroKitContext<'_, '_>, victim: usize) {
    ctx.committed_strike(victim, BONUS, |ctx| {
        weapon(ctx, victim);
        crystal(ctx, victim);
    });
}

fn hits(events: &[Event]) -> Vec<(u32, Option<ProjectileId>, DamageSchool, f32)> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Combat(CombatEvent::Damage {
                source: 1,
                target,
                amount,
                projectile,
                presentation: Some(p),
                ..
            }) => Some((target, projectile, p.school, amount)),
            _ => None,
        })
        .collect()
}

fn deaths(events: &[Event]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match *event {
            Event::Lifecycle(LifecycleEvent::Death { id, killer: 1 }) => Some(id),
            _ => None,
        })
        .collect()
}

#[test]
fn committed_wall_finishes_only_the_matching_weapon_when_crystal_is_lethal() {
    let mut w = setup(true);
    w.entities[0].type_id = EntityTemplate::Lance.as_raw();
    let i = minion(&mut w, 9.);
    let victim = w.entities[i].id;
    let mut events = Vec::new();
    let mut pending = PendingDefeats::default();
    HeroKitContext::new(&mut w, &mut events, 0).committed_group(
        &mut pending,
        &[i],
        Components::CrystalThenWeapon,
        |_, _| ImpactEffect::LanceWall,
        |ctx, i, effect| {
            ctx.deal_damage_with_effect(i, 35., DamageSchool::Crystal, 0., false, effect);
            assert_eq!(ctx.room.entities.hp(i), 0.);
            assert!(ctx.can_finish_contact(i));
            ctx.deal_damage(i, 20., DamageSchool::Weapon, 0., false);
            assert_eq!(
                hits(ctx.events),
                [(victim, None, DamageSchool::Crystal, 9.)]
            );
            for _ in 0..2 {
                ctx.deal_damage_with_effect(i, 80., DamageSchool::Weapon, 0., false, effect);
            }
            assert!(deaths(ctx.events).is_empty());
        },
        |ctx| assert!(ctx.can_finish_contact(i)),
    );
    assert_eq!(
        hits(&events),
        [
            (victim, None, DamageSchool::Crystal, 9.),
            (victim, None, DamageSchool::Weapon, 0.),
        ]
    );
    pending.finish(&mut w, &mut events);
    assert_eq!(deaths(&events), [victim]);
    assert_eq!(w.player_score(1).unwrap().lane_last_hits, 1);
}

#[test]
fn empty_spell_contacts_are_specific_to_the_aral_wall_crystal_opener() {
    for aral in [true, false] {
        let mut w = setup(aral);
        w.entities[0].type_id = EntityTemplate::Lance.as_raw();
        let mut events = Vec::new();
        let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
        for (amount, school, effect) in [
            (0., DamageSchool::Crystal, ImpactEffect::LyraBulwark),
            (0., DamageSchool::Weapon, ImpactEffect::LanceWall),
            (-1., DamageSchool::Crystal, ImpactEffect::LanceWall),
        ] {
            ctx.deal_damage_with_effect(1, amount, school, 0., false, effect);
        }
        assert!(ctx.events.is_empty());
        ctx.deal_damage_with_effect(
            1,
            0.,
            DamageSchool::Crystal,
            0.,
            false,
            ImpactEffect::LanceWall,
        );
        assert_eq!(
            ctx.events
                .iter()
                .filter(|event| matches!(
                    event,
                    Event::Combat(CombatEvent::ContactOpened {
                        effect: ImpactEffect::LanceWall,
                        ..
                    })
                ))
                .count(),
            usize::from(aral)
        );
        assert!(hits(ctx.events).is_empty());
    }
}

#[test]
fn committed_sweep_owns_only_its_pending_victims_until_settlement() {
    let mut w = setup(true);
    let (first, second, retired) = (minion(&mut w, 50.), minion(&mut w, 70.), minion(&mut w, 0.));
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    ctx.committed_sweep(
        &[first, second],
        BONUS,
        |ctx, victim| {
            weapon(ctx, victim);
            crystal(ctx, victim);
        },
        |ctx| {
            assert!(deaths(ctx.events).is_empty());
            for idx in [first, second] {
                assert_eq!(ctx.room.entities.hp(idx), 0.);
                assert_eq!(ctx.accepted_slow(idx, 0.4), Some(0.4));
                // A nested cast, even from this same attacker, cannot
                // borrow the outer cast's right to finish its effects.
                let mut nested = HeroKitContext::new(ctx.room, ctx.events, 0);
                assert_eq!(nested.accepted_slow(idx, 0.4), None);
            }
            assert_eq!(ctx.accepted_slow(retired, 0.4), None);
        },
    );
    assert_eq!(
        deaths(ctx.events),
        [ctx.room.entities[first].id, ctx.room.entities[second].id]
    );
    assert_eq!(ctx.accepted_slow(first, 0.4), None);
    assert_eq!(ctx.accepted_slow(second, 0.4), None);
}

#[test]
fn committed_strike_distinguishes_repeats_and_nested_projectiles_on_both_targets() {
    let mut w = setup(true);
    let i = minion(&mut w, 100.);
    let j = minion(&mut w, 74.);
    let (a, b) = (w.entities[i].id, w.entities[j].id);
    let (first, second) = (w.next_hero_projectile(), w.next_hero_projectile());
    let mut events = Vec::new();
    pair(&mut HeroKitContext::new(&mut w, &mut events, 0), i);
    assert_eq!(w.entities.hp(i), 15.);
    assert!(deaths(&events).is_empty());
    w.resolve_projectile(first, &mut events, |w, events| {
        HeroKitContext::new(w, events, 0).committed_strike(i, BONUS, |ctx| {
            weapon(ctx, i);
            assert!(deaths(ctx.events).is_empty());
            // A new strike on a dead target cannot consume its parent's
            // pending component. Neither can an unrelated crystal effect.
            pair(ctx, i);
            ctx.deal_damage(i, 45., DamageSchool::Crystal, 0., false);
            ctx.room
                .resolve_projectile(second, ctx.events, |w, events| {
                    pair(&mut HeroKitContext::new(w, events, 0), j);
                });
            assert_eq!(deaths(ctx.events), [b]);
            crystal(ctx, i);
            crystal(ctx, i);
        });
    });
    assert!(w.impact_projectile.is_none());
    pair(&mut HeroKitContext::new(&mut w, &mut events, 0), i);
    assert_eq!(deaths(&events), [b, a]);
    assert_eq!(w.player_score(1).unwrap().lane_last_hits, 2);
    assert_eq!(
        hits(&events),
        [
            (a, None, DamageSchool::Weapon, 60.),
            (a, None, DamageSchool::Crystal, 25.),
            (a, Some(first), DamageSchool::Weapon, 15.),
            (b, Some(second), DamageSchool::Weapon, 60.),
            (b, Some(second), DamageSchool::Crystal, 14.),
            (a, Some(first), DamageSchool::Crystal, 0.),
        ]
    );
}

#[test]
fn committed_strike_settles_an_early_return_and_never_reopens_the_closed_contact() {
    let mut w = setup(true);
    let i = minion(&mut w, 9.);
    let mut events = Vec::new();
    let target = w.entities[i].id;
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    let value = ctx.committed_strike(i, BONUS, |ctx| {
        weapon(ctx, i);
        assert!(deaths(ctx.events).is_empty());
        17
    });
    assert_eq!(value, 17);
    assert_eq!(deaths(ctx.events), [target]);
    crystal(&mut ctx, i);
    assert_eq!(hits(ctx.events), [(target, None, DamageSchool::Weapon, 9.)]);
    assert_eq!(ctx.room.player_score(1).unwrap().lane_last_hits, 1);
}

#[test]
fn committed_strike_excludes_heroes_summons_and_allied_minions() {
    let mut w = setup(true);
    assert!(CommittedStrike::begin(&w, 0, 1, BONUS).is_none());
    let i = minion(&mut w, 30.);
    assert!(CommittedStrike::begin(&w, 0, i, BONUS).is_some());
    w.entities[i].owner = Some(2);
    assert!(CommittedStrike::begin(&w, 0, i, BONUS).is_none());
    w.entities[i].owner = None;
    w.entities[i].team = 0;
    assert!(CommittedStrike::begin(&w, 0, i, BONUS).is_none());
    w.entities[i].team = 1;
    w.entities[i].type_id = EntityTemplate::MinionMelee5v5.as_raw();
    assert!(CommittedStrike::begin(&w, 0, i, BONUS).is_none());
}

#[test]
fn spell_wave_keeps_only_admitted_contacts_through_the_last_effect() {
    let mut w = setup(true);
    let blocked = minion(&mut w, 9.);
    let fallen = minion(&mut w, 9.);
    let untouched = minion(&mut w, 9.);
    let protected = w.index(ARAL_FIRST_STATIC_ACTOR + 13).unwrap();
    let mut events = Vec::new();
    let mut ctx = HeroKitContext::new(&mut w, &mut events, 0);
    ctx.grant_barrier(blocked, 200., 1., None);
    ctx.spell_wave(
        vec![blocked, protected, fallen, untouched, fallen],
        DamageSchool::Crystal,
        ImpactEffect::InaraDanceOfLeaves,
        |_, i| if i == untouched { 0. } else { 70. },
        |ctx, hits| {
            assert_eq!(hits, [blocked, fallen]);
            assert_eq!(ctx.room.entities.hp(blocked), 9.);
            assert_eq!(ctx.room.entities.hp(fallen), 0.);
            assert!(ctx.can_finish_contact(fallen));
            assert!(deaths(ctx.events).is_empty());
            assert_eq!(ctx.room.player_score(1).unwrap().lane_last_hits, 0);
        },
    );
    assert_eq!(w.entities.status(blocked).barrier, 130.);
    assert_eq!(deaths(&events), [w.entities[fallen].id]);
    assert_eq!(w.player_score(1).unwrap().lane_last_hits, 1);
}

#[test]
fn committed_strike_leaves_barriers_protected_towers_and_other_modes_to_their_normal_gate() {
    let mut w = setup(true);
    let i = minion(&mut w, 9.);
    let until = w.tick + TICK_HZ;
    let status = w.entities.status_mut(i);
    status.barrier_until = until;
    status.barrier = 200.;
    let mut events = Vec::new();
    pair(&mut HeroKitContext::new(&mut w, &mut events, 0), i);
    assert_eq!(w.entities.status(i).barrier, 115.);
    assert_eq!(w.entities.hp(i), 9.);
    assert!(hits(&events).is_empty());
    let protected = w.index(ARAL_FIRST_STATIC_ACTOR + 13).unwrap();
    let hp = w.entities.hp(protected);
    pair(&mut HeroKitContext::new(&mut w, &mut events, 0), protected);
    assert_eq!(w.entities.hp(protected), hp);
    assert!(hits(&events).is_empty());
    assert!(deaths(&events).is_empty());
    assert_eq!(w.player_score(1).unwrap().lane_last_hits, 0);

    let mut w = setup(false);
    let i = minion(&mut w, 9.);
    events.clear();
    pair(&mut HeroKitContext::new(&mut w, &mut events, 0), i);
    assert_eq!(deaths(&events), [w.entities[i].id]);
    assert_eq!(
        hits(&events),
        [(w.entities[i].id, None, DamageSchool::Weapon, 9.)]
    );
}
