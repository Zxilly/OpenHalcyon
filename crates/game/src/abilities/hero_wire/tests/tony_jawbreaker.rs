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
    ClearOverrides,
    Override(u32),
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
        return Some(Step::ClearOverrides);
    }
    if m.is(Opcode::OverrideAbility) {
        let body = OverrideAbilityBody::read_exact_or_padded(&m.body).unwrap();
        return Some(Step::Override(body.replacement));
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
        let mut steps: Vec<_> = sent.iter().filter_map(|m| step(m, wire)).collect();
        steps.dedup();
        if steps.iter().any(|s| matches!(s, Step::Play(_))) {
            punches.push(steps);
        }
    }
    // The stun shares the third punch's tick. Where it sits relative to the hit
    // is decided by the general status replication.
    let stun = Step::Buff(BuffDefinition::Stunned as u16);
    assert_eq!(
        punches
            .iter()
            .map(|steps| steps.contains(&stun))
            .collect::<Vec<_>>()[..3],
        [false, false, true]
    );
    for steps in &mut punches {
        steps.retain(|s| *s != stun);
    }
    assert_eq!(
        punches[..3],
        [
            vec![
                Step::Play(1),
                Step::Hit(5, 0),
                Step::ClearOverrides,
                Step::Buff(861),
                Step::Override(2),
            ],
            vec![
                Step::Play(2),
                Step::Hit(5, 0),
                Step::ClearOverrides,
                Step::Buff(862),
                Step::Override(3),
            ],
            vec![Step::Play(3), Step::Hit(15, 0), Step::ClearOverrides,],
        ]
    );
}
