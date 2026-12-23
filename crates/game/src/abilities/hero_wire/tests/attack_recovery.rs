//! Server-set timers that follow an ability: the shared basic-attack
//! recovery and slot resets.
use super::*;
use crate::abilities::cooldowns::SHARED_ATTACK_KEY;
use crate::modes::aral::fixtures::bytes;
use halcyon_data::EntityTemplate;
use halcyon_sim::{Command, ProjectileDefinition, TICK_HZ};

/// Swapping a type id leaves the old hero's stats. Draft the hero so the
/// recovery uses its own level-scaled attack speed.
fn draft(room: &mut Room, index: usize, name: &str, level: u8) {
    let position = room.world.entities.position(index);
    room.world
        .select_hero(index, name, halcyon_data::GameData::builtin())
        .unwrap();
    let entities = &mut room.world.entities;
    entities.set_position(index, position);
    entities.set_level(index, level);
    entities.set_skill_points(index, level);
}

fn cooldown(message: &Message) -> Option<ModifyCooldownBody> {
    message
        .is(Opcode::ModifyCooldown)
        .then(|| ModifyCooldownBody::read_exact_or_padded(&message.body).ok())?
}

/// Positions of every timer write for this key, in delivery order.
fn timers(records: &[Message], key: u32) -> Vec<usize> {
    records
        .iter()
        .enumerate()
        .filter(|(_, m)| cooldown(m).is_some_and(|cd| cd.key == key))
        .map(|(at, _)| at)
        .collect()
}

fn padded(message: &Message) -> Vec<u8> {
    let mut message = message.clone();
    message.pad_transport_body();
    message.body
}

fn triple_tap_shots(records: &[Message]) -> Vec<usize> {
    records
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            let operand = match m.fields() {
                Ok(Fields::Projectile(ProjectileAction::FirePoint(shot))) => shot.operand,
                Ok(Fields::Projectile(ProjectileAction::FireDirected(shot))) => shot.operand,
                _ => return false,
            };
            operand == ProjectileDefinition::CaineTripleTap as u16
        })
        .map(|(at, _)| at)
        .collect()
}

const CAINE_AIM: CastTarget = CastTarget::Point(Position { x: 16., y: 0. });

fn cast(room: &mut Room, slot: AbilitySlot) -> Result<(), String> {
    room.world
        .command(
            1,
            Command::Cast {
                slot,
                target: CAINE_AIM,
            },
        )
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

fn fast_cast_handle(room: &Room) -> Option<(u32, u64)> {
    let timer = room.world.caine_magazine(1)?.fast_cast?;
    Some((u32::from(wire_id(0)) + timer.instance, timer.until))
}

fn snapshot_has_fast_cast(room: &Room) -> bool {
    let mut snapshot = Vec::new();
    messages::append_hero_snapshot(&mut snapshot, &room.world, room.world.entities.view(0));
    snapshot.iter().any(|m| {
        matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::CaineBFastCast.as_raw())
    })
}

/// Learns A and B, casts B and steps to the tick that grants the fast cast.
fn once_more(room: &mut Room) -> (u32, u64) {
    for slot in [AbilitySlot::A, AbilitySlot::B] {
        room.world.command(1, Command::Learn(slot)).unwrap();
    }
    cast(room, AbilitySlot::B).unwrap();
    for _ in 0..TICK_HZ {
        room.tick();
        if let Some(granted) = fast_cast_handle(room) {
            return granted;
        }
    }
    panic!("Once More never granted its fast cast");
}

#[tokio::test]
async fn caine_triple_tap_emits_shared_attack_recovery_at_level_attack_speed() {
    // ARAL 01, Caine 1500: 0.14 s over 1.00 + 0.02 per level.
    for (level, body) in [
        (4, "000005dcd60c580b3e073ecb0100"),
        (5, "000005dcd60c580b3e04bda10100"),
        (6, "000005dcd60c580b3e0253c80100"),
        (7, "000005dcd60c580b3e0000000100"),
        (8, "000005dcd60c580b3dfb823f0100"),
        (9, "000005dcd60c580b3df72c240100"),
    ] {
        let (shared, mut caster, mut ally, mut enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Caine.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        draft(&mut room, 0, "Caine", level);
        room.world
            .command(1, Command::Learn(AbilitySlot::A))
            .unwrap();
        cast(&mut room, AbilitySlot::A).unwrap();
        for _ in 0..18 {
            room.tick();
        }
        for rx in [&mut caster, &mut ally, &mut enemy] {
            let records = drain_deliveries(rx);
            let shots = triple_tap_shots(&records);
            assert_eq!(shots.len(), 3);
            let recoveries = timers(&records, SHARED_ATTACK_KEY);
            assert_eq!(recoveries.len(), 1, "level {level}");
            assert!(recoveries[0] > shots[2]);
            assert_eq!(
                padded(&records[recoveries[0]]),
                bytes(body),
                "level {level}"
            );
        }
    }
}

#[tokio::test]
async fn caine_triple_tap_cancels_active_fast_cast_buff_before_shared_attack_recovery() {
    let (shared, mut caster, mut ally, mut enemy) =
        setup_5v5_room_with_two_peers(EntityTemplate::Caine.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let (instance, until) = once_more(&mut room);
    assert!(snapshot_has_fast_cast(&room));
    while cast(&mut room, AbilitySlot::A).is_err() {
        room.tick();
        assert!(room.world.tick < until, "Triple Tap never became castable");
    }
    while fast_cast_handle(&room).is_some_and(|(live, _)| live == instance) {
        room.tick();
        assert!(
            room.world.tick < until,
            "the volley outlasted its fast cast"
        );
    }
    // The timer still had time left, so a rejoin must not restore 1210.
    assert!(!snapshot_has_fast_cast(&room));
    let cancel = bytes(&format!("000005dc{instance:08x}000000000000"));
    for rx in [&mut caster, &mut ally, &mut enemy] {
        let records = drain_deliveries(rx);
        let recoveries = timers(&records, SHARED_ATTACK_KEY);
        assert_eq!(recoveries.len(), 1);
        let before = &records[recoveries[0] - 1];
        assert!(before.is(Opcode::CancelBuff));
        assert_eq!(padded(before), cancel);
        assert_eq!(triple_tap_shots(&records).len(), 3);
        let cancels = records
            .iter()
            .filter(|m| m.is(Opcode::CancelBuff) && padded(m) == cancel)
            .count();
        assert_eq!(cancels, 1);
    }
}

#[tokio::test]
async fn caine_triple_tap_after_fast_cast_expiry_omits_0445() {
    let (shared, mut caster, _, _) =
        setup_5v5_room_with_two_peers(EntityTemplate::Caine.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let (instance, until) = once_more(&mut room);
    while room.world.tick < until {
        room.tick();
    }
    cast(&mut room, AbilitySlot::A).unwrap();
    for _ in 0..18 {
        room.tick();
    }
    let records = drain_deliveries(&mut caster);
    assert_eq!(triple_tap_shots(&records).len(), 3);
    assert_eq!(timers(&records, SHARED_ATTACK_KEY).len(), 1);
    let cancel = bytes(&format!("000005dc{instance:08x}000000000000"));
    assert!(
        !records
            .iter()
            .any(|m| m.is(Opcode::CancelBuff) && padded(m) == cancel)
    );
    assert!(!snapshot_has_fast_cast(&room));
}

#[tokio::test]
async fn caine_death_during_triple_tap_emits_no_recovery_or_fast_cast_cancel() {
    let (shared, mut caster, mut ally, _) =
        setup_5v5_room_with_two_peers(EntityTemplate::Caine.as_raw(), 244, 243);
    let mut room = shared.lock().unwrap();
    let (instance, _) = once_more(&mut room);
    let mut before = room.world.caine_magazine(1).unwrap().remaining;
    while cast(&mut room, AbilitySlot::A).is_err() {
        room.tick();
        before = room.world.caine_magazine(1).unwrap().remaining;
    }
    while room.world.caine_magazine(1).unwrap().remaining == before {
        room.tick();
    }
    room.world.entities.set_hp(0, 0.);
    for _ in 0..10 {
        room.tick();
    }
    let cancel = bytes(&format!("000005dc{instance:08x}000000000000"));
    for rx in [&mut caster, &mut ally] {
        let records = drain_deliveries(rx);
        assert!((1..3).contains(&triple_tap_shots(&records).len()));
        assert!(timers(&records, SHARED_ATTACK_KEY).is_empty());
        assert!(
            !records
                .iter()
                .any(|m| m.is(Opcode::CancelBuff) && padded(m) == cancel)
        );
    }
}
