//! ARAL 06. Mystic Missile checks the previous mark, fans out and only
//! then refreshes the mark. Oblivion batches its marks before its effects.
use super::{AbilityWireState, World, field, packets, seconds_to_ticks, wire_id};
use crate::{Message, Opcode, replication::Batch};
use halcyon_data::fnv1a_32_const;
use halcyon_protocol::{BuffDefinition as Def, CooldownMode, PlayPointAbilityBody};
use halcyon_sim::{AbilitySlot, Kind, MagnusTrigger as Trigger, Position, TICK_HZ};

pub(in crate::abilities) fn cast(
    state: &mut AbilityWireState,
    source: u32,
    slot: AbilitySlot,
    origin: Position,
    out: &mut Vec<Message>,
) {
    if slot == AbilitySlot::C {
        out.push(Message::position(wire_id(source), origin.x, origin.y));
        return;
    }
    if let Some(m) = out.last().filter(|p| p.is(Opcode::PlayPointAbility))
        && let Ok(play) = PlayPointAbilityBody::read_body(&m.body)
    {
        state.primary_aim.insert(source, play.coordinates);
    }
    field::reveal_cast(source, origin, state, out);
}

pub(super) fn flight_height(world: &World, origin: Position) -> f32 {
    const MUZZLE_HEIGHT: f32 = 2.025;
    crate::replication::messages::movement_point(world, origin)[1] + MUZZLE_HEIGHT
}

pub(super) fn contact(
    world: &World,
    state: &mut AbilityWireState,
    event: &halcyon_sim::HeroAbilityEvent,
    at: &mut super::contacts::At<'_, '_>,
) {
    use halcyon_sim::HeroAbilityEvent as Ability;
    match *event {
        Ability::MagnusCheck {
            source,
            target,
            trigger,
        } => {
            if let Some(message) = check(state, source, target, trigger) {
                at.pair(source, target, vec![message]);
            }
        }
        Ability::MagnusPerk {
            source,
            target,
            consumed,
        } => {
            at.pair(source, target, perk(state, source, target, consumed));
        }
        Ability::MagnusMark {
            source,
            target,
            duration,
            after_stun,
        } => {
            let message = mark(state, world.tick, source, target, duration);
            at.after_stun(source, target, after_stun, message);
        }
        Ability::MagnusOblivion {
            source,
            ref targets,
        } => {
            oblivion(world, state, source, targets, |target, message| {
                at.pair(source, target, vec![message]);
            });
        }
        _ => {}
    }
}

pub(super) fn reductions(source: u32, delta: [f32; 3]) -> Vec<Message> {
    let actor = u32::from(wire_id(source));
    // The first six rows of the native opening, in order. The unused
    // rows are negative zero (#4758..4763, #5174..5179).
    [
        ("Ability__Emote_Taunt", -0.),
        ("Ability__Emote_Dance", -0.),
        ("Ability__Withdraw", -0.),
        ("Ability__Magnus__C", delta[2]),
        ("Ability__Magnus__B", delta[1]),
        ("Ability__Magnus__A", delta[0]),
    ]
    .into_iter()
    .map(|(id, value)| {
        packets::modify_cooldown(actor, fnv1a_32_const(id), value, CooldownMode::Adjust)
    })
    .collect()
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Mark {
    pub source: u32,
    pub target: u32,
    pub until: u64,
    instance: u32,
}

impl Mark {
    pub(super) fn message(self, tick: u64) -> Message {
        packets::grant_effect(
            wire_id(self.target).into(),
            wire_id(self.source).into(),
            self.instance,
            Def::MagnusPerkSpellMark,
            self.until.saturating_sub(tick) as f32 / TICK_HZ as f32,
            None,
        )
    }
}

/// The animation plays on both marked and unmarked victims.
fn check(
    state: &mut AbilityWireState,
    source: u32,
    target: u32,
    trigger: Trigger,
) -> Option<Message> {
    let def = match trigger {
        Trigger::MysticMissile => Def::MagnusAMarkCheck,
        Trigger::Binding => Def::MagnusBMarkCheck,
        Trigger::Spread | Trigger::Oblivion => return None,
    };
    Some(packets::grant_effect(
        wire_id(target).into(),
        wire_id(source).into(),
        state.alloc_buff(),
        def,
        0.3,
        None,
    ))
}

fn perk(state: &mut AbilityWireState, source: u32, target: u32, consumed: bool) -> Batch {
    let victim = u32::from(wire_id(target));
    let mut out = vec![packets::grant_effect(
        victim,
        wire_id(source).into(),
        state.alloc_buff(),
        Def::MagnusPerkProcDamagePfx,
        1.,
        None,
    )];
    if consumed
        && let Some(index) = state
            .magnus_marks
            .iter()
            .position(|m| (m.source, m.target) == (source, target))
    {
        let mark = state.magnus_marks.remove(index);
        out.extend(packets::end_buff(victim, mark.instance, false));
    }
    out
}

fn mark(
    state: &mut AbilityWireState,
    tick: u64,
    source: u32,
    target: u32,
    duration: f32,
) -> Message {
    let mark = Mark {
        source,
        target,
        instance: state.alloc_buff(),
        until: tick + seconds_to_ticks(duration),
    };
    state
        .magnus_marks
        .retain(|m| (m.source, m.target) != (source, target));
    state.magnus_marks.push(mark);
    mark.message(tick)
}

/// #14963..14967. Finish this cast's marks, then its damage effects,
/// then its hero-only death checkers. Each entry has its own audience.
fn oblivion(
    world: &World,
    state: &mut AbilityWireState,
    source: u32,
    targets: &[(u32, f32)],
    mut emit: impl FnMut(u32, Message),
) {
    for &(target, duration) in targets {
        emit(target, mark(state, world.tick, source, target, duration));
    }
    let actor = u32::from(wire_id(source));
    for (definition, duration, heroes_only) in [
        (Def::MagnusCDamagePfx, 1., false),
        (Def::MagnusCDeathChecker, 0.3, true),
    ] {
        for &(target, _) in targets {
            if heroes_only
                && !world
                    .entities
                    .gameplay_index(target)
                    .is_some_and(|index| world.entities[index].kind == Kind::Hero)
            {
                continue;
            }
            emit(
                target,
                packets::grant_effect(
                    wire_id(target).into(),
                    actor,
                    state.alloc_buff(),
                    definition,
                    duration,
                    None,
                ),
            );
        }
    }
}
