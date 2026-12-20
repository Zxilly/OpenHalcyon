//! Eleven server activations. Effect and projectile IDs come from the
//! match-wide allocator, including actions outside these short excerpts.
use super::*;
use crate::modes::aral::{fixtures::indexed, item_debuffs};
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{BuffDefinition, Fields, HeroSpawnBody, LiveFields, ProjectileAction};
use halcyon_sim::{CombatEvent, Command, ItemTarget, Position, SimBuffKind, TICK_HZ};
use std::collections::BTreeMap;

fn view() -> tower_aggro::View {
    let mut result = tower_aggro::View::default();
    for seat in 0..6 {
        result
            .declarations(&[HeroSpawnBody::new(268, 0, 1500 + seat, 1, 16 + seat as u8).encode()]);
    }
    result
}

#[test]
fn atlas_rejoin_restores_only_remaining_time_and_reverses_once_after_hiding() {
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_gold(0, 50_000);
    let instance = world
        .purchase(1, BasicItem::AtlasPauldron)
        .unwrap()
        .granted
        .instance;
    let origin = world.entities.position(0);
    world.entities.set_position(1, origin);
    world
        .command(
            1,
            Command::ActivateItem {
                instance,
                target: ItemTarget::SelfCast,
            },
        )
        .unwrap();
    for _ in 0..16 + TICK_HZ {
        world.step();
    }
    let mut scene = view();
    let mut out = Batch::new();
    item_debuffs::sync(&world, &mut scene, |actor| actor == 2, &mut out);
    assert!(out.is_empty());
    for _ in 0..2 {
        item_debuffs::sync(&world, &mut scene, |actor| actor <= 2, &mut out);
    }
    assert_eq!(out.len(), 3);
    let Fields::BuffApplication(app) = out[0].fields().unwrap() else {
        panic!()
    };
    assert_eq!(app.prefix.duration(), 3.);
    let active = world.aral_atlas(2).unwrap();
    item_debuffs::append(&mut scene, |_| true, &active, &mut out);
    assert_eq!(out.len(), 4);
    out.clear();
    for _ in 0..3 * TICK_HZ {
        world.step();
    }
    item_debuffs::sync(&world, &mut scene, |_| false, &mut out);
    assert!(out.is_empty());
    for _ in 0..2 {
        item_debuffs::sync(&world, &mut scene, |actor| actor == 2, &mut out);
    }
    let expected: Batch = indexed(include_str!("fixtures/team_items.tsv"))
        .filter(|(game, i, _)| *game == 0 && (75715..=75716).contains(i))
        .map(|(_, _, m)| m)
        .collect();
    assert_eq!(expected.len(), 2);
    compare(&expected, &mut out);
}

fn compare(expected: &[Message], actual: &mut [Message]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    let mut instances = BTreeMap::new();
    for (sample, emitted) in expected.iter().zip(actual) {
        emitted.pad_transport_body();
        assert!(is_recordable_message(emitted.clone()), "{emitted:?}");
        let original = match (sample.fields().unwrap(), emitted.fields().unwrap()) {
            (Fields::BuffApplication(mut a), Fields::BuffApplication(b)) => {
                assert!(
                    instances
                        .insert(a.prefix.instance, b.prefix.instance)
                        .is_none()
                );
                a.prefix.instance = b.prefix.instance;
                a.to_message().unwrap()
            }
            (
                Fields::Projectile(ProjectileAction::FireTracked(mut a)),
                Fields::Projectile(ProjectileAction::FireTracked(b)),
            ) => {
                a.projectile = b.projectile;
                ProjectileAction::FireTracked(a).message().unwrap()
            }
            _ if sample.buff_mutation().is_some() => {
                let mut m = sample.buff_mutation().unwrap();
                m.instance = instances[&m.instance];
                m.to_message().unwrap()
            }
            _ => sample.clone(),
        };
        assert_eq!(*emitted, original);
    }
}

#[test]
fn archived_team_items_have_per_target_effects_and_balanced_expiry() {
    let rows: Vec<_> = indexed(include_str!("fixtures/team_items.tsv")).collect();
    assert_eq!(rows.len(), 78);
    let mut counts = [0; 4];
    for group in rows.chunk_by(|_, next| !next.2.is(Opcode::RequestActivateItemSelf)) {
        let (game, index, m) = &group[1];
        let Fields::Live(LiveFields::Item(ItemAction::Activation {
            actor, instance, ..
        })) = m.fields().unwrap()
        else {
            panic!()
        };
        let (kind, bucket, ticks) = match (*game, instance) {
            (0, 2011) | (4, 2009) => (BasicItem::FountainOfRenewal, 0, TICK_HZ),
            (0, 2004) => (BasicItem::AtlasPauldron, 1, 5 * TICK_HZ),
            (0, 2006) | (4, 2015) => (BasicItem::WarTreads, 2, 1),
            (4, 2013) => (BasicItem::Crucible, 3, 2 * TICK_HZ),
            _ => panic!("{game} #{index}"),
        };
        counts[bucket] += 1;
        let id = actor - u32::from(wire_id(0));
        let seat = (id - 1) as usize;
        let mut world = World::from_data(19, 6, halcyon_data::GameData::builtin()).unwrap();
        world.use_six_human_roster().unwrap();
        let teams = if *game == 0 {
            [1, 1, 0, 1, 0, 0]
        } else {
            [0, 1, 0, 1, 0, 1]
        };
        world.assign_teams(&teams).unwrap();
        world.use_aral_lane().unwrap();
        world.entities.set_gold(seat, 50_000);
        for _ in 2002..instance {
            let prior = world.purchase(id, BasicItem::WeaponBlade).unwrap();
            world.sell_item(id, prior.granted.instance).unwrap();
        }
        assert_eq!(world.purchase(id, kind).unwrap().granted.instance, instance);
        for i in 0..6 {
            let near = i == seat
                || match kind {
                    BasicItem::FountainOfRenewal => *game == 0 && matches!(i, 4 | 5),
                    BasicItem::WarTreads | BasicItem::Crucible => i == 4,
                    BasicItem::AtlasPauldron => *index != 99110 && i == 1,
                    _ => unreachable!(),
                };
            let x = if near { 0. } else { 30. };
            world.entities.set_position(i, Position { x, y: 0. });
            world.entities.set_level(i, 12);
        }
        let request = |target| Command::ActivateItem { instance, target };
        assert!(world.command(id, request(ItemTarget::Entity(id))).is_err());
        world.command(id, request(ItemTarget::SelfCast)).unwrap();
        assert!(world.command(id, request(ItemTarget::SelfCast)).is_err());
        let mut view = view();
        let mut actual = Batch::new();
        let mut speeds = Vec::new();
        for tick in 1..=ticks {
            for event in world.step() {
                if let Some(item) = item_debuffs::event(&event) {
                    item_debuffs::append(&mut view, |_| true, item, &mut actual);
                } else if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                    && buff.kind == SimBuffKind::WarTreadsSpeed
                {
                    assert_eq!(
                        crate::abilities::hero_wire::sim_buff_to_wire(buff.kind),
                        Some(BuffDefinition::ItemWarTreadsSpeed)
                    );
                    speeds.push((
                        u32::from(wire_id(buff.target)),
                        u32::from(wire_id(buff.source)),
                        buff.remaining_seconds,
                    ));
                } else if matches!(
                    event,
                    Event::Item(
                        ItemEvent::ItemActivated { .. }
                            | ItemEvent::TeamEffect { .. }
                            | ItemEvent::ReflexExpired { .. }
                    )
                ) {
                    if let Event::Item(ItemEvent::TeamEffect {
                        source,
                        target,
                        effect,
                        ..
                    }) = event
                    {
                        if matches!(effect, TeamItemEffect::Fountain { .. }) && source != target {
                            assert_eq!(tick, TICK_HZ / 2);
                        } else {
                            assert_eq!(tick, 1);
                        }
                        assert!(!witnessed(&mut tower_aggro::View::default(), &event));
                    }
                    assert!(witnessed(&mut view, &event));
                    actual.extend(action(&world, &event).unwrap().1);
                }
            }
            item_debuffs::sync(&world, &mut view, |_| true, &mut actual);
        }
        assert!(view.aral_atlas.is_empty());
        assert!(view.reflex_effects.iter().all(Option::is_none));
        let mut expected: Batch = group.iter().map(|row| row.2.clone()).collect();
        if kind == BasicItem::WarTreads {
            // This scene has just the heroes. Both captures also contain five
            // non-hero effects before the two heroes.
            let affected: Vec<_> = expected
                .drain(3..)
                .map(|m| {
                    let Fields::BuffApplication(a) = m.fields().unwrap() else {
                        panic!()
                    };
                    assert_eq!(
                        a.prefix.definition,
                        BuffDefinition::ItemWarTreadsSpeed.as_raw()
                    );
                    (a.prefix.target, a.prefix.source, a.prefix.duration())
                })
                .collect();
            assert_eq!(affected.len(), 7);
            assert_eq!(speeds, affected[5..]);
        } else if kind == BasicItem::Crucible {
            // Same tick, two timeouts. Match each to its original recipient.
            let order = |m: &Message| m.buff_mutation().unwrap().target;
            expected[9..].sort_by_key(order);
            actual[9..].sort_by_key(order);
        }
        compare(&expected, &mut actual);
    }
    assert_eq!(counts, [5, 3, 2, 1]);
}
