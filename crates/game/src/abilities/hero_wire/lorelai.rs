//! Fish Food and Splashdown. In ARAL 04 #12274..14646 one Fish Food
//! survives both the warning and the damaging pool. #22868 is Waterwall's
//! pool at the recipient's final position, with no point projectile.
use super::{
    AbilityTickFrames, AbilityWireState, CombatChildTemplate as Child, Message, Position, TICK_HZ,
    TargetedDelivery, View, World, field, packets, seconds_to_ticks,
};
use halcyon_protocol::{BuffDefinition as Def, MASK_HIDDEN};
use halcyon_sim::ActiveCombatChild;
use std::collections::BTreeMap;

const KILL_DELAY: u64 = 3 * TICK_HZ / 10;

#[derive(Debug, Clone, Copy)]
enum Phase {
    Warning { until: u64 },
    Active { until: u64 },
    Fading { death: u64 },
    Dead { remove: u64 },
}

#[derive(Debug, Clone)]
pub(super) struct Pool {
    template: Child,
    source: u32,
    owner: packets::ChildOwner,
    actor: u32,
    team: u8,
    pub(super) slot: u8,
    position: Position,
    heading: (f32, f32),
    masks: [u8; 8],
    phase: Phase,
    marker: u32,
    reveal: Option<(u32, u64)>,
}

fn duration(end: u64, tick: u64) -> f32 {
    end.saturating_sub(tick) as f32 / TICK_HZ as f32
}

impl Pool {
    fn effect(&self, tick: u64) -> Option<Message> {
        let (definition, seconds) = match self.phase {
            Phase::Warning { until } => (Def::LorelaiFishFoodDelay, duration(until, tick)),
            Phase::Active { until } if self.template == Child::LorelaiFishFood => {
                (Def::LorelaiFishFoodDamagePerSecond, duration(until, tick))
            }
            Phase::Active { .. } => (Def::LorelaiSplashdown, -1.),
            Phase::Fading { death } => (Def::DelayedKill, duration(death, tick)),
            Phase::Dead { .. } => return None,
        };
        Some(packets::grant_effect(
            self.actor,
            self.owner.wire,
            self.marker,
            definition,
            seconds,
            None,
        ))
    }

    fn masks(&self, world: &World) -> [u8; 8] {
        let revealed = self.reveal.is_some_and(|(_, end)| world.tick < end);
        field::visibility(world, self.team, self.position, revealed)
    }

    fn declare(&self, world: &World, out: &mut Vec<Message>) {
        if matches!(self.phase, Phase::Dead { .. }) {
            return;
        }
        out.push(packets::spawn_child_entity(
            self.template,
            self.actor,
            self.owner,
            self.slot,
            self.team,
            super::child_position(world, self.template, self.position),
            self.heading,
        ));
        if let Some((instance, end)) = self.reveal.filter(|(_, end)| *end > world.tick) {
            out.push(packets::grant_effect(
                self.actor,
                self.actor,
                instance,
                Def::Revealed,
                duration(end, world.tick),
                None,
            ));
        }
        out.extend(self.effect(world.tick));
        field::show(self.actor, self.masks, None, out);
    }

    fn advance(
        &mut self,
        world: &World,
        live: Option<&ActiveCombatChild>,
        state: &mut AbilityWireState,
        frames: &mut AbilityTickFrames,
    ) -> bool {
        let tick = world.tick;
        let mut out = Vec::new();
        let mut keep = true;
        match (self.phase, live) {
            (Phase::Dead { remove }, _) if tick >= remove => {
                field::remove(self.actor, &mut out);
                keep = false;
            }
            (Phase::Fading { death }, _) if tick >= death => {
                self.phase = Phase::Dead {
                    remove: tick + field::CORPSE_TICKS,
                };
                self.reveal = None;
                field::death(self.actor, state, &mut out);
            }
            (Phase::Warning { .. } | Phase::Active { .. }, None) => {
                self.phase = Phase::Fading {
                    death: tick + KILL_DELAY,
                };
                self.marker = state.alloc_buff();
                out.extend(self.effect(tick));
            }
            (Phase::Warning { .. }, Some(child)) if child.active_phase => {
                self.phase = Phase::Active {
                    until: tick + seconds_to_ticks(child.remaining_seconds),
                };
                self.marker = state.alloc_buff();
                out.extend(self.effect(tick));
            }
            _ => {}
        }
        if keep {
            let masks = self.masks(world);
            field::show(self.actor, masks, Some(self.masks), &mut out);
            self.masks = masks;
        }
        if !out.is_empty() {
            frames.cast_and_launch.push((
                TargetedDelivery::DeclaredChild {
                    actor: self.actor,
                    slot: self.slot,
                },
                out,
            ));
        }
        keep
    }
}

pub(super) fn sync(
    world: &World,
    children: &BTreeMap<u64, ActiveCombatChild>,
    state: &mut AbilityWireState,
    views: &[View],
    frames: &mut AbilityTickFrames,
) {
    if !state.pools.is_empty() {
        let mut pools = std::mem::take(&mut state.pools);
        pools.retain(|id, pool| pool.advance(world, children.get(id), state, frames));
        state.pools = pools;
    }
    for child in children.values() {
        if !matches!(
            child.template,
            Child::LorelaiFishFood | Child::LorelaiSplashdown
        ) || state.pools.contains_key(&child.id)
        {
            continue;
        }
        let Some(index) = world.entities.gameplay_index(child.owner) else {
            continue;
        };
        let Some(slot) = state.alloc_child_slot() else {
            continue;
        };
        let source = child.owner;
        let origin = child
            .cast_origin
            .unwrap_or_else(|| world.entities.position(index));
        let point = child.position;
        let phase = if let Some(until) = child.armed_at.filter(|until| *until > world.tick) {
            Phase::Warning { until }
        } else {
            Phase::Active {
                until: world.tick + seconds_to_ticks(child.remaining_seconds),
            }
        };
        let marker = state.alloc_buff();
        let reveal = matches!(phase, Phase::Warning { .. }).then(|| {
            (
                state.alloc_buff(),
                world.tick + seconds_to_ticks(field::REVEAL_SECONDS),
            )
        });
        let mut pool = Pool {
            template: child.template,
            source,
            owner: packets::ChildOwner::declared(views, source),
            actor: state.alloc_child_actor(),
            team: world.entities[index].team,
            slot,
            position: point,
            heading: (point.x - origin.x, point.y - origin.y),
            masks: [MASK_HIDDEN; 8],
            phase,
            marker,
            reveal,
        };
        pool.masks = pool.masks(world);
        let mut out = Vec::new();
        pool.declare(world, &mut out);
        frames
            .cast_and_launch
            .push((TargetedDelivery::AllDeclared { actor: source }, out));
        state.pools.insert(child.id, pool);
    }
}

impl AbilityWireState {
    pub(super) fn resume_pools(&self, world: &World, view: &View, out: &mut Vec<Message>) {
        for pool in self.pools.values() {
            if view.knows(pool.source) {
                pool.declare(world, out);
            }
        }
    }
}
