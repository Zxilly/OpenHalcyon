//! ARAL 01 (ff8a37e1): the 979 storm effect runs for 10 s, then its owner
//! gets a full 0428 Set. A cancelled storm must not send it later.
use super::cancel_buttons::{button, cancel};
use super::conditional_casts::tick_peers;
use super::*;
use crate::modes::aral::fixtures::bytes;
use halcyon_protocol::{CooldownMode, ModifyCooldownBody};

const STORM: u32 = 0x1419_2931;
const STORM_TICKS: u64 = 10 * TICK_HZ;

fn cooldowns(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .filter(|m| {
            m.is(Opcode::ModifyCooldown)
                && ModifyCooldownBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|row| row.owner == 1500 && row.key == STORM)
        })
        .cloned()
        .map(|mut m| {
            m.pad_transport_body();
            m
        })
        .collect()
}

fn storm_started(messages: &[Message]) -> bool {
    messages.iter().any(|m| {
        matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::VaryaStorm.as_raw()
                && b.prefix.source == 1500)
    })
}

fn storm_selector() -> u8 {
    catalog::primary_selector(EntityTemplate::Varya.as_raw(), AbilitySlot::C).unwrap()
}

/// Sends one storm and checks that both teammates get exactly one Set, on
/// the tick 979 ends.
fn check_expiry(rank: u8, reduction: f32, recorded: &str) {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, rank]);
    room.world.entities[0].item_stats.cooldown = reduction;
    room.receive(0, 1, button(storm_selector())).unwrap();
    let mut started = None;
    for _ in 0..STORM_TICKS + 60 {
        let streams = tick_peers(&mut room, &mut owner, &mut ally, 1);
        if storm_started(&streams[0]) {
            assert!(started.replace(room.world.tick).is_none());
        }
        let ends = started.is_some_and(|tick| room.world.tick == tick + STORM_TICKS);
        for messages in &streams {
            let sent = cooldowns(messages);
            assert_eq!(sent.len(), usize::from(ends), "tick {}", room.world.tick);
            if ends {
                assert_eq!(sent[0].body, bytes(recorded));
            }
        }
    }
    assert!(started.is_some());
}

#[test]
fn varya_storm_cooldown_matches_the_recorded_bodies() {
    // ff8a37e1 #36651 and #66840.
    for (seconds, recorded) in [
        (90., "000005e01419293142b400000100"),
        (75., "000005e014192931429600000100"),
    ] {
        let mut sent = packets::modify_cooldown(0x05e0, STORM, seconds, CooldownMode::Set);
        sent.pad_transport_body();
        assert_eq!(sent.body, bytes(recorded));
    }
}

#[tokio::test]
async fn varya_storm_expiry_emits_c_cooldown_set_at_10s() {
    check_expiry(1, 0., "000005dc1419293142b400000100");
}

#[tokio::test]
async fn varya_death_clears_storm_but_preserves_the_released_storm_cooldown() {
    let (shared, _, _, _) = setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let mut state = AbilityWireState::default();
    let source = room.world.entities[0].id;
    let start = HeroAbilityEvent::VaryaStormStarted { source, cost: 0. }.into();
    assert!(storm_started(&tick_messages(&room, &mut state, &[start])));
    room.world.entities.set_hp(0, 0.);
    let death = Event::Lifecycle(LifecycleEvent::Death {
        id: source,
        killer: room.world.entities[5].id,
    });
    let sent = tick_messages(&room, &mut state, &[death]);
    assert!(cooldowns(&sent).is_empty());
    assert!(!storm_started(&state.reconnect_frames(
        &room.world,
        &room.scene_views[1],
        0
    )));
    room.world.tick += STORM_TICKS;
    let expiry = HeroAbilityEvent::EffectCooldownStarted {
        source,
        slot: AbilitySlot::C,
        seconds: 90.,
    }
    .into();
    let sent = tick_messages(&room, &mut state, &[expiry]);
    assert_eq!(cooldowns(&sent).len(), 1);
}

#[tokio::test]
async fn lethal_varya_storm_never_sends_observers_a_strike_marker_after_actor_death() {
    let (shared, mut owner, _ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let target = u32::from(wire_id(room.world.entities[5].id));
    let (mut observer, _) = room.test_spectator_with(&[0, 5], false);
    room.world.entities.set_hp(5, 1.);
    room.receive(0, 1, button(storm_selector())).unwrap();
    for _ in 0..STORM_TICKS {
        room.tick();
        let live = drain_deliveries(&mut owner);
        let seen: Vec<_> = std::iter::from_fn(|| observer.try_recv().ok())
            .flatten()
            .collect();
        if let Some(death) = seen.iter().position(
            |m| matches!(m.fields(), Ok(Fields::ActorDeath { victim, .. }) if victim == target),
        ) {
            let strike = BuffDefinition::VaryaStrikeHitA.as_raw();
            assert!(received_grant(&live, target, strike).is_some());
            assert!(received_grant(&seen[death + 1..], target, strike).is_none());
            return;
        }
    }
    panic!("observer missed the lethal storm strike");
}

#[tokio::test]
async fn varya_storm_expiry_scales_by_rank_and_cdr() {
    check_expiry(2, 0., "000005dc14192931429600000100");
    check_expiry(3, 0.2, "000005dc14192931424000000100");
}

#[tokio::test]
async fn varya_storm_admission_and_resume_follow_the_expiry_cooldown() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.receive(0, 1, button(storm_selector())).unwrap();
    let during = tick_peers(&mut room, &mut owner, &mut ally, STORM_TICKS as usize);
    assert!(storm_started(&during[0]));
    assert!(cooldowns(&during[0]).is_empty());
    let slot = AbilitySlot::C;
    let target = CastTarget::SelfCast;
    assert_eq!(room.world.preview_cast(1, slot, target), Err("cooldown"));
    let mut resumed = Vec::new();
    resume_owner(&room.world, 0, room.world.tick - 1, &mut resumed);
    assert!(cooldowns(&resumed).is_empty());
    let sent = tick_peers(&mut room, &mut owner, &mut ally, 1);
    let live = cooldowns(&sent[0]);
    assert_eq!(live.len(), 1);
    let row = ModifyCooldownBody::read_exact_or_padded(&live[0].body).unwrap();
    assert_eq!(row.value, 90.);
    assert_effect_clock(&mut room, slot, target, STORM, row.value);
}

#[tokio::test]
async fn blackclaw_windup_stun_leaves_no_deferred_storm_cooldown() {
    use halcyon_sim::{Command, map_5v5::BLACKCLAW_SPAWN_TICK};
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.tick = BLACKCLAW_SPAWN_TICK - 1;
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    tick_peers(&mut room, &mut owner, &mut ally, 1);
    let boss = room.world.blackclaw_status().unwrap().0.unwrap();
    let index = room.world.entities.gameplay_index(boss).unwrap();
    room.receive(0, 1, button(storm_selector())).unwrap();
    let start = tick_peers(&mut room, &mut owner, &mut ally, 1);
    assert!(storm_started(&start[0]));
    let original = room.world.entities.position(0);
    let pit = room.world.entities.position(index);
    room.world.entities.set_position(0, pit);
    room.world.entities.set_order(index, Command::Attack(1));
    let events = room.tick_capturing_events();
    let slot = AbilitySlot::C;
    let target = CastTarget::SelfCast;
    assert_eq!(room.world.preview_cast(1, slot, target), Err("stunned"));
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Combat(CombatEvent::CastCancelled { source: 1, .. })
    )));
    room.world.entities.set_position(0, original);
    for messages in tick_peers(&mut room, &mut owner, &mut ally, STORM_TICKS as usize) {
        assert!(cooldowns(&messages).is_empty());
    }
    assert!(room.world.actor_cooldowns(1).unwrap()[slot as usize] <= room.world.tick);
    room.world.preview_cast(1, slot, target).unwrap();
}

#[tokio::test]
async fn varya_cancelled_storm_does_not_emit_deferred_expiry_cooldown() {
    let (shared, mut owner, mut ally, _enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Varya.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    room.receive(0, 1, button(storm_selector())).unwrap();
    let live = tick_peers(&mut room, &mut owner, &mut ally, 4);
    assert!(storm_started(&live[0]));
    room.receive(0, 1, cancel(storm_selector())).unwrap();
    assert!(room.ability_wire.varya_pulses.is_empty());
    // Only the windup can be cancelled, so the ability is still ready.
    assert!(room.world.actor_cooldowns(1).unwrap()[2] <= room.world.tick);
    // The cancel itself may restate the button. Nothing follows at 10 s.
    tick_peers(&mut room, &mut owner, &mut ally, 1);
    for messages in tick_peers(
        &mut room,
        &mut owner,
        &mut ally,
        (STORM_TICKS + 20) as usize,
    ) {
        assert!(cooldowns(&messages).is_empty());
    }
}
