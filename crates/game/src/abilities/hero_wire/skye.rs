//! Skye, c65272bb (slot 19). Fire grants 605 before the projectile hits.
//! Each hit refreshes 602, 601 and 604 with new application IDs. The
//! indicator (603), cancellations and checkpoints refer to the first IDs.

use super::{
    AbilityTickFrames, AbilityWireState, CombatEvent, Event, Message, ProjectileScope, SimBuffKind,
    TICK_HZ, TargetedDelivery, View, World, seconds_to_ticks, wire_id,
};
use halcyon_protocol::{
    BuffApplication, BuffChange, BuffDefinition as Def, BuffExtras, BuffMutation, BuffPrefix,
};

const PENDING_SECONDS: f32 = 1.7;
const STRAFE_SECONDS: f32 = 1.8;
const JETS_MAX_SECONDS: f32 = 1.2;
// The captured binary16 values truncate the two non-exact decimal durations.
const PENDING_BITS: u16 = 0x3ecc;
const JETS_MAX_BITS: u16 = 0x3ccc;

#[derive(Clone, Copy)]
struct Timed {
    instance: u32,
    until: u64,
}

impl Timed {
    fn remaining(self, tick: u64) -> f32 {
        self.until.saturating_sub(tick) as f32 / TICK_HZ as f32
    }
}

#[derive(Clone, Copy)]
struct Lock {
    target: u32,
    target_mark: Timed,
    indicator: u32,
    owner_mark: u32,
    strafe: Timed,
}

#[derive(Default)]
pub(super) struct Perk {
    lock: Option<Lock>,
    pending: Option<Timed>,
    jets: Option<Timed>,
}

impl AbilityWireState {
    /// Called by the basic-projectile projector once per shot, before fan-out.
    pub(crate) fn skye_launch(&mut self, source: u32, tick: u64) -> BuffPrefix {
        self.maybe_reset_for_tick(tick);
        let instance = self.alloc_buff();
        let perk = self.skye.entry(source).or_default();
        let original = perk.pending.filter(|p| p.until > tick);
        perk.pending = Some(Timed {
            instance: original.map_or(instance, |p| p.instance),
            until: tick + seconds_to_ticks(PENDING_SECONDS),
        });
        BuffPrefix {
            target: u32::from(wire_id(source)),
            source: u32::from(wire_id(source)),
            duration_bits: PENDING_BITS,
            instance,
            definition: Def::SkyeJumpJetsPending.as_raw(),
        }
    }
}

fn apply(
    source: u32,
    target: u32,
    instance: u32,
    definition: Def,
    seconds: f32,
    snapshot: bool,
) -> Message {
    let jets = definition == Def::SkyeJumpJets;
    let mut prefix =
        BuffPrefix::timed_self(u32::from(wire_id(target)), instance, definition, seconds);
    prefix.source = u32::from(wire_id(source));
    if jets && seconds >= JETS_MAX_SECONDS {
        prefix.duration_bits = JETS_MAX_BITS;
    } else if definition == Def::SkyeJumpJetsPending && seconds >= PENDING_SECONDS {
        prefix.duration_bits = PENDING_BITS;
    }
    let extras = (snapshot || jets).then_some(BuffExtras {
        stacks: 1,
        words: [if jets { 1f32.to_bits() } else { 0 }, 0, 0, 0],
    });
    BuffApplication {
        prefix,
        extras,
        suffix: if snapshot {
            &[]
        } else if jets {
            &[0; 4]
        } else {
            &[0; 6]
        },
    }
    .to_message()
    .expect("fixed Skye buff body")
}

fn cancel(target: u32, instance: u32) -> Message {
    BuffMutation {
        target: u32::from(wire_id(target)),
        instance,
        change: BuffChange::Cancel,
        padding: &[0; 6],
    }
    .to_message()
    .expect("fixed Skye cancellation body")
}

impl Perk {
    pub(super) fn snapshot(
        &self,
        source: u32,
        tick: u64,
        visible: &impl Fn(u32) -> bool,
        out: &mut Vec<Message>,
    ) {
        if !visible(source) {
            return;
        }
        let active = self.lock.filter(|l| l.target_mark.until > tick);
        if let Some(lock) = active {
            if visible(lock.target) {
                out.push(apply(
                    source,
                    lock.target,
                    lock.target_mark.instance,
                    Def::SkyeLockedOnTarget,
                    lock.target_mark.remaining(tick),
                    true,
                ));
                out.push(apply(
                    source,
                    lock.target,
                    lock.indicator,
                    Def::SkyeHardLockIndicator,
                    -1.,
                    true,
                ));
            }
            out.push(apply(
                source,
                source,
                lock.owner_mark,
                Def::SkyeLockedOnSkye,
                -1.,
                true,
            ));
        }
        for (definition, timer) in [
            (Def::SkyeCircleStrafing, active.map(|l| l.strafe)),
            (Def::SkyeJumpJetsPending, self.pending),
            (Def::SkyeJumpJets, self.jets),
        ] {
            if let Some(timer) = timer.filter(|p| p.until > tick) {
                out.push(apply(
                    source,
                    source,
                    timer.instance,
                    definition,
                    timer.remaining(tick),
                    true,
                ));
            }
        }
    }
}

/// Messages referencing a target require both actor declarations. Keep the
/// caster-only markers independent, including when the old target disappears.
struct Projection<'a> {
    world: &'a World,
    views: &'a [View],
    scope: ProjectileScope,
    frames: &'a mut AbilityTickFrames,
}

impl Projection<'_> {
    fn emit(&mut self, source: u32, recipient: u32, messages: Vec<Message>) {
        let target = (recipient != source).then_some(recipient);
        for (seat, view) in self.views.iter().enumerate() {
            let Some(viewer) = self.world.entities.get(seat) else {
                continue;
            };
            let known = |id| {
                view.knows(id)
                    && self.world.entities.gameplay_index(id).is_some_and(|i| {
                        self.world.entities[i].team == viewer.team
                            || self.world.visible_index(viewer.team, i)
                            || self.scope == ProjectileScope::FullMap && !self.world.is_stealthed(i)
                    })
            };
            if known(source) && target.is_none_or(known) {
                self.frames
                    .impact_and_cleanup
                    .push((TargetedDelivery::PrivateSeat(seat), messages.clone()));
            }
        }
        self.frames
            .impact_and_cleanup
            .push((TargetedDelivery::Observers { source, target }, messages));
    }

    fn clear_target(&mut self, source: u32, old: Lock) {
        let mut ends = Vec::new();
        // On target death the client drops timed 602. The infinite indicator
        // still gets an explicit 0445. A live retarget cancels both in order.
        if old.target_mark.until > self.world.tick
            && self
                .world
                .entities
                .gameplay_index(old.target)
                .is_some_and(|i| self.world.entities.hp(i) > 0.)
        {
            ends.push(cancel(old.target, old.target_mark.instance));
        }
        ends.push(cancel(old.target, old.indicator));
        self.emit(source, old.target, ends);
    }

    fn clear(&mut self, source: u32, lock: Lock) {
        self.clear_target(source, lock);
        let mut ends = vec![cancel(source, lock.owner_mark)];
        if lock.strafe.until > self.world.tick {
            ends.push(cancel(source, lock.strafe.instance));
        }
        self.emit(source, source, ends);
    }

    fn hit(
        &mut self,
        state: &mut AbilityWireState,
        source: u32,
        target: u32,
        instance: u32,
        seconds: f32,
    ) {
        let tick = self.world.tick;
        let old = state.skye.entry(source).or_default().lock;
        let refresh = old.filter(|l| l.target == target && l.target_mark.until > tick);
        // The first ID also identifies the sim mark used by refresh/removal
        // events and by the generic actor snapshot on a visibility transition.
        let target_application = if refresh.is_some() {
            state.alloc_buff()
        } else {
            instance
        };
        let owner = state.alloc_buff();
        self.emit(
            source,
            target,
            vec![apply(
                source,
                target,
                target_application,
                Def::SkyeLockedOnTarget,
                seconds,
                false,
            )],
        );
        if let Some(previous) = old.filter(|l| l.target != target) {
            self.clear_target(source, previous);
        }
        let indicator = if let Some(active) = refresh {
            active.indicator
        } else {
            let id = state.alloc_buff();
            self.emit(
                source,
                target,
                vec![apply(
                    source,
                    target,
                    id,
                    Def::SkyeHardLockIndicator,
                    -1.,
                    false,
                )],
            );
            id
        };
        let strafe = state.alloc_buff();
        self.emit(
            source,
            source,
            vec![
                apply(source, source, owner, Def::SkyeLockedOnSkye, -1., false),
                apply(
                    source,
                    source,
                    strafe,
                    Def::SkyeCircleStrafing,
                    STRAFE_SECONDS,
                    false,
                ),
            ],
        );
        state.skye.entry(source).or_default().lock = Some(Lock {
            target,
            target_mark: Timed {
                instance,
                until: tick + seconds_to_ticks(seconds),
            },
            indicator,
            owner_mark: old.map_or(owner, |l| l.owner_mark),
            strafe: Timed {
                instance: old
                    .filter(|l| l.strafe.until > tick)
                    .map_or(strafe, |l| l.strafe.instance),
                until: tick + seconds_to_ticks(STRAFE_SECONDS),
            },
        });
    }
}

pub(super) fn collect(
    world: &World,
    state: &mut AbilityWireState,
    views: &[View],
    events: &[Event],
    scope: ProjectileScope,
    frames: &mut AbilityTickFrames,
) {
    let mut projection = Projection {
        world,
        views,
        scope,
        frames,
    };
    for event in events {
        match *event {
            Event::Combat(CombatEvent::BuffApplied { buff })
                if buff.kind == SimBuffKind::SkyeTargetLock =>
            {
                projection.hit(
                    state,
                    buff.source,
                    buff.target,
                    buff.instance,
                    buff.remaining_seconds,
                );
            }
            Event::Combat(CombatEvent::BuffUpdated {
                target,
                instance,
                remaining_seconds: Some(seconds),
                ..
            }) => {
                if let Some(source) = lock_source(state, target, instance) {
                    projection.hit(state, source, target, instance, seconds);
                }
            }
            Event::Combat(CombatEvent::BuffRemoved {
                target, instance, ..
            }) => {
                if let Some(source) = lock_source(state, target, instance) {
                    // The sim ends the old mark before adding a new one. In
                    // c65272bb 65.113 s the new 602 precedes both old cancels.
                    if events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::BuffApplied { buff })
                        if buff.kind == SimBuffKind::SkyeTargetLock && buff.source == source && buff.target != target)) {
                        continue;
                    }
                    if let Some(old) = state.skye.get_mut(&source).and_then(|p| p.lock.take()) {
                        projection.clear(source, old);
                    }
                }
            }
            _ => {}
        }
    }

    if state.skye.is_empty() {
        return;
    }
    let tick = world.tick;
    for (i, actor) in world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, a)| a.type_id == super::EntityTemplate::Skye.as_raw())
    {
        let source = actor.id;
        let Some(perk) = state.skye.get_mut(&source) else {
            continue;
        };
        let alive = world.entities.hp(i) > 0.;
        if perk
            .lock
            .is_some_and(|l| !alive || l.target_mark.until <= tick)
            && let Some(lock) = perk.lock.take()
        {
            projection.clear(source, lock);
        }
        if !alive {
            *perk = Perk::default();
            continue;
        }
        if let Some(pending) = perk.pending.filter(|p| p.until > tick)
            && world.entities.walked_position(i, tick).is_some()
        {
            // All seven captured 606 applications immediately follow a 605
            // cancellation on movement. Bound the grant by the remaining
            // pending window and the longest observed duration (1.2 s).
            let seconds = pending.remaining(tick).min(JETS_MAX_SECONDS);
            perk.pending = None;
            let instance = state.alloc_buff();
            state.skye.entry(source).or_default().jets = Some(Timed {
                instance,
                until: tick + seconds_to_ticks(seconds),
            });
            projection.emit(
                source,
                source,
                vec![
                    cancel(source, pending.instance),
                    apply(source, source, instance, Def::SkyeJumpJets, seconds, false),
                ],
            );
        }
    }
}

fn lock_source(state: &AbilityWireState, target: u32, instance: u32) -> Option<u32> {
    state.skye.iter().find_map(|(&source, perk)| {
        perk.lock
            .filter(|l| l.target == target && l.target_mark.instance == instance)
            .map(|_| source)
    })
}
