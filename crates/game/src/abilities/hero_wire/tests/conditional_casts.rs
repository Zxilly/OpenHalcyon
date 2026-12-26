//! Client requests through the room, including the confirming seat and a visible ally.
use super::*;
use halcyon_protocol::{CancelAbilityBody, RequestCancelAbilityBody};

pub(super) fn tick_peers(
    room: &mut Room,
    owner: &mut mpsc::Receiver<Delivery>,
    ally: &mut mpsc::Receiver<Delivery>,
    ticks: usize,
) -> [Vec<Message>; 2] {
    let mut result = [Vec::new(), Vec::new()];
    for _ in 0..ticks {
        room.tick();
        result[0].extend(drain_deliveries(owner));
        result[1].extend(drain_deliveries(ally));
    }
    result
}

#[tokio::test]
async fn blitz_devour_updates_the_victim_between_swallow_and_release() {
    use halcyon_sim::LifecycleEvent;

    let (shared, _owner, _ally, _enemy) = setup_room_with_two_peers(
        KnownQueue::BlitzBotsSolo,
        EntityTemplate::Grumpjaw.as_raw(),
        EntityTemplate::Flicker.as_raw(),
        EntityTemplate::Tony.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    room.world.entities.set_ability_ranks(0, [1, 1, 1]);
    let victim = room.world.entities[3].id;
    mage_cast(&mut room, AbilitySlot::C, CastTarget::Entity(victim));
    let mut swallowed = false;
    for _ in 0..TICK_HZ * 2 {
        let events = room.world.step();
        let Some(position) = events.iter().find_map(|e| match e {
            Event::Lifecycle(LifecycleEvent::Move { id, position }) if *id == victim => {
                Some(*position)
            }
            _ => None,
        }) else {
            continue;
        };
        let plan = contacts::Plan::prepare(&mut room, &events);
        let mut out = Vec::new();
        let mut view = std::mem::take(&mut room.scene_views[0]);
        for step in plan.iter() {
            if let contacts::Step::Project(p) = step {
                p.seat(&room.world, &mut view, 0, Some(1), |_| true, &mut out);
            }
        }
        room.scene_views[0] = view;
        let correction = Message::position(wire_id(victim), position.x, position.y);
        if swallowed {
            assert!(out.contains(&correction), "{out:?}");
            return;
        }
        assert!(events.iter().any(|event| matches!(event,
            Event::Combat(CombatEvent::ForcedMove { actor, kind: halcyon_sim::ForcedMoveKind::Blink, .. })
                if *actor == victim)));
        assert!(!out.contains(&correction));
        swallowed = true;
        room.world.entities.set_position(
            0,
            Position {
                x: position.x - 0.8,
                ..position
            },
        );
    }
    panic!("expected the initial swallow and a carried step");
}

#[tokio::test]
async fn catherine_self_buffs_continue_the_walk_on_both_seats() {
    use halcyon_protocol::StopActorBody;
    use halcyon_sim::Command;

    for slot in ALL_SLOTS {
        let (shared, mut owner, mut ally, _enemy) = setup_5v5_room_with_two_peers(
            EntityTemplate::Catherine.as_raw(),
            EntityTemplate::Glaive.as_raw(),
            EntityTemplate::Sayoc.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let caster = room.world.entities[0].id;
        // Walk away from the other two heroes so collision avoidance does
        // not stop the path independently of the cast.
        let goal = Position { x: 10., y: 9. };
        let walk = Command::MoveTo(goal);
        let start = room.world.entities.position(0);
        room.world.command(caster, walk).unwrap();
        tick_peers(&mut room, &mut owner, &mut ally, 12);
        let before = room.world.entities.position(0);
        assert!(before.y > start.y);
        // The direct sim command bypasses the client's route request. Give
        // both projectors the same outstanding destination before casting.
        let tick = room.world.tick;
        for view in &mut room.scene_views[..2] {
            assert!(view.movement.record_move_request(caster, goal, tick, false));
        }
        let tremor = slot == AbilitySlot::C;
        let target = if tremor {
            CastTarget::Point(room.world.entities.position(5))
        } else {
            CastTarget::SelfCast
        };
        mage_cast(&mut room, slot, target);
        let batches = tick_peers(&mut room, &mut owner, &mut ally, 1);
        assert_eq!(
            room.world.entities.order(0),
            if tremor { Command::Stop } else { walk }
        );
        assert_eq!(
            room.world.entities.position(0).y > before.y,
            !tremor,
            "{slot:?}"
        );
        for (seat, batch) in batches.into_iter().enumerate() {
            let stopped = batch.iter().any(|m| {
                m.is(Opcode::StopActor)
                    && StopActorBody::read_exact_or_padded(&m.body).is_ok_and(|s| s.actor == 1500)
            });
            assert_eq!(stopped, tremor, "{slot:?} seat {seat}: {batch:?}");
            if !tremor {
                assert!(batch.iter().any(|m| {
                    m.is(Opcode::PlayTargetAbility)
                        && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|play| play.actor == 1500)
                }));
            }
        }
    }
}

#[tokio::test]
async fn catherine_can_keep_chasing_during_self_buffs() {
    use halcyon_sim::Command;

    for slot in [AbilitySlot::A, AbilitySlot::B] {
        let (shared, mut owner, mut ally, _enemy) = setup_5v5_room_with_two_peers(
            EntityTemplate::Catherine.as_raw(),
            EntityTemplate::Glaive.as_raw(),
            EntityTemplate::Sayoc.as_raw(),
        );
        let mut room = shared.lock().unwrap();
        // The peer fixture swaps templates without loading melee stats.
        room.world
            .select_hero(0, "Catherine", halcyon_data::GameData::builtin())
            .unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        room.world
            .entities
            .set_position(5, Position { x: 10., y: 7. });
        tick_peers(&mut room, &mut owner, &mut ally, 1);
        let caster = room.world.entities[0].id;
        let chase = Command::Attack(room.world.entities[5].id);
        room.world.command(caster, chase).unwrap();
        let before = room.world.entities.position(0);
        mage_cast(&mut room, slot, CastTarget::SelfCast);
        tick_peers(&mut room, &mut owner, &mut ally, 1);
        assert_eq!(room.world.entities.order(0), chase);
        assert!(room.world.entities.position(0).y > before.y);
    }
}

#[tokio::test]
async fn celeste_bot_plays_each_released_cast_once_on_both_seats() {
    // ARAL 01 point plays #3489, #3682 and #17325.
    for (slot, selector) in ALL_SLOTS.into_iter().zip([0, 1, 2]) {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Celeste.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [3, 1, 1]);
        let aim = room.world.entities.position(5);
        mage_cast(&mut room, slot, CastTarget::Point(aim));
        for peer in tick_peers(&mut room, &mut owner, &mut ally, 24) {
            let plays: Vec<_> = peer
                .iter()
                .filter(|m| m.is(Opcode::PlayPointAbility))
                .map(|m| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|play| play.actor == 1500)
                .map(|play| play.selector)
                .collect();
            assert_eq!(plays, [selector], "{slot:?}");
        }
    }
}

#[tokio::test]
async fn celeste_queen_t3_uses_the_recorded_locator_on_both_hands_and_both_seats() {
    // ARAL 8033dd36: 03F3(template 285, skin c860f103), 22 shots after
    // selector 7 and 13 after selector 8. The default rig stays unchanged.
    for (skin, locator) in [(0xc860_f103, 0x4620_047c), (0x01df_88f9, 0x6b4d_121e)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Celeste.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world
            .select_hero(0, "Celeste", halcyon_data::GameData::builtin())
            .unwrap();
        room.picks[0].skin = skin;
        let source = room.world.entities[0].id;
        let target = room.world.entities[5].id;
        room.world
            .command(source, halcyon_sim::Command::Attack(target))
            .unwrap();
        for peer in tick_peers(&mut room, &mut owner, &mut ally, 60) {
            let mut shots = 0;
            for m in peer {
                if let Ok(Fields::Projectile(ProjectileAction::FireTracked(f))) = m.fields()
                    && f.slots[0] == 14
                {
                    assert_eq!((f.profile_word, f.operand), (locator, 16));
                    assert!(crate::transport::recording::is_recordable_message(
                        m.clone()
                    ));
                    shots += 1;
                }
            }
            assert!(shots >= 2);
        }
    }
}

#[tokio::test]
async fn idris_shroudstep_sends_the_dash_pair_or_one_blink_on_both_seats() {
    // ARAL 01, Idris 1500. The two point plays share the exact aim, including Y.
    let aim = [0xc1b710f5, 0x3cac83c9, 0xbea6be1c].map(f32::from_bits);
    for (weapon, crystal, expected) in [
        (false, 0., &[0, 1][..]),
        (false, 100., &[0, 1]),
        (true, 0., &[2]),
        (true, 100., &[2]),
    ] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Idris.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        if weapon {
            let caster = room.world.entities[0].id;
            let spawn = room.world.entities.position(2);
            room.world.entities.set_position(0, spawn);
            room.world.entities.set_gold(0, 10_000);
            room.world
                .purchase(caster, halcyon_sim::BasicItem::Sorrowblade)
                .unwrap();
        }
        room.world.entities[0].item_stats.crystal = crystal;
        room.world.entities.set_position(
            0,
            Position {
                x: aim[0] + 3.,
                y: aim[2],
            },
        );
        tick_peers(&mut room, &mut owner, &mut ally, 1);
        let request = RequestPointAbilityBody {
            coordinates: aim,
            selector: 0,
        }
        .encode_padded();
        room.receive(0, 1, request).unwrap();
        for messages in tick_peers(&mut room, &mut owner, &mut ally, 12) {
            let plays: Vec<_> = messages
                .iter()
                .filter(|m| m.is(Opcode::PlayPointAbility))
                .map(|m| PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|play| play.actor == 1500)
                .map(|play| {
                    assert_eq!(play.coordinates, aim);
                    play.selector
                })
                .collect();
            assert_eq!(plays, expected, "WP {weapon}, CP {crystal}");
        }
    }
}

#[tokio::test]
async fn skye_ult_only_reports_multiple_charges_with_raining_death() {
    let template = EntityTemplate::Skye.as_raw();
    let key = halcyon_data::fnv1a_32_const("Ability__Skye__C");
    let selector = catalog::primary_selector(template, AbilitySlot::C).unwrap();
    let charges = |batch: &[Message]| {
        batch
            .iter()
            .filter(|m| m.is(Opcode::ModifyAbilityCharges))
            .map(|m| ModifyAbilityChargesBody::read_exact_or_padded(&m.body).unwrap())
            .filter(|c| c.owner == 1500 && c.ability_slot == u32::from(selector))
            .map(|c| c.operand)
            .collect::<Vec<_>>()
    };
    let cooldown = |batch: &[Message]| {
        batch
            .iter()
            .filter(|m| m.is(Opcode::ModifyCooldown))
            .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
            .find(|cd| cd.owner == 1500 && cd.key == key)
            .unwrap()
            .value
    };
    for talent in [false, true] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_room_with_two_peers(KnownQueue::BlitzBotsSolo, template, 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        let enemy = room.world.entities[3].id;
        room.world.entities.set_ability_ranks(0, [1, 1, 3]);
        if talent {
            room.world
                .set_named_talent(
                    source,
                    Some((
                        "Talent_Skye_RainingDeath",
                        std::num::NonZeroU8::new(1).unwrap(),
                    )),
                    halcyon_data::GameData::builtin(),
                )
                .unwrap();
        }
        assert_eq!(
            room.world.ability_charge_capacity(source, AbilitySlot::C),
            Some(if talent { 2 } else { 1 })
        );
        room.world
            .command(source, halcyon_sim::Command::Attack(enemy))
            .unwrap();
        tick_peers(&mut room, &mut owner, &mut ally, 20);
        let aim = room.world.entities.position(3);
        mage_cast(&mut room, AbilitySlot::C, CastTarget::Point(aim));
        let batches = tick_peers(&mut room, &mut owner, &mut ally, 7);
        let (available, remaining) = room
            .world
            .ability_charge_state(source, AbilitySlot::C)
            .unwrap();
        assert_eq!(available, u8::from(talent));
        for batch in &batches {
            assert_eq!(charges(batch), talent.then_some(1).as_slice());
            let sent = cooldown(batch);
            if !talent {
                assert!(sent >= remaining as f32 / TICK_HZ as f32 && sent > 10.);
            }
        }
        let mut resume = vec![];
        super::super::resume_owner(&room.world, 0, room.world.tick - 1, &mut resume);
        assert_eq!(charges(&resume), talent.then_some(1).as_slice());
        assert_eq!(cooldown(&resume), remaining as f32 / TICK_HZ as f32);
    }
}

#[tokio::test]
async fn viola_moving_ally_release_matches_charges_and_cooldown_for_both_peers() {
    // Local Blitz, 162.65 s: the ally was ~11.9 units away when Viola A released.
    // The accepted cast used to send the 3 s recharge time and spend no charge.
    const VIOLA_A: u32 = 0x16fa_5609;
    for (distance, released) in [(11.9, true), (13.26, false)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Viola.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [5, 0, 0]);
        let source = room.world.entities[0].id;
        let target = room.world.entities[1].id;
        let origin = room.world.entities.position(0);
        let at = |distance| Position {
            x: origin.x + distance,
            y: origin.y,
        };
        room.world.entities.set_position(1, at(11.75));
        tick_peers(&mut room, &mut owner, &mut ally, 1);
        assert_eq!(room.world.kit_ammo(source, AbilitySlot::A), 2);
        mage_cast(&mut room, AbilitySlot::A, CastTarget::Entity(target));
        room.world.entities.set_position(1, at(distance));
        let batches = tick_peers(&mut room, &mut owner, &mut ally, 1);
        assert_eq!(
            room.world.kit_ammo(source, AbilitySlot::A),
            if released { 1 } else { 2 }
        );
        for batch in batches {
            let charges: Vec<_> = batch
                .iter()
                .filter(|m| m.is(Opcode::ModifyAbilityCharges))
                .map(|m| ModifyAbilityChargesBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|c| c.owner == 1500 && c.ability_slot == 0)
                .map(|c| (c.operand, c.mode))
                .collect();
            let cooldowns: Vec<_> = batch
                .iter()
                .filter(|m| m.is(Opcode::ModifyCooldown))
                .map(|m| ModifyCooldownBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|cd| cd.owner == 1500 && cd.key == VIOLA_A)
                .map(|cd| (cd.value, cd.cooldown_mode()))
                .collect();
            assert_eq!(
                batch.iter().any(|m| matches!(m.fields(),
                    Ok(Fields::BuffApplication(b)) if b.prefix.target == 1500
                        && b.prefix.definition == BuffDefinition::ViolaHarmonyNotes.as_raw()
                )),
                released
            );
            assert_eq!(
                batch.iter().any(|m| m.is(Opcode::CancelAbility)
                    && CancelAbilityBody::read_exact_or_padded(&m.body)
                        .is_ok_and(|c| c.actor == 1500 && c.reference == 0)),
                !released
            );
            if released {
                assert_eq!(charges, [(1, 1)]);
                assert_eq!(cooldowns, [(0.3, Some(CooldownMode::Set))]);
                assert!(batch.iter().any(|m| {
                    m.is(Opcode::PlayPointAbility)
                        && PlayPointAbilityBody::read_exact_or_padded(&m.body)
                            .is_ok_and(|play| play.actor == 1500 && play.selector == 0)
                }));
            } else {
                assert!(charges.is_empty() && cooldowns.is_empty());
            }
        }
    }
}

#[tokio::test]
async fn viola_primary_request_plays_the_current_chord_only_after_three_notes() {
    // Build AAA, then roll the same notes through AAB, ABB and BBB.
    for (extra_notes, expected) in [(0, 3), (1, 4), (2, 5), (3, 6)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Viola.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_max_hp(0, 30_000.);
        room.world.entities.set_hp(0, 30_000.);
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let song = RequestTargetAbilityBody {
            target: u32::MAX,
            selector: 3,
        }
        .encode_padded();
        for index in 0..3 + extra_notes {
            if index == 2 {
                assert!(room.receive(0, 1, song.clone()).unwrap().is_empty());
                assert!(room.seats[0].native_abilities.catalog_cast.is_none());
            }
            let note = RequestPointAbilityBody {
                coordinates: [12., 0., 0.],
                selector: u8::from(index >= 3),
            }
            .encode_padded();
            room.receive(0, 1, note).unwrap();
            tick_peers(&mut room, &mut owner, &mut ally, 85);
        }
        let source = room.world.entities[0].id;
        assert_eq!(room.world.viola_song_selector(source), Some(expected));
        room.receive(0, 1, song).unwrap();
        for messages in tick_peers(&mut room, &mut owner, &mut ally, 12) {
            let plays: Vec<_> = messages
                .iter()
                .filter(|m| m.is(Opcode::PlayTargetAbility))
                .map(|m| PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|play| play.actor == 1500)
                .map(|play| (play.target, play.selector))
                .collect();
            assert_eq!(plays, [(u32::MAX, expected)]);
        }
        assert_eq!(room.world.viola_song_selector(source), None);
    }
}

#[tokio::test]
async fn saw_b_cancel_stops_suppressing_fire_for_caster_and_witness() {
    for (explicit, cancel_tick) in [(false, 12), (true, 12), (false, 3), (true, 0)] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Saw.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let request = RequestPointAbilityBody {
            coordinates: [13., 0., 0.],
            selector: 2,
        }
        .encode_padded();
        room.receive(0, 1, request).unwrap();
        let other = RequestCancelAbilityBody {
            ability_slot: 1,
            cancel_flag: 0,
        }
        .encode_padded();
        assert!(room.receive(0, 1, other).unwrap().is_empty());
        let bullet = |m: &Message| {
            m.is(Opcode::FireDirectedProjectile)
                && matches!(ProjectileAction::read_body(Opcode::FireDirectedProjectile, &m.body),
                Some(ProjectileAction::FireDirected(f)) if f.operand == 101)
        };
        for messages in tick_peers(&mut room, &mut owner, &mut ally, cancel_tick) {
            assert_eq!(messages.iter().any(bullet), cancel_tick == 12);
        }
        let hp = room.world.entities.hp(5);
        assert_eq!(hp < 3000., cancel_tick == 12);
        let cancel = if explicit {
            RequestCancelAbilityBody {
                ability_slot: 2,
                cancel_flag: 0,
            }
            .encode_padded()
        } else {
            RequestTargetAbilityBody {
                target: u32::MAX,
                selector: 4,
            }
            .encode_padded()
        };
        let replies = room.receive(0, 1, cancel.clone()).unwrap();
        assert!(room.receive(0, 1, cancel).unwrap().is_empty());
        let [mut owner_messages, ally_messages] = tick_peers(&mut room, &mut owner, &mut ally, 44);
        assert_eq!(room.world.entities.hp(5), hp, "damage after cancel");
        owner_messages.extend(replies);
        for messages in [owner_messages, ally_messages] {
            assert!(!messages.iter().any(bullet));
            assert!(!messages.iter().any(|m| {
                m.is(Opcode::PlayPointAbility)
                    && PlayPointAbilityBody::read_body(&m.body)
                        .is_ok_and(|play| play.actor == 1500 && play.selector == 2)
            }));
            let cancellations: Vec<_> = messages
                .iter()
                .filter(|m| m.is(Opcode::CancelAbility))
                .map(|m| CancelAbilityBody::read_exact_or_padded(&m.body).unwrap())
                .filter(|body| body.actor == 1500)
                .map(|body| (body.reference, body.cancel_shared))
                .collect();
            assert_eq!(cancellations, [if explicit { (2, 0) } else { (4, 1) }]);
        }
    }
}
