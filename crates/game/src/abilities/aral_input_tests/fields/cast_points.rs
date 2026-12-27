//! Unmodified 0412 requests, 0416 replies and caster locations. A 043A
//! supplies the actual rank before each request. The room maps the caster
//! to local actor 1500; all scene and packet ordinals remain independent.
use super::*;
use crate::modes::aral::fixtures::bytes;
use crate::replication::messages::surface_point;
use halcyon_protocol::{ActorResource, GrantAbilityBody, StopActorBody};
use halcyon_sim::{AbilitySlot, CastTarget, World};

fn recorded_slot(game: u8, play: PlayPointAbilityBody) -> (EntityTemplate, AbilitySlot) {
    use AbilitySlot::{A, B, C};
    use EntityTemplate::*;
    match (game, play.actor, play.selector) {
        (0, 1505, 0) | (2, 1501, 0) => (Lance, A),
        (0, 1505, 1) => (Lance, B),
        (0, 1505, 2) => (Lance, C),
        (0, 1500, 0) => (Idris, A),
        (0, 1500, 3) => (Idris, B),
        (0, 1502, 3) => (Lyra, C),
        (1, 1505, 0) => (Reim, A),
        (1, 1505, 2) => (Reim, C),
        (1, 1504, 1) => (Amael, B),
        (1, 1500, 1) | (7, 1503, 1) => (Caine, B),
        (1, 1500, 2) => (Caine, C),
        (2, 1504, 0) => (Glaive, A),
        (4, 1501, 0) => (Rona, A),
        (4, 1500, 2) => (Ardan, C),
        (8, 1503, 1) => (Gwen, A),
        other => panic!("unknown recorded action {other:?}"),
    }
}

fn chakram_vector(m: &Message) -> Option<[f32; 8]> {
    match m.fields().ok()? {
        Fields::Projectile(ProjectileAction::FireDirected(p)) if p.operand == 125 => Some(p.values),
        _ => None,
    }
}

fn check_stamina_play(
    sent: &[Message],
    hero: EntityTemplate,
    slot: AbilitySlot,
    play: usize,
    recorded: usize,
    projected: [f32; 3],
) {
    let debits = sent
        .iter()
        .enumerate()
        .filter_map(|(at, m)| Some((at, ResourceChange::read(m)?)))
        .filter(|(_, r)| {
            r.actor == 1500 && r.resource() == ActorResource::SecondaryResource && r.value < 0.
        })
        .map(|(at, _)| at)
        .collect::<Vec<_>>();
    assert_eq!(debits.len(), 1, "#{recorded}");
    assert!(debits[0] < play, "#{recorded}");
    if hero == EntityTemplate::Idris && slot == AbilitySlot::A {
        // ARAL 00 #27273, #48156, #51855 carry the exact primary aim.
        let dash = sent
            .iter()
            .skip(play + 1)
            .filter(|m| m.is(Opcode::PlayPointAbility))
            .map(|m| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
            .filter(|p| p.actor == 1500 && p.selector == 1)
            .map(|p| p.coordinates)
            .collect::<Vec<_>>();
        assert_eq!(dash, [projected], "#{recorded}");
    }
    if hero == EntityTemplate::Idris && slot == AbilitySlot::B {
        // Compare the first directed 040F after the recorded 0416, including
        // the vertical component derived from that cast's projected height.
        let original = fixtures::indexed(include_str!(
            "../../../modes/aral/fixtures/idris_chakram.tsv"
        ))
        .filter(|(game, index, _)| *game == 0 && *index > recorded)
        .find_map(|(_, _, m)| chakram_vector(&m))
        .unwrap();
        let mut launches = sent.iter().skip(play + 1).filter_map(chakram_vector);
        let actual = launches.next().unwrap();
        assert!(launches.next().is_none());
        for (value, expected) in actual.into_iter().zip(original) {
            assert!(
                (value - expected).abs() < 0.00001,
                "#{recorded} {value} vs {expected}"
            );
        }
    }
}

#[tokio::test]
async fn a_server_chosen_point_lies_on_the_walkable_surface() {
    aral(EntityTemplate::Baptiste, |r, _| {
        let point = Position { x: 5., y: 4. };
        let height = r.world.placement_height(point).unwrap();
        assert_ne!(height, 0.);
        let cast = catalog::cast_message_with_selector(
            &r.world,
            1,
            EntityTemplate::Baptiste.as_raw(),
            AbilitySlot::A,
            None,
            CastTarget::Point(point),
        );
        assert_eq!(
            cast.unwrap(),
            Message::ability_point_used(1500, [5., height, 4.], 0)
        );
    });
}

/// c65272bb: 20 of 21 bot and camp 0416 and 14 of 15 Varya 040E name
/// height zero. None of them repeats Rise's 0x3d75be29 ground elevation.
#[test]
fn a_server_chosen_point_lies_on_the_ground_plane_on_rise() {
    let data = halcyon_data::GameData::builtin();
    let mut world = World::from_data(0, 10, data).unwrap();
    world.use_sovereigns_rise_5v5(Some(data)).unwrap();
    for point in [world.entities.position(0), Position { x: 0., y: 0. }] {
        let elevation = world
            .placement_height(point)
            .or_else(|| world.ground_height(point));
        assert_eq!(elevation.map(f32::to_bits), Some(0x3d75_be29));
        assert_eq!(surface_point(&world, point), [point.x, 0., point.y]);
    }
}

#[tokio::test]
async fn a_rise_bot_spear_plays_and_launches_on_the_ground_plane() {
    let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
        "5v5_bots_solo",
        Some(&["Varya"]),
        None,
        None,
    );
    let mut r = shared.lock().unwrap();
    r.world.entities[0].bot = true;
    r.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let origin = r.world.entities.position(0);
    let point = Position {
        x: origin.x + 3.,
        ..origin
    };
    let target = CastTarget::Point(point);
    let slot = AbilitySlot::A;
    r.submit_hero_command(0, Command::Cast { slot, target })
        .unwrap();
    let mut sent = Vec::new();
    for _ in 0..2 * TICK_HZ {
        r.tick();
        while let Ok(batch) = rx.try_recv() {
            sent.extend(batch.into_records());
        }
    }
    let varya = u32::from(wire_id(r.world.entities[0].id));
    let aim = [point.x, 0., point.y];
    let plays = sent
        .iter()
        .filter(|m| m.is(Opcode::PlayPointAbility))
        .map(|m| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|play| play.actor == varya)
        .map(|play| play.coordinates)
        .collect::<Vec<_>>();
    let launches = sent
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::Projectile(ProjectileAction::FirePoint(shot)) if shot.operand == 132 => {
                Some([shot.values[0], shot.values[1], shot.values[2]])
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    // The cast and its A_Default child each send one play.
    assert_eq!(plays, [aim; 2]);
    assert_eq!(launches, [aim]);
}

#[tokio::test]
async fn rise_bot_mortar_copies_the_projected_play_height_at_launch() {
    // c65272bb #23265 and #23288. The room remaps actor 1523 to its own seat.
    let play = PlayPointAbilityBody::read_exact_or_padded(&bytes(
        "000005f3411246783af8fec0c2668f57010000000000",
    ))
    .unwrap();
    let raw = bytes("00002f72a9e1593c411246783af8fec0c2668f5700000000000d17170000");
    let ProjectileAction::FirePoint(launch) =
        ProjectileAction::read_body(Opcode::FirePointProjectile, &raw).unwrap()
    else {
        panic!()
    };
    assert_eq!(play.coordinates[1].to_bits(), 0x3af8_fec0);
    assert_eq!(play.coordinates, launch.values[..3]);

    let (_rooms, _, shared, mut rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
        "5v5_bots_solo",
        Some(&["Baron"]),
        None,
        None,
    );
    let mut room = shared.lock().unwrap();
    room.world.entities[0].bot = true;
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    // #22636 is the last checkpoint before the cast. No player 0412
    // exists for this bot, so submit the resolved point directly.
    room.world.entities.set_position(
        0,
        Position {
            x: f32::from_bits(0x4183_ffff),
            y: -54.5,
        },
    );
    let source = room.world.entities[0].id;
    let actor = u32::from(wire_id(source));
    room.world
        .command_cast_point(source, AbilitySlot::A, play.coordinates)
        .unwrap();
    let sent = crate::protocol_invariants_tests::run_match(&mut room, &mut rx, TICK_HZ);
    let plays: Vec<_> = sent
        .iter()
        .filter(|m| m.is(Opcode::PlayPointAbility))
        .map(|m| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
        .filter(|p| p.actor == actor)
        .map(|p| (p.selector, p.coordinates))
        .collect();
    assert_eq!(plays, [(play.selector, play.coordinates)]);
    let shots: Vec<_> = sent
        .iter()
        .filter_map(|m| match m.fields().ok()? {
            Fields::Projectile(ProjectileAction::FirePoint(shot))
                if shot.operand == launch.operand =>
            {
                Some(shot.values)
            }
            _ => None,
        })
        .collect();
    assert_eq!(shots, [launch.values]);
}

#[tokio::test]
async fn a_requested_point_keeps_negative_and_zero_heights() {
    for height in [-0.75_f32, 0., 0.00258] {
        aral(EntityTemplate::Baptiste, |r, rx| {
            let aim = [5., height, 4.];
            r.world.entities.set_ability_ranks(0, [1, 0, 0]);
            let cast = RequestPointAbilityBody {
                coordinates: aim,
                selector: 0,
            }
            .encode_padded();
            r.receive(0, 0, cast).unwrap();
            let mut sent = Vec::new();
            for _ in 0..TICK_HZ {
                r.tick();
                while let Ok(batch) = rx.try_recv() {
                    sent.extend(batch.into_records());
                }
            }
            let play = Message::ability_point_used(1500, aim, 0);
            assert_eq!(sent.iter().filter(|m| **m == play).count(), 1, "{height}");
        });
    }
}

#[tokio::test]
async fn bot_impale_keeps_the_accepted_point_across_a_position_correction() {
    aral(EntityTemplate::Lance, |r, _| {
        let slot = AbilitySlot::A;
        r.world.entities[0].bot = true;
        r.world.entities.set_ability_ranks(0, [1, 0, 0]);
        let aim = r
            .world
            .project_cast_point(1, slot, Some(0.), [3., 0., 4.])
            .unwrap();
        assert_eq!(aim, [4.5, 0., 4.]);
        let target = CastTarget::Point(Position {
            x: aim[0],
            y: aim[2],
        });
        r.submit_hero_command(0, Command::Cast { slot, target })
            .unwrap();
        r.world
            .entities
            .set_position(0, Position { x: 0.25, y: 4.25 });
        let events: Vec<_> = (0..TICK_HZ).flat_map(|_| r.world.step()).collect();
        let debit = events
            .iter()
            .position(|e| {
                matches!(e, Event::Progression(ProgressionEvent::SecondaryResource {
                id: 1, delta, ..
            }) if *delta < 0.)
            })
            .unwrap();
        let sent =
            legacy::stamina::after_debit(&r.world, &mut r.ability_wire, &r.seats, &events, debit)
                .unwrap()
                .messages;
        // A bot names no height of its own, so the point rests on the surface.
        let CastTarget::Point(point) = target else {
            unreachable!()
        };
        let height = r.world.placement_height(point).unwrap();
        let coordinates = [aim[0], height, aim[2]];
        assert_eq!(sent[0], Message::ability_point_used(1500, coordinates, 0));
        assert_eq!(sent.len(), 3);
        let origin = r.world.entities.position(0);
        assert_eq!(sent[1], Message::position(1500, origin.x, origin.y));
        assert!(sent[2].is(Opcode::ApplyBuffCompact));
    });
}

#[tokio::test]
async fn recorded_aim_matches_the_command_and_the_play_on_every_clamped_input() {
    let (grants, points): (Vec<_>, Vec<_>) =
        fixtures::indexed(include_str!("../../../modes/aral/fixtures/cast_points.tsv"))
            .partition(|(_, _, m)| m.is(Opcode::GrantAbility));
    assert_eq!(grants.len(), 50);
    assert_eq!(points.len(), 91 * 3);
    let mut stops = 0;
    for sample in points.as_chunks::<3>().0 {
        let (game, n, request) = &sample[0];
        let mut play = &sample[1];
        let mut position = &sample[2];
        if position.2.is(Opcode::PlayPointAbility) {
            std::mem::swap(&mut play, &mut position);
        }
        assert_eq!((play.0, position.0), (*game, *game));
        assert!(request.is(Opcode::RequestPointAbility) && play.2.is(Opcode::PlayPointAbility));
        let req = RequestPointAbilityBody::read_exact_or_padded(&request.body).unwrap();
        let aim = PlayPointAbilityBody::read_exact_or_padded(&play.2.body).unwrap();
        assert_eq!(req.selector, aim.selector);
        assert_ne!(req.coordinates, aim.coordinates);
        let (hero, slot) = recorded_slot(*game, aim);
        let rank = grants
            .iter()
            .filter(|(g, k, m)| {
                let grant = GrantAbilityBody::read_exact_or_padded(&m.body).unwrap();
                g == game
                    && k < n
                    && grant.actor == aim.actor
                    && grant.operand == u32::from(aim.selector)
            })
            .count() as u8;
        assert!(rank > 0);
        let (origin, height) = if position.2.is(Opcode::StopActor) {
            let stop = StopActorBody::read_exact_or_padded(&position.2.body).unwrap();
            assert_eq!(stop.actor, aim.actor);
            stops += 1;
            (
                Position {
                    x: stop.values[0],
                    y: stop.values[2],
                },
                Some(stop.values[1]),
            )
        } else {
            assert!(position.2.is(Opcode::MoveToCorrection));
            let p = PositionBody::read_body(&position.2.body).unwrap();
            assert_eq!(p.actor, aim.actor);
            (Position { x: p.x, y: p.y }, None)
        };
        aral(hero, |r, rx| {
            let mut ranks = [0; 3];
            ranks[slot as usize] = rank;
            r.world.entities.set_ability_ranks(0, ranks);
            r.world.entities.set_position(0, origin);
            let mesh = crate::replication::messages::movement_point(&r.world, origin)[1];
            if let Some(height) = height {
                assert!((mesh - height).abs() < 0.001, "{game} #{n} {mesh} {height}");
            }
            let projected = r
                .world
                .project_cast_point(1, slot, Some(mesh), req.coordinates)
                .unwrap();
            assert!(
                projected
                    .iter()
                    .zip(aim.coordinates)
                    .all(|(a, b)| (*a - b).abs() < 0.001),
                "{game} #{n} {hero:?} {slot:?} rank {rank}: {projected:?} vs {:?}",
                aim.coordinates
            );
            let target = CastTarget::Point(Position {
                x: projected[0],
                y: projected[2],
            });
            let preview = r
                .world
                .preview_cast(1, slot, target)
                .unwrap_or_else(|e| panic!("{game} #{n} {hero:?} {slot:?}: {e}"));
            assert_eq!((preview.rank, preview.target), (rank, target));
            assert_eq!(
                r.receive(0, 0, request.clone()).unwrap(),
                std::slice::from_ref(request),
                "{game} #{n}"
            );
            let state = &r.seats[0].native_abilities;
            let expected = Message::ability_point_used(1500, projected, aim.selector);
            match (&state.catalog_cast, &state.cast) {
                (Some(p), None) => {
                    assert_eq!((p.source, p.slot, p.target), (1, slot, target));
                    assert_eq!(p.reply, expected, "{game} #{n}");
                }
                (None, Some(p)) => {
                    assert_eq!((hero, slot), (EntityTemplate::Idris, AbilitySlot::B));
                    assert_eq!((p.slot, p.target), (slot, target));
                    assert_eq!(p.reply, expected, "{game} #{n}");
                    assert_eq!(state.chakram_height, projected[1]);
                }
                _ => panic!("{game} #{n} {hero:?} {slot:?} requires a single owner"),
            }
            let sent = advance(r, rx, TICK_HZ);
            let mut plays = sent
                .iter()
                .enumerate()
                .filter(|(_, m)| m.is(Opcode::PlayPointAbility))
                .map(|(at, m)| {
                    (
                        at,
                        PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap(),
                    )
                })
                .filter(|(_, p)| p.actor == 1500 && p.selector == aim.selector);
            let (at, played) = plays
                .next()
                .unwrap_or_else(|| panic!("{game} #{n} {hero:?} {slot:?} missing play"));
            assert!(
                plays.next().is_none(),
                "{game} #{n} {hero:?} {slot:?} duplicate play"
            );
            assert_eq!(
                played.coordinates, projected,
                "{game} #{n} {hero:?} {slot:?}"
            );
            if matches!(hero, EntityTemplate::Lance | EntityTemplate::Idris) {
                check_stamina_play(&sent, hero, slot, at, play.1, projected);
            }
            let state = &r.seats[0].native_abilities;
            assert!(
                state.cast.is_none() && state.catalog_cast.is_none(),
                "{game} #{n}"
            );
        });
    }
    assert_eq!(stops, 68);
}

#[tokio::test]
async fn stationary_point_casts_anchor_sight_at_the_retail_origin() {
    use EntityTemplate::{Blackfeather, Idris, Lance, Saw};
    use halcyon_protocol::BuffDefinition;
    // 0416 aim (XYZ) and 042E origin (XZ), with no preceding stop.
    for (hero, level, selector, rank, aim, origin, cost) in [
        // ff8a37e1 #27551..54 and 36d93919 #20951..54
        (
            Idris,
            7,
            0,
            2,
            [0xbf750a0a, 0x3c690174, 0x40634ad5],
            [0xc08b761a, 0x40cff06c],
            70.,
        ),
        (
            Saw,
            6,
            2,
            2,
            [0x428c9df5, 0xb4cedac0, 0x40919031],
            [0x429ac829, 0x40208fc0],
            50.,
        ),
        // ff8a37e1 #9517..20 and #14866..69
        (
            Lance,
            4,
            1,
            3,
            [0xc1882c8a, 0x3b967388, 0x4024eb1a],
            [0xc1761a55, 0xbf6b40f2],
            30.,
        ),
        (
            Lance,
            5,
            0,
            2,
            [0xc16c7888, 0x3ca5b243, 0x40a522e1],
            [0xc134c68d, 0x4013c21f],
            30.,
        ),
        // b98d3255 #9455..58 and #11138..41
        (
            Lance,
            5,
            1,
            2,
            [0xc0f0a08c, 0x3c4177fa, 0x413e2867],
            [0xc0bc1d7f, 0x40f63bf6],
            30.,
        ),
        (
            Lance,
            5,
            0,
            3,
            [0xc17a5dba, 0x3cb4e8fe, 0x40a5e117],
            [0xc1337513, 0x408ce8a0],
            30.,
        ),
        // 2f7085e8 #9218..21 and #39298..39301
        (
            Blackfeather,
            4,
            1,
            3,
            [0xc19364e8, 0xb503fe50, 0x3f97ff09],
            [0xc15e056f, 0x40509001],
            60.,
        ),
        (
            Blackfeather,
            8,
            1,
            5,
            [0xc289d794, 0x30e38800, 0x41a3f2ee],
            [0xc2860a49, 0x4190214c],
            40.,
        ),
    ] {
        aral(hero, |room, rx| {
            let [x, y] = origin.map(f32::from_bits);
            room.world.entities.set_position(0, Position { x, y });
            room.world.entities.set_level(0, level);
            let mut ranks = [1; 3];
            let (slot, resource) = if hero == Saw {
                (AbilitySlot::B as usize, ActorResource::Energy)
            } else {
                (usize::from(selector), ActorResource::SecondaryResource)
            };
            ranks[slot] = rank;
            room.world.entities.set_ability_ranks(0, ranks);
            room.world
                .entities
                .set_position(1, Position { x: x + 2., y });
            let mut enemy = watch_from(room, 1);
            advance(room, rx, 1);
            while enemy.try_recv().is_ok() {}
            let request = RequestPointAbilityBody {
                coordinates: aim.map(f32::from_bits),
                selector,
            };
            room.receive(0, 0, request.encode_padded()).unwrap();
            let mut own = Vec::new();
            for _ in 0..TICK_HZ {
                let rows = advance(room, rx, 1);
                if hero == Idris
                    && let Some(dash) = rows
                        .iter()
                        .find(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                {
                    let reconnect = room.ability_wire.reconnect_frames(
                        &room.world,
                        &room.scene_views[1],
                        room.world.entities[1].team,
                    );
                    assert!(
                        reconnect.windows(2).any(
                            |pair| pair[0] == Message::position(1500, x, y) && pair[1] == *dash
                        )
                    );
                }
                own.extend(rows);
            }
            if hero == Idris {
                let reconnect = room.ability_wire.reconnect_frames(
                    &room.world,
                    &room.scene_views[1],
                    room.world.entities[1].team,
                );
                assert!(
                    !reconnect
                        .iter()
                        .any(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                );
            }
            let mut other = Vec::new();
            while let Ok(batch) = enemy.try_recv() {
                other.extend(batch.into_records());
            }
            for frames in [own, other] {
                let start = frames
                    .iter()
                    .position(|m| {
                        ResourceChange::read(m).is_some_and(|r| {
                            r.actor == 1500 && r.resource() == resource && r.value < 0.
                        })
                    })
                    .unwrap();
                let [debit, play, position, reveal] = &frames[start..start + 4] else {
                    unreachable!()
                };
                assert_eq!(ResourceChange::read(debit).unwrap().value, -cost);
                assert!(play.is(Opcode::PlayPointAbility));
                let p = PlayPointAbilityBody::read_exact_or_padded(&play.body).unwrap();
                assert_eq!((p.actor, p.selector), (1500, selector));
                assert_eq!(p.coordinates.map(f32::to_bits), aim, "{hero:?} {rank}");
                assert!(position.is(Opcode::MoveToCorrection), "{hero:?} {rank}");
                let p = PositionBody::read_body(&position.body).unwrap();
                assert_eq!((p.actor, [p.x.to_bits(), p.y.to_bits()]), (1500, origin));
                assert!(reveal.is(Opcode::ApplyBuffCompact));
                let Fields::BuffApplication(app) = reveal.fields().unwrap() else {
                    unreachable!()
                };
                let b = app.prefix;
                assert_eq!(
                    (b.target, b.source, b.duration_bits, b.definition),
                    (1500, 1500, 0x4066, BuffDefinition::Revealed.as_raw())
                );
                if hero == Idris {
                    let dash = frames
                        .iter()
                        .position(|m| m.forced_move().is_some_and(|d| d.actor == 1500))
                        .unwrap();
                    let child = &frames[dash - 3];
                    assert!(child.is(Opcode::PlayPointAbility));
                    let p = PlayPointAbilityBody::read_exact_or_padded(&child.body).unwrap();
                    assert_eq!(
                        (p.actor, p.selector, p.coordinates.map(f32::to_bits)),
                        (1500, 1, aim)
                    );
                    assert_eq!(&frames[dash - 2], position);
                    assert!(
                        matches!(frames[dash - 1].fields(), Ok(Fields::BuffApplication(child))
                        if child.prefix.definition == b.definition && child.prefix.target == b.target && child.prefix.instance != b.instance)
                    );
                }
            }
        });
    }
}

struct AnchoredCast {
    hero: EntityTemplate,
    level: u8,
    rank: u8,
    origin: [u32; 2],
    aim: [u32; 3],
    cost: f32,
}

impl AnchoredCast {
    fn replay(self, request: [u32; 3]) {
        use EntityTemplate::{Blackfeather, Lance, Varya};
        use halcyon_protocol::{BuffDefinition as Def, TalentSelection};
        aral(self.hero, |room, rx| {
            // 0481: 8033dd36 #2059, ff8a37e1 #3315/#3324, 8454884c #2571.
            let (selection, level, selector) = if self.hero == Blackfeather {
                (TalentSelection::Slot2, 1, 2)
            } else {
                (TalentSelection::Slot0, 20, 0)
            };
            room.unlock_all_talents = true;
            room.talent_levels = vec![Default::default(); 6];
            room.talent_levels[0]
                .insert(self.hero.as_raw(), std::num::NonZeroU8::new(level).unwrap());
            assert!(!room.receive(0, 0, selection.request()).unwrap().is_empty());
            let [x, y] = self.origin.map(f32::from_bits);
            let mut ranks = [1; 3];
            ranks[usize::from(selector)] = self.rank;
            room.world.entities.set_level(0, self.level);
            room.world.entities.set_ability_ranks(0, ranks);
            room.world.entities.set_position(0, Position { x, y });
            // ff8a37e1 #87468..74 exposes the caster before payment.
            // The usual +2 offset is across the brush boundary here.
            let witness = if self.hero == Varya && self.level == 11 {
                Position { x: x - 0.5, y }
            } else {
                Position { x: x + 2., y }
            };
            room.world.entities.set_position(1, witness);
            let mut enemy = watch_from(room, 1);
            advance(room, rx, 1);
            while enemy.try_recv().is_ok() {}
            assert!(room.visible[1].contains(&1), "caster hidden at {witness:?}");
            let input = RequestPointAbilityBody {
                coordinates: request.map(f32::from_bits),
                selector,
            }
            .encode_padded();
            assert_eq!(room.receive(0, 0, input.clone()).unwrap(), [input]);
            let own = advance(room, rx, TICK_HZ);
            let mut other = Vec::new();
            while let Ok(batch) = enemy.try_recv() {
                other.extend(batch.into_records());
            }
            for frames in [own, other] {
                let resource = if matches!(self.hero, Lance | Blackfeather) {
                    ActorResource::SecondaryResource
                } else {
                    ActorResource::Energy
                };
                let start = frames
                    .iter()
                    .position(|m| {
                        ResourceChange::read(m).is_some_and(|r| {
                            r.actor == 1500 && r.resource() == resource && r.value < 0.
                        })
                    })
                    .expect("paid cast");
                let debit = ResourceChange::read(&frames[start]).unwrap();
                assert_eq!(
                    (debit.value, debit.set_mode, debit.flags),
                    (-self.cost, 0, [1, 0])
                );
                let mut rows = frames[start + 1..].iter();
                let mut handles = Vec::new();
                for sel in std::iter::once(selector).chain((self.hero == Varya).then_some(1)) {
                    let play = rows.next().unwrap();
                    assert!(play.is(Opcode::PlayPointAbility));
                    let p = PlayPointAbilityBody::read_exact_or_padded(&play.body).unwrap();
                    assert_eq!((p.actor, p.selector), (1500, sel));
                    assert_eq!(
                        p.coordinates.map(f32::to_bits),
                        self.aim,
                        "{:?} L{}",
                        self.hero,
                        self.level
                    );
                    assert_eq!(*rows.next().unwrap(), Message::position(1500, x, y));
                    let reveal = grant(rows.next().unwrap()).unwrap().prefix;
                    assert_eq!(
                        (
                            reveal.target,
                            reveal.source,
                            reveal.definition,
                            reveal.duration_bits
                        ),
                        (1500, 1500, Def::Revealed.as_raw(), 0x4066)
                    );
                    handles.push(reveal.instance);
                }
                if self.hero == Varya {
                    assert_ne!(handles[0], handles[1]);
                    let watch = grant(rows.next().unwrap()).unwrap().prefix;
                    assert_eq!(
                        (
                            watch.target,
                            watch.source,
                            watch.definition,
                            watch.duration_bits
                        ),
                        (1500, 1500, Def::VaryaSpearWatchForStun.as_raw(), 0x3c66)
                    );
                }
            }
        });
    }

    fn replay_aim(self) {
        let aim = self.aim;
        self.replay(aim);
    }
}

#[tokio::test]
async fn anchored_celeste_edge_request_8033dd36_23737() {
    AnchoredCast {
        hero: EntityTemplate::Celeste,
        level: 6,
        rank: 3,
        origin: [0x420a50bc, 0x40ecd455],
        aim: [0x42263ed5, 0x3c2df482, 0x40fca1c4],
        cost: 40.,
    }
    .replay_aim();
}

#[tokio::test]
async fn anchored_lance_projection_ff8a37e1_97910() {
    AnchoredCast {
        hero: EntityTemplate::Lance,
        level: 12,
        rank: 5,
        origin: [0xc28ccf26, 0x4180c474],
        aim: [0xc283ead6, 0x3c963f72, 0x41766920],
        cost: 30.,
    }
    .replay([0xc276b812, 0, 0x416bb454]);
}

#[tokio::test]
async fn anchored_varya_spear_ff8a37e1_87495() {
    AnchoredCast {
        hero: EntityTemplate::Varya,
        level: 11,
        rank: 5,
        origin: [0x41ac278f, 0xc0535ad1],
        aim: [0x41547043, 0, 0x3d0ba100],
        cost: 375.,
    }
    .replay_aim();
}

#[tokio::test]
async fn anchored_varya_long_spear_ff8a37e1_98981() {
    AnchoredCast {
        hero: EntityTemplate::Varya,
        level: 12,
        rank: 5,
        origin: [0xc29e8f51, 0x41bd0d19],
        aim: [0xc28045b5, 0, 0x414f1d84],
        cost: 375.,
    }
    .replay_aim();
}

#[tokio::test]
async fn anchored_blackfeather_elusiveness_8454884c_17558() {
    AnchoredCast {
        hero: EntityTemplate::Blackfeather,
        level: 6,
        rank: 1,
        origin: [0xc0e145a2, 0x409611ac],
        aim: [0xc07b7395, 0xb500d77c, 0x4083e3a5],
        cost: 2.25,
    }
    .replay_aim();
}
