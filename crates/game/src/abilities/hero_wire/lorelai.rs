//! Fish Food and Splashdown. In ARAL 04 #12274..14646 one Fish Food
//! survives both the warning and the damaging pool. #22868 is Waterwall's
//! pool at the recipient's final position, with no point projectile.
use super::{
    AbilityTickFrames, AbilityWireState, CombatChildTemplate as Child, Message, Position, TICK_HZ,
    TargetedDelivery, View, World, field, packets, seconds_to_ticks,
};
use halcyon_protocol::{
    BuffApplication, BuffDefinition as Def, BuffExtras, BuffPrefix, MASK_HIDDEN,
};
use halcyon_sim::{
    ActiveCombatChild, CombatEvent, Event, HeroAbilityEvent, ImpactEffect, NativeItemStat,
};
use std::collections::BTreeMap;

const KILL_DELAY: u64 = 3 * TICK_HZ / 10;

pub(crate) fn place_waterwall(
    world: &World,
    events: &[Event],
    out: &mut Vec<Message>,
    visible: impl Fn(u32) -> bool,
) {
    use halcyon_protocol::{ActorResource, ResourceChange};
    use halcyon_sim::{AbilitySlot, CastTarget};
    for event in events {
        let Event::Combat(CombatEvent::Cast {
            source,
            slot: AbilitySlot::C,
            target: CastTarget::Entity(target),
            ..
        }) = *event
        else {
            continue;
        };
        if !visible(source)
            || !visible(target)
            || !world.entities.gameplay_index(source).is_some_and(|i| {
                world.entities[i].type_id == halcyon_data::EntityTemplate::Lorelai.as_raw()
            })
        {
            continue;
        }
        let mut effects = Vec::new();
        crate::modes::aral::item_debuffs::append_capacitor(world, source, target, &mut effects);
        if !effects.is_empty()
            && let Some(i) = out.iter().position(|m| {
                ResourceChange::read(m).is_some_and(|r| {
                    r.actor == u32::from(super::wire_id(target))
                        && r.resource() == ActorResource::Barrier
                        && r.value > 0.
                })
            })
        {
            out.splice(i + 1..i + 1, effects);
        }
    }
}

pub(super) struct Snap {
    source: u32,
    targets: Vec<u32>,
    actor: u32,
    slot: u8,
    marker: Message,
}

/// Allocate the 950 instance once for the live observer and all six seats.
/// Pools which missed the snap use the normal Warning -> Active transition.
pub(crate) fn prepare_snaps(world: &World, state: &mut AbilityWireState, events: &[Event]) {
    state.fish_snaps.clear();
    if !events.iter().any(|e| {
        matches!(
            e,
            Event::Combat(CombatEvent::Damage {
                effect: ImpactEffect::LorelaiFishFood { snap: true, .. },
                ..
            })
        )
    }) {
        return;
    }
    for child in world.active_combat_children().filter(|child| {
        child.template == Child::LorelaiFishFood && child.armed_at == Some(world.tick)
    }) {
        let targets: Vec<u32> = events
            .iter()
            .filter_map(|event| match *event {
                Event::Combat(CombatEvent::Damage {
                    source,
                    target,
                    effect: ImpactEffect::LorelaiFishFood { snap: true, .. },
                    ..
                }) if source == child.owner => Some(super::wire_id(target).into()),
                _ => None,
            })
            .collect();
        if targets.is_empty() {
            continue;
        }
        let marker = state.alloc_buff();
        let Some(pool) = state.pools.get_mut(&child.id) else {
            continue;
        };
        pool.phase = Phase::Active {
            until: world.tick + seconds_to_ticks(child.remaining_seconds),
        };
        pool.marker = marker;
        if let Some(marker) = pool.effect(world.tick) {
            state.fish_snaps.push(Snap {
                source: super::wire_id(child.owner).into(),
                targets,
                actor: pool.actor,
                slot: pool.slot,
                marker,
            });
        }
    }
}

/// The first hit on each admitted victim is the snap. Both the pool and
/// the initial strikes use impact word 458. The reveal pair for the first
/// pulse belongs after 950 (04 #23942..23946).
pub(crate) fn place_snaps(state: &AbilityWireState, view: &View, impacts: &mut Vec<Message>) {
    for snap in &state.fish_snaps {
        if !view.mirror.knows_child(snap.slot, snap.actor) {
            continue;
        }
        let mut targets = snap.targets.clone();
        let mut insert = 0;
        for (i, m) in impacts.iter().enumerate() {
            if m.is(crate::Opcode::HealthImpact)
                && let Ok(hit) = halcyon_protocol::ImpactBody::read_body(&m.body)
                && hit.source == snap.source
                && hit.word == crate::replication::messages::LORELAI_FISH_FOOD
                && let Some(idx) = targets.iter().position(|&target| target == hit.target)
            {
                targets.swap_remove(idx);
                insert = i + 1;
            }
        }
        impacts.insert(insert, snap.marker.clone());
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct WaterSource {
    pool: u32,
    instance: u32,
    crystal: f32,
    expires: u64,
}

impl WaterSource {
    fn message(self, source: u32, tick: u64) -> Message {
        let caster = super::wire_id(source).into();
        BuffApplication {
            prefix: BuffPrefix {
                target: caster,
                source: caster,
                instance: self.instance,
                definition: Def::LorelaiWaterSourceEmpowered.as_raw(),
                duration_bits: BuffPrefix::truncated_duration_bits(duration(self.expires, tick)),
            },
            // ARAL 04 #33983..34172: all eleven grants name child 7020.
            extras: Some(BuffExtras {
                stacks: 1,
                words: [0, 0, self.pool, 0],
            }),
            suffix: &[],
        }
        .to_message()
        .expect("Lorelai water source")
    }
}

fn crystal_delta(source: u32, delta: f32) -> Message {
    packets::attribute_delta(
        super::wire_id(source).into(),
        u32::MAX,
        NativeItemStat::CrystalPower,
        delta,
    )
}

pub(super) fn power(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    frames: &mut AbilityTickFrames,
) {
    let delivery = |source| TargetedDelivery::VisibleTo {
        source,
        target: None,
    };
    for event in events {
        let Event::HeroAbility(HeroAbilityEvent::LorelaiWaterSource {
            source,
            pool,
            crystal,
            duration,
        }) = *event
        else {
            continue;
        };
        let Some(child) = state.pools.get(&pool).filter(|p| p.source == source) else {
            continue;
        };
        let active = WaterSource {
            pool: child.actor,
            instance: state.alloc_buff(),
            crystal,
            expires: world.tick + seconds_to_ticks(duration),
        };
        let previous = state.water_sources.insert(source, active);
        let mut out = vec![active.message(source, world.tick)];
        let delta = crystal - previous.map_or(0., |p| p.crystal);
        if delta != 0. {
            out.push(crystal_delta(source, delta));
        }
        frames.impact_and_cleanup.push((delivery(source), out));
    }
    state.water_sources.retain(|&source, p| {
        let live = p.expires > world.tick
            && world
                .entities
                .gameplay_index(source)
                .is_some_and(|idx| world.entities.hp(idx) > 0.);
        if !live {
            frames
                .impact_and_cleanup
                .push((delivery(source), vec![crystal_delta(source, -p.crystal)]));
        }
        live
    });
}

pub(super) fn resume_power(
    state: &AbilityWireState,
    tick: u64,
    visible: impl Fn(u32) -> bool,
    out: &mut Vec<Message>,
) {
    // HeroSpawn already includes the active flat crystal bonus.
    for (&source, p) in &state.water_sources {
        if p.expires > tick
            && visible(source)
            && state
                .pools
                .values()
                .any(|pool| pool.actor == p.pool && !matches!(pool.phase, Phase::Dead { .. }))
        {
            out.push(p.message(source, tick));
        }
    }
}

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
