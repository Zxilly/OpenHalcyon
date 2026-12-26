//! ARAL 07. Spitfire can end on its own or on a hero/structure.
//! Flaming Sludge leaves Goop at the projectile's terminal point.
use super::{
    AbilityWireState, ActiveReconnectChild, Message, Position, TICK_HZ, World, field, packets,
    seconds_to_ticks,
};
use halcyon_protocol::{ActorDeadBody, BuffDefinition as Def};
use halcyon_sim::ProjectileDefinition;

pub(super) fn fireball(operand: u16) -> bool {
    operand == ProjectileDefinition::SkaarfFlamingSludge as u16
        || operand == ProjectileDefinition::SkaarfSpitfire as u16
}

pub(super) fn flight_height(world: &World, origin: Position) -> f32 {
    // #50739/50798 and #51794/51846 use the launch altitude on a slope.
    const ABOVE_GROUND: f32 = 0.9;
    crate::replication::messages::movement_point(world, origin)[1] + ABOVE_GROUND
}

pub(super) fn ignite(
    state: &mut AbilityWireState,
    index: usize,
    tick: u64,
    until: u64,
    flame: Option<u64>,
    born: bool,
    out: &mut Vec<Message>,
) {
    let active = &state.active_children[index];
    if !born && active.armed_at == flame {
        return;
    }
    let actor = active.actor_id;
    let owner = active.owner.wire;
    let first = active.secondary_buff.is_none();
    let inst = state.alloc_buff();
    // ARAL 07 #5805..5807 and #5832. Re-ignition has another 492
    // but only the first application schedules destruction.
    let marker = Def::SkaarfGoopPoolOnFire;
    out.push(packets::grant_effect(actor, owner, inst, marker, -1., None));
    let destroy = first.then(|| field::Timed::new(state, Def::DelayedDestroy, owner, until));
    let active = &mut state.active_children[index];
    active.secondary_buff = Some((marker.as_raw(), inst));
    active.armed_at = flame;
    if let Some(effect) = destroy {
        out.extend(effect.message(actor, tick));
        active.timed.push(effect);
    }
    if !born && let Some((_, id)) = active.primary_buff.take() {
        out.extend(packets::end_buff(actor, id, false));
    }
}

pub(super) fn reveal(state: &mut AbilityWireState, actor: u32, tick: u64) -> field::Timed {
    field::Timed::new(
        state,
        Def::Revealed,
        actor,
        tick + seconds_to_ticks(field::REVEAL_SECONDS),
    )
}

pub(super) fn expire(
    state: &mut AbilityWireState,
    pool: &mut ActiveReconnectChild,
    tick: u64,
    out: &mut Vec<Message>,
) -> bool {
    if pool.secondary_buff.is_some() || pool.stage == field::Stage::Dead {
        out.push(packets::destroy_entity(pool.actor_id));
        return false;
    }
    // Unlit oil (#11041..11063) dies and is marked dead on one
    // frame. Burning pools (#4296, #6506) only have 040B.
    field::death(pool.actor_id, state, out);
    out.push(
        ActorDeadBody {
            actor: pool.actor_id,
        }
        .encode_padded(),
    );
    pool.stage = field::Stage::Dead;
    pool.simulation_id = None;
    pool.expires_tick = tick + TICK_HZ / 10;
    true
}

// All 256 Fan the Flames refreshes are extended, with a fresh ID and
// a zero stack word. They do not add another periodic damage effect.
pub(super) fn refresh(
    state: &mut AbilityWireState,
    key: (u32, u32),
    tick: u64,
    seconds: f32,
) -> Option<(super::TargetedDelivery, Message)> {
    let mut active = state
        .sim_buffs
        .get(&key)
        .filter(|b| b.definition == Def::SkaarfBurn)?
        .clone();
    let source = active
        .source_wire
        .checked_sub(u32::from(super::wire_id(0)))?;
    active.wire_instance = state.alloc_buff();
    active.timer = super::buff_clock::Timer::new(tick, seconds, seconds);
    active.last_sent_stacks = 0;
    let message = burn_snapshot(&active, seconds);
    state.sim_buffs.insert(key, active);
    Some((
        super::TargetedDelivery::VisibleTo {
            source: key.0,
            target: Some(source),
        },
        message,
    ))
}

pub(super) fn burn_snapshot(active: &super::ActiveSimBuffWire, seconds: f32) -> Message {
    use halcyon_protocol::{BuffApplication, BuffExtras, BuffPrefix};
    BuffApplication {
        prefix: BuffPrefix {
            target: active.target_wire,
            source: active.source_wire,
            instance: active.wire_instance,
            definition: active.definition.as_raw(),
            duration_bits: BuffPrefix::truncated_duration_bits(seconds),
        },
        extras: Some(BuffExtras {
            stacks: 0,
            words: [0; 4],
        }),
        suffix: &[],
    }
    .to_message()
    .expect("burn refresh")
}

// Field contacts are collected before status changes. A burning pool may
// touch several units at once, even when the caster is dead. Keep each
// victim's 489 and 493 together without changing either delivery scope.
pub(super) fn push_burn(
    frames: &mut super::AbilityTickFrames,
    delivery: super::TargetedDelivery,
    batch: Vec<Message>,
) {
    use halcyon_protocol::Fields;
    let impacts = &mut frames.impact_and_cleanup;
    let slow = batch.first().and_then(|message| {
        let Ok(Fields::BuffApplication(burn)) = message.fields() else {
            return None;
        };
        impacts.iter().rposition(|(_, contact)| {
            matches!(contact.last().map(Message::fields),
                Some(Ok(Fields::BuffApplication(grant)))
                if grant.prefix.definition == Def::SkaarfBurningGoopSlow.as_raw()
                    && grant.prefix.target == burn.prefix.target
                    && grant.prefix.source == burn.prefix.source)
        })
    });
    let at = slow.map_or(impacts.len(), |i| i + 1);
    impacts.insert(at, (delivery, batch));
}

// Simulation damages arrive before the ability projector. In #5636..5646
// the ordering is direct hit, burn, new pool, burst, detonation. A whiff
// can still leave a pool, in which case there is no hit to splice after.
fn hit(m: &Message, source: u32) -> Option<u32> {
    use halcyon_protocol::{ImpactBody, Opcode};
    if !m.is(Opcode::HealthImpact) {
        return None;
    }
    let b = ImpactBody::read_body(&m.body).ok()?;
    (b.source == source && b.operand < 0.).then_some(b.target)
}

pub(crate) fn place_pool(world: &World, impacts: &mut Vec<Message>, batch: &[Message]) -> bool {
    use halcyon_protocol::{EntitySpawnBody, Fields, Opcode};
    let Some(m) = batch.first().filter(|m| m.is(Opcode::EntitySpawn)) else {
        return false;
    };
    let Ok(b) = EntitySpawnBody::read_body(&m.body) else {
        return false;
    };
    if b.template!=u32::from(halcyon_data::CombatChildTemplate::SkaarfGoop.as_raw())
        || !batch.iter().any(|m|matches!(m.fields(),Ok(Fields::BuffApplication(g)) if g.prefix.definition==Def::DelayedDestroy.as_raw())){
        return false;
    }
    let Some(owner) = b.owner_actor() else {
        return false;
    };
    let stop = impacts.iter().position(|m| {
        hit(m, owner).is_some_and(|target| {
            target
                .checked_sub(u32::from(super::wire_id(0)))
                .and_then(|id| world.entities.gameplay_index(id))
                .is_some_and(|i| {
                    matches!(
                        world.entities[i].kind,
                        super::Kind::Hero
                            | super::Kind::Tower
                            | super::Kind::Crystal
                            | super::Kind::Armory
                    )
                })
        })
    });
    let Some(at) = stop else { return false };
    impacts.splice(at + 1..at + 1, batch.iter().cloned());
    true
}

pub(crate) fn place_burn(impacts: &mut Vec<Message>, m: &Message) -> bool {
    use halcyon_protocol::{Fields, Opcode};
    if !matches!(
        m.known_opcode(),
        Some(Opcode::ApplyBuffCompact | Opcode::ApplyBuffExtended)
    ) {
        return false;
    }
    let Ok(Fields::BuffApplication(b)) = m.fields() else {
        return false;
    };
    if b.prefix.definition != Def::SkaarfBurn.as_raw() {
        return false;
    }
    if let Some(at) = impacts
        .iter()
        .position(|m| hit(m, b.prefix.source) == Some(b.prefix.target))
    {
        impacts.insert(at + 1, m.clone());
        true
    } else {
        false
    }
}

#[test]
fn burning_goop_pairs_each_slow_with_its_own_burn() {
    use super::{AbilityTickFrames, TargetedDelivery};
    let mut frames = AbilityTickFrames::default();
    let delivery = |target| TargetedDelivery::VisibleTo {
        source: 1,
        target: Some(target),
    };
    let mut expected = Vec::new();
    for target in [2, 3] {
        let slow = packets::grant_effect(target, 1, target, Def::SkaarfBurningGoopSlow, 0.4, None);
        let burn = packets::grant_effect(target, 1, target + 2, Def::SkaarfBurn, 4., None);
        frames
            .impact_and_cleanup
            .push((delivery(target), vec![slow.clone()]));
        expected.push((delivery(target), vec![slow]));
        expected.push((delivery(target), vec![burn]));
    }
    for i in [1, 3] {
        push_burn(&mut frames, expected[i].0, expected[i].1.clone());
    }
    assert_eq!(frames.impact_and_cleanup, expected);
}
