use super::conditional_casts::tick_peers;
use super::*;

const AIM: [f32; 3] = [13., 0.125, 0.];

fn press(selector: u8) -> Message {
    // The shipped B1 is directional and C2 is a self-centred radius.
    // Neither form occurs in the four Solo/ARAL comparison samples.
    if selector == 6 {
        RequestTargetAbilityBody {
            target: u32::MAX,
            selector,
        }
        .encode_padded()
    } else {
        RequestPointAbilityBody {
            coordinates: AIM,
            selector,
        }
        .encode_padded()
    }
}

fn plays(messages: &[Message]) -> Vec<u8> {
    let mut result = Vec::new();
    for m in messages {
        if m.is(Opcode::PlayPointAbility) {
            let play = PlayPointAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if play.actor == 1500 {
                assert_eq!(play.coordinates, AIM);
                assert_ne!(play.selector, 6);
                result.push(play.selector);
            }
        } else if m.is(Opcode::PlayTargetAbility) {
            let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
            if play.actor == 1500 {
                assert_eq!((play.target, play.selector), (u32::MAX, 6));
                result.push(play.selector);
            }
        }
    }
    result
}

#[tokio::test]
async fn shin_builds_heat_and_plays_the_empowered_second_press_once_on_both_seats() {
    // A and B grant one Heat, C grants two. Wait out ordinary cooldowns
    // without injecting stacks, clearing cooldowns or synthesizing events.
    for (warmup, slot, primary, second) in [
        (&[1, 2, 1][..], AbilitySlot::A, 0, 3),
        (&[0, 2, 0][..], AbilitySlot::B, 1, 4),
        (&[0, 1, 0, 1][..], AbilitySlot::C, 2, 6),
    ] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Shin.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        let source = room.world.entities[0].id;
        room.world.entities.set_ability_ranks(0, [5, 5, 1]);
        room.world.entities.set_max_hp(5, 30_000.);
        room.world.entities.set_hp(5, 30_000.);
        for &button in warmup {
            let ready = room.world.actor_cooldowns(source).unwrap()[usize::from(button)];
            let delay = ready.saturating_sub(room.world.tick);
            tick_peers(&mut room, &mut owner, &mut ally, delay as usize);
            room.receive(0, 1, press(button)).unwrap();
            for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
                assert_eq!(plays(&batch), [button]);
                assert!(!batch.iter().any(|m| m.is(Opcode::OverrideAbility)));
            }
        }
        room.receive(0, 1, press(primary)).unwrap();
        for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
            assert_eq!(plays(&batch), [primary]);
            let overrides: Vec<_> = batch
                .iter()
                .filter(|m| m.is(Opcode::OverrideAbility))
                .map(|m| OverrideAbilityBody::read_body(&m.body).unwrap())
                .map(|b| (b.actor, b.key, b.replacement))
                .collect();
            assert_eq!(overrides, [(1500, u32::from(primary), u32::from(second))]);
        }
        assert!(
            room.world
                .actor_ability_recast_stage(source, slot)
                .is_some()
        );
        let hp = room.world.entities.hp(5);
        room.receive(0, 1, press(second)).unwrap();
        for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
            assert_eq!(plays(&batch), [second]);
            let clears: Vec<_> = batch
                .iter()
                .filter(|m| m.is(Opcode::ClearAbilityOverride))
                .map(|m| ClearAbilityOverrideBody::read_body(&m.body).unwrap())
                .map(|b| (b.actor, b.key))
                .collect();
            assert_eq!(clears, [(1500, u32::from(primary))]);
            assert!(!batch.iter().any(|m| m.is(Opcode::OverrideAbility)));
            assert_eq!(
                batch
                    .iter()
                    .filter_map(|m| m.play_pfx_at_location())
                    .filter(|p| p.effect_key == EFFECT_SHIN_C2_CAST)
                    .count(),
                usize::from(slot == AbilitySlot::C)
            );
        }
        assert!(room.world.entities.hp(5) < hp);
        assert!(
            room.world
                .actor_ability_recast_stage(source, slot)
                .is_none()
        );
        room.receive(0, 1, press(second)).unwrap();
        for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
            assert!(plays(&batch).is_empty());
        }
    }
}

#[tokio::test]
async fn shin_cannot_play_a_second_stage_before_the_empowered_cast() {
    for second in [3, 4, 6] {
        let (shared, mut owner, mut ally, _enemy) =
            setup_5v5_room_with_two_peers(EntityTemplate::Shin.as_raw(), 244, 243);
        let mut room = shared.lock().unwrap();
        room.world.entities.set_ability_ranks(0, [1, 1, 1]);
        let source = room.world.entities[0].id;
        let cooldowns = room.world.actor_cooldowns(source);
        assert!(room.receive(0, 1, press(second)).unwrap().is_empty());
        assert!(room.seats[0].native_abilities.catalog_cast.is_none());
        for batch in tick_peers(&mut room, &mut owner, &mut ally, 8) {
            assert!(plays(&batch).is_empty());
        }
        assert_eq!(room.world.actor_cooldowns(source), cooldowns);
        assert_eq!(room.world.entities.hp(5), 3000.);
    }
}
