//! Portal exit and movement ordering at a delivery boundary.
use super::*;
fn transit(walk_first: bool) -> Duel {
    let mut d = rank_two(SoloBotsFold, "Ozo");
    let destination = Position::default();
    {
        let mut r = d.seat.room.lock().unwrap();
        r.world
            .command(d.source, Command::MoveTo(Position { x: 8., y: 0. }))
            .unwrap();
        if walk_first {
            r.world.step();
            r.world.entities.set_position(0, destination);
            r.world.command(d.source, Command::Stop).unwrap();
        }
    }
    publish(
        &mut d.seat,
        vec![
            CombatEvent::ForcedMove {
                actor: d.source,
                source: d.source,
                kind: halcyon_sim::ForcedMoveKind::Portal,
                origin: Position { x: -4., y: 0. },
                destination,
                speed: 0.,
                height: 0.,
                duration_seconds: 0.,
                lock: None,
            }
            .into(),
        ],
    );
    d
}

async fn portal(path: Route, earlier: bool) {
    let mut d = transit(earlier);
    let x = if earlier { 0 } else { 0x3e4ccccd };
    let point = [x, FLOOR, 0];
    let b = batch(&d.seat, d.tick());
    let movement: Vec<_> = b
        .iter()
        .filter(|m| {
            matches!(
                m.known_opcode(),
                Some(
                    Opcode::TeleportTo
                        | Opcode::MoveToCorrection
                        | Opcode::MoveTo
                        | Opcode::MoveToServerAuthoritative
                )
            )
        })
        .cloned()
        .collect();
    assert_eq!(
        movement,
        [
            Message::actor_relocation(OWNER, point.map(f32::from_bits), 0),
            Message::position(OWNER as u16, f32::from_bits(x), 0.),
        ]
    );
    let (_, m) = view(&mut d, path).await;
    assert_eq!(m.actors[&OWNER].position.map(f32::to_bits), point);
}
async fn portal_then_walk(path: Route) {
    portal(path, false).await;
}
async fn portal_after_walk(path: Route) {
    portal(path, true).await;
}
delivery_routes!(portal_then_walk, portal_after_walk);
