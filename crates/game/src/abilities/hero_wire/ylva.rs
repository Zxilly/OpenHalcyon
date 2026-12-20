//! ARAL 01 #4308..4326, 07 #3394..3402, 08 #8284..8300.
//! Shattered Fang is an on-hit action, including the second school.

use super::{
    AbilityWireState, ActiveReconnectChild, BuffDefinition, CombatChildTemplate, CombatEvent,
    EntityTemplate, Event, HeroAbilityEvent, Kind, Message, NativeItemStat, Room, SimBuffKind,
    TICK_HZ, View, field, lookup_hero_ability_slots_by_raw, packets, wire_id,
};
use crate::replication::messages::{
    CRYSTAL_ABILITY_PRESENTATION, SECONDARY_ABILITY_PRESENTATION, YLVA_BINDING_MINE_PRESENTATION,
};
use halcyon_protocol::{
    ActorDeadBody, ActorResource, AttributeChange, EntitySpawnBody, Fields, ImpactBody, Opcode,
    PlayTargetAbilityBody, ResourceChange,
};

mod mines;
pub(super) use mines::{attacks, project, visible};

#[derive(Default)]
pub(super) struct State {
    blasts: Vec<Blast>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Mine {
    health_until: u64,
    visibility: Option<field::Visibility>,
    last_attacker: Option<u32>,
    killed: bool,
    second_untargetable: Option<u32>,
    impact_tick: Option<u64>,
}

impl Mine {
    pub(super) fn new(health_until: u64) -> Self {
        Self {
            health_until,
            visibility: None,
            last_attacker: None,
            killed: false,
            second_untargetable: None,
            impact_tick: None,
        }
    }

    pub(super) fn deplete(
        self,
        child: &ActiveReconnectChild,
        tick: u64,
        state: &mut AbilityWireState,
        frames: &mut super::AbilityTickFrames,
        out: &mut Vec<Message>,
    ) -> bool {
        if (!self.killed && tick != self.health_until)
            || self.second_untargetable.is_some()
            || child.stage == field::Stage::Dead
        {
            return false;
        }
        // ARAL 08 #31242..31268: on the sixtieth drain the 1054 comes
        // from Ylva, followed by death immediately, then 040B next update.
        let actor = child.actor_id;
        if self.killed {
            // 08 #17196..17211. Keep the final hit, Skye's applications
            // and the death in a single ordered child batch.
            for (delivery, messages) in &mut frames.impact_and_cleanup {
                if *delivery == child.delivery() {
                    out.append(messages);
                }
            }
        }
        if let Some(source) = self.last_attacker {
            // ARAL 07 #33383..33399: a mine that reaches zero by drain
            // still credits its last attacker, then emits a final -1.
            if !self.killed {
                out.push(drain(actor));
            }
            out.push(Message::actor_death(actor, source));
        }
        out.push(drain(actor));
        if let Some((_, instance)) = child.secondary_buff {
            out.extend(packets::end_buff(actor, instance, false));
        }
        out.push(packets::grant_effect(
            actor,
            child.owner.wire,
            state.alloc_buff(),
            BuffDefinition::YlvaTrapAftermath,
            5.,
            None,
        ));
        if self.last_attacker.is_none() {
            out.push(Message::actor_death(actor, u32::MAX));
        }
        super::skye::mine_died(state, actor, tick, out);
        out.push(packets::grant_effect(
            actor,
            actor,
            state.alloc_buff(),
            BuffDefinition::Revealed,
            field::REVEAL_SECONDS,
            None,
        ));
        out.push(ActorDeadBody { actor }.encode_padded());
        true
    }

    pub(super) fn resume(self, child: &ActiveReconnectChild, tick: u64, out: &mut Vec<Message>) {
        if let Some(instance) = self.second_untargetable {
            out.push(packets::grant_effect(
                child.actor_id,
                child.owner.wire,
                instance,
                BuffDefinition::Untargetable,
                -1.,
                None,
            ));
        }
        let remaining = self.health_until.saturating_sub(tick).div_ceil(TICK_HZ);
        out.push(lifetime(child.actor_id, remaining as f32));
        if let Some(masks) = self.visibility {
            masks.show(child.actor_id, None, out);
        }
    }
}

fn drain(actor: u32) -> Message {
    ResourceChange {
        actor,
        value: -1.,
        index: ActorResource::Hp.raw(),
        set_mode: 0,
        flags: [1, 0],
    }
    .message()
}

#[repr(u8)]
enum MineAction {
    Detonate = 1,
}

pub(super) fn advance(
    state: &mut AbilityWireState,
    index: usize,
    tick: u64,
    child: &halcyon_sim::ActiveCombatChild,
    out: &mut Vec<Message>,
) {
    let active = &state.active_children[index];
    let Some(mine) = active.mine else { return };
    let actor = active.actor_id;
    let owner = active.owner.wire;
    // ARAL 07 #49925, #50265..51011. Countdown continues during the
    // aftermath, independently of its shortened destruction deadline.
    if tick <= mine.health_until && (mine.health_until - tick).is_multiple_of(TICK_HZ) {
        out.push(drain(actor));
    }
    if !child.active_phase || mine.second_untargetable.is_some() {
        return;
    }
    let Some((definition, instance)) = active.secondary_buff else {
        return;
    };
    if definition != BuffDefinition::YlvaTrapArmed.as_raw() {
        return;
    }
    // All thirteen recorded triggers cancel the *same* 1053 twice,
    // then apply two different 28 instances. See 08 #8666..8677.
    let first = state.alloc_buff();
    let second = state.alloc_buff();
    for _ in 0..2 {
        out.extend(packets::end_buff(actor, instance, false));
    }
    for id in [first, second] {
        out.push(packets::grant_effect(
            actor,
            owner,
            id,
            BuffDefinition::Untargetable,
            -1.,
            None,
        ));
    }
    out.push(Message::ability_target_used(
        actor,
        u32::MAX,
        MineAction::Detonate as u8,
    ));
    let reveal = field::Timed::new(
        state,
        BuffDefinition::Revealed,
        actor,
        tick + super::seconds_to_ticks(field::REVEAL_SECONDS),
    );
    out.extend(reveal.message(actor, tick));
    let active = &mut state.active_children[index];
    active.secondary_buff = Some((BuffDefinition::Untargetable.as_raw(), first));
    active.timed.push(reveal);
    active.mine = Some(Mine {
        second_untargetable: Some(second),
        impact_tick: child.armed_at,
        ..mine
    });
}

struct Blast {
    source: u32,
    actor: u32,
    slot: u8,
    contacts: Vec<Contact>,
    aftermath: Message,
}

struct Contact {
    target: u32,
    control: Vec<Message>,
    impact: Message,
    sight: Option<Message>,
}

pub(super) fn detonations(tick: u64, state: &mut AbilityWireState, events: &[Event]) {
    state.ylva.blasts.clear();
    for event in events {
        let Event::HeroAbility(HeroAbilityEvent::YlvaMineDetonated {
            source,
            center,
            root_seconds,
            contacts,
        }) = event
        else {
            continue;
        };
        let Some(index) = state.active_children.iter().position(|c| {
            c.owner_id == *source
                && c.pos == *center
                && c.mine.is_some_and(|m| m.impact_tick == Some(tick))
        }) else {
            continue;
        };
        let active = &state.active_children[index];
        let (actor, slot, until) = (active.actor_id, active.slot, active.expires_tick);
        let owner = u32::from(wire_id(*source));
        let mut targets = Vec::new();
        for contact in contacts {
            let target = u32::from(wire_id(contact.target));
            // A real root has one authoritative instance. Overlapping
            // 1055s and inert structures need their own presentation IDs.
            let instance = contact
                .anchor
                .and_then(|_| {
                    events.iter().find_map(|event| {
                        if let Event::Combat(CombatEvent::BuffApplied { buff, .. }) = event
                            && buff.source == *source
                            && buff.target == contact.target
                            && buff.kind == SimBuffKind::Root
                        {
                            return Some(buff.instance);
                        }
                        None
                    })
                })
                .unwrap_or_else(|| state.alloc_buff());
            let mut control = vec![packets::grant_effect(
                target,
                owner,
                instance,
                BuffDefinition::YlvaMineRoot,
                *root_seconds,
                None,
            )];
            if let Some(point) = contact.anchor {
                control.push(Message::position(wire_id(contact.target), point.x, point.y));
                control.push(packets::grant_effect(
                    owner,
                    owner,
                    state.alloc_buff(),
                    BuffDefinition::YlvaMineRootFeedback,
                    3.,
                    None,
                ));
            }
            targets.push(Contact {
                target: contact.target,
                control,
                impact: packets::grant_effect(
                    target,
                    owner,
                    state.alloc_buff(),
                    BuffDefinition::YlvaMineImpact,
                    0.1,
                    None,
                ),
                sight: contact.hero.then(|| {
                    packets::grant_effect(
                        target,
                        owner,
                        state.alloc_buff(),
                        BuffDefinition::RevealToBestowersTeam,
                        1.5,
                        None,
                    )
                }),
            });
        }
        let aftermath = field::Timed::new(state, BuffDefinition::YlvaTrapAftermath, actor, until);
        let active = &mut state.active_children[index];
        if let Some(mine) = &mut active.mine {
            mine.impact_tick = None;
        }
        active.timed.push(aftermath);
        if let Some(aftermath) = aftermath.message(actor, tick) {
            state.ylva.blasts.push(Blast {
                source: *source,
                actor,
                slot,
                contacts: targets,
                aftermath,
            });
        }
    }
}

pub(crate) fn place_mines(
    state: &AbilityWireState,
    out: &mut Vec<Message>,
    view: &View,
    team: Option<u8>,
    visible: impl Fn(u32) -> bool,
) {
    let mut cursor = 0;
    for blast in &state.ylva.blasts {
        let owner = u32::from(wire_id(blast.source));
        let mut first = out.len();
        let mut control = Vec::new();
        let mut damage = Vec::new();
        if view.knows(blast.source) {
            for c in &blast.contacts {
                let target = u32::from(wire_id(c.target));
                let hit = out[cursor..]
                    .iter()
                    .position(|m| {
                        m.is(Opcode::HealthImpact)
                            && ImpactBody::read_body(&m.body).is_ok_and(|h| {
                                h.source == owner
                                    && h.target == target
                                    && h.word == YLVA_BINDING_MINE_PRESENTATION
                            })
                    })
                    .map(|i| cursor + i);
                if !(hit.is_some()
                    || visible(c.target)
                    || state.knows_scout_device(c.target, view, team))
                {
                    continue;
                }
                control.extend_from_slice(&c.control);
                damage.push(c.impact.clone());
                if let Some(at) = hit {
                    first = first.min(at);
                    damage.extend(c.sight.clone());
                    damage.push(out.remove(at));
                    if out.get(at).is_some_and(|m| lifesteal(m, owner)) {
                        damage.push(out.remove(at));
                    }
                }
            }
        }
        if view.mirror.knows_child(blast.slot, blast.actor) {
            damage.push(blast.aftermath.clone());
        }
        cursor = first + control.len() + damage.len();
        out.splice(first..first, control.into_iter().chain(damage));
    }
}

fn lifesteal(m: &Message, actor: u32) -> bool {
    m.is(Opcode::HealthImpact)
        && ImpactBody::read_body(&m.body)
            .is_ok_and(|h| h.target == actor && h.source == u32::MAX && h.operand > 0.)
}

pub(in crate::abilities) fn release(
    room: &mut Room,
    index: usize,
    victim: u32,
    play: Message,
    out: &mut Vec<Message>,
) {
    let source = room.world.entities[index].id;
    let start = field::stop_for_cast(room, index, out);
    out.push(play);
    field::reveal_cast(source, start, &mut room.ability_wire, out);
    if room
        .world
        .entities
        .iter()
        .any(|e| e.id == victim && e.kind != Kind::Minion)
    {
        let actor = u32::from(wire_id(source));
        out.push(packets::grant_effect(
            actor,
            actor,
            room.ability_wire.alloc_buff(),
            BuffDefinition::GloballyVisible,
            field::REVEAL_SECONDS,
            None,
        ));
    }
}

pub(super) fn shattered_fang() -> u8 {
    lookup_hero_ability_slots_by_raw(EntityTemplate::Ylva.as_raw())
        .and_then(|slots| slots.index_of("Ability__Ylva__Talent_ShatteredFang"))
        .expect("Ylva AbilitySet")
}

pub(super) fn mine(template: CombatChildTemplate) -> bool {
    matches!(
        template,
        CombatChildTemplate::YlvaTrap | CombatChildTemplate::YlvaShatteredFangTrap
    )
}

pub(super) fn lifetime(actor: u32, seconds: f32) -> Message {
    AttributeChange {
        actor,
        source: u32::MAX,
        value: seconds,
        index: NativeItemStat::Health.wire_index(),
        layer: 0,
        set_mode: 1,
    }
    .message()
}

fn grant(m: &Message, actor: u32, def: BuffDefinition) -> bool {
    matches!(m.fields(), Ok(Fields::BuffApplication(b)) if b.prefix.target == actor && b.prefix.definition == def.as_raw())
}

fn birth(batch: &[Message], actor: u32) -> bool {
    let [play, spawn, primary, arming, hp] = batch else {
        return false;
    };
    play.is(Opcode::PlayTargetAbility)
        && PlayTargetAbilityBody::read_body(&play.body)
            .is_ok_and(|b| b.actor == actor && b.selector == shattered_fang())
        && spawn.is(Opcode::EntitySpawn)
        && EntitySpawnBody::read_padded(&spawn.body).is_ok_and(|(b, _)| {
            b.template == u32::from(CombatChildTemplate::YlvaShatteredFangTrap.as_raw())
                && grant(primary, b.actor, BuffDefinition::YlvaTrap)
                && grant(arming, b.actor, BuffDefinition::YlvaTrapArming)
                && AttributeChange::read(hp).is_some_and(|h| h.actor == b.actor)
        })
}

fn take_sight(impacts: &mut Vec<Message>, actor: u32, victim: u32) -> Vec<Message> {
    let sight = |m: &Message, target, source| {
        matches!(m.fields(), Ok(Fields::BuffApplication(b))
            if b.prefix.definition == BuffDefinition::RevealToBestowersTeam.as_raw()
                && (b.prefix.target, b.prefix.source) == (target, source))
    };
    let Some(end) = impacts.iter().rposition(|m| sight(m, victim, actor)) else {
        return Vec::new();
    };
    // Hero targets get a pair. Towers and the crystal only receive the
    // victim-side 62. Observers can receive it after the damage stream.
    let pair = end > 0 && sight(&impacts[end - 1], actor, victim);
    impacts.drain(end - usize::from(pair)..=end).collect()
}

pub(crate) fn place_fangs(
    events: &[Event],
    mut launch: Option<&mut Vec<Message>>,
    impacts: &mut Vec<Message>,
) {
    for event in events {
        let Event::HeroAbility(HeroAbilityEvent::YlvaFangRecovery { source, target, .. }) = *event
        else {
            continue;
        };
        let actor = u32::from(wire_id(source));
        let victim = u32::from(wire_id(target));
        let hit = |m: &Message, word| {
            m.is(Opcode::HealthImpact)
                && ImpactBody::read_body(&m.body).is_ok_and(|h| {
                    h.source == actor && h.target == victim && h.operand < 0. && h.word == word
                })
        };
        if !impacts.iter().any(|m| hit(m, CRYSTAL_ABILITY_PRESENTATION)) {
            continue;
        }
        let out = launch.as_deref_mut().unwrap_or(impacts);
        let mut mines = Vec::new();
        while let Some(i) = out.windows(5).position(|w| birth(w, actor)) {
            mines.push(out.drain(i..i + 5).collect::<Vec<_>>());
        }
        let recovery = out
            .windows(3)
            .position(|w| {
                grant(&w[0], actor, BuffDefinition::YlvaBAdrenaline)
                    && AttributeChange::read(&w[1]).is_some_and(|a| a.actor == actor)
                    && w[2].is(Opcode::ModifyCooldown)
            })
            .map(|i| out.drain(i..i + 3).collect::<Vec<_>>());
        let mut mines = mines.into_iter();
        let mut sight = take_sight(impacts, actor, victim);
        let mut cursor = 0;
        for word in [CRYSTAL_ABILITY_PRESENTATION, SECONDARY_ABILITY_PRESENTATION] {
            let Some(offset) = impacts[cursor..].iter().position(|m| hit(m, word)) else {
                break;
            };
            let at = cursor + offset;
            let mut group = mines.next().unwrap_or_default();
            group.append(&mut sight);
            cursor = at + 1 + group.len();
            impacts.splice(at..at, group);
            if impacts.get(cursor).is_some_and(|m| lifesteal(m, actor)) {
                cursor += 1;
            }
        }
        impacts.splice(cursor..cursor, mines.chain(recovery).flatten());
    }
}
