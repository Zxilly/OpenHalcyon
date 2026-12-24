//! ARAL 01 (ff8a37e1): Shroudstep's 0428 Set follows the attack window, not
//! the dash. The recorded Idris is also actor 1500, so bodies match exactly.
use super::*;
use crate::modes::aral::fixtures::bytes;
use halcyon_protocol::{BuffChange, CooldownMode, ModifyCooldownBody};

const SHROUDSTEP: u32 = 0x5fb5_ebfd;
/// `0x3dd1745e`, the reduction behind #27466.
const RECORDED_REDUCTION: f32 = 0.102_272_734;

type Peers = (
    std::sync::Arc<std::sync::Mutex<Room>>,
    mpsc::Receiver<Delivery>,
    mpsc::Receiver<Delivery>,
    mpsc::Receiver<Delivery>,
);

struct Dash {
    peers: Peers,
    /// 828, then 829 on the Crystal Path.
    window: Vec<u32>,
}

fn dash(rank: u8, crystal: bool, reduction: f32) -> Dash {
    let mut peers = setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
    let shared = peers.0.clone();
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [rank, 1, 1]);
    if crystal {
        room.world.entities[0].item_stats.crystal = 100.;
    }
    room.world.entities[0].item_stats.cooldown = reduction;
    assert_eq!(
        room.world.hero_stat_layers(0).cdr.to_bits(),
        reduction.to_bits()
    );
    room.tick();
    drain_deliveries(&mut peers.1);
    let request = RequestPointAbilityBody {
        coordinates: [12., 0., 0.],
        selector: 0,
    }
    .encode_padded();
    room.receive(0, 1, request).unwrap();
    room.tick();
    let sent = drain_deliveries(&mut peers.1);
    // The dash itself starts no timer.
    assert!(cooldowns(&sent).is_empty());
    let window: Vec<_> = sent
        .iter()
        .filter_map(|m| match m.fields() {
            Ok(Fields::BuffApplication(app))
                if app.prefix.target == 1500 && matches!(app.prefix.definition, 828 | 829) =>
            {
                Some(app.prefix.instance)
            }
            _ => None,
        })
        .collect();
    assert_eq!(window.len(), 1 + usize::from(crystal));
    drain_deliveries(&mut peers.2);
    Dash { peers, window }
}

fn cooldown(m: &Message) -> Option<f32> {
    if !m.is(Opcode::ModifyCooldown) {
        return None;
    }
    let body = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
    (body.owner == 1500 && body.key == SHROUDSTEP && body.mode == CooldownMode::Set as u8)
        .then_some(body.value)
}

fn cooldowns(messages: &[Message]) -> Vec<f32> {
    messages.iter().filter_map(cooldown).collect()
}

fn cancels(m: &Message, instance: u32) -> bool {
    m.buff_mutation()
        .is_some_and(|b| (b.target, b.instance, b.change) == (1500, instance, BuffChange::Cancel))
}

fn assert_body(m: &Message, recorded: &str) {
    let mut sent = m.clone();
    sent.pad_transport_body();
    assert_eq!(sent.body, bytes(recorded));
}

fn step(room: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    room.tick();
    drain_deliveries(rx)
}

fn attack(room: &mut Room) {
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    room.world
        .command(source, halcyon_sim::Command::Attack(target))
        .unwrap();
}

/// A real killing blow from the opposing hero.
fn kill(room: &mut Room, rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    let idris = room.world.entities[0].id;
    let killer = room.world.entities[5].id;
    let position = room.world.entities.position(0);
    room.world.entities.set_position(5, position);
    room.world
        .command(killer, halcyon_sim::Command::Attack(idris))
        .unwrap();
    for _ in 0..60 {
        room.world.entities.set_hp(0, 1.);
        let sent = step(room, rx);
        if room.world.entities.hp(0) <= 0. {
            return sent;
        }
    }
    panic!("Idris survived");
}

#[tokio::test]
async fn idris_shroudstep_emits_set_cooldown_between_828_and_829_cancels_on_crystal_attack() {
    for (rank, reduction, recorded) in [
        (3, 0., "000005dc5fb5ebfd413000000100"),
        (2, RECORDED_REDUCTION, "000005dc5fb5ebfd412c5d170100"),
    ] {
        let Dash {
            peers: (shared, mut owner, mut ally, _enemy),
            window,
        } = dash(rank, true, reduction);
        let mut room = shared.lock().unwrap();
        attack(&mut room);
        let (mut sent, mut seen) = (vec![], vec![]);
        for _ in 0..100 {
            sent.extend(step(&mut room, &mut owner));
            seen.extend(drain_deliveries(&mut ally));
        }
        for messages in [&sent, &seen] {
            assert_eq!(cooldowns(messages).len(), 1);
            let at = messages.iter().position(|m| cooldown(m).is_some()).unwrap();
            assert_body(&messages[at], recorded);
            assert!(cancels(&messages[at - 1], window[0]));
            assert!(cancels(&messages[at + 1], window[1]));
        }
    }
}

#[tokio::test]
async fn idris_shroudstep_emits_set_cooldown_after_828_cancel_on_melee_attack() {
    let Dash {
        peers: (shared, mut owner, _ally, _enemy),
        window,
    } = dash(1, false, 0.);
    let mut room = shared.lock().unwrap();
    attack(&mut room);
    let mut sent = vec![];
    for _ in 0..100 {
        sent.extend(step(&mut room, &mut owner));
    }
    assert_eq!(cooldowns(&sent), [13.]);
    let at = sent.iter().position(|m| cooldown(m).is_some()).unwrap();
    assert!(cancels(&sent[at - 1], window[0]));
}

#[tokio::test]
async fn idris_dash_admission_and_resume_follow_the_expiry_cooldown() {
    let Dash {
        peers: (shared, mut owner, _ally, _enemy),
        ..
    } = dash(1, false, 0.);
    let mut room = shared.lock().unwrap();
    let target = CastTarget::Point(Position { x: 12., y: 0. });
    let slot = AbilitySlot::A;
    for _ in 1..4 * TICK_HZ {
        step(&mut room, &mut owner);
    }
    assert_eq!(room.world.preview_cast(1, slot, target), Err("cooldown"));
    let mut resumed = Vec::new();
    resume_owner(&room.world, 0, room.world.tick - 1, &mut resumed);
    assert!(cooldowns(&resumed).is_empty());
    let live = cooldowns(&step(&mut room, &mut owner));
    assert_eq!(live, [13.]);
    assert_effect_clock(&mut room, slot, target, SHROUDSTEP, live[0]);
}

#[tokio::test]
async fn idris_shroudstep_emits_set_cooldown_once_on_4s_natural_expiry() {
    for (rank, crystal, recorded) in [
        // #48881
        (2, false, "000005dc5fb5ebfd414000000100"),
        (4, true, "000005dc5fb5ebfd412000000100"),
    ] {
        let Dash {
            peers: (shared, mut owner, _ally, _enemy),
            window,
        } = dash(rank, crystal, 0.);
        let mut room = shared.lock().unwrap();
        for elapsed in 1..=120 {
            let sent = step(&mut room, &mut owner);
            assert!(!sent.iter().any(|m| window.iter().any(|&i| cancels(m, i))));
            let sets: Vec<_> = sent.iter().filter(|m| cooldown(m).is_some()).collect();
            assert_eq!(sets.len(), usize::from(elapsed == 80), "tick {elapsed}");
            if let [set] = sets[..] {
                assert_body(set, recorded);
            }
        }
    }
}

#[tokio::test]
async fn idris_shroudstep_emits_set_cooldown_on_death_only_if_window_active() {
    for crystal in [false, true] {
        let Dash {
            peers: (shared, mut owner, _ally, _enemy),
            window,
        } = dash(1, crystal, 0.);
        let mut room = shared.lock().unwrap();
        let sent = kill(&mut room, &mut owner);
        assert_eq!(cooldowns(&sent), [13.]);
        let set = sent.iter().position(|m| cooldown(m).is_some()).unwrap();
        // #9434..9435
        assert_body(&sent[set], "000005dc5fb5ebfd415000000100");
        let death = sent.iter().position(|m| m.is(Opcode::ActorDeath)).unwrap();
        assert!(death < set);
        // The client drops the window itself.
        assert!(!sent.iter().any(|m| window.iter().any(|&i| cancels(m, i))));
        for _ in 0..100 {
            assert!(cooldowns(&step(&mut room, &mut owner)).is_empty());
        }
    }
    for consumed in [false, true] {
        let Dash {
            peers: (shared, mut owner, _ally, _enemy),
            ..
        } = dash(1, true, 0.);
        let mut room = shared.lock().unwrap();
        if consumed {
            attack(&mut room);
        }
        let mut sent = vec![];
        for _ in 0..80 {
            sent.extend(step(&mut room, &mut owner));
        }
        assert_eq!(cooldowns(&sent), [13.]);
        assert!(cooldowns(&kill(&mut room, &mut owner)).is_empty());
    }
}

#[tokio::test]
async fn idris_weapon_path_blink_starts_its_cooldown_once_on_release() {
    for crystal in [0., 100.] {
        let (shared, mut owner, _ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let idris = room.world.entities[0].id;
        let field = room.world.entities.position(0);
        let shop = room.world.entities.position(2);
        room.world.entities.set_position(0, shop);
        room.world.entities.set_gold(0, 10_000);
        room.world
            .purchase(idris, halcyon_sim::BasicItem::Sorrowblade)
            .unwrap();
        room.world.entities.set_position(0, field);
        room.world.entities[0].item_stats.crystal = crystal;
        room.tick();
        assert!(room.world.idris_unlocked_paths(idris).0);
        drain_deliveries(&mut owner);
        let request = RequestPointAbilityBody {
            coordinates: [12., 0., 0.],
            selector: 2,
        }
        .encode_padded();
        room.receive(0, 1, request).unwrap();
        assert_eq!(cooldowns(&step(&mut room, &mut owner)), [13.]);
        for _ in 0..100 {
            assert!(cooldowns(&step(&mut room, &mut owner)).is_empty());
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum BarrierEnd {
    Expiry,
    Break,
    Death,
}

#[tokio::test]
async fn idris_barrier_is_cancelled_only_when_it_breaks_early() {
    use halcyon_protocol::{ActorResource, ResourceChange};
    for end in [BarrierEnd::Expiry, BarrierEnd::Break, BarrierEnd::Death] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.set_external_bot_driver(true);
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        if end == BarrierEnd::Expiry {
            // Out of reach of the enemy turret that breaks the barrier in lane.
            let shop = room.world.entities.position(2);
            room.world.entities.set_position(0, shop);
        }
        let from = room.world.entities.position(0);
        room.tick();
        drain_deliveries(&mut owner);
        drain_deliveries(&mut ally);
        let request = RequestPointAbilityBody {
            coordinates: [from.x + 12., 0., from.y],
            selector: 0,
        }
        .encode_padded();
        room.receive(0, 1, request).unwrap();
        let mut sent = step(&mut room, &mut owner);
        let mut seen = drain_deliveries(&mut ally);
        let expiry = room.world.tick + 2 * TICK_HZ;
        for _ in 0..3 * TICK_HZ {
            let shielded = room.world.entities.shield_state(0).barrier > 0.;
            if end == BarrierEnd::Death {
                room.world.entities.set_hp(0, 1.);
            }
            sent.extend(step(&mut room, &mut owner));
            seen.extend(drain_deliveries(&mut ally));
            if room.world.entities.hp(0) <= 0. {
                assert!(shielded && room.world.tick < expiry);
                break;
            }
        }
        assert_eq!(room.world.entities.hp(0) <= 0., end == BarrierEnd::Death);
        for messages in [&sent, &seen] {
            let barrier = messages
                .iter()
                .find_map(|m| match m.fields() {
                    Ok(Fields::BuffApplication(app))
                        if app.prefix.definition == BuffDefinition::IdrisABarrier.as_raw() =>
                    {
                        Some(app.prefix.instance)
                    }
                    _ => None,
                })
                .unwrap();
            let cancelled = messages.iter().filter(|m| cancels(m, barrier)).count();
            // The client clears the buff itself when its hero dies.
            assert_eq!(cancelled, usize::from(end == BarrierEnd::Break));
            if end == BarrierEnd::Expiry {
                // The expiry still takes the unspent barrier back.
                let deltas: Vec<_> = messages
                    .iter()
                    .filter_map(ResourceChange::read)
                    .filter(|row| row.actor == 1500 && row.resource() == ActorResource::Barrier)
                    .map(|row| (row.set_mode, row.value))
                    .collect();
                assert_eq!(deltas.len(), 2, "{deltas:?}");
                assert!(deltas[0].1 > 0.);
                assert_eq!(deltas[1], (0, -deltas[0].1));
            }
        }
    }
}
