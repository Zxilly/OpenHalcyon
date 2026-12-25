//! ARAL 00 #25290..25577 and #38451..38613. The host, attachment
//! handler, modal button, and movement lock have independent instances.
//! Shimmer Strike has no extra 041A override or 0410 detonation.
use super::{
    AbilitySlot, AbilityTickFrames, AbilityWireState, BuffDefinition as Def, CastTarget,
    CombatEvent, CooldownMode, EntityTemplate, Event, HeroAbilityEvent as Hero, Message,
    PendingProjectileFire, PendingProjectilePayload, Position, ProjectileScope, Seat, TICK_HZ,
    TargetedDelivery, View, World, catalog, emit_projected_projectile, fnv1a_32,
    lookup_hero_ability_slots_by_raw, packets, wire_id,
};
use crate::replication::messages::movement_point;
use halcyon_protocol::ForcedMoveMode;
use halcyon_protocol::{HealthImpactType, OrbitAction, OrbitPosition};
use halcyon_sim::{ImpactEffect, ProjectileDefinition};

const KEY: u32 = fnv1a_32("Ability__Idris__C");
const TRACKING_PROFILE: u32 = 0x3e32_70a0;
const ACTION_DURATION: f32 = 2.2;
const DONT_CATCH_DURATION: f32 = 0.8;
const INFINITE: f32 = -1.;
const HEAL_PRESENTATION: u16 = 5;

pub(super) struct Orbit {
    host: u32,
    enemy: bool,
    host_buff: u32,
    handler: u32,
    attached: u32,
    protected: u32,
    dont_catch: u32,
    stamina: u32,
    modal: Option<u32>,
    tick: u64,
    duration: f32,
}

fn actor(id: u32) -> u32 {
    wire_id(id).into()
}
fn position(world: &World, point: Position) -> OrbitPosition {
    let [x, y, z] = movement_point(world, point);
    OrbitPosition {
        x_bits: x.to_bits(),
        y_bits: y.to_bits(),
        z_bits: z.to_bits(),
    }
}
pub(super) fn grant(id: u32, instance: u32, definition: Def, seconds: f32) -> Message {
    packets::grant_effect(actor(id), actor(id), instance, definition, seconds, None)
}
fn cancel(id: u32, instance: u32) -> Message {
    packets::end_buff(actor(id), instance, false).expect("active Shimmer Strike instance")
}

impl Orbit {
    fn host_buff(&self, id: u32) -> Message {
        let def = if self.enemy {
            Def::IdrisCAttachedEnemy
        } else {
            Def::IdrisCAttachedAlly
        };
        packets::grant_effect(
            actor(self.host),
            actor(id),
            self.host_buff,
            def,
            INFINITE,
            None,
        )
    }
    fn start(&self, world: &World, id: u32, center: Position) -> Message {
        OrbitAction::Start {
            actor: actor(id),
            unknown: [0, 0],
            center: actor(self.host),
            parameter: 0,
            position: position(world, center),
            padding: None,
        }
        .to_message()
    }
    fn protection(&self, id: u32, elapsed: f32, out: &mut Vec<Message>) {
        out.extend([
            grant(id, self.protected, Def::Invulnerable, INFINITE),
            grant(id, self.dont_catch, Def::IdrisDontCatch, INFINITE),
        ]);
        if elapsed < ACTION_DURATION {
            out.push(grant(
                id,
                self.stamina,
                Def::IdrisStaminaPaused,
                ACTION_DURATION - elapsed,
            ));
        }
    }
}

impl AbilityWireState {
    pub(crate) fn append_shimmer_orbits(
        &self,
        world: &World,
        visible: impl Fn(u32) -> bool,
        out: &mut Vec<Message>,
    ) {
        for (&id, orbit) in &self.shimmer {
            if visible(id)
                && visible(orbit.host)
                && let Some(host) = world.entities.gameplay_index(orbit.host)
            {
                out.push(orbit.start(world, id, world.entities.position(host)));
            }
        }
    }
}

pub(super) fn resume(
    world: &World,
    state: &AbilityWireState,
    visible: &impl Fn(u32) -> bool,
    out: &mut Vec<Message>,
) {
    for (&id, orbit) in &state.shimmer {
        if !visible(id) || !visible(orbit.host) {
            continue;
        }
        let elapsed = world.tick.saturating_sub(orbit.tick) as f32 / TICK_HZ as f32;
        let Some(host) = world
            .entities
            .gameplay_index(orbit.host)
            .filter(|_| elapsed < orbit.duration)
        else {
            continue;
        };
        out.extend([
            orbit.host_buff(id),
            grant(
                id,
                orbit.handler,
                Def::IdrisCAttachmentHandler,
                orbit.duration - elapsed,
            ),
            grant(id, orbit.attached, Def::IdrisCAttached, INFINITE),
            orbit.start(world, id, world.entities.position(host)),
        ]);
        orbit.protection(id, elapsed, out);
        if let Some(modal) = orbit.modal {
            out.push(grant(id, modal, Def::IdrisCAttachedLeapModal, INFINITE));
        }
    }
    for (&id, &(instance, until)) in &state.shimmer_detach_stamina {
        if world.tick < until && visible(id) {
            let remaining = (until - world.tick) as f32 / TICK_HZ as f32;
            out.push(grant(id, instance, Def::IdrisStaminaPaused, remaining));
        }
    }
}

pub(super) fn owns(world: &World, events: &[Event], event: &Event) -> bool {
    let Event::Combat(
        CombatEvent::CastStarted {
            source,
            slot: AbilitySlot::C,
            ..
        }
        | CombatEvent::CastReleased {
            source,
            slot: AbilitySlot::C,
            ..
        }
        | CombatEvent::Cast {
            source,
            slot: AbilitySlot::C,
            ..
        }
        | CombatEvent::AbilityOverrideChanged {
            source,
            slot: AbilitySlot::C,
            ..
        },
    ) = *event
    else {
        return false;
    };
    world
        .entities
        .gameplay_index(source)
        .is_some_and(|i| world.entities[i].type_id == EntityTemplate::Idris.as_raw())
        && events.iter().any(|e| {
            matches!(e,Event::HeroAbility(
            Hero::IdrisBlink{source:id,..} | Hero::IdrisDetach{source:id,..}
        ) if *id==source)
        })
}

fn release(
    world: &World,
    state: &mut AbilityWireState,
    seats: &[Seat],
    source: u32,
    target: CastTarget,
    at: Position,
    enemy: bool,
) -> Vec<Message> {
    let mut out = Vec::new();
    let hero = EntityTemplate::Idris.as_raw();
    let slot = AbilitySlot::C;
    let selector = if matches!(target, CastTarget::Point(_)) {
        lookup_hero_ability_slots_by_raw(hero).and_then(|s| s.index_of("Ability__Idris__C_LeapOff"))
    } else {
        catalog::primary_selector(hero, slot)
    };
    let pending = world
        .entities
        .gameplay_index(source)
        .and_then(|i| seats.get(i))
        .and_then(|s| s.native_abilities.catalog_cast.as_ref())
        .filter(|p| p.source == source && p.slot == slot && p.target == target)
        .map(|p| p.reply.clone());
    out.extend(pending.or_else(|| {
        catalog::cast_message_with_selector(world, source, hero, slot, selector, target)
    }));
    out.push(Message::position(wire_id(source), at.x, at.y));
    out.push(grant(
        source,
        state.alloc_buff(),
        Def::Revealed,
        ACTION_DURATION,
    ));
    if enemy {
        out.push(grant(
            source,
            state.alloc_buff(),
            Def::GloballyVisible,
            ACTION_DURATION,
        ));
    }
    out.push(grant(
        source,
        state.alloc_buff(),
        Def::IdrisDontCatch,
        DONT_CATCH_DURATION,
    ));
    out
}

fn heal(events: &[Event], source: u32, target: u32) -> Option<Message> {
    events.iter().find_map(|e| match *e {
        Event::HeroAbility(Hero::IdrisHeal {
            source: caster,
            target: victim,
            amount,
        }) if caster == source && victim == target => Some(Message::health_impact(
            actor(target),
            actor(source),
            amount,
            HEAL_PRESENTATION,
            HealthImpactType::Weapon.raw(),
            0,
        )),
        _ => None,
    })
}

fn route(source: u32, host: u32) -> TargetedDelivery {
    TargetedDelivery::VisibleTo {
        source,
        target: Some(host),
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    events: &[Event],
    seats: &[Seat],
    views: &[View],
    scope: ProjectileScope,
    out: &mut AbilityTickFrames,
) {
    for event in events {
        match *event {
            Event::HeroAbility(Hero::IdrisBlink {
                source,
                host,
                origin,
                hostile,
            }) => {
                let batch = release(
                    world,
                    state,
                    seats,
                    source,
                    CastTarget::Entity(host),
                    origin,
                    hostile,
                );
                out.cast_and_launch.push((route(source, host), batch));
            }
            Event::HeroAbility(Hero::IdrisAttach {
                source,
                host,
                origin,
                center,
                hostile,
                duration,
                heal_fraction,
            }) => {
                state.shimmer_detach_stamina.remove(&source);
                let orbit = Orbit {
                    host,
                    enemy: hostile,
                    tick: world.tick,
                    duration,
                    modal: None,
                    host_buff: state.alloc_buff(),
                    handler: state.alloc_buff(),
                    attached: state.alloc_buff(),
                    stamina: state.alloc_buff(),
                    protected: state.alloc_buff(),
                    dont_catch: state.alloc_buff(),
                };
                let mut before = vec![orbit.host_buff(source)];
                if !hostile && heal_fraction > 0. {
                    before.push(packets::grant_effect(
                        actor(host),
                        actor(source),
                        state.alloc_buff(),
                        Def::HealPercentUsingBuffVar,
                        INFINITE,
                        Some([heal_fraction, 0.]),
                    ));
                    before.extend(heal(events, source, host));
                }
                before.push(grant(
                    source,
                    orbit.handler,
                    Def::IdrisCAttachmentHandler,
                    duration,
                ));
                out.cast_and_launch.push((route(source, host), before));
                // No 0410/0411 follows any of the eight tracked attachments.
                emit_projected_projectile(
                    out,
                    views,
                    seats,
                    world,
                    scope,
                    PendingProjectileFire {
                        source,
                        proj_id: state.projectile_ids.allocate(),
                        profile_word: TRACKING_PROFILE,
                        baron_tube_instance: None,
                        operand: ProjectileDefinition::IdrisShimmerStrike as u16,
                        payload: PendingProjectilePayload::Tracked {
                            origin_actor: None,
                            target_id: Some(host),
                            speed: 0.,
                        },
                    },
                );
                let mut after = vec![grant(source, orbit.attached, Def::IdrisCAttached, INFINITE)];
                after.extend(heal(events, source, source));
                after.push(orbit.start(world, source, center));
                after.push(Message::position(wire_id(source), origin.x, origin.y));
                orbit.protection(source, 0., &mut after);
                out.cast_and_launch.push((route(source, host), after));
                out.shimmer.push(Placement::Attach {
                    source,
                    host,
                    instance: orbit.host_buff,
                });
                state.shimmer.insert(source, orbit);
            }
            Event::HeroAbility(Hero::IdrisLeapReady { source, host }) => {
                let instance = state.alloc_buff();
                if let Some(orbit) = state
                    .shimmer
                    .get_mut(&source)
                    .filter(|o| o.host == host && o.modal.is_none())
                {
                    orbit.modal = Some(instance);
                    out.cast_and_launch.push((
                        route(source, host),
                        vec![grant(
                            source,
                            instance,
                            Def::IdrisCAttachedLeapModal,
                            INFINITE,
                        )],
                    ));
                }
            }
            Event::HeroAbility(Hero::IdrisDetach {
                source,
                host,
                center,
                aim,
                cooldown,
            }) => {
                let mut batch = aim.map_or_else(Vec::new, |aim| {
                    release(
                        world,
                        state,
                        seats,
                        source,
                        CastTarget::Point(aim),
                        center,
                        false,
                    )
                });
                let timer =
                    packets::modify_cooldown(actor(source), KEY, cooldown, CooldownMode::Set);
                let Some(orbit) = state.shimmer.remove(&source) else {
                    batch.push(timer);
                    out.cast_and_launch.push((
                        TargetedDelivery::VisibleTo {
                            source,
                            target: None,
                        },
                        batch,
                    ));
                    continue;
                };
                batch.extend([
                    cancel(source, orbit.handler),
                    timer,
                    cancel(source, orbit.attached),
                    OrbitAction::Cancel {
                        actor: actor(source),
                        position: position(world, center),
                        padding: None,
                    }
                    .to_message(),
                    cancel(source, orbit.protected),
                    cancel(source, orbit.dont_catch),
                ]);
                if let Some(modal) = orbit.modal {
                    batch.push(cancel(source, modal));
                }
                batch.push(cancel(host, orbit.host_buff));
                let stamina = state.alloc_buff();
                state.shimmer_detach_stamina.insert(
                    source,
                    (
                        stamina,
                        world.tick + super::seconds_to_ticks(ACTION_DURATION),
                    ),
                );
                batch.push(grant(
                    source,
                    stamina,
                    Def::IdrisStaminaPaused,
                    ACTION_DURATION,
                ));
                out.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: None,
                    },
                    batch,
                ));
                if orbit.enemy {
                    out.shimmer.push(Placement::FinalPulse {
                        source,
                        host,
                        stamina,
                    });
                }
            }
            Event::HeroAbility(Hero::IdrisSweep { source, center }) => {
                out.shimmer.push(Placement::Sweep { source, center })
            }
            Event::Lifecycle(super::LifecycleEvent::Death { id, .. }) => {
                state.shimmer.remove(&id);
                state.shimmer_detach_stamina.remove(&id);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Placement {
    Attach {
        source: u32,
        host: u32,
        instance: u32,
    },
    FinalPulse {
        source: u32,
        host: u32,
        stamina: u32,
    },
    Sweep {
        source: u32,
        center: Position,
    },
}

impl Placement {
    pub(super) fn schedule(
        &self,
        frame: &mut crate::replication::SeatTickFrame,
        edits: &mut Vec<super::contacts::Edit<'_>>,
    ) {
        use super::contacts::{Anchor, Edit};
        let (source, target, effect, anchor) = match *self {
            Self::Attach {
                source,
                host,
                instance,
            } => (
                source,
                host,
                ImpactEffect::IdrisLatch,
                Anchor::After(instance),
            ),
            Self::FinalPulse {
                source,
                host,
                stamina,
            } => (
                source,
                host,
                ImpactEffect::IdrisPulse,
                Anchor::Before(stamina),
            ),
            Self::Sweep { source, center } => {
                let movements = &mut frame.phase2_movement;
                if let Some(i) = movements.iter().position(|m| {
                    m.forced_move()
                        .is_some_and(|m| m.actor == actor(source) && m.mode == ForcedMoveMode::Dash)
                }) {
                    let hits = &mut frame.phase4_impacts_health;
                    hits.push(movements.remove(i));
                    hits.push(Message::position(wire_id(source), center.x, center.y));
                }
                return;
            }
        };
        // A recast can follow the last periodic hit in the same tick.
        // No other spell or item is a substitute for this exact component.
        if let Some(hit) = frame
            .delivered
            .iter()
            .rev()
            .find(|h| (h.source, h.target, h.effect) == (source, target, effect))
        {
            edits.push(Edit::Cast { hit: *hit, anchor });
        }
    }
}

// Only the hero-to-hero form uses a zero parameter. Keep the child,
// tree-anchor and arbitrary extension forms out of this allowlist.
pub(crate) fn recordable(m: &Message) -> bool {
    let hero = |actor: u32| (1500..=1509).contains(&actor);
    let valid = |p: OrbitPosition| {
        [p.x_bits, p.y_bits, p.z_bits]
            .into_iter()
            .all(|b| f32::from_bits(b).abs() <= 512.)
    };
    match m.orbit_action() {
        Some(OrbitAction::Start {
            actor,
            center,
            unknown: [0, 0],
            parameter: 0,
            position,
            padding: None,
        }) => hero(actor) && hero(center) && actor != center && valid(position),
        Some(OrbitAction::Cancel {
            actor,
            position,
            padding: None,
        }) => hero(actor) && valid(position),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::aral::fixtures;
    use crate::replication::{SeatTickFrame, impact::Delivered};
    use halcyon_protocol::Fields;

    #[test]
    fn detach_takes_only_the_delivered_pulse_even_with_another_crystal_hit() {
        // ARAL 00, #99564..99578. Put an earlier crystal hit on that
        // same host and give a second seat only the earlier hit.
        let f: std::collections::BTreeMap<_, _> =
            fixtures::indexed(include_str!("../../modes/aral/fixtures/idris_shimmer.tsv"))
                .map(|(_, n, m)| (n, m))
                .collect();
        let group = |indices: &[usize]| indices.iter().map(|n| f[n].clone()).collect::<Vec<_>>();
        let Ok(Fields::BuffApplication(stamina)) = f[&99578].fields() else {
            panic!()
        };
        let mut plan = AbilityTickFrames::default();
        plan.shimmer.push(Placement::FinalPulse {
            source: 1,
            host: 3,
            stamina: stamina.prefix.instance,
        });
        let earlier = group(&[99289]);
        let mut visible = SeatTickFrame {
            phase3_cast_launch: group(&[99564, 99578]),
            phase4_impacts_health: earlier.clone(),
            ..Default::default()
        };
        let hidden = visible.clone();
        visible.phase4_impacts_health.push(f[&99567].clone());
        visible.delivered.push(Delivered {
            source: 1,
            target: 3,
            effect: ImpactEffect::IdrisPulse,
            component: halcyon_sim::DamageOrigin::Ability,
            first: 1,
            sight: 1,
            offset: 1,
        });
        let mut seats = [visible, hidden];
        plan.place_contacts(false, &mut seats);
        assert_eq!(seats[0].phase4_impacts_health, earlier);
        assert_eq!(seats[0].phase3_cast_launch, group(&[99564, 99567, 99578]));
        assert_eq!(seats[1].phase4_impacts_health, earlier);
        assert_eq!(seats[1].phase3_cast_launch, group(&[99564, 99578]));
    }
}
