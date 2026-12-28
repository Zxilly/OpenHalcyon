//! ARAL Tether Mine. Only the caster pays the charge's movement penalty.
//! The recording seats still witness the debit and both compact controllers.
use super::*;

const CHARGE_SPEED: (u8, u8) = (18, 2);

fn speed_changes(messages: &[Message], actor: u32) -> Vec<f32> {
    messages
        .iter()
        .filter_map(AttributeChange::read)
        .filter(|a| a.actor == actor && (a.index, a.layer) == CHARGE_SPEED)
        .map(|a| {
            assert_eq!((a.set_mode, a.source), (0, u32::MAX));
            a.value
        })
        .collect()
}

async fn charge(path: Route, caster: usize, rank: u8, cost: f32, windup: u16) {
    let mut roster = ["Lance", "Gwen", "Ardan", "Caine", "Lyra", "Ringo"];
    roster[caster] = "Ylva";
    let (rooms, room) = aral_room_with_heroes(FIRST_SEED, roster);
    {
        let mut r = room.lock().unwrap();
        r.world.tick = 700;
        let e = &mut r.world.entities;
        for i in 0..6 {
            e[i].bot = false;
            e.set_position(i, Position { x: i as f32, y: 4. });
        }
        e.set_ability_ranks(caster, [rank, 0, 0]);
    }
    let mut seat = Client::from_room(CasualAral, rooms, room);
    seat.step(&[]);
    let source = caster as u32 + 1;
    let actor = u32::from(wire_id(source));
    let mut d = Duel {
        seat,
        source,
        victim: 2,
        enemy: 1,
    };
    let start = d.seat.history.len();
    rank_transitions::self_order(&mut d, A);
    walk(&mut d, 3);
    let messages: Vec<_> = d.seat.history[start..]
        .iter()
        .flat_map(|(_, b)| b.iter().cloned())
        .collect();
    let changes = speed_changes(&messages, actor);
    assert_eq!(changes, if caster == 0 { vec![-0.3] } else { vec![] });
    let grants: Vec<_> = messages
        .iter()
        .filter_map(application)
        .filter(|g| g.target == actor && matches!(g.definition, 1047 | 1048))
        .map(|g| (g.source, g.definition, g.duration_bits))
        .collect();
    assert_eq!(grants, [(actor, 1047, 0x4600), (actor, 1048, windup)]);
    let debits: Vec<_> = messages
        .iter()
        .filter_map(ResourceChange::read)
        .filter(|p| p.actor == actor && p.resource() == ActorResource::Energy)
        .map(|p| (p.value, p.set_mode, p.flags))
        .collect();
    assert_eq!(debits, [(-cost, 0, [1, 0])]);
    let released = d.tick();
    let duration = if rank == 5 { 24 } else { 32 };
    let original = active(&d.seat.model, actor, Def::YlvaACharging).unwrap();
    assert_eq!(original.expires, Some(released + duration));
    let (_, model) = view(&mut d, path).await;
    let speed = if caster == 0 || path == Observer {
        -0.3
    } else {
        0.
    };
    assert_eq!(model.actors[&actor].move_speed[2], speed);
    // A fresh opening currently rounds 1.2 up to the nearest half.
    // Characterize that extra client tick separately from the retail
    // receipt above and the actual charged transition below.
    let (snapshot_bits, local_ticks) = match (rank, path) {
        (5, Reconnect | Observer) => (0x3ccd, 25),
        _ => (windup, duration),
    };
    for (def, bits, ticks) in [
        (Def::YlvaAChargeControl, 0x4600, 120),
        (Def::YlvaACharging, snapshot_bits, local_ticks),
    ] {
        let b = active(&model, actor, def).unwrap();
        assert_eq!(
            (b.prefix.source, b.prefix.duration_bits, b.expires),
            (actor, bits, Some(d.tick() + ticks))
        );
    }
    let next = d.seat.history.len();
    walk(&mut d, duration as usize);
    let ready: Vec<_> = d.seat.history[next..]
        .iter()
        .flat_map(|(tick, b)| {
            b.iter()
                .filter_map(application)
                .filter(move |g| g.target == actor && g.definition == Def::YlvaACharged.as_raw())
                .map(move |g| (*tick, g.source))
        })
        .collect();
    assert_eq!(ready, [(released + duration, actor)]);
}

macro_rules! charges {
    ($($case:ident,$caster:literal,$rank:literal,$cost:literal,$windup:literal;)+) => {
        $(async fn $case(path:Route) { charge(path,$caster,$rank,$cost,$windup).await; })+
        delivery_routes!($($case),+);
    }
}

charges! {
    owner_rank_one, 0, 1, 25., 0x3e66;
    enemy_rank_one, 1, 1, 25., 0x3e66;
    ally_rank_one, 2, 1, 25., 0x3e66;
    owner_rank_three, 0, 3, 35., 0x3e66;
    enemy_rank_three, 1, 3, 35., 0x3e66;
    ally_rank_three, 2, 3, 35., 0x3e66;
    owner_overdrive, 0, 5, 45., 0x3ccc;
    enemy_overdrive, 1, 5, 45., 0x3ccc;
    ally_overdrive, 2, 5, 45., 0x3ccc;
}

// Ringo's source leaves sight before the handshake. The opening has to
// compose the omitted slow with the layer already projected in 03f3.
fn hidden_slow(caster: usize, rank: u8) {
    let mut roster = ["Lance", "Gwen", "Ardan", "Ringo", "Lyra", "Caine"];
    roster[caster] = "Ylva";
    let (rooms, room) = aral_room_with_heroes(FIRST_SEED, roster);
    let source = caster as u32 + 1;
    let actor = u32::from(wire_id(source));
    let pace = {
        let mut r = room.lock().unwrap();
        let w = &mut r.world;
        w.tick = 700;
        for i in 0..6 {
            w.entities[i].bot = false;
            w.entities.set_position(
                i,
                Position {
                    x: if i % 2 == 0 { 0. } else { 3. },
                    y: 4.,
                },
            );
        }
        w.entities.set_ability_ranks(3, [1, 0, 0]);
        w.entities.set_ability_ranks(caster, [rank, 0, 0]);
        w.command(
            4,
            Command::Cast {
                slot: A,
                target: CastTarget::Entity(source),
            },
        )
        .unwrap();
        for _ in 0..40 {
            w.step();
            if w.actor_has_pace(caster) {
                break;
            }
        }
        assert!(w.actor_has_pace(caster));
        w.command(
            source,
            Command::Cast {
                slot: A,
                target: CastTarget::SelfCast,
            },
        )
        .unwrap();
        for _ in 0..4 {
            w.step();
        }
        w.entities.set_position(3, Position { x: 100., y: 4. });
        w.clear_attack_reveal(4);
        assert!(!w.visible_index(w.entities[0].team, 3));
        assert_eq!(w.actor_move_speed_snapshot(caster).pct_amp, -0.3);
        w.actor_unrepresented_pace(caster, |_, _| false)
    };
    assert!(pace < 1.);
    let mut seat = Client::from_room(CasualAral, rooms, room);
    let start = seat.history.len();
    seat.disconnect();
    seat.connect();
    let opening = &seat.history[start].1;
    let spawn = opening
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
        .find(|h| h.actor == actor)
        .unwrap();
    let base = if caster == 0 { -0.3 } else { 0. };
    assert_eq!(spawn.move_speed_pct, base);
    assert!(active(&seat.model, actor, Def::RingoAchillesShotSlow).is_none());
    assert!(active(&seat.model, actor, Def::YlvaACharging).is_some());
    let net = (1. + base) * pace - 1.;
    assert_eq!(speed_changes(opening, actor), [net - base]);
    assert_eq!(seat.model.actors[&actor].move_speed[2], net);
}

#[tokio::test]
async fn reconnect_owner_under_hidden_slow() {
    hidden_slow(0, 1)
}
#[tokio::test]
async fn reconnect_ally_under_hidden_slow() {
    hidden_slow(2, 1)
}
#[tokio::test]
async fn reconnect_overdrive_owner_under_hidden_slow() {
    hidden_slow(0, 5)
}
#[tokio::test]
async fn reconnect_overdrive_ally_under_hidden_slow() {
    hidden_slow(2, 5)
}
