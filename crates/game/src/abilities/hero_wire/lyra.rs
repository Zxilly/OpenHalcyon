//! A compact 701 accompanies heavy impact even with zero bonus HP.
//! Its one-second lifetime is independent of other heroes' movement slows.
use super::{Message, TICK_HZ, TargetedDelivery, wire_id};
use halcyon_protocol::{BuffApplication, BuffDefinition, BuffPrefix};

#[derive(Debug, Clone, Copy)]
pub(super) struct Marker {
    pub source: u32,
    pub target: u32,
    pub movement_instance: Option<u32>,
    pub wire_instance: u32,
    pub expires: u64,
}

impl Marker {
    pub fn delivery(self) -> TargetedDelivery {
        TargetedDelivery::VisibleTo {
            source: self.target,
            target: Some(self.source),
        }
    }

    pub fn application(self, tick: u64, live: bool) -> Message {
        let mut prefix = BuffPrefix::timed_self(
            u32::from(wire_id(self.target)),
            self.wire_instance,
            BuffDefinition::LyraHeavyAttackSlow,
            self.expires.saturating_sub(tick) as f32 / TICK_HZ as f32,
        );
        prefix.source = u32::from(wire_id(self.source));
        // ff8a37e1 record 8011 carries six padding bytes.
        BuffApplication {
            prefix,
            extras: None,
            suffix: if live { &[0; 6] } else { &[] },
        }
        .to_message()
        .expect("Lyra heavy attack slow")
    }
}

use super::{AbilityTickFrames, AbilityWireState, View, packets};
use crate::replication::messages::movement_point;
use halcyon_data::CombatChildTemplate;
use halcyon_protocol::{MASK_BRUSH, MASK_FULL, VISIBILITY_BIT_NORMAL};
use halcyon_sim::{ActiveCombatChild, Kind, Position, World};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
struct Endpoint {
    id: u64,
    actor: u32,
    slot: u8,
    pos: Position,
    forming: u32,
    visible: u32,
    active: u32,
    enemy_delay: Vec<(u32, u32)>,
    anti_snipe: Vec<(u32, u32)>,
}

/// The two 270s form a single client object. A 703 may resolve its peer
/// immediately, even on a reconnect or when only one end is in vision.
#[derive(Clone, Debug)]
pub(super) struct PortalPair {
    id: u64,
    pub owner: u32,
    team: u8,
    ends: [Endpoint; 2],
    opens: u64,
    expires: u64,
    enemy_opens: u64,
    active: bool,
}

impl PortalPair {
    fn delivery(&self) -> TargetedDelivery {
        let first = &self.ends[0];
        TargetedDelivery::DeclaredChild {
            slot: first.slot,
            actor: first.actor,
        }
    }

    pub fn uses_slot(&self, slot: u8) -> bool {
        self.ends.iter().any(|end| end.slot == slot)
    }

    fn declare(&self, world: &World, out: &mut Vec<Message>) {
        let source = u32::from(wire_id(self.owner));
        for (i, end) in self.ends.iter().enumerate() {
            let other = self.ends[1 - i].pos;
            out.push(packets::spawn_child_entity(
                CombatChildTemplate::LyraPortal,
                end.actor,
                source,
                end.slot,
                self.team,
                movement_point(world, end.pos),
                (other.x - end.pos.x, other.y - end.pos.y),
            ));
            for (inst, definition) in [
                (end.forming, BuffDefinition::LyraPortalForming),
                (end.visible, BuffDefinition::GloballyVisible),
            ] {
                out.extend(packets::apply_buff(
                    end.actor, source, inst, definition, -1.0,
                ));
            }
        }
        for end in self.ends.iter().rev() {
            for index in 0..8 {
                let mask = if index == self.team + 1 {
                    MASK_FULL
                } else {
                    MASK_BRUSH
                };
                out.push(Message::actor_visibility(
                    end.actor,
                    index,
                    VISIBILITY_BIT_NORMAL,
                    [mask, 0],
                ));
            }
        }
    }

    fn activate(&self, world: &World, view: Option<&View>, out: &mut Vec<Message>) {
        let tick = world.tick;
        let remaining = self.expires.saturating_sub(tick) as f32 / TICK_HZ as f32;
        for end in self.ends.iter().rev() {
            out.extend(packets::apply_buff(
                end.actor,
                u32::from(wire_id(self.owner)),
                end.active,
                BuffDefinition::LyraPortal,
                remaining,
            ));
            let source = u32::from(wire_id(self.owner));
            for (heroes, def, duration) in [
                (
                    &end.enemy_delay,
                    BuffDefinition::LyraPortalRecentlyUsed,
                    self.enemy_opens.saturating_sub(tick) as f32 / TICK_HZ as f32,
                ),
                (&end.anti_snipe, BuffDefinition::LyraPortalAntiSnipe, -1.0),
            ] {
                if duration == 0.0 {
                    continue;
                }
                for &(hero, instance) in heroes {
                    if view.is_none_or(|v| v.knows(hero))
                        && world
                            .entities
                            .gameplay_index(hero)
                            .is_some_and(|i| world.entities.hp(i) > 0.)
                    {
                        out.extend(packets::apply_buff(
                            u32::from(wire_id(hero)),
                            source,
                            instance,
                            def,
                            duration,
                        ));
                    }
                }
            }
        }
    }

    // Each endpoint tests the living roster on activation. A hero off the
    // gate loses the anti-snipe marker without waiting for the portal to close.
    fn update_access(&mut self, world: &World, batch: &mut Vec<Message>) {
        for end in &mut self.ends {
            if end.anti_snipe.is_empty() {
                continue;
            }
            let remaining = world.lyra_portal_access(end.id).map_or(&[][..], |a| a.0);
            end.anti_snipe.retain(|&(actor, instance)| {
                if remaining.contains(&actor) {
                    return true;
                }
                batch.extend(packets::end_buff(
                    u32::from(wire_id(actor)),
                    instance,
                    false,
                ));
                false
            });
        }
    }

    pub fn reconnect(&self, world: &World, view: &View, out: &mut Vec<Message>) {
        if self.expires <= world.tick {
            return;
        }
        self.declare(world, out);
        if self.active {
            self.activate(world, Some(view), out);
        }
    }
}

/// Death drops both access markers locally. The gates keep their own lifetime.
pub(super) fn clear_on_death(state: &mut AbilityWireState, victim: u32) {
    for pair in &mut state.lyra_portals {
        for end in &mut pair.ends {
            end.enemy_delay.retain(|&(hero, _)| hero != victim);
            end.anti_snipe.retain(|&(hero, _)| hero != victim);
        }
    }
}

pub(super) fn sync_portals(
    world: &World,
    children: &BTreeMap<u64, ActiveCombatChild>,
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
) {
    state.lyra_portals.retain(|pair| {
        if children.contains_key(&pair.id) && pair.expires > world.tick {
            return true;
        }
        frames.impact_and_cleanup.push((
            pair.delivery(),
            pair.ends
                .iter()
                .map(|end| packets::destroy_entity(end.actor))
                .collect(),
        ));
        false
    });
    for child in children.values() {
        let (Some(exit), Some(opens)) = (child.portal_exit, child.armed_at) else {
            continue;
        };
        if state.lyra_portals.iter().any(|pair| pair.id == child.id) {
            continue;
        }
        let Some(peer) = children.values().find(|other| {
            other.owner == child.owner
                && other.template == CombatChildTemplate::LyraPortal
                && other.armed_at == Some(opens)
                && other.position == exit
                && other.portal_exit.is_none()
        }) else {
            continue;
        };
        let Some((_, enemy_opens)) = world.lyra_portal_access(child.id) else {
            continue;
        };
        let Some(owner) = world.entities.iter().find(|e| e.id == child.owner) else {
            continue;
        };
        // Do not publish a lone gate if the rotating slot pool has only
        // one vacancy. No allocation below can interleave the two slots.
        let Some(first) = state.alloc_child_slot() else {
            continue;
        };
        let Some(second) = state.alloc_child_slot().filter(|s| *s != first) else {
            continue;
        };
        let ends = [(first, child), (second, peer)].map(|(slot, visual)| Endpoint {
            id: visual.id,
            actor: state.alloc_child_actor(),
            slot,
            pos: visual.position,
            forming: state.alloc_buff(),
            visible: state.alloc_buff(),
            active: state.alloc_buff(),
            enemy_delay: Vec::new(),
            anti_snipe: Vec::new(),
        });
        let pair = PortalPair {
            id: child.id,
            owner: child.owner,
            team: owner.team,
            ends,
            opens,
            expires: world.tick + super::seconds_to_ticks(child.remaining_seconds),
            enemy_opens,
            active: false,
        };
        let mut batch = Vec::new();
        pair.declare(world, &mut batch);
        frames
            .cast_and_launch
            .push((TargetedDelivery::AllDeclared { actor: pair.owner }, batch));
        state.lyra_portals.push(pair);
    }
    let mut pairs = std::mem::take(&mut state.lyra_portals);
    for pair in &mut pairs {
        if world.tick < pair.opens {
            continue;
        }
        let delivery = pair.delivery();
        if !pair.active {
            pair.active = true;
            let heroes: Vec<_> = world
                .entities
                .iter_views()
                .filter(|hero| hero.kind == Kind::Hero && hero.hp() > 0.0)
                .map(|hero| (hero.id, hero.team))
                .collect();
            for end in pair.ends.iter_mut().rev() {
                for &(id, team) in heroes.iter().rev() {
                    if team != pair.team {
                        end.enemy_delay.push((id, state.alloc_buff()));
                    }
                }
                for &(id, _) in heroes.iter().rev() {
                    end.anti_snipe.push((id, state.alloc_buff()));
                }
            }
            let mut batch = Vec::new();
            pair.activate(world, None, &mut batch);
            frames.cast_and_launch.push((delivery, batch));
        }
        let mut batch = Vec::new();
        pair.update_access(world, &mut batch);
        if !batch.is_empty() {
            frames.impact_and_cleanup.push((delivery, batch));
        }
    }
    state.lyra_portals = pairs;
}

// 271 has a 1000-point charge bar. Every 100 ms costs one passive
// tenth of a second or four tenths per hero being healed or damaged.
use halcyon_sim::SigilDebit;

/// A historical event lacking a handle may name a field by owner only
/// while that owner has exactly one declared sigil.
pub(super) fn sigil_index(
    state: &AbilityWireState,
    source: u32,
    field: Option<u64>,
) -> Option<usize> {
    let mut candidates = state.active_children.iter().enumerate().filter(|(_, c)| {
        c.template == CombatChildTemplate::LyraSigil
            && c.owner_id == source
            && field.is_none_or(|id| c.simulation_id == Some(id))
    });
    let (index, _) = candidates.next()?;
    candidates.next().is_none().then_some(index)
}

/// Every tick uses the same generational handle as the declaration. In
/// particular the last pulse runs before sync_combat_children retires it.
/// Historical events lacking an ID can only match an unambiguous field.
pub(super) fn sigil(
    world: &World,
    state: &mut AbilityWireState,
    event: &halcyon_sim::HeroAbilityEvent,
    at: &mut super::contacts::At<'_, '_>,
) {
    use halcyon_sim::HeroAbilityEvent::*;
    let (source, field) = match *event {
        LyraSigilHeal { source, field, .. }
        | LyraSigilHarm { source, field, .. }
        | LyraSigilDrain { source, field, .. }
        | LyraSigilCooldown { source, field, .. } => (source, field),
        _ => return,
    };
    let Some(index) = sigil_index(state, source, field) else {
        // The slot pool can be exhausted. Even then, the caster has a
        // cooldown. There is no field or recast instance to revoke.
        if let LyraSigilCooldown {
            seconds,
            on_death: false,
            ..
        } = *event
            && !state
                .active_children
                .iter()
                .any(|c| c.owner_id == source && c.template == CombatChildTemplate::LyraSigil)
        {
            at.pair(
                source,
                source,
                vec![crate::abilities::cooldowns::sigil(source, seconds)],
            );
        }
        return;
    };
    match *event {
        LyraSigilHeal { target, .. } | LyraSigilHarm { target, .. } => {
            if let Some(handle) = field {
                at.sample(source, handle, target);
            }
            let definition = if matches!(event, LyraSigilHeal { .. }) {
                BuffDefinition::LyraSpiritFlameHeal
            } else {
                BuffDefinition::LyraSpiritFlameHarm
            };
            let instance = state.alloc_buff();
            let child = &state.active_children[index];
            let pulse = sigil_pulse(
                u32::from(wire_id(target)),
                u32::from(wire_id(source)),
                instance,
                child.actor_id,
                definition,
            );
            at.child(world, child, Some(target), vec![pulse]);
        }
        LyraSigilCooldown {
            seconds, on_death, ..
        } => {
            let child = &mut state.active_children[index];
            let recast = child.sigil_recast.take();
            if on_death {
                // 0430 implicitly drops 716. The field stays live and
                // the death presentation emits 0428 immediately after it.
                return;
            }
            let mut batch = Vec::with_capacity(3);
            if let Some((_, instance)) = child.secondary_buff.take() {
                batch.extend(packets::end_buff(child.actor_id, instance, false));
            }
            if let Some(instance) = recast {
                batch.extend(packets::end_buff(child.owner.wire, instance, false));
            }
            batch.push(crate::abilities::cooldowns::sigil(source, seconds));
            at.child(world, child, None, batch);
        }
        LyraSigilDrain {
            debit, exhausted, ..
        } => {
            if let Some(handle) = field {
                at.paid(source, handle);
            }
            let child = &mut state.active_children[index];
            let mut batch = Vec::with_capacity(1 + usize::from(exhausted));
            // 00 #56388..89. When Lyra died first, her cooldown already
            // ran but the field must still revoke its own aura once.
            if exhausted && let Some((_, instance)) = child.secondary_buff.take() {
                batch.extend(packets::end_buff(child.actor_id, instance, false));
            }
            batch.push(sigil_drain(child.actor_id, debit));
            at.child(world, child, None, batch);
        }
        _ => {}
    }
}

pub(super) fn sigil_remaining(actor: u32, seconds: f32, balance: Option<f32>) -> Message {
    packets::resource_set(
        actor,
        halcyon_protocol::ActorResource::Hp,
        balance.unwrap_or_else(|| SigilDebit::Ticks(seconds * TICK_HZ as f32).units()),
    )
}

pub(super) fn sigil_drain(actor: u32, debit: SigilDebit) -> Message {
    halcyon_protocol::ResourceChange {
        actor,
        value: -debit.units(),
        index: halcyon_protocol::ActorResource::Hp.raw(),
        set_mode: 0,
        flags: [1, 0],
    }
    .message()
}

pub(super) fn detonate_available(owner: u32, instance: u32) -> Option<Message> {
    packets::apply_buff(
        owner,
        owner,
        instance,
        BuffDefinition::LyraSpiritFlameDetonateAvailable,
        -1.0,
    )
}

pub(super) fn sigil_pulse(
    target: u32,
    source: u32,
    instance: u32,
    sigil: u32,
    definition: BuffDefinition,
) -> Message {
    // Each 714/715 is a new extended application. Its third formatter
    // word references the live sigil rather than the caster.
    let mut prefix = BuffPrefix::timed_self(target, instance, definition, 0.2);
    prefix.source = source;
    BuffApplication {
        prefix,
        extras: Some(halcyon_protocol::BuffExtras {
            stacks: 1,
            words: [0, 0, sigil, 0],
        }),
        suffix: &[0; 4],
    }
    .to_message()
    .expect("Lyra sigil pulse")
}
