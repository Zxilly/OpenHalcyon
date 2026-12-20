use super::*;
use halcyon_protocol::{
    BuffApplication, ItemAction, LiveFields, PositionBody, ProjectileAction, VisibilityBody,
};
use halcyon_sim::{BasicItem, ItemTarget};

fn sample(index: usize) -> Message {
    fixtures::indexed(include_str!(
        "../../../../modes/aral/fixtures/flare_landings.tsv"
    ))
    .find_map(|(game, i, m)| (game == 1 && i == index).then_some(m))
    .unwrap()
}

fn point(index: usize) -> Position {
    let Fields::Live(LiveFields::Item(ItemAction::Activation {
        coordinate_bits, ..
    })) = sample(index).fields().unwrap()
    else {
        panic!()
    };
    let [x, y] = coordinate_bits.map(f32::from_bits);
    Position { x, y }
}

fn check(mut actual: Message, index: usize) {
    actual.pad_transport_body();
    assert_eq!(actual, sample(index), "01 #{index}");
    assert!(is_recordable_message(actual), "record 01 #{index}");
}

fn check_buff(actual: &Message, index: usize, target: u32, source: u32) -> u32 {
    let Fields::BuffApplication(mut effect) = actual.fields().unwrap() else {
        panic!()
    };
    let expected = sample(index);
    let Fields::BuffApplication(original) = expected.fields().unwrap() else {
        panic!()
    };
    assert_eq!(effect.prefix.target, target);
    assert_eq!(effect.prefix.source, source);
    assert_eq!(
        effect.prefix.duration_bits,
        BuffApplication::INFINITE_DURATION_BITS
    );
    let instance = effect.prefix.instance;
    effect.prefix.target = original.prefix.target;
    effect.prefix.source = original.prefix.source;
    effect.prefix.instance = original.prefix.instance;
    check(effect.to_message().unwrap(), index);
    instance
}

fn check_visibility(rows: &[Message], actor: u32, first: usize) {
    assert_eq!(rows.len(), 8);
    for (i, msg) in rows.iter().enumerate() {
        let row = VisibilityBody::read_body(&msg.body).unwrap();
        assert_eq!(row.actor, actor);
        let original = VisibilityBody::read_body(&sample(first + i).body).unwrap();
        let mut normalized = msg.clone();
        VisibilityBody {
            actor: original.actor,
            ..row
        }
        .write_body(&mut normalized.body)
        .unwrap();
        check(normalized, first + i);
    }
}

fn aral() -> World {
    let mut world = World::new(19, 6);
    world.use_six_human_roster().unwrap();
    world.use_aral_lane().unwrap();
    world.entities.set_gold(0, 50_000);
    world
}

#[test]
fn flare_declares_its_controllers_before_permanent_camera_exposure() {
    let mut world = aral();
    let (original_cam, _) = EntitySpawnBody::read_padded(&sample(3702).body).unwrap();
    let placement = Position {
        x: original_cam.position[0],
        y: original_cam.position[2],
    };
    world.entities.set_position(1, placement);
    world
        .command(
            2,
            Command::DeployVisionTotem {
                point: placement,
                instance: AralStarter::VisionTotem.grant().instance,
            },
        )
        .unwrap();
    let cam = *world.vision_devices().next().unwrap();
    let camera = u32::from(wire_id(cam.id));
    let camera_owner = u32::from(wire_id(cam.owner));
    let mut state = AbilityWireState::default();
    let mut views = [declared(), declared(), View::default()];
    for view in &mut views {
        view.declarations(&[EntitySpawnBody::new(242, 0, camera_owner, 2, 2).encode()]);
    }
    let birth = tick(&world, &mut state, &mut views, &[]);
    check_buff(&birth[1][1], 3703, camera, camera_owner);
    world.tick = 2 * TICK_HZ;
    let concealed = tick(&world, &mut state, &mut views, &[]);
    let stealth = check_buff(&concealed[1][0], 4007, camera, camera_owner);
    let target = point(4719);
    let flare = shoot(&mut world, placement, target);
    let flare_actor = u32::from(wire_id(flare.id));
    let owner = u32::from(wire_id(flare.owner));
    for _ in 1..TICK_HZ / 2 {
        let events = world.step();
        let before = tick(&world, &mut state, &mut views, &events);
        assert!(before[3].iter().all(|m| !m.is(Opcode::EntitySpawn)));
    }
    let events = world.step();
    let landed = tick(&world, &mut state, &mut views, &events);
    let observer = &landed[3];
    assert!(observer[0].is(Opcode::EntitySpawn));
    assert_eq!(
        EntitySpawnBody::read_body(&observer[0].body).unwrap().actor,
        flare_actor
    );
    let aura = check_buff(&observer[1], 4844, flare_actor, owner);
    let reveal = check_buff(&observer[2], 4845, flare_actor, owner);
    let mut canceled = observer[3].buff_mutation().unwrap();
    assert_eq!((canceled.target, canceled.instance), (camera, stealth));
    let cancel = sample(4846);
    let expected = cancel.buff_mutation().unwrap();
    canceled.target = expected.target;
    canceled.instance = expected.instance;
    check(canceled.to_message().unwrap(), 4846);
    let exposure = check_buff(&observer[4], 4847, camera, owner);
    assert_eq!(BTreeSet::from([aura, reveal, exposure]).len(), 3);
    assert_eq!(landed[1], *observer);
    // Seat 2 knows the camera owner only. It regains the camera and its
    // own aura, with no reference to the undeclared flare caster.
    let visible_effects = landed[2]
        .iter()
        .filter(|m| m.is(Opcode::ApplyBuffCompact))
        .collect::<Vec<_>>();
    assert_eq!(visible_effects.len(), 1);
    check_buff(visible_effects[0], 3703, camera, camera_owner);
    let camera_reentry = landed[0]
        .iter()
        .position(|m| {
            m.is(Opcode::EntitySpawn)
                && EntitySpawnBody::read_body(&m.body).unwrap().actor == camera
        })
        .unwrap();
    assert!(camera_reentry >= 3);
    assert_eq!(
        check_buff(&landed[0][camera_reentry + 2], 4847, camera, owner),
        exposure
    );
    world.tick += VISIBILITY_DELAY;
    let rows = tick(&world, &mut state, &mut views, &[]);
    check_visibility(&rows[3][..8], flare_actor, 4852);
    world.tick += 5 * TICK_HZ;
    let events = world.step();
    tick(&world, &mut state, &mut views, &events);
    let snapshot = state.reconnect_frames(&world, &views[0], 0);
    assert_eq!(
        snapshot
            .iter()
            .filter(|m| m.is(Opcode::EntitySpawn))
            .count(),
        1
    );
    assert_eq!(check_buff(&snapshot[2], 4847, camera, owner), exposure);
    let hidden = state.reconnect_frames(&world, &views[2], 0);
    assert_eq!(
        hidden
            .iter()
            .filter(|m| m.is(Opcode::ApplyBuffCompact))
            .count(),
        1
    );
}

fn shoot(world: &mut World, start: Position, target: Position) -> VisionDevice {
    let held = world.purchase(1, BasicItem::Flaregun).unwrap().granted;
    world.entities.set_position(0, start);
    world
        .command(
            1,
            Command::ActivateItem {
                instance: held.instance,
                target: ItemTarget::Point(target),
            },
        )
        .unwrap();
    let flare = *world.vision_devices().last().unwrap();
    assert_eq!(flare.kind, VisionDeviceKind::Flare);
    // The shooter has moved by the time the flare hits.
    world.entities.set_position(
        0,
        Position {
            x: start.x + 3.,
            ..start
        },
    );
    flare
}

#[test]
fn flare_landing_matches_native_facing_effects_and_visibility_through_reentry() {
    for (location, release, landing, first, end, brush) in [
        (21368, 21369, 21489, 21496, 22107, false),
        (8506, 8508, 8645, 8656, 9253, true),
    ] {
        let mut world = aral();
        if brush {
            let data = halcyon_data::GameData::builtin();
            world
                .install_native_navigation(data.native_maps().unwrap())
                .unwrap();
        }
        let pos = PositionBody::read_body(&sample(location).body).unwrap();
        let target = point(release);
        let shot = sample(release + 1);
        let Fields::Projectile(ProjectileAction::FirePoint(shot)) = shot.fields().unwrap() else {
            panic!()
        };
        let original = EntitySpawnBody::read_padded(&sample(landing).body)
            .unwrap()
            .0;
        assert_ne!(original.actor, shot.projectile);
        assert_eq!(original.owner_actor(), Some(pos.actor));
        assert_eq!(
            [original.position[0], original.position[2]],
            [target.x, target.y]
        );
        let flare = shoot(&mut world, Position { x: pos.x, y: pos.y }, target);
        assert_eq!(world.in_brush(target), brush);
        world.entities.set_position(1, target);
        let mut state = AbilityWireState::default();
        let mut views = [declared(), declared(), View::default()];
        world.tick = TICK_HZ / 2 - 1;
        assert!(
            tick(&world, &mut state, &mut views, &[])
                .iter()
                .all(Vec::is_empty)
        );
        assert!(state.reconnect_frames(&world, &views[0], 0).is_empty());
        world.tick += 1;
        let birth = tick(&world, &mut state, &mut views, &[]);
        assert_eq!(birth[0].len(), 3);
        assert_eq!(birth[0], birth[1]);
        assert_eq!(birth[0], birth[3]);
        assert!(birth[2].is_empty());
        let mut spawn = EntitySpawnBody::read_padded(&birth[0][0].body).unwrap().0;
        assert!(recordable(&spawn));
        let owner = u32::from(wire_id(1));
        let actor = u32::from(wire_id(flare.id));
        assert_eq!((spawn.actor, spawn.owner_actor()), (actor, Some(owner)));
        assert_ne!(actor, u32::from(wire_id(flare.flare_launch().unwrap().0)));
        assert_eq!(spawn.team_index, original.team_index);
        for (got, expected) in spawn.forward.into_iter().zip(original.forward) {
            assert!((got - expected).abs() < 0.0001, "{got} vs {expected}");
        }
        spawn.actor = original.actor;
        spawn.slot = original.slot;
        spawn.forward = original.forward;
        spawn.set_owner_actor(original.owner_actor());
        spawn.visibility_required = original.visibility_required;
        check(spawn.encode(), landing);
        let aura = check_buff(&birth[0][1], landing + 1, actor, owner);
        let reveal = check_buff(&birth[0][2], landing + 2, actor, owner);
        assert_ne!(aura, reveal);
        world.tick += VISIBILITY_DELAY;
        let mut rows = tick(&world, &mut state, &mut views, &[]);
        check_visibility(&rows[0], actor, first);
        assert_eq!(rows[0], rows[3]);
        if brush {
            world.tick += VISIBILITY_DELAY;
            rows = tick(&world, &mut state, &mut views, &[]);
            check_visibility(&rows[0], actor, 8672);
        }
        let snapshot = [birth[0].clone(), rows[0].clone()].concat();
        let mut visible = BTreeSet::from([owner]);
        let mut keyframe = Vec::new();
        state.append_scout_device_keyframe(&world, 0, &mut keyframe, &mut visible);
        assert_eq!(keyframe, snapshot);
        assert!(visible.contains(&actor));
        assert_eq!(state.reconnect_frames(&world, &declared(), 0), snapshot);
        for i in 0..world.entities.len() {
            if world.entities[i].team != flare.team {
                world
                    .entities
                    .set_position(i, Position { x: -70., y: -70. });
            }
        }
        world.tick += TICK_HZ;
        let lost = tick(&world, &mut state, &mut views, &[]);
        let destroy = DestroyEntityBody { actor }.encode_padded();
        assert_eq!(lost[1], std::slice::from_ref(&destroy));
        assert!(state.reconnect_frames(&world, &views[1], 1).is_empty());
        world.entities.set_position(1, target);
        world.tick += TICK_HZ;
        let regained = tick(&world, &mut state, &mut views, &[]);
        assert_eq!(regained[1], snapshot);
        world.tick = TICK_HZ / 2 + 5 * TICK_HZ - 1;
        assert!(
            tick(&world, &mut state, &mut views, &[])
                .iter()
                .all(Vec::is_empty)
        );
        let events = world.step();
        let expired = tick(&world, &mut state, &mut views, &events);
        assert_eq!(expired[0], [destroy]);
        assert_eq!(expired[0], expired[3]);
        check(
            DestroyEntityBody {
                actor: original.actor,
            }
            .encode_padded(),
            end,
        );
        assert!(state.scouts.is_empty());
        assert!(
            tick(&world, &mut state, &mut views, &[])
                .iter()
                .all(Vec::is_empty)
        );
    }
}
