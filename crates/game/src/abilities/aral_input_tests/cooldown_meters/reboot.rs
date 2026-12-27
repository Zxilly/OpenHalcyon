use super::*;
use crate::modes::aral;
use crate::transport::recording::{is_recordable_message, keyframe::Snapshot};
use halcyon_protocol::{BuffDefinition, BuffPrefix, Fields, InitCooldownBody, ModifyCooldownBody};
use halcyon_sim::{AbilitySlot, AlphaRebootTimer, Command, ProgressionEvent};

fn reboot_effects(messages: &[Message]) -> Vec<BuffPrefix> {
    messages
        .iter()
        .filter_map(|m| {
            let Fields::BuffApplication(b) = m.fields().ok()? else {
                return None;
            };
            (b.prefix.target == 1500
                && matches!(
                    BuffDefinition::from_raw(b.prefix.definition),
                    Some(BuffDefinition::Rebooting | BuffDefinition::RebootCooldown)
                ))
            .then_some(b.prefix)
        })
        .collect()
}

fn reboot_timers(messages: &[Message]) -> Vec<InitCooldownBody> {
    messages
        .iter()
        .filter(|m| m.is(Opcode::InitCooldown))
        .filter_map(|m| InitCooldownBody::read_exact_or_padded(&m.body).ok())
        .filter(|row| row.owner == 1500 && row.key == cooldowns::ALPHA_REBOOT_KEY)
        .collect()
}

fn resume(room: &mut Room, seat: usize) -> Vec<Message> {
    let team = room.world.entities[seat].team;
    let mut opening = aral::opening(room, seat, Some(team));
    room.ability_wire
        .append_reconnect_frames(&room.world, team, &mut opening);
    assert!(!opening.iter().any(|message| {
        if let Some(r) = ResourceChange::read(message) {
            return r.actor == 1500
                && matches!(
                    r.resource(),
                    ActorResource::Hp | ActorResource::SecondaryResource
                );
        }
        message.is(Opcode::ModifyCooldown)
            && ModifyCooldownBody::read_exact_or_padded(&message.body).is_ok_and(|r| {
                r.owner == 1500
                    && [cooldowns::ALPHA_REBOOT_KEY, 0xb5dc_2aea, 0xb4dc_2957].contains(&r.key)
            })
    }));
    opening
}

fn drain(rx: &mut mpsc::Receiver<Delivery>) -> Vec<Message> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .flat_map(Delivery::into_records)
        .collect()
}

fn attack(room: &mut Room, rx: &mut mpsc::Receiver<Delivery>, destroyed: bool) -> Vec<Message> {
    room.world.command(2, Command::Attack(1)).unwrap();
    for _ in 0..50 {
        room.world.entities.set_hp(0, 1.);
        room.tick();
        let messages = drain(rx);
        if room
            .world
            .alpha_reboot_timer(1)
            .is_some_and(|phase| matches!(phase, AlphaRebootTimer::Recharging { .. }) == destroyed)
        {
            room.world.command(2, Command::Stop).unwrap();
            return messages;
        }
    }
    panic!("opponent failed to trigger reboot transition, destroyed={destroyed}");
}

fn check_hero_meter(room: &Room, opening: &[Message]) {
    let spawn = opening
        .iter()
        .filter(|m| m.is(Opcode::HeroSpawn))
        .filter_map(|m| HeroSpawnBody::read_unpadded_or_padded(&m.body).ok())
        .find(|hero| hero.actor == 1500)
        .unwrap();
    let (current, max) = room.world.actor_secondary_resource(1).unwrap();
    assert_eq!((spawn.alt_energy, spawn.max_alt_energy), (current, max));
    assert_eq!(spawn.hp, room.world.entities.hp(0));
}

#[tokio::test]
async fn reboot_rejoin_after_lethal_and_recovery_or_death_never_replays_the_transition() {
    for destroyed in [false, true] {
        aral_with_opponent(
            EntityTemplate::Alpha,
            Some(EntityTemplate::Blackfeather),
            |room, rx| {
                room.world
                    .entities
                    .set_position(1, Position { x: 1., y: 4. });
                let started = attack(room, rx, false);
                let first = reboot_effects(&started);
                assert_eq!(first.len(), 1);
                assert_eq!(first[0].definition, BuffDefinition::Rebooting.as_raw());
                let mut pulses = 0;
                for _ in 0..9 {
                    room.tick();
                    for r in drain(rx).iter().filter_map(ResourceChange::read) {
                        if r.actor == 1500 && r.resource() == ActorResource::SecondaryResource {
                            assert_eq!((r.set_mode, r.value.to_bits()), (0, 0xc036_db6e));
                            pulses += 1;
                        }
                    }
                }
                assert_eq!(pulses, 4);
                let active = resume(room, 0);
                check_hero_meter(room, &active);
                assert_eq!(
                    active.iter().filter(|m| m.is(Opcode::ActorUndead)).count(),
                    1
                );
                assert!(reboot_timers(&active).is_empty());
                let mut expected = first[0];
                expected.duration_bits = BuffPrefix::truncated_duration_bits(3.05);
                assert_eq!(reboot_effects(&active), [expected]);
                assert!(room.world.visible_index(1, 0));
                assert_eq!(reboot_effects(&resume(room, 1)), [expected]);

                let transition = if destroyed {
                    attack(room, rx, true)
                } else {
                    for _ in 0..60 {
                        room.tick();
                        drain(rx);
                    }
                    room.tick();
                    drain(rx)
                };
                let applied = reboot_effects(&transition);
                assert_eq!(applied.len(), 1, "destroyed={destroyed}");
                assert_eq!(
                    applied[0].definition,
                    BuffDefinition::RebootCooldown.as_raw()
                );
                assert_ne!(first[0].instance, applied[0].instance);
                assert_eq!(room.world.entities.hp(0) <= 0., destroyed);
                let mut updates = 0;
                for _ in 0..7 {
                    room.tick();
                    for r in drain(rx).iter().filter_map(ResourceChange::read) {
                        if r.actor == 1500 && r.resource() == ActorResource::SecondaryResource {
                            assert_eq!(
                                (r.set_mode, r.value),
                                (1, room.world.actor_secondary_resource(1).unwrap().0)
                            );
                            updates += 1;
                        }
                    }
                }
                assert_eq!(updates, 3, "destroyed={destroyed}");
                let recharge = resume(room, 0);
                check_hero_meter(room, &recharge);
                let row = cooldowns::alpha_reboot_timer(1500, 84.65);
                assert_eq!(reboot_timers(&recharge), [row]);
                let mut expected = applied[0];
                expected.duration_bits = BuffPrefix::truncated_duration_bits(row.value);
                assert_eq!(reboot_effects(&recharge), [expected]);
                assert!(!recharge.iter().any(|m| m.is(Opcode::ActorUndead)));
                assert!(is_recordable_message(row.encode()));
                // The viewer may have lost the entire reboot. Seed from the
                // simulation at the same boundary even if the old 683 is stale.
                let seek = Snapshot::capture(room, 0, room.world.tick).render_observed(&started);
                assert_eq!(reboot_timers(&seek), [row]);
                assert_eq!(reboot_effects(&seek), [expected]);
                assert!(!seek.iter().any(|m| m.is(Opcode::ActorUndead)));
                let home = room.world.aral_hero_pad(1).unwrap();
                room.world.entities.set_position(0, home);
                assert!(!room.world.visible_index(1, 0) || destroyed);
                let hidden = resume(room, 1);
                assert!(reboot_timers(&hidden).is_empty());
                assert!(reboot_effects(&hidden).is_empty());
                room.world.tick += 85 * TICK_HZ;
                let expired = resume(room, 0);
                assert!(reboot_timers(&expired).is_empty());
                assert!(reboot_effects(&expired).is_empty());
            },
        );
    }
}

fn learn_c(room: &mut Room) -> Vec<Message> {
    room.world.entities.set_skill_points(0, 1);
    room.receive(
        0,
        0,
        RequestUpgradeAbilityBody {
            ability_slot: AbilitySlot::C as u8,
        }
        .encode_padded(),
    )
    .unwrap()
}

/// `0428` Set rows for C and `0441` rows, in the order they were sent.
fn recharge_sync(messages: &[Message]) -> Vec<(Opcode, u32, f32)> {
    messages
        .iter()
        .filter_map(|m| {
            if m.is(Opcode::ModifyCooldown) {
                let row = ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap();
                return (row.owner == 1500 && row.key == 0xb3dc_27c4).then(|| {
                    assert_eq!(row.mode, halcyon_protocol::CooldownMode::Set as u8);
                    (Opcode::ModifyCooldown, row.key, row.value)
                });
            }
            let mutation = m.buff_mutation()?;
            let halcyon_protocol::BuffChange::Duration(seconds) = mutation.change else {
                return None;
            };
            (mutation.target == 1500).then_some((
                Opcode::ModifyBuffDuration,
                mutation.instance,
                seconds,
            ))
        })
        .collect()
}

fn recharging(room: &Room) -> f32 {
    match room.world.alpha_reboot_timer(1) {
        Some(AlphaRebootTimer::Recharging { remaining, .. }) => remaining,
        _ => panic!("reboot is not recharging"),
    }
}

#[tokio::test]
async fn alpha_learn_c_while_reboot_recharging_syncs_c_cooldown_and_684_duration() {
    aral_with_opponent(
        EntityTemplate::Alpha,
        Some(EntityTemplate::Blackfeather),
        |room, rx| {
            room.world.entities.set_level(0, 12);
            room.world.entities.set_ability_ranks(0, [1, 1, 1]);
            room.world
                .entities
                .set_position(1, Position { x: 1., y: 4. });
            attack(room, rx, false);
            let mut opponent = fields::watch_from(room, 1);
            let mut teammate = fields::watch_from(room, 2);
            let mut transition = vec![];
            for _ in 0..70 {
                room.tick();
                transition.extend(drain(rx));
            }
            let applied = reboot_effects(&transition);
            assert_eq!(applied.len(), 1);
            assert_eq!(
                applied[0].definition,
                BuffDefinition::RebootCooldown.as_raw()
            );
            let expected = |remaining| {
                [
                    (Opcode::ModifyCooldown, 0xb3dc_27c4, remaining),
                    (Opcode::ModifyBuffDuration, applied[0].instance, remaining),
                ]
            };

            assert_eq!(reboot_effects(&drain(&mut opponent)), applied);
            assert_eq!(reboot_effects(&drain(&mut teammate)), applied);
            let mut late = fields::watch_from(room, 3);
            room.visible[1].remove(&1);
            let reply = learn_c(room);
            assert_eq!(reply.len(), 4);
            assert!(reply[1].is(Opcode::GrantAbility));
            assert_eq!(recharge_sync(&reply[2..]), expected(recharging(room)));
            assert_eq!(room.world.entities.ability_ranks(0)[2], 2);
            assert_eq!(drain(&mut teammate), reply);
            assert_eq!(drain(&mut opponent), reply[..2]);
            assert_eq!(drain(&mut late), reply[..2]);

            // An AI player's level-up takes the event path.
            drain(rx);
            room.visible[1].insert(1);
            crate::abilities::legacy::learned::publish(
                room,
                &[ProgressionEvent::Learned {
                    source: 1,
                    slot: AbilitySlot::C,
                }
                .into()],
            );
            assert_eq!(recharge_sync(&drain(rx)), expected(recharging(room)));
            assert_eq!(drain(&mut teammate), reply[1..]);
            assert_eq!(drain(&mut opponent), reply[1..]);
            assert_eq!(drain(&mut late), reply[1..3]);
        },
    );
}

#[tokio::test]
async fn alpha_learn_c_while_reboot_ready_emits_no_sync_packets() {
    for rebooting in [false, true] {
        aral_with_opponent(
            EntityTemplate::Alpha,
            Some(EntityTemplate::Blackfeather),
            |room, rx| {
                room.world.entities.set_level(0, 12);
                room.world.entities.set_ability_ranks(0, [1, 1, 1]);
                if rebooting {
                    room.world
                        .entities
                        .set_position(1, Position { x: 1., y: 4. });
                    attack(room, rx, false);
                }
                assert_eq!(
                    matches!(
                        room.world.alpha_reboot_timer(1),
                        Some(AlphaRebootTimer::Rebooting { .. })
                    ),
                    rebooting
                );
                let reply = learn_c(room);
                if rebooting {
                    // The rank-up itself is refused until the reboot ends.
                    assert!(reply.is_empty());
                } else {
                    assert_eq!(reply.len(), 2);
                    assert!(reply[1].is(Opcode::GrantAbility));
                }
            },
        );
    }
}
