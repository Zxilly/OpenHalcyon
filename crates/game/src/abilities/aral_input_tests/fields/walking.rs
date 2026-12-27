//! Enemy perspective, no items. Server frame indices in 36d93919 (06)
//! and 8454884c (04), JSONL row numbers in 8033dd36 (01).
use super::*;
use halcyon_protocol::StopActorBody;

fn walking_release(hero: EntityTemplate, row: usize, level: u8, rank: u8) {
    let packets: Vec<_> = fixtures::indexed(include_str!("walking.tsv"))
        .filter(|(_, n, _)| (row..row + 5).contains(n))
        .map(|(_, _, packet)| packet)
        .collect();
    let [cost, stop, play, correction, reveal] = &packets[..] else {
        panic!()
    };
    let pos = PositionBody::read_body(&correction.body).unwrap();
    let origin = Position { x: pos.x, y: pos.y };
    let aim = PlayPointAbilityBody::read_exact_or_padded(&play.body).unwrap();
    let mut ranks = [0; 3];
    ranks[usize::from(aim.selector)] = rank;
    aral(hero, |r, rx| {
        let mut enemy = watch_from(r, 5);
        r.world.entities.set_level(0, level);
        r.world.entities.set_ability_ranks(0, ranks);
        r.world.entities.set_position(0, origin);
        r.world.entities.set_position(
            1,
            Position {
                x: origin.x + 2.,
                ..origin
            },
        );
        r.world
            .command(
                1,
                Command::MoveTo(Position {
                    x: origin.x + 10.,
                    ..origin
                }),
            )
            .unwrap();
        advance(r, rx, 2);
        assert_ne!(r.world.entities.position(0), origin);
        while enemy.try_recv().is_ok() {}
        r.world.entities.set_position(0, origin);
        r.receive(
            0,
            0,
            RequestPointAbilityBody {
                coordinates: aim.coordinates,
                selector: aim.selector,
            }
            .encode_padded(),
        )
        .unwrap();
        advance(r, rx, 20);
        let sent: Vec<_> = std::iter::from_fn(|| enemy.try_recv().ok())
            .flat_map(Delivery::into_records)
            .collect();
        let stops: Vec<_> = sent
            .iter()
            .filter(|m| m.is(Opcode::StopActor))
            .map(|m| StopActorBody::read_exact_or_padded(&m.body).unwrap())
            .filter(|s| s.actor == 1500)
            .collect();
        let mut expected_stop = StopActorBody::read_exact_or_padded(&stop.body).unwrap();
        expected_stop.actor = 1500;
        let mut debit = ResourceChange::read(cost).unwrap();
        debit.actor = 1500;
        let at = sent
            .iter()
            .position(|m| ResourceChange::read(m) == Some(debit))
            .expect("cast payment");
        assert_eq!(stops, [expected_stop], "#{row}");
        let chain = &sent[at..at + 5];
        assert!(chain[1].is(Opcode::StopActor), "#{row} {chain:?}");
        assert_eq!(
            StopActorBody::read_exact_or_padded(&chain[1].body).unwrap(),
            expected_stop
        );
        assert_eq!(
            chain[2],
            Message::ability_point_used(1500, aim.coordinates, aim.selector)
        );
        assert_eq!(chain[3], Message::position(1500, pos.x, pos.y));
        assert!(chain[4].is(Opcode::ApplyBuffCompact));
        let sight = grant(&chain[4]).unwrap().prefix;
        let observed = grant(reveal).unwrap().prefix;
        assert_eq!(
            (
                sight.source,
                sight.target,
                sight.definition,
                sight.duration_bits
            ),
            (1500, 1500, observed.definition, observed.duration_bits)
        );
    });
}

#[tokio::test]
async fn enemy_walking_baptiste_a() {
    walking_release(EntityTemplate::Baptiste, 5389, 4, 2);
    walking_release(EntityTemplate::Baptiste, 14475, 6, 3);
}

#[tokio::test]
async fn enemy_walking_magnus_a() {
    walking_release(EntityTemplate::Magnus, 6350, 4, 2);
    walking_release(EntityTemplate::Magnus, 9529, 5, 3);
}

#[tokio::test]
async fn enemy_walking_magnus_b() {
    walking_release(EntityTemplate::Magnus, 4569, 4, 2);
    walking_release(EntityTemplate::Magnus, 10095, 5, 2);
}

#[tokio::test]
async fn enemy_walking_karas_b() {
    for (row, level, rank) in [
        (22313, 6, 3),
        (25240, 7, 3),
        (40737, 8, 5),
        (49519, 10, 5),
        (59955, 11, 5),
        (76777, 12, 5),
    ] {
        walking_release(EntityTemplate::Karas, row, level, rank);
    }
}

#[tokio::test]
async fn enemy_walking_celeste_a() {
    walking_release(EntityTemplate::Celeste, 5038, 4, 3);
}

#[tokio::test]
async fn walking_reveal_does_not_expose_the_caster_to_distant_enemies() {
    let frames: Vec<_> = fixtures::indexed(include_str!("walking.tsv"))
        .filter(|(_, n, _)| (5038..=5042).contains(n))
        .map(|(_, _, packet)| packet)
        .collect();
    aral(EntityTemplate::Celeste, |r, _| {
        for i in [1, 3, 5] {
            r.world.entities.set_position(i, Position { x: 80., y: 4. });
        }
        let projected = crate::abilities::fog_energy_cast_messages(r, 1, &frames);
        assert_eq!(projected, [frames[0].clone(), frames[2].clone()]);
    });
}
