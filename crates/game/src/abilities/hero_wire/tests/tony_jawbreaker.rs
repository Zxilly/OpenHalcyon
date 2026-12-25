//! CE Solo c65272bb 48.401..50.451s: three empowered punches, each with its
//! hit and the change to the next punch in the packet group of its play.
use super::conditional_casts::tick_peers;
use super::*;
use halcyon_protocol::ImpactBody;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Play(u8),
    /// Damage word and type.
    Hit(u16, u8),
    Buff(u16),
    Clear(u32),
    Override(u32, u32),
}

fn step(m: &Message, target: u32) -> Option<Step> {
    const TONY: u32 = 1500;
    if m.is(Opcode::PlayTargetAbility) {
        let play = PlayTargetAbilityBody::read_exact_or_padded(&m.body).unwrap();
        return (play.actor == TONY && play.target == target).then_some(Step::Play(play.selector));
    }
    if m.is(Opcode::HealthImpact) {
        let hit = ImpactBody::read_body(&m.body).unwrap();
        return ((hit.source, hit.target) == (TONY, target))
            .then_some(Step::Hit(hit.word, hit.byte));
    }
    if m.is(Opcode::ClearAbilityOverride) {
        let body = ClearAbilityOverrideBody::read_exact_or_padded(&m.body).unwrap();
        return (body.actor == TONY).then_some(Step::Clear(body.key));
    }
    if m.is(Opcode::OverrideAbility) {
        let body = OverrideAbilityBody::read_exact_or_padded(&m.body).unwrap();
        return (body.actor == TONY).then_some(Step::Override(body.key, body.replacement));
    }
    match m.fields() {
        Ok(Fields::BuffApplication(b))
            if b.prefix.source == TONY && [TONY, target].contains(&b.prefix.target) =>
        {
            let definition = b.prefix.definition;
            [
                BuffDefinition::Stunned as u16,
                BuffDefinition::TonyAChargedAttack2 as u16,
                BuffDefinition::TonyAChargedAttack3 as u16,
            ]
            .contains(&definition)
            .then_some(Step::Buff(definition))
        }
        _ => None,
    }
}

#[tokio::test]
async fn jawbreaker_punches_send_their_hit_and_next_stage_with_the_play() {
    let (shared, mut owner, mut ally, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Tony.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    // The template swap keeps the default hero's reach. With the punch range
    // bonus that would be a projectile attack.
    room.world
        .select_hero(0, "Tony", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let mut near = room.world.entities.position(0);
    near.x += 1.5;
    room.world.entities.set_position(5, near);
    room.world.entities.set_hp(5, 5000.);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
    tick_peers(&mut room, &mut owner, &mut ally, 1);
    room.world
        .command(source, halcyon_sim::Command::Attack(target))
        .unwrap();

    let wire = u32::from(wire_id(target));
    let mut punches = Vec::new();
    for _ in 0..60 {
        let [sent, _] = tick_peers(&mut room, &mut owner, &mut ally, 1);
        let steps: Vec<_> = sent.iter().filter_map(|m| step(m, wire)).collect();
        if steps
            .iter()
            .any(|s| matches!(s, Step::Play(_) | Step::Hit(..)))
        {
            punches.push(steps);
            if punches.len() == 3 {
                break;
            }
        }
    }
    assert_eq!(punches.len(), 3, "{punches:?}");
    // The stun shares the third punch's tick. Where it sits relative to the hit
    // is decided by the general status replication.
    let stun = Step::Buff(BuffDefinition::Stunned as u16);
    assert_eq!(
        punches
            .iter()
            .map(|steps| steps.contains(&stun))
            .collect::<Vec<_>>(),
        [false, false, true]
    );
    for (steps, (selector, word, next)) in punches.iter_mut().zip([
        (1, 5, Some((861, [1, 3, 10, 11, 12], 2))),
        (2, 5, Some((862, [1, 2, 10, 11, 12], 3))),
        (3, 15, None),
    ]) {
        assert_eq!(
            steps.iter().filter(|s| matches!(s, Step::Hit(..))).count(),
            1,
            "{steps:?}"
        );
        steps.retain(|s| *s != stun);
        let mut expected = vec![Step::Play(selector), Step::Hit(word, 0)];
        expected.extend([1, 2, 3, 10, 11, 12].map(Step::Clear));
        if let Some((buff, keys, replacement)) = next {
            expected.push(Step::Buff(buff));
            expected.extend(keys.map(|key| Step::Override(key, replacement)));
        }
        assert_eq!(*steps, expected);
    }
}

#[tokio::test]
async fn jawbreaker_first_punch_lunge_follows_play_in_live_room() {
    let (shared, mut owner, mut ally, _enemy) = setup_5v5_room_with_two_peers(
        EntityTemplate::Tony.as_raw(),
        EntityTemplate::Catherine.as_raw(),
        EntityTemplate::Ringo.as_raw(),
    );
    let mut room = shared.lock().unwrap();
    room.world
        .select_hero(0, "Tony", halcyon_data::GameData::builtin())
        .unwrap();
    room.world.entities.set_ability_ranks(0, [1, 0, 0]);
    let source = room.world.entities[0].id;
    let target = room.world.entities[5].id;
    let mut lunge_target = room.world.entities.position(0);
    lunge_target.x += 3.0;
    room.world.entities.set_position(5, lunge_target);
    room.world.entities.set_hp(5, 5000.);
    mage_cast(&mut room, AbilitySlot::A, CastTarget::SelfCast);
    tick_peers(&mut room, &mut owner, &mut ally, 1);
    room.world
        .command(source, halcyon_sim::Command::Attack(target))
        .unwrap();

    let mut found = false;
    for _ in 0..40 {
        let [sent, _] = tick_peers(&mut room, &mut owner, &mut ally, 1);
        let play_idx = sent.iter().position(|m| {
            m.is(Opcode::PlayTargetAbility)
                && PlayTargetAbilityBody::read_exact_or_padded(&m.body)
                    .is_ok_and(|p| p.actor == 1500 && p.selector == 1)
        });
        let dash_idx = sent.iter().position(|m| {
            m.forced_move().is_some_and(|f| {
                f.actor == 1500 && f.mode == halcyon_protocol::ForcedMoveMode::Dash
            })
        });
        if let Some(play) = play_idx {
            let dash = dash_idx.expect("Tony first punch beyond standoff must emit 0x0403 Dash");
            assert!(
                play < dash,
                "0x0415 sel=1 ({play}) must precede 0x0403 Dash ({dash})"
            );
            found = true;
            break;
        }
    }
    assert!(found, "expected Tony first punch with lunge");
}
