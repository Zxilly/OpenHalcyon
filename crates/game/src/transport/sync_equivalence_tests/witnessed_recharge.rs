//! ff8a37e1 #24836..40 and c65272bb #14431..34. A rank is public,
//! but the duration operand addresses a particular connection's 684.
use super::*;
use crate::transport::micro_trace_tests::Observer as Peer;
use halcyon_sim::ProgressionEvent;

fn down(d: &mut Duel) {
    let events = d
        .seat
        .room
        .lock()
        .unwrap()
        .world
        .apply_true_damage(1, 100000.);
    publish(&mut d.seat, events);
}

#[derive(Clone, Copy)]
enum Witness {
    Visible,
    Fog,
    AfterDeath,
    Replaced,
}

async fn recharge(path: Route, case: Witness) {
    let mut d = Duel::new(CasualAral, "Alpha", 3.);
    d.seat.room.lock().unwrap().world.entities.set_level(0, 12);
    let mut peers: Vec<_> = (1..6).map(|i| Peer::join_wire(&d.seat, i)).collect();
    down(&mut d);
    walk(&mut d, 69);
    let marker = BuffPrefix {
        target: OWNER,
        source: OWNER,
        duration_bits: 0x5550,
        instance: 2085,
        definition: 684,
    };
    let grants = |b: &[Message]| {
        b.iter()
            .filter_map(application)
            .filter(|g| g.definition == 684)
            .collect::<Vec<_>>()
    };
    assert_eq!(grants(batch(&d.seat, 771)), [marker]);
    for p in &mut peers {
        assert_eq!(grants(&p.drain()), [marker]);
    }
    // Seat 3 no longer has this grant. Seat 4 saw the same definition
    // on a different instance, which cannot authorize updates to 2085.
    {
        let mut r = d.seat.room.lock().unwrap();
        for i in [3, 4] {
            let m = BuffMutation {
                target: OWNER,
                instance: 2085,
                change: BuffChange::Timeout,
                padding: &[],
            }
            .to_message()
            .unwrap();
            r.scene_views[i].mirror.observe_sent(&m, 771);
        }
        let other = BuffApplication {
            prefix: BuffPrefix {
                instance: 2086,
                ..marker
            },
            extras: None,
            suffix: &[],
        }
        .to_message()
        .unwrap();
        r.scene_views[4].mirror.observe_sent(&other, 771);
    }
    walk(&mut d, 3);
    let died = matches!(case, Witness::AfterDeath | Witness::Replaced);
    if !died {
        d.seat.step(&[]);
    } else {
        down(&mut d);
        assert!(
            batch(&d.seat, 775).iter().any(|m| m.is(Opcode::ActorDeath)
                && DeathBody::read_body(&m.body).unwrap().victim == OWNER)
        );
    }
    for p in &mut peers {
        p.drain();
    }
    let tick = d.tick();
    let remaining = 84.8;
    {
        let mut r = d.seat.room.lock().unwrap();
        if matches!(case, Witness::Replaced) {
            r.seats[2].peers[0].as_mut().unwrap().generation += 1;
        }
        r.visible[0].insert(1);
        if matches!(case, Witness::Fog) {
            r.visible[1].remove(&1);
        } else {
            r.visible[1].insert(1);
        }
        r.world.entities.set_ability_ranks(0, [1, 1, 2]);
        crate::abilities::publish_before_impacts(
            &mut r,
            &[ProgressionEvent::Learned { source: 1, slot: C }.into()],
        );
    }
    d.seat.drain(tick);
    let expected = [
        Message::ability_learned(OWNER, 2),
        ModifyCooldownBody {
            owner: OWNER,
            key: 0xb3dc27c4,
            value: remaining,
            mode: 1,
        }
        .encode_padded(),
        BuffMutation {
            target: OWNER,
            instance: 2085,
            change: BuffChange::Duration(remaining),
            padding: &[],
        }
        .to_message()
        .unwrap(),
    ];
    assert_eq!(d.seat.history.last().unwrap().1, expected);
    for (index, p) in peers.iter_mut().enumerate() {
        let seat = index + 1;
        let n = match (case, seat) {
            (Witness::Fog, 1 | 3 | 5) => 1,
            (_, 3 | 4) | (Witness::Replaced, 2) => 2,
            _ => 3,
        };
        assert_eq!(p.drain(), expected[..n], "seat {seat}");
    }
    let (opening, m) = view(&mut d, path).await;
    let (duration_bits, expires) = if path == Live {
        (0x5550, 2471)
    } else {
        (0x554c, 2470)
    };
    assert_eq!(
        grants(&opening),
        [BuffPrefix {
            duration_bits,
            ..marker
        }]
    );
    let g = active(&m, OWNER, Def::RebootCooldown).unwrap();
    assert_eq!(
        (g.wire_instance, g.stacks, g.expires),
        (2085, 1, Some(expires))
    );
    assert!(active(&m, OWNER, Def::Rebooting).is_none());
}
async fn visible_recharge(path: Route) {
    recharge(path, Witness::Visible).await;
}
async fn hidden_recharge(path: Route) {
    recharge(path, Witness::Fog).await;
}
async fn retained_after_death(path: Route) {
    recharge(path, Witness::AfterDeath).await;
}
async fn changed_connection_after_death(path: Route) {
    recharge(path, Witness::Replaced).await;
}

async fn clipped_smite(path: Route) {
    for bits in [0x3ecb0000, 0x3e800000, 0x3f7ffc00] {
        let mut d = rank_delivery::rank_two(SoloBots, "Hero009");
        let amount = f32::from_bits(bits);
        {
            let mut r = d.seat.room.lock().unwrap();
            let e = &mut r.world.entities;
            assert_eq!(e.hp(0), 769.);
            e.set_hp(0, 769. - amount);
        }
        d.seat.disconnect();
        d.seat.connect();
        assert_eq!(
            d.seat.model.actors[&OWNER].hp.to_bits(),
            (769. - amount).to_bits()
        );
        d.order(Command::Cast {
            slot: B,
            target: CastTarget::Entity(d.victim),
        });
        let b = batch(&d.seat, 702);
        assert_eq!(b.len(), 57);
        assert_eq!(grant_at(b, Def::Revealed, OWNER, 100034, 0x4066), 50);
        assert_eq!(
            b[51],
            ResourceChange {
                actor: OWNER,
                index: ActorResource::Energy.raw(),
                value: -50.,
                set_mode: 0,
                flags: [1, 0]
            }
            .message()
        );
        assert_eq!(
            application(&b[54]),
            Some(BuffPrefix {
                target: RISE_ENEMY,
                source: u32::MAX,
                instance: 0x510000,
                definition: 187,
                duration_bits: 0x4500
            })
        );
        play(&b[52], OWNER, RISE_ENEMY, 1);
        cooldown(&b[53], 0xef35c049, 10.);
        assert_eq!(
            impacts(&d.seat, OWNER, RISE_ENEMY),
            [(702, -100., 10, 1, 0)]
        );
        assert_eq!(hit(&b[55]).unwrap().operand.to_bits(), 0xc2c80000);
        let heal = ResourceChange {
            actor: OWNER,
            index: ActorResource::Hp.raw(),
            value: amount,
            set_mode: 0,
            flags: [1, 0],
        }
        .message();
        assert_eq!(b[56], heal);
        assert!(impacts(&d.seat, OWNER, OWNER).is_empty());
        let (opening, m) = view(&mut d, path).await;
        assert_eq!(
            opening.iter().filter(|x| **x == heal).count(),
            usize::from(path == Live)
        );
        assert_eq!(m.actors[&OWNER].hp.to_bits(), 0x44404000);
        assert_eq!(m.actors[&RISE_ENEMY].hp.to_bits(), 0x441d0000);
    }
}
delivery_routes!(
    visible_recharge,
    hidden_recharge,
    retained_after_death,
    changed_connection_after_death,
    clipped_smite
);
