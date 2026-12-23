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

fn caine_room() -> (
    std::sync::Arc<std::sync::Mutex<Room>>,
    mpsc::Receiver<Delivery>,
    mpsc::Receiver<Delivery>,
    mpsc::Receiver<Delivery>,
) {
    setup_5v5_room_with_two_peers(
        EntityTemplate::Caine.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    )
}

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
        let (shared, mut caster, mut ally, mut enemy) = caine_room();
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
    let (shared, mut caster, mut ally, mut enemy) = caine_room();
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
async fn caine_first_declaration_on_final_bullet_keeps_recovery_without_fast_cast_cancel() {
    let (shared, mut caster, mut ally, mut enemy) = caine_room();
    let mut room = shared.lock().unwrap();
    // One teammate joins an existing stream, the opponent opens a new one.
    let late = [1, 5].map(|seat| {
        room.scene_views[seat] = Default::default();
        (seat, room.seats[seat].peers[1].take().unwrap())
    });
    let (instance, until) = once_more(&mut room);
    while cast(&mut room, AbilitySlot::A).is_err() {
        room.tick();
        assert!(room.world.tick < until, "Triple Tap never became castable");
    }
    let mut shots = 0;
    while shots < 2 {
        room.tick();
        assert!(room.world.tick < until, "Triple Tap never fired twice");
        shots += triple_tap_shots(&drain_deliveries(&mut caster)).len();
    }
    // Triple Tap fires every two ticks. Connect just before the third shot.
    room.tick();
    drain_deliveries(&mut caster);
    for (seat, peer) in late {
        assert!(!room.scene_views[seat].knows(1));
        room.seats[seat].peers[1] = Some(peer);
    }
    room.tick();
    let records = drain_deliveries(&mut caster);
    assert_eq!(triple_tap_shots(&records).len(), 1);
    let cancel = bytes(&format!("000005dc{instance:08x}000000000000"));
    let recoveries = timers(&records, SHARED_ATTACK_KEY);
    assert_eq!(recoveries.len(), 1);
    assert_eq!(padded(&records[recoveries[0] - 1]), cancel);
    for rx in [&mut ally, &mut enemy] {
        let batch = drain_deliveries(rx);
        let declared = batch
            .iter()
            .position(|m| {
                m.is(Opcode::HeroSpawn)
                    && halcyon_protocol::HeroSpawnBody::read_unpadded_or_padded(&m.body)
                        .is_ok_and(|spawn| spawn.actor == u32::from(wire_id(1)))
            })
            .expect("Caine declared on the final shot");
        let timers = timers(&batch, SHARED_ATTACK_KEY);
        assert_eq!(timers.len(), 1);
        assert!(timers[0] > declared);
        assert_eq!(padded(&batch[timers[0]]), padded(&records[recoveries[0]]));
        assert!(
            !batch
                .iter()
                .any(|m| m.is(Opcode::CancelBuff) && padded(m) == cancel)
        );
        let ammo = u32::from(wire_id(0)) + room.world.caine_magazine(1).unwrap().instance;
        assert!(
            !batch
                .iter()
                .any(|m| m.buff_stack().is_some_and(|s| s.instance == ammo))
        );
    }
}

#[tokio::test]
async fn caine_triple_tap_after_fast_cast_expiry_omits_0445() {
    let (shared, mut caster, _, _) = caine_room();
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
    let (shared, mut caster, mut ally, _) = caine_room();
    let mut room = shared.lock().unwrap();
    let (instance, until) = once_more(&mut room);
    let mut before = room.world.caine_magazine(1).unwrap().remaining;
    while cast(&mut room, AbilitySlot::A).is_err() {
        room.tick();
        assert!(room.world.tick < until, "Triple Tap never became castable");
        before = room.world.caine_magazine(1).unwrap().remaining;
    }
    while room.world.caine_magazine(1).unwrap().remaining == before {
        room.tick();
        assert!(
            room.world.tick < until,
            "Triple Tap never spent its first round"
        );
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

/// Celeste as entity 3 (wire 1502), the actor of the recorded casts.
const CELESTE_INDEX: usize = 2;
const CELESTE_ID: u32 = 3;

fn celeste_room(
    level: u8,
) -> (
    std::sync::Arc<std::sync::Mutex<Room>>,
    [mpsc::Receiver<Delivery>; 3],
) {
    let (shared, first, ally, enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    {
        let mut room = shared.lock().unwrap();
        assert_eq!(room.world.entities[CELESTE_INDEX].id, CELESTE_ID);
        draft(&mut room, CELESTE_INDEX, "Celeste", level);
        room.world
            .entities
            .set_position(CELESTE_INDEX, Position { x: 11., y: 0. });
        room.world
            .command(CELESTE_ID, Command::Learn(AbilitySlot::A))
            .unwrap();
        room.tick();
    }
    (shared, [first, ally, enemy])
}

fn heliogenesis(room: &mut Room) -> bool {
    let target = CastTarget::Point(room.world.entities.position(5));
    let slot = AbilitySlot::A;
    room.world
        .command(CELESTE_ID, Command::Cast { slot, target })
        .is_ok()
}

fn buffs_on(records: &[Message], target: u32) -> Vec<(usize, u16)> {
    records
        .iter()
        .enumerate()
        .filter_map(|(at, m)| match m.fields().ok()? {
            Fields::BuffApplication(b) if b.prefix.target == target => {
                Some((at, b.prefix.definition))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn celeste_heliogenesis_emits_shared_attack_recovery_matching_aral_levels() {
    // 8033dd36, Celeste 1502: 0.35 s over 1.00 + 0.0227 per level.
    for (level, body) in [
        (4, "000005ded60c580b3ea7c6490100"),
        (5, "000005ded60c580b3ea448780100"),
        (6, "000005ded60c580b3ea0ef1a0100"),
        (7, "000005ded60c580b3e9db7fe0100"),
        (8, "000005ded60c580b3e9aa11f0100"),
        (9, "000005ded60c580b3e97a8a50100"),
    ] {
        let (shared, seats) = celeste_room(level);
        let mut room = shared.lock().unwrap();
        assert!(heliogenesis(&mut room));
        for _ in 0..40 {
            room.tick();
        }
        for mut rx in seats {
            let records = drain_deliveries(&mut rx);
            let recoveries = timers(&records, SHARED_ATTACK_KEY);
            assert_eq!(recoveries.len(), 1, "level {level}");
            let at = recoveries[0];
            assert_eq!(padded(&records[at]), bytes(body), "level {level}");
            // The star and its effects come first, the 0.6 s impact later.
            let star = declared_child(&records[..at], CombatChildTemplate::CelesteStar)
                .expect("star placed before the recovery");
            assert!(buffs_on(&records[..at], star).len() >= 2);
            let hit = BuffDefinition::CelesteStarHit.as_raw();
            let impacts = buffs_on(&records, 1505);
            assert!(impacts.iter().any(|&(_, def)| def == hit));
            assert!(impacts.iter().all(|&(i, def)| def != hit || i > at));
        }
    }
}

#[tokio::test]
async fn celeste_supernova_also_emits_shared_attack_recovery() {
    let (shared, mut seats) = celeste_room(4);
    let mut room = shared.lock().unwrap();
    assert!(heliogenesis(&mut room));
    for _ in 0..40 {
        room.tick();
    }
    for rx in &mut seats {
        drain_deliveries(rx);
    }
    let deadline = room.world.tick + 8 * TICK_HZ;
    while !heliogenesis(&mut room) {
        room.tick();
        assert!(room.world.tick < deadline);
    }
    for _ in 0..20 {
        room.tick();
    }
    for rx in &mut seats {
        let records = drain_deliveries(rx);
        let nova = records.iter().position(|m| {
            matches!(m.fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::CelesteSupernova.as_raw())
        });
        let recoveries = timers(&records, SHARED_ATTACK_KEY);
        assert_eq!(recoveries.len(), 1);
        assert!(nova.expect("the original star detonates") < recoveries[0]);
        assert_eq!(
            padded(&records[recoveries[0]]),
            bytes("000005ded60c580b3ea7c6490100")
        );
    }
}

/// Lance as entity 6 (wire 1505), the actor of the recorded Impales.
const LANCE_ID: u32 = 6;
const COMBAT_ROLL_KEY: u32 = 0x1dae_2aa1;

/// Impales three units towards the lane start. Heroes stand on y = 0 at
/// x = 10 and x = 12, so only a dash along that line hits them.
fn impale(rank: u8, from: Position) -> [Vec<Message>; 3] {
    let (shared, first, ally, enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Ringo.as_raw(),
        EntityTemplate::Adagio.as_raw(),
        EntityTemplate::Lance.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    assert_eq!(room.world.entities[5].id, LANCE_ID);
    room.world.entities.set_position(5, from);
    for _ in 0..rank {
        room.world
            .command(LANCE_ID, Command::Learn(AbilitySlot::A))
            .unwrap();
    }
    let slot = AbilitySlot::A;
    let target = CastTarget::Point(Position {
        x: from.x - 3.,
        ..from
    });
    room.world
        .command(LANCE_ID, Command::Cast { slot, target })
        .unwrap();
    for _ in 0..40 {
        room.tick();
    }
    let landed = room.world.entities.position(5);
    assert!(landed.x < from.x - 1., "Impale never dashed");
    [first, ally, enemy].map(|mut rx| drain_deliveries(&mut rx))
}

fn impale_roots(records: &[Message]) -> Vec<usize> {
    records
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            matches!(m.fields(), Ok(Fields::BuffApplication(b))
                if b.prefix.definition == BuffDefinition::LanceImmobilize.as_raw()
                    && b.prefix.source == u32::from(wire_id(LANCE_ID)))
        })
        .map(|(at, _)| at)
        .collect()
}

#[tokio::test]
async fn lance_impale_overdrive_hit_emits_combat_roll_cooldown_reset() {
    for records in impale(5, Position { x: 13., y: 0. }) {
        let resets = timers(&records, COMBAT_ROLL_KEY);
        assert_eq!(resets.len(), 1);
        assert_eq!(
            padded(&records[resets[0]]),
            bytes("000005e11dae2aa1000000000100")
        );
        let roots = impale_roots(&records);
        assert!(!roots.is_empty());
        assert!(roots.iter().all(|&root| root < resets[0]));
        let damage = records
            .iter()
            .position(|m| m.is(Opcode::HealthImpact))
            .expect("Impale damage");
        assert!(damage < roots[0]);
    }
}

#[tokio::test]
async fn lance_impale_rank4_or_miss_does_not_emit_combat_roll_reset() {
    for (rank, y, hits) in [(4, 0., true), (5, 4., false)] {
        for records in impale(rank, Position { x: 13., y }) {
            assert_eq!(!impale_roots(&records).is_empty(), hits, "rank {rank}");
            assert!(timers(&records, COMBAT_ROLL_KEY).is_empty());
        }
    }
}
