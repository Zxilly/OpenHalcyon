//! Cast admission and contact checkpoints for the native rank tables.
use super::*;
use rank_delivery::rank_two;

pub(super) fn self_order(d: &mut Duel, slot: AbilitySlot) {
    d.order(Command::Cast {
        slot,
        target: CastTarget::SelfCast,
    });
}

pub(super) fn place(d: &Duel, index: usize, x: f32) {
    d.seat
        .room
        .lock()
        .unwrap()
        .world
        .entities
        .set_position(index, Position { x, y: 0. });
}

pub(super) fn debit(m: &Message, actor: u32, pool: ActorResource, amount: f32) {
    assert_eq!(
        *m,
        ResourceChange {
            actor,
            index: pool.raw(),
            value: -amount,
            set_mode: 0,
            flags: [1, 0]
        }
        .message()
    );
}

pub(super) const ARAL_GROUND: u32 = 0x3d192e1f;

#[tokio::test]
async fn minimum_rage() {
    let mut d = rank_two(CasualAral, "Hero016");
    self_order(&mut d, C);
    assert!(
        !batch(&d.seat, 702)
            .iter()
            .any(|m| m.is(Opcode::PlayTargetAbility))
    );
    d.order(Command::Attack(d.victim));
    walk(&mut d, 106);
    assert_eq!(d.tick(), 809);
    assert_eq!(d.seat.room.lock().unwrap().world.kit_resource(1), 56.);
    d.order(Command::Stop);
    self_order(&mut d, C);
    walk(&mut d, 3);
    let b = batch(&d.seat, 812);
    play(&b[0], OWNER, u32::MAX, 2);
    assert_eq!(grant_at(b, Def::RonaWhirlwind, OWNER, 30001, 0xbc00), 2);
    cooldown(&b[3], 0x1a1a5c73, 1.);
    assert_eq!(
        grant_at(b, Def::RonaWhirlwindFortification, OWNER, 30002, 0xbc00),
        4
    );
    let payments: Vec<_> = b
        .iter()
        .filter(|m| {
            ResourceChange::read(m).is_some_and(|r| {
                r.actor == OWNER && r.resource() == ActorResource::SecondaryResource
            })
        })
        .collect();
    assert_eq!(payments.len(), 1);
    debit(payments[0], OWNER, ActorResource::SecondaryResource, 12.5);
    for (path, m) in openings(&mut d).await {
        for (def, id, wire) in [
            (Def::RonaWhirlwind, 30001, 7053),
            (Def::RonaWhirlwindFortification, 30002, 7054),
        ] {
            let g = active(&m, OWNER, def).unwrap();
            assert_eq!((g.prefix.instance, g.wire_instance), path.ids(id, wire));
            assert_eq!(
                (g.prefix.source, g.prefix.duration_bits, g.expires),
                (OWNER, 0xbc00, None)
            );
        }
    }
}
