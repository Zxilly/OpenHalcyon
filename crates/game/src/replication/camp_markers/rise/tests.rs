use super::*;
use crate::modes::aral::fixtures::bytes;
use halcyon_protocol::{Opcode, SetMinimapSpawnPhaseBody};
use halcyon_sim::map_5v5::CampVisibilityState5v5;
use halcyon_sim::{Command, Kind};

fn rise() -> World {
    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(7, 10, data).unwrap();
    world.use_sovereigns_rise_5v5(Some(data)).unwrap();
    world
}

fn solo_rise() -> World {
    let mut world = rise();
    world.configure_solo_rise_owner(0);
    assert!(world.is_solo_rise());
    world
}

fn camp_state(actor: u32, viewer: u8, state: CampVisibilityState) -> Message {
    Message::camp_visibility(actor, viewer, state)
}

/// Steps from just before the first neutral birth to the tick that lights the icons.
fn populate(world: &mut World, markers: &mut CampMarkers) -> (Batch, [Batch; 2]) {
    world.tick = map_5v5::CAMP_SPAWN_TICK - 1;
    while world.tick < map_5v5::CAMP_MARKER_ACTIVE_TICK - 1 {
        world.step();
        let (observer, [blue, red]) = markers.update(world);
        assert!(observer.is_empty() && blue.is_empty() && red.is_empty());
    }
    world.step();
    markers.update(world)
}

fn keyframe_mask(markers: &CampMarkers, world: &World, viewer: u8, actor: u32) -> [u8; 8] {
    let mut rows = Vec::new();
    markers.append_keyframe(&mut rows, world, viewer);
    rows.iter()
        .map(|row| EntitySpawnBody::read_body(&row.body).unwrap())
        .find(|body| body.actor == actor)
        .unwrap()
        .visibility_mask
}

#[test]
fn rise_opening_boss_timers_and_checkpoint_declarations_match_c65272bb() {
    let mut world = rise();
    let markers = CampMarkers::default();
    let mut opening = Vec::new();
    markers.append_opening(&mut opening, &world, 1);
    assert_eq!(opening.len(), 16);
    for (row, slot) in opening[..14].iter().zip(38..52) {
        assert!(row.is(Opcode::EntitySpawn));
        let body = EntitySpawnBody::read_body(&row.body).unwrap();
        assert_eq!(body.slot, slot);
        assert_eq!(body.stat_mask(), EntityStatMask::Pristine);
        assert_eq!(body.visibility_mask, [1, 0, 0, 0, 0, 0, 0, 0]);
    }
    // #3482 and #3496, then #3595/6. The last four flags in the live
    // visibility requirements are opaque and deliberately normalized.
    assert_eq!(
        &opening[0].body[8..24],
        bytes("000019a63feccccd3d75be29c1e628f6")
    );
    assert_eq!(&opening[2].body[24..36], bytes("b3bbbd2e00000000bf800000"));
    assert_eq!(opening[14].body, bytes("000019a600000000010000000000"));
    assert_eq!(opening[15].body, bytes("000019a700000000010000000000"));
    let mut observer = Vec::new();
    markers.append_opening(&mut observer, &world, 0);
    assert_eq!(observer.len(), 44);
    assert_eq!(observer[14].body, bytes("000019bf00010000000000000000"));
    assert_eq!(&observer[28..30], &opening[14..]);
    assert_eq!(observer[43].body, bytes("000019a600010f00000000000000"));

    world.tick = 5 * TICK_HZ;
    let mut keyframe = Vec::new();
    markers.append_keyframe(&mut keyframe, &world, 1);
    assert_eq!(keyframe.len(), 14);
    assert!(keyframe.iter().all(|m| m.is(Opcode::EntitySpawn)));
    // #4753 (actor 6580) includes the full 5000/5000 profile, slot and
    // visibility in the declaration, with no 042C or 0478 beside it.
    assert_eq!(
        keyframe[11].body,
        bytes(concat!(
            "0000015d3df641a9000019b4419e5c283d75be29c22b47aeb3bbbd2e00000000",
            "bf800000459c4000459c40000000000000000000000000000000000000000000",
            "00000000000000000000000000000000000000003f8000000101010101010101",
            "0f000000000000000000000000000000ffffffff28000001ff00"
        ))
    );
    // #7843, one team sees the still-empty crystal camp. Each live
    // checkpoint carries only its own team's bit alongside the global mask.
    let camp = world
        .minimap_camps()
        .into_iter()
        .find(|c| c.actor == 6585)
        .unwrap();
    world.entities.set_position(0, camp.position);
    world.tick = 25 * TICK_HZ - 1;
    world.step();
    for (viewer, expected) in [(1, [15, 1, 0]), (2, [15, 0, 0])] {
        keyframe.clear();
        markers.append_keyframe(&mut keyframe, &world, viewer);
        let body = EntitySpawnBody::read_body(&keyframe[6].body).unwrap();
        assert_eq!(body.actor, 6585);
        assert_eq!(&body.visibility_mask[..3], &expected);
    }
}

#[test]
fn rise_begins_20_seconds_before_icons_light_and_rejoin_gets_remaining_time() {
    let mut world = rise();
    let mut markers = CampMarkers::default();
    for tick in [0, 1, 389] {
        world.tick = tick;
        let (obs, [blue, red]) = markers.update(&world);
        assert!(obs.is_empty() && blue.is_empty() && red.is_empty());
    }
    world.tick = 390;
    let (obs, [blue, red]) = markers.update(&world);
    // #7013..7120. Live sends each recipient only their own viewer index.
    for (viewer, rows) in [obs, blue, red].iter().enumerate() {
        assert_eq!(rows.len(), 24);
        for ([phase, visibility], actor) in rows.as_chunks::<2>().0.iter().zip(6580_u32..6592) {
            assert!(phase.is(Opcode::SetMinimapSpawnPhase));
            assert_eq!(
                phase.body,
                bytes(&format!("{actor:08x}41a00000020000000000"))
            );
            assert!(visibility.is(Opcode::CampVisibility));
            assert_eq!(
                visibility.body,
                bytes(&format!("{actor:08x}{viewer:02x}00"))
            );
        }
    }
    world.tick = 30 * TICK_HZ;
    let mut rejoin = Vec::new();
    markers.append_opening(&mut rejoin, &world, 1);
    let remaining: Vec<_> = rejoin
        .iter()
        .filter(|m| m.is(Opcode::SetMinimapSpawnPhase))
        .map(|m| SetMinimapSpawnPhaseBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|phase| phase.phase == MinimapSpawnPhase::Countdown)
        .map(|phase| phase.duration_seconds)
        .collect();
    assert_eq!(remaining, [9.5; 12]);

    world.tick = map_5v5::CAMP_SPAWN_TICK - 1;
    while world.tick < 790 {
        world.step();
        let (obs, [blue, red]) = markers.update(&world);
        if world.tick == 790 {
            // #10244..10339, four ticks after the 18 neutral births.
            assert_eq!(obs.len(), 12);
            assert_eq!(obs[0].body, bytes("000019b40003"));
            assert_eq!(obs[11].body, bytes("000019bf0003"));
            for team in [blue, red] {
                assert_eq!(team.len(), 12);
                assert!(team.iter().all(|m| m.is(Opcode::CampVisibility)));
            }
        } else {
            assert!(obs.is_empty());
        }
    }
    let (obs, [blue, red]) = markers.update(&world);
    assert!(obs.is_empty() && blue.is_empty() && red.is_empty());
}

#[test]
fn rise_pairs_all_44_sight_changes_and_six_clears_with_native_marker_order() {
    let mut world = rise();
    let mut states = CampMarkers::default();
    let camps = world.minimap_camps();
    let mut total = 0;
    // Non-initial 042C rows, paired by actor and viewer with marker 042B.
    // Zero means a visible clear with no change to the viewer's sight.
    for line in include_str!("../rise_visibility.tsv").lines().skip(1) {
        let mut fields = line.split_ascii_whitespace();
        let frame: u32 = fields.next().unwrap().parse().unwrap();
        let actor: u32 = fields.next().unwrap().parse().unwrap();
        let viewer: u8 = fields.next().unwrap().parse().unwrap();
        let state: u8 = fields.next().unwrap().parse().unwrap();
        let mask_frame: u32 = fields.next().unwrap().parse().unwrap();
        let index = usize::from(viewer);
        let populated = frame >= 10244;
        world.tick = if populated { 1200 } else { 500 };
        let mut camp = *camps.iter().find(|c| c.actor == actor).unwrap();
        let prev = &mut states.0.entry(actor).or_default()[index];
        if prev.is_none() || (populated && matches!(prev.unwrap().phase, Phase::Countdown { .. })) {
            *prev = Some(Projection {
                visibility: match (populated, viewer) {
                    (false, _) => CampVisibilityState::EmptyHidden,
                    (true, 0) => CampVisibilityState::PopulatedVisible,
                    (true, _) => CampVisibilityState::PopulatedHidden,
                },
                phase: if populated {
                    Phase::Active
                } else {
                    Phase::Countdown { until_tick: 790 }
                },
            });
        }
        camp.cached_visibility[index] = Some(match state {
            0 => CampVisibilityState5v5::EmptyHidden,
            1 => CampVisibilityState5v5::EmptyVisible,
            2 => CampVisibilityState5v5::PopulatedHidden,
            3 => CampVisibilityState5v5::PopulatedVisible,
            _ => unreachable!(),
        });
        camp.populated = state >= 2;
        if populated {
            camp.next_spawn_tick = (!camp.populated).then_some(world.tick + 105 * TICK_HZ);
        }
        let next = Projection::rise(&world, camp, viewer, *prev).unwrap();
        let mut rows = Vec::new();
        next.append_rise(&mut rows, actor, viewer, world.tick, *prev);
        *prev = Some(next);
        assert_eq!(rows.len(), 1 + usize::from(mask_frame != 0), "{line}");
        let pos = usize::from(mask_frame != 0 && mask_frame < frame);
        assert!(rows[pos].is(Opcode::CampVisibility), "{line}");
        assert_eq!(
            rows[pos].body,
            bytes(&format!("{actor:08x}{viewer:02x}{state:02x}"))
        );
        if mask_frame != 0 {
            assert!(rows[1 - pos].is(Opcode::ModifyVisibility), "{line}");
            assert_eq!(
                rows[1 - pos].body,
                bytes(&format!(
                    "{actor:08x}{viewer:02x}01{:02x}00000000000000",
                    state & 1
                ))
            );
        }
        total += rows.len();
    }
    assert_eq!(total, 100);
}

#[test]
fn solo_rise_broadcasts_eight_viewers_after_one_timer_per_camp() {
    use CampVisibilityState::{EmptyHidden, PopulatedHidden, PopulatedVisible};
    let mut world = solo_rise();
    let mut markers = CampMarkers::default();
    world.tick = 389;
    let (observer, [blue, red]) = markers.update(&world);
    assert!(observer.is_empty() && blue.is_empty() && red.is_empty());
    world.tick = 390;
    let (observer, [blue, red]) = markers.update(&world);
    // #7013..7120: one 0478 and viewers 0..=7 for each of the 12 camps.
    let armed: Vec<_> = (6580..6592)
        .flat_map(|actor| {
            std::iter::once(Message::minimap_spawn_phase(
                actor,
                20.,
                MinimapSpawnPhase::Countdown,
            ))
            .chain((0..8).map(move |viewer| camp_state(actor, viewer, EmptyHidden)))
        })
        .collect();
    assert_eq!(armed.len(), 108);
    assert_eq!(blue, armed);
    assert_eq!((observer.len(), red.len()), (24, 24));

    // #10244..10339: no timer and no 042B accompany the first population.
    let (observer, [blue, red]) = populate(&mut world, &mut markers);
    let populated: Vec<_> = (6580..6592)
        .flat_map(|actor| {
            (0..8).map(move |viewer| {
                let state = if viewer == 0 {
                    PopulatedVisible
                } else {
                    PopulatedHidden
                };
                camp_state(actor, viewer, state)
            })
        })
        .collect();
    assert_eq!(populated.len(), 96);
    assert_eq!(blue, populated);
    assert_eq!((observer.len(), red.len()), (12, 12));
    let (observer, [blue, red]) = markers.update(&world);
    assert!(observer.is_empty() && blue.is_empty() && red.is_empty());
}

#[test]
fn solo_rejoin_restores_a_red_reveal_and_one_blue_timer() {
    use CampVisibilityState::{EmptyHidden, EmptyVisible};
    let mut world = solo_rise();
    let mut markers = CampMarkers::default();
    world.tick = 390;
    markers.update(&world);
    let camp = world
        .minimap_camps()
        .into_iter()
        .find(|c| c.actor == 6585)
        .unwrap();
    let red = (0..10)
        .find(|&seat| world.entities[seat].team == 1)
        .unwrap();
    world.entities.set_position(red, camp.position);
    world.tick = 25 * TICK_HZ - 1;
    world.step();
    let (_, [blue, _]) = markers.update(&world);
    assert!(blue.contains(&camp_state(camp.actor, RED_VIEWER, EmptyVisible)));

    let mut rejoin = Vec::new();
    markers.append_opening(&mut rejoin, &world, BLUE_VIEWER);
    let body = rejoin
        .iter()
        .filter(|m| m.is(Opcode::EntitySpawn))
        .map(|m| EntitySpawnBody::read_body(&m.body).unwrap())
        .find(|body| body.actor == camp.actor)
        .unwrap();
    assert_eq!(body.visibility_mask, [15, 0, 1, 0, 0, 0, 0, 0]);
    let rows: Vec<_> = rejoin
        .into_iter()
        .filter(|m| !m.is(Opcode::EntitySpawn) && m.body.starts_with(&camp.actor.to_be_bytes()))
        .collect();
    assert_eq!(rows.len(), 9);
    assert_eq!(
        rows[0],
        Message::minimap_spawn_phase(camp.actor, 14.5, MinimapSpawnPhase::Countdown)
    );
    for (viewer, row) in (0..8).zip(&rows[1..]) {
        let state = if viewer == RED_VIEWER {
            EmptyVisible
        } else {
            EmptyHidden
        };
        assert_eq!(*row, camp_state(camp.actor, viewer, state));
    }
    assert!(markers.update(&world).1[0].is_empty());
}

#[test]
fn a_red_clear_reaches_the_solo_stream_but_not_a_pvp_blue_seat() {
    use CampVisibilityState::{EmptyVisible, PopulatedVisible};
    for solo in [true, false] {
        let mut world = if solo { solo_rise() } else { rise() };
        let mut markers = CampMarkers::default();
        world.tick = 390;
        markers.update(&world);
        populate(&mut world, &mut markers);
        let red_hero = (0..10)
            .find(|&seat| world.entities[seat].team == 1)
            .unwrap();
        let home = world.entities.position(red_hero);
        let distance = |p: halcyon_sim::Position| (p.x - home.x).hypot(p.y - home.y);
        let camp = world
            .minimap_camps()
            .into_iter()
            .filter(|camp| !is_boss(*camp))
            .min_by(|a, b| distance(a.position).total_cmp(&distance(b.position)))
            .unwrap();
        world.entities.set_position(red_hero, camp.position);
        world.step();
        let (_, [blue, red]) = markers.update(&world);
        let revealed = [
            camp_state(camp.actor, 2, PopulatedVisible),
            visibility(camp.actor, 2, MASK_NORMAL),
        ];
        assert_eq!(red, revealed);
        let solo_mask = [15, 0, 1, 0, 0, 0, 0, 0];
        assert_eq!(keyframe_mask(&markers, &world, 2, camp.actor), solo_mask);
        let mask = keyframe_mask(&markers, &world, 1, camp.actor);
        if solo {
            assert_eq!(blue, revealed);
            assert_eq!(mask, solo_mask);
        } else {
            assert!(blue.is_empty());
            assert_eq!(mask, [15, 0, 0, 0, 0, 0, 0, 0]);
        }

        let red_id = world.entities[red_hero].id;
        let mut target = None;
        let mut rows = (Vec::new(), [Vec::new(), Vec::new()]);
        for _ in 0..20 * TICK_HZ {
            let monster = (10..world.entities.len()).find(|&index| {
                let at = world.entities.position(index);
                world.entities[index].kind == Kind::Neutral
                    && world.entities.hp(index) > 0.
                    && (at.x - camp.position.x).hypot(at.y - camp.position.y) < 10.
            });
            let monster = monster.map(|index| (index, world.entities[index].id));
            if monster != target {
                target = monster;
                if let Some((index, id)) = monster {
                    world.entities.set_hp(index, 1.);
                    world.command(red_id, Command::Attack(id)).unwrap();
                }
            }
            world.step();
            rows = markers.update(&world);
            if !rows.0.is_empty() {
                break;
            }
        }
        let (observer, [blue, red]) = rows;
        // As #24360/24361: the global index first, then the team that saw it.
        let cleared = [0, 2].map(|viewer| camp_state(camp.actor, viewer, EmptyVisible));
        assert_eq!(observer, cleared[..1]);
        assert_eq!(red, cleared[1..]);
        if solo {
            assert_eq!(blue, cleared);
        } else {
            assert!(blue.is_empty());
        }
    }
}
