use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::{ActorResource, ResourceChange};

/// `(position, set_mode, value)` of every energy change of the caster.
pub(super) fn energy_changes(messages: &[Message]) -> Vec<(usize, u8, f32)> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.is(Opcode::ModifyActorResource))
        .filter_map(|(at, m)| {
            let change = ResourceChange::read_exact_or_padded(&m.body).ok()?;
            (change.actor == 1500 && change.index == ActorResource::Energy.raw()).then_some((
                at,
                change.set_mode,
                change.value,
            ))
        })
        .collect()
}

fn is_play(m: &Message) -> bool {
    (m.is(Opcode::PlayTargetAbility) || m.is(Opcode::PlayPointAbility))
        && m.body[..4] == 1500_u32.to_be_bytes()
}

// c65272bb at 35.02, 39.12 and 48.40 s: the debit, then the play. That holds
// for all 39 paid casts in its 14 chunks; the other 13 debits are Varya's
// chains. None of its energy changes is an absolute value.
#[tokio::test]
async fn rise_pays_for_each_cast_right_before_its_play() {
    for (hero, point, debit, rank_two) in [
        (
            EntityTemplate::Inara,
            false,
            [0xc1, 0xf0, 0, 0, 2, 0, 1, 0],
            -35.,
        ),
        (
            EntityTemplate::Baron,
            true,
            [0xc1, 0xa0, 0, 0, 2, 0, 1, 0],
            -30.,
        ),
        (
            EntityTemplate::Tony,
            false,
            [0xc2, 0x20, 0, 0, 2, 0, 1, 0],
            -45.,
        ),
    ] {
        for rank in [1, 2] {
            let (shared, mut owner, mut ally, _enemy) =
                setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
            let mut room = shared.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [rank, 1, 1]);
            let target = if point {
                CastTarget::Point(room.world.entities.position(5))
            } else {
                CastTarget::SelfCast
            };
            mage_cast(&mut room, AbilitySlot::A, target);
            for messages in tick_peers(&mut room, &mut owner, &mut ally, 30) {
                let changes = energy_changes(&messages);
                assert!(changes.iter().all(|(_, mode, _)| *mode == 0), "{hero:?}");
                // Regeneration sends positive deltas.
                let mut debits = changes.iter().filter(|(.., value)| *value < 0.);
                let (Some(&(at, _, value)), None) = (debits.next(), debits.next()) else {
                    panic!("{hero:?}: {changes:?}");
                };
                let cast = &messages[at + 1];
                assert!(is_play(cast), "{hero:?}");
                assert_eq!(cast.is(Opcode::PlayPointAbility), point);
                if !point {
                    // No target, selector 0.
                    assert_eq!(cast.body[4..9], [0xff, 0xff, 0xff, 0xff, 0], "{hero:?}");
                }
                assert_eq!(messages.iter().filter(|m| is_play(m)).count(), 1);
                let sent = &messages[at].body;
                assert_eq!(sent[..4], 1500_u32.to_be_bytes());
                if rank == 1 {
                    assert_eq!(sent[4..12], debit, "{hero:?}");
                } else {
                    assert_eq!(value, rank_two, "{hero:?}");
                }
                assert!(sent[12..].iter().all(|b| *b == 0));
            }
        }
    }
}

// Every hero, not just the recorded ones: what the caster's client subtracts
// has to be what the simulation spent, or its bar drifts without a set.
#[tokio::test]
async fn rise_debits_add_up_to_the_energy_every_hero_spends() {
    let mut paid = 0;
    let mut wrong = Vec::new();
    for hero in all_heroes() {
        for slot in ALL_SLOTS {
            let (shared, mut owner, mut ally, _enemy) =
                setup_5v5_room_with_two_peers(hero.type_id, 244, 243);
            let mut room = shared.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            let near = room.world.entities.position(5);
            let [caster, friend, enemy] = [0, 1, 5].map(|i| room.world.entities[i].id);
            let accepted = [
                CastTarget::Entity(enemy),
                CastTarget::Point(near),
                CastTarget::SelfCast,
                CastTarget::Entity(friend),
            ]
            .into_iter()
            .any(|target| {
                room.world
                    .command(caster, halcyon_sim::Command::Cast { slot, target })
                    .is_ok()
            });
            if !accepted {
                continue;
            }
            let mut spent = 0.;
            let mut messages = Vec::new();
            // The debit may be taken while the command is accepted.
            let mut before = 2000.;
            for _ in 0..60 {
                let [sent, _] = tick_peers(&mut room, &mut owner, &mut ally, 1);
                messages.extend(sent);
                let now = room.world.entities.energy(0);
                spent += (before - now).max(0.);
                before = now;
            }
            let changes = energy_changes(&messages);
            let debits: f32 = changes
                .iter()
                .filter(|(.., value)| *value < 0.)
                .map(|(.., value)| -value)
                .sum();
            // Regeneration of a tick can hide in the measured drop.
            if (debits - spent).abs() > 3. || changes.iter().any(|(_, mode, _)| *mode != 0) {
                wrong.push((hero.type_id, slot, spent, changes));
            }
            paid += usize::from(debits > 0.);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    assert!(paid > 60, "only {paid} paid casts");
}

// The client clamps each credit at its maximum, so a charge the simulation takes
// before its 041D goes out loses the regeneration that lands in between.
#[tokio::test]
async fn rise_client_energy_follows_casts_that_play_on_release() {
    let mut paid = 0;
    for (hero, slot) in [
        (EntityTemplate::Lorelai, AbilitySlot::A),
        (EntityTemplate::Lorelai, AbilitySlot::B),
        (EntityTemplate::Lorelai, AbilitySlot::C),
        (EntityTemplate::Lyra, AbilitySlot::A),
        (EntityTemplate::Lyra, AbilitySlot::C),
    ] {
        // Move the cast across the regeneration interval.
        for offset in 0..TICK_HZ as usize {
            let (shared, mut owner, mut ally, _enemy) =
                setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
            let mut room = shared.lock().unwrap();
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            tick_peers(&mut room, &mut owner, &mut ally, offset + 1);
            let caster = room.world.entities[0].id;
            let near = room.world.entities.position(5);
            let max = room.world.entities.max_energy(0);
            let mut client = room.world.entities.energy(0);
            assert_eq!(client, max);
            let accepted = [
                CastTarget::Point(near),
                CastTarget::Entity(caster),
                CastTarget::SelfCast,
            ]
            .into_iter()
            .any(|target| {
                room.world
                    .command(caster, halcyon_sim::Command::Cast { slot, target })
                    .is_ok()
            });
            assert!(accepted, "{hero:?} {slot:?}");
            for tick in 0..40 {
                let [sent, _] = tick_peers(&mut room, &mut owner, &mut ally, 1);
                for (_, mode, value) in energy_changes(&sent) {
                    assert_eq!(mode, 0);
                    paid += usize::from(value < 0.);
                    client = (client + value).clamp(0., max);
                }
                let server = room.world.entities.energy(0);
                assert!(
                    (client - server).abs() < 0.01,
                    "{hero:?} {slot:?} offset {offset} tick {tick}: client {client}, server {server}"
                );
            }
        }
    }
    assert!(paid >= 5 * TICK_HZ as usize, "only {paid} paid casts");
}

fn balance(initial: f32, messages: &[Message]) -> f32 {
    energy_changes(messages)
        .into_iter()
        .fold(initial, |energy, (_, mode, delta)| {
            assert_eq!(mode, 0);
            energy + delta
        })
}

#[tokio::test]
async fn rise_regen_credits_only_the_tick_after_spending_at_full_energy() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Inara.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    tick_peers(&mut room, &mut owner, &mut ally, TICK_HZ as usize - 1);
    let initial = room.world.entities.energy(0);
    assert_eq!(initial, room.world.entities.max_energy(0));
    mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
    let paid = room.world.entities.energy(0);
    assert!(paid < initial);
    let [sent, _] = tick_peers(&mut room, &mut owner, &mut ally, 1);
    let actual = room.world.entities.energy(0);
    assert!(actual > paid);
    assert_eq!(balance(initial, &sent), actual);
}

#[tokio::test]
async fn rise_seek_during_a_paid_windup_matches_uninterrupted_energy() {
    use crate::transport::recording::keyframe::Snapshot;
    use halcyon_protocol::HeroSpawnBody;
    // Celeste can still be in the command queue when a chunk begins.
    // Lorelai spends several ticks in her windup and pays on release.
    for (hero, elapsed, prepaid) in [
        (EntityTemplate::Celeste, 0, true),
        (EntityTemplate::Lorelai, 1, false),
    ] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(hero.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let initial = room.world.entities.energy(0);
        let aim = room.world.entities.position(5);
        mage_cast(&mut room, AbilitySlot::A, CastTarget::Point(aim));
        let [before, _] = tick_peers(&mut room, &mut owner, &mut ally, elapsed);
        assert_eq!(room.world.entities.energy(0) < initial, prepaid);
        assert!(
            energy_changes(&before).is_empty(),
            "{:?}",
            energy_changes(&before)
        );
        let seek = Snapshot::capture(&room, 0, room.world.tick + 1).render_observed(&before);
        let checkpoint = seek
            .iter()
            .filter(|m| m.is(Opcode::HeroSpawn))
            .map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).unwrap())
            .find(|hero| hero.actor == 1500)
            .unwrap();
        let [after, _] = tick_peers(&mut room, &mut owner, &mut ally, TICK_HZ as usize - elapsed);
        assert!(after.iter().any(is_play));
        let live = balance(balance(initial, &before), &after);
        assert_eq!(balance(checkpoint.energy, &after), live);
        assert_eq!(live, room.world.entities.energy(0));
        assert!(live < initial);
    }
}

#[tokio::test]
async fn blackclaw_stomp_interrupts_lyra_before_she_pays_or_plays() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Lyra.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.tick = halcyon_sim::map_5v5::BLACKCLAW_SPAWN_TICK - 1;
    tick_peers(&mut room, &mut owner, &mut ally, 1);
    let boss = room.world.blackclaw_status().unwrap().0.unwrap();
    let index = room.world.entities.gameplay_index(boss).unwrap();
    let pit = room.world.entities.position(index);
    room.world.entities.set_position(0, pit);
    room.world.entities.set_position(1, pit);
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let actor = room.world.entities[0].id;
    let before = room.world.entities.energy(0);
    mage_cast(
        &mut room,
        AbilitySlot::A,
        CastTarget::Point(Position {
            x: pit.x + 1.,
            ..pit
        }),
    );
    tick_peers(&mut room, &mut owner, &mut ally, 1);
    assert_eq!(room.world.entities.energy(0), before);
    assert_eq!(room.ability_wire.deferred_energy(actor), 0.);
    room.world
        .entities
        .set_order(index, halcyon_sim::Command::Attack(actor));
    let events = room.tick_capturing_events();
    assert!(events.iter().any(|event| matches!(event,
        Event::Combat(CombatEvent::WindupRemoved { source, slot: AbilitySlot::A }) if *source == actor)));
    assert_eq!(room.ability_wire.deferred_energy(actor), 0.);
    for messages in [drain_deliveries(&mut owner), drain_deliveries(&mut ally)] {
        assert!(
            !messages
                .iter()
                .any(|m| is_play(m) || m.is(Opcode::CancelAbility))
        );
        assert_eq!(balance(before, &messages), before);
    }
    assert_eq!(room.world.entities.energy(0), before);
}

#[tokio::test]
async fn rise_varya_chain_debit_precedes_same_tick_1hz_energy_regen() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let max_energy = room.world.entities.max_energy(0).max(500.0);
    room.world.entities.set_max_energy(0, max_energy);
    room.world.entities.set_energy(0, max_energy);
    let pos = room.world.entities.position(0);
    room.world.entities.set_position(
        5,
        Position {
            x: pos.x + 3.,
            ..pos
        },
    );
    let enemy = room.world.entities[5].id;
    let varya = room.world.entities[0].id;
    // Issue a real basic attack so Varya's chain charge starts and resolves on a 1 Hz boundary.
    // Tick forward until VaryaBasicHit lands, then start on the exact offset so the chain
    // completes on a 1 Hz boundary (tick % TICK_HZ == 0).
    let mut basic_hit_tick = None;
    let mut sent_on_chain = None;
    room.world
        .command(varya, halcyon_sim::Command::Attack(enemy))
        .unwrap();
    for _ in 0..(2 * TICK_HZ) {
        let events = room.tick_capturing_events();
        let owner_msgs = drain_deliveries(&mut owner);
        let _ally_msgs = drain_deliveries(&mut ally);
        if basic_hit_tick.is_none()
            && events.iter().any(|e| {
                matches!(
                    e,
                    Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaBasicHit { source, .. })
                        if *source == varya
                )
            })
        {
            basic_hit_tick = Some(room.world.tick);
        }
        if events.iter().any(|e| {
            matches!(
                e,
                Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaChainSpent { source, .. })
                    if *source == varya
            )
        }) {
            sent_on_chain = Some((room.world.tick, owner_msgs));
            break;
        }
    }
    let (chain_tick, _) = sent_on_chain.expect("VaryaChainSpent must fire after basic attack");
    let delay = chain_tick - basic_hit_tick.expect("VaryaBasicHit must precede chain");
    // Now repeat in a fresh room starting at `TICK_HZ - delay` so the chain lands on `tick == TICK_HZ`!
    drop(room);
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_max_energy(0, max_energy);
    room.world.entities.set_energy(0, max_energy);
    let pos = room.world.entities.position(0);
    room.world.entities.set_position(
        5,
        Position {
            x: pos.x + 3.,
            ..pos
        },
    );
    let enemy = room.world.entities[5].id;
    let varya = room.world.entities[0].id;
    let lead = chain_tick;
    let start_tick = (TICK_HZ * 2).saturating_sub(lead);
    room.world.tick = start_tick;
    let _ = delay;
    room.world
        .command(varya, halcyon_sim::Command::Attack(enemy))
        .unwrap();
    let mut aligned_msgs = None;
    for _ in 0..(2 * TICK_HZ) {
        let events = room.tick_capturing_events();
        let owner_msgs = drain_deliveries(&mut owner);
        let _ally_msgs = drain_deliveries(&mut ally);
        if events.iter().any(|e| {
            matches!(
                e,
                Event::HeroAbility(halcyon_sim::HeroAbilityEvent::VaryaChainSpent { source, .. })
                    if *source == varya
            )
        }) {
            assert_eq!(
                room.world.tick % TICK_HZ,
                0,
                "aligned chain must fire on a 1 Hz boundary"
            );
            aligned_msgs = Some(owner_msgs);
            break;
        }
    }
    let msgs = aligned_msgs.expect("VaryaChainSpent must fire on the aligned 1 Hz tick");
    let changes = energy_changes(&msgs);
    let debit_pos = changes
        .iter()
        .position(|&(_, set_mode, v)| set_mode == 0 && (v + 170.0).abs() < 1e-3)
        .expect("wire must carry -170 VaryaChainSpent debit");
    let regen_pos = changes
        .iter()
        .position(|&(_, set_mode, v)| set_mode == 0 && v > 0.0)
        .expect("wire must carry positive 1 Hz energy regen on the same tick");
    assert!(
        debit_pos < regen_pos,
        "VaryaChainSpent (-170) must precede 1 Hz EnergyRestored on the wire: {changes:?}"
    );
    // Simulate native client clamping to [0, max_energy] on each 0x041D.
    let mut client_energy = max_energy;
    for &(_, set_mode, value) in &changes {
        client_energy = if set_mode != 0 {
            value.clamp(0.0, max_energy)
        } else {
            (client_energy + value).clamp(0.0, max_energy)
        };
    }
    assert!(
        (client_energy - room.world.entities.energy(0)).abs() < 1e-3,
        "client energy {client_energy} != server energy {} (changes={changes:?})",
        room.world.entities.energy(0)
    );
}
