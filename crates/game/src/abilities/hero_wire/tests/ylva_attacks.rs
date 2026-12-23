use super::conditional_casts::tick_peers;
use super::*;
use crate::transport::recording::is_recordable_message;
use halcyon_protocol::{HealthImpactType, ImpactBody};

// 8033dd36, actor 1503. The numeric observations are deliberately independent
// of the charge state, locator hashing and projectile profile implementation.
fn check_shots(messages: &[Message]) -> Vec<u8> {
    let mut pending = None;
    let mut observed = Vec::new();
    for m in messages {
        if m.is(Opcode::PlayTargetAbility) {
            let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if play.actor == 1500 && play.target == 1505 {
                assert!(is_recordable_message(m.clone()));
                assert!(pending.replace(play.selector).is_none());
            }
        } else if let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields()
            && f.slots[0] == 14
        {
            let selector = pending
                .take()
                .expect("second projectile without a new basic");
            let expected = match selector {
                9 => (0x40ef_dd57, 192),
                10 => (0x9e45_9846, 191),
                11 => (0xe3a0_d5ba, 188),
                12 => (0xbf31_a0f8, 189),
                other => panic!("unexpected basic {other}"),
            };
            assert_eq!((f.profile_word, f.operand), expected);
            assert_eq!(f.slots, [14, 14, 19]);
            assert_eq!(f.values, [0.]);
            assert_eq!(f.padding, [0; 5]);
            assert!(is_recordable_message(m.clone()));
            observed.push(selector);
        }
    }
    assert_eq!(pending, None);
    observed
}

fn cooldowns(messages: &[Message]) -> Vec<f32> {
    messages
        .iter()
        .filter(|m| m.is(Opcode::ModifyCooldown))
        .filter_map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).ok())
        .filter(|c| c.owner == 1500 && c.key == 0x6495_08d4)
        .map(|c| c.value)
        .collect()
}

fn setup(room: &mut Room) {
    room.world
        .select_hero(0, "Ylva", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.entities.set_ability_ranks(0, [3, 1, 1]);
    room.world
        .entities
        .set_position(0, Position { x: 10., y: 0. });
    room.world
        .entities
        .set_position(5, Position { x: 14., y: 0. });
}

#[tokio::test]
async fn ylva_shots_use_one_tracked_projectile_and_spend_charge_at_release() {
    for (ticks, expected) in [(10, 10), (42, 9)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Ylva.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        setup(&mut room);
        mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
        for peer in tick_peers(&mut room, &mut owner, &mut ally, ticks) {
            assert!(cooldowns(&peer).is_empty());
        }
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let [owner, ally] = tick_peers(&mut room, &mut owner, &mut ally, 75);
        let shots = check_shots(&owner);
        assert_eq!(shots, check_shots(&ally));
        assert!(shots.len() >= 3, "{shots:?}");
        assert_eq!(shots[0], expected);
        assert!(shots[1..].contains(&11) && shots[1..].contains(&12));
        assert!(shots[1..].iter().all(|s| matches!(s, 11 | 12)));
        assert_eq!(cooldowns(&owner), [7.]);
        assert_eq!(cooldowns(&ally), [7.]);
        assert!(!room.world.cancel_ylva_charge(source));
    }
}

#[tokio::test]
async fn ylva_cancellation_and_timeout_start_one_full_cooldown() {
    for cancel in [true, false] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Ylva.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        setup(&mut room);
        room.world.entities[0].item_stats.cooldown = 0.25;
        mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
        let source = room.world.entities[0].id;
        for peer in tick_peers(&mut room, &mut owner, &mut ally, 42) {
            assert!(cooldowns(&peer).is_empty());
        }
        if cancel {
            assert!(room.world.cancel_ylva_charge(source));
            assert_eq!(
                room.world.actor_cooldowns(source).unwrap()[0],
                room.world.tick + 105
            );
        }
        for peer in tick_peers(&mut room, &mut owner, &mut ally, 90) {
            // A button press between ticks queues delivery for the next tick.
            assert_eq!(cooldowns(&peer), [if cancel { 5.2 } else { 5.25 }]);
            assert!(check_shots(&peer).is_empty());
        }
        assert!(room.world.actor_cooldowns(source).unwrap()[0] > room.world.tick);
        assert!(!room.world.cancel_ylva_charge(source));
    }
}

#[tokio::test]
async fn ylva_crystal_and_weapon_hits_share_one_arrival_and_only_full_charge_stuns() {
    use halcyon_sim::DamageSchool;
    for full in [false, true] {
        let (shared, _, _, _) =
            setup_5v5_room_with_two_peers(EntityTemplate::Ylva.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        setup(&mut room);
        mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
        let mut state = AbilityWireState::default();
        for _ in 0..if full { 42 } else { 10 } {
            mage_tick(&mut room, &mut state);
        }
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        let mut shot = None;
        let mut impacts = Vec::new();
        let mut arrivals = 0;
        for _ in 0..10 {
            let (events, _) = mage_tick(&mut room, &mut state);
            for event in events {
                match event {
                    Event::Combat(CombatEvent::Attack {
                        source: s,
                        projectile,
                        ..
                    }) if s == source => {
                        assert!(shot.replace(projectile.unwrap()).is_none());
                    }
                    Event::Combat(CombatEvent::Damage {
                        source: s,
                        projectile,
                        presentation: Some(hit),
                        ..
                    }) if s == source => {
                        assert_eq!(shot, projectile);
                        impacts.push((room.world.tick, hit.school));
                    }
                    Event::Combat(CombatEvent::ProjectileEnded {
                        source: s,
                        projectile,
                        reason,
                        ..
                    }) if s == source => {
                        assert_eq!(shot, Some(projectile));
                        assert_eq!(reason, ProjectileEnd::Arrived);
                        assert_eq!(
                            impacts,
                            [
                                (room.world.tick, DamageSchool::Crystal),
                                (room.world.tick, DamageSchool::Weapon)
                            ]
                        );
                        arrivals += 1;
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(arrivals, 1);
        assert_eq!(
            room.world
                .active_actor_buffs(target)
                .iter()
                .any(|b| b.kind == SimBuffKind::Stun),
            full
        );
    }
}

/// 8033dd36 #22805, #35963, #13404 and #42016. Only the combatants and the
/// damage are remapped, so the word, class, critical byte and padding must
/// all match the recorded frames.
#[tokio::test]
async fn ylva_charge_shot_bonus_uses_word_one_until_fully_charged() {
    const PARTIAL: [[u8; 22]; 2] = [
        [
            0x00, 0x00, 0x05, 0xde, 0x00, 0x00, 0x05, 0xdf, 0xc2, 0x14, 0x8e, 0x0d, 0x00, 0x01,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
        [
            0x00, 0x00, 0x1d, 0xec, 0x00, 0x00, 0x05, 0xdf, 0xc3, 0x0a, 0x2b, 0x2a, 0x00, 0x01,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
    ];
    const FULL: [[u8; 22]; 2] = [
        [
            0x00, 0x00, 0x05, 0xdc, 0x00, 0x00, 0x05, 0xdf, 0xc2, 0xee, 0xce, 0x54, 0x00, 0x0b,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
        [
            0x00, 0x00, 0x05, 0xde, 0x00, 0x00, 0x05, 0xdf, 0xc3, 0x24, 0xff, 0x94, 0x00, 0x0b,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
    ];
    for (ticks, recorded) in [(10, PARTIAL), (42, FULL)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Ylva.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        setup(&mut room);
        mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
        tick_peers(&mut room, &mut owner, &mut ally, ticks);
        let (source, target) = (room.world.entities[0].id, room.world.entities[5].id);
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        for sent in tick_peers(&mut room, &mut owner, &mut ally, 10) {
            let bonus: Vec<_> = sent
                .iter()
                .filter(|m| m.is(Opcode::HealthImpact))
                .filter(|m| {
                    let hit = ImpactBody::read_body(&m.body).unwrap();
                    (hit.source, hit.target) == (1500, 1505)
                        && hit.impact_type() == HealthImpactType::Crystal
                })
                .collect();
            assert_eq!(bonus.len(), 1);
            let damage = ImpactBody::read_body(&bonus[0].body).unwrap().operand;
            assert!(damage < 0.);
            for mut expected in recorded {
                expected[..4].copy_from_slice(&1505_u32.to_be_bytes());
                expected[4..8].copy_from_slice(&1500_u32.to_be_bytes());
                expected[8..12].copy_from_slice(&damage.to_be_bytes());
                assert_eq!(bonus[0].body.as_slice(), expected.as_slice());
            }
        }
    }
}
