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
    recipient: Recipient,
    target_mark: Timed,
    indicator: u32,
    owner_mark: u32,
    strafe: Timed,
}

#[derive(Clone, Copy)]
enum Recipient {
    Unit,
    Mine(u8),
    RemovedMine,
}

impl Lock {
    fn target_snapshot(self, source: u32, tick: u64, out: &mut Vec<Message>) {
        out.push(apply(
            source,
            self.target,
            self.target_mark.instance,
            Def::SkyeLockedOnTarget,
            self.target_mark.remaining(tick),
            true,
        ));
        out.push(apply(
            source,
            self.target,
            self.indicator,
            Def::SkyeHardLockIndicator,
            -1.,
            true,
        ));
    }
}

pub(super) fn mine_snapshot(
    perks: &std::collections::BTreeMap<u32, Perk>,
    actor: u32,
    view: &View,
    tick: u64,
    out: &mut Vec<Message>,
) {
    for (&source, perk) in perks {
        if let Some(lock) = perk.lock
            && matches!(lock.recipient, Recipient::Mine(_))
            && u32::from(wire_id(lock.target)) == actor
            && lock.target_mark.until > tick
            && view.knows(source)
        {
            lock.target_snapshot(source, tick, out);
        }
    }
}

pub(super) fn mine_died(
    state: &mut AbilityWireState,
    actor: u32,
    tick: u64,
    out: &mut Vec<Message>,
) {
    for perk in state.skye.values_mut() {
        if let Some(lock) = &mut perk.lock
            && matches!(lock.recipient, Recipient::Mine(_))
            && u32::from(wire_id(lock.target)) == actor
        {
            // 08 #17209 and #17697 retire 603 between 1054 and 61.
            // The owner keeps 601/604 until the following update.
            out.push(cancel(lock.target, lock.indicator));
            lock.recipient = Recipient::RemovedMine;
            lock.target_mark.until = tick + TICK_HZ / 10;
        }
    }
}

// ARAL 08: each 0416/0 is followed by 61 and a 607 carrying the angle
// in radians. The barrage keeps that angle while the launcher moves.
const LOCKED_PENDING_SECONDS: f32 = 0.5;
const BARRAGE_HIT_SECONDS: f32 = 0.2;
const PIERCING_HIT_SECONDS: f32 = 0.6;

#[derive(Clone, Copy)]
struct Barrage {
    timer: Timed,
    angle: f32,
}

fn with_words(
    source: u32,
    target: u32,
    instance: u32,
    definition: Def,
    seconds: f32,
    extras: BuffExtras,
) -> Message {
    let mut prefix =
        BuffPrefix::timed_self(u32::from(wire_id(target)), instance, definition, seconds);
    prefix.source = u32::from(wire_id(source));
    prefix.duration_bits = BuffPrefix::truncated_duration_bits(seconds);
    BuffApplication {
        prefix,
        extras: Some(extras),
        suffix: &[0; 4],
    }
    .to_message()
    .expect("fixed Skye effect")
}

impl Barrage {
    fn message(self, source: u32, tick: u64) -> Message {
        with_words(
            source,
            source,
            self.timer.instance,
            Def::SkyeForwardBarrage,
            self.timer.remaining(tick),
            BuffExtras {
                stacks: 1,
                words: [self.angle.to_bits(), 0, 0, 0],
            },
        )
    }
}

pub(super) fn begin_barrage(
    world: &World,
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
    source: u32,
    direction: [f32; 2],
) {
    if state.skye.get(&source).is_some_and(|p| p.barrage.is_some()) {
        return;
    }
    let Some(remaining) = world.skye_barrage_remaining_ticks(source) else {
        return;
    };
    let reveal = state.alloc_buff();
    let channel = Barrage {
        timer: Timed {
            instance: state.alloc_buff(),
            until: world.tick + remaining,
        },
        angle: direction[1].atan2(direction[0]),
    };
    state.skye.entry(source).or_default().barrage = Some(channel);
    frames.cast_and_launch.push((
        TargetedDelivery::VisibleTo {
            source,
            target: None,
        },
        vec![
            apply(source, source, reveal, Def::Revealed, 2.2, false),
            channel.message(source, world.tick),
        ],
    ));
}

fn finish_barrage(
    world: &World,
    frames: &mut AbilityTickFrames,
    source: u32,
    channel: Barrage,
    alive: bool,
) {
    let mut messages = Vec::with_capacity(2);
    // Natural expiry and death consume 607 locally. Only the two early
    // Suri Strike interruptions (#28502 and #40398) explicitly cancel it.
    if alive && channel.timer.until > world.tick {
        messages.push(cancel(source, channel.timer.instance));
    }
    if let Some([ready, _, _]) = world.actor_cooldowns(source) {
        let remaining = ready.saturating_sub(world.tick);
        messages.push(super::packets::modify_cooldown(
            u32::from(wire_id(source)),
            halcyon_data::fnv1a_32_const("Ability__Skye__A"),
            remaining as f32 / TICK_HZ as f32,
            halcyon_protocol::CooldownMode::Set,
        ));
    }
    frames.cast_and_launch.push((
        TargetedDelivery::VisibleTo {
            source,
            target: None,
        },
        messages,
    ));
}

#[derive(Clone, Copy, Default)]
enum Launch {
    #[default]
    Basic,
    Barrage,
}

impl Launch {
    fn jets(self, source: u32, timer: Timed, tick: u64, snapshot: bool) -> Message {
        match self {
            Self::Basic => apply(
                source,
                source,
                timer.instance,
                Def::SkyeJumpJets,
                timer.remaining(tick),
                snapshot,
            ),
            Self::Barrage => with_words(
                source,
                source,
                timer.instance,
                Def::SkyeJumpJets,
                timer.remaining(tick),
                BuffExtras {
                    stacks: 1,
                    words: [0.5_f32.to_bits(), 0, 0, 0],
                },
            ),
        }
    }
}

fn barrage_timer(instance: u32, tick: u64) -> Timed {
    Timed {
        instance: instance + u32::from(wire_id(0)),
        until: tick + seconds_to_ticks(LOCKED_PENDING_SECONDS),
    }
}

pub(crate) fn contact(
    out: &mut Vec<Message>,
    source: u32,
    target: u32,
    effect: halcyon_sim::ImpactEffect,
    tick: u64,
) {
    let halcyon_sim::ImpactEffect::SkyeBarrage {
        lock_refresh,
        piercing,
        hit,
        jump_jets,
    } = effect
    else {
        return;
    };
    let base = u32::from(wire_id(0));
    // ARAL 08 #39630..39636. A locked hit pulses the existing target,
    // it does not add a new hard lock or a circle-strafing grant.
    if let Some(instance) = lock_refresh {
        out.push(with_words(
            source,
            target,
            base + instance,
            Def::SkyeLockedOnTarget,
            0.,
            BuffExtras {
                stacks: 0,
                words: [0; 4],
            },
        ));
        let pending = base + instance + 1;
        out.push(apply(
            source,
            source,
            pending,
            Def::SkyeJumpJetsPending,
            LOCKED_PENDING_SECONDS,
            false,
        ));
        if let Some(jet) = jump_jets {
            out.push(cancel(source, pending));
            out.push(Launch::Barrage.jets(source, barrage_timer(jet, tick), tick, false));
        }
    }
    if let Some(id) = piercing {
        out.push(apply(
            source,
            target,
            base + id,
            Def::SkyePiercingHit,
            PIERCING_HIT_SECONDS,
            false,
        ));
    }
    out.push(apply(
        source,
        target,
        base + hit,
        Def::SkyeBarrageHit,
        BARRAGE_HIT_SECONDS,
        false,
    ));
}

#[derive(Default)]
pub(super) struct Perk {
    pending_launch: Launch,
    jet_launch: Launch,
    barrage: Option<Barrage>,
    strike: Option<Strike>,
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
        perk.pending_launch = Launch::Basic;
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
    if matches!(
        definition,
        Def::SkyePiercingHit | Def::SkyeBarrageHit | Def::Revealed | Def::SkyeSuriStrike
    ) {
        prefix.duration_bits = BuffPrefix::truncated_duration_bits(seconds);
    } else if jets && seconds >= JETS_MAX_SECONDS {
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
        if let Some(strike) = self.strike {
            if strike.line.until > tick {
                out.push(strike.line_message(source, strike.line.remaining(tick)));
            }
            if !strike.landed && strike.dash.until > tick {
                out.push(strike.dash_message(source, strike.dash.remaining(tick)));
            }
        }
        if let Some(active) = self.barrage.filter(|c| c.timer.until > tick) {
            out.push(active.message(source, tick));
        }
        let active = self.lock.filter(|l| l.target_mark.until > tick);
        if let Some(lock) = active {
            if matches!(lock.recipient, Recipient::Unit) && visible(lock.target) {
                lock.target_snapshot(source, tick, out);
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
        if let Some(timer) = self.jets.filter(|p| p.until > tick) {
            out.push(self.jet_launch.jets(source, timer, tick, true));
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

enum LockUpdate {
    Unconditional,
    Refresh {
        indicator: u32,
        mark: u32,
        seconds: f32,
    },
    End {
        indicator: u32,
    },
}

impl Projection<'_> {
    // A hidden target can receive a lock in the simulation while the viewer
    // gets only Skye's own markers. The permanent 603 identifies the pair,
    // including across refreshes that carry fresh 602 application IDs.
    fn witnessed(&self, seat: usize, target: u32, indicator: u32) -> bool {
        if self.views[seat]
            .mirror
            .get(target)
            .is_some_and(|actor| actor.active_buffs.contains_key(&indicator))
        {
            return true;
        }
        // The first grant and a retarget may share one frame.
        let actor = u32::from(wire_id(target));
        self.frames.impact_and_cleanup.iter().any(|(route, batch)| {
            *route == TargetedDelivery::PrivateSeat(seat)
                && batch.iter().any(|message| {
                    matches!(message.fields(), Ok(halcyon_protocol::Fields::BuffApplication(app))
                        if app.prefix.target == actor && app.prefix.instance == indicator)
                })
        })
    }

    fn target(
        &mut self,
        source: u32,
        target: u32,
        recipient: Recipient,
        messages: Vec<Message>,
        update: LockUpdate,
    ) {
        match recipient {
            Recipient::Unit => self.emit(source, target, messages, update),
            Recipient::Mine(slot) => self.frames.impact_and_cleanup.push((
                TargetedDelivery::DeclaredChild {
                    slot,
                    actor: u32::from(wire_id(target)),
                },
                messages,
            )),
            Recipient::RemovedMine => {}
        }
    }

    fn emit(&mut self, source: u32, recipient: u32, messages: Vec<Message>, update: LockUpdate) {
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
                let batch = match update {
                    LockUpdate::End { indicator }
                        if !self.witnessed(seat, recipient, indicator) =>
                    {
                        continue;
                    }
                    LockUpdate::Refresh {
                        indicator,
                        mark,
                        seconds,
                    } if !self.witnessed(seat, recipient, indicator) => vec![
                        apply(
                            source,
                            recipient,
                            mark,
                            Def::SkyeLockedOnTarget,
                            seconds,
                            false,
                        ),
                        apply(
                            source,
                            recipient,
                            indicator,
                            Def::SkyeHardLockIndicator,
                            -1.,
                            false,
                        ),
                    ],
                    _ => messages.clone(),
                };
                self.frames
                    .impact_and_cleanup
                    .push((TargetedDelivery::PrivateSeat(seat), batch));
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
            && (matches!(old.recipient, Recipient::Mine(_))
                || self
                    .world
                    .entities
                    .gameplay_index(old.target)
                    .is_some_and(|i| self.world.entities.hp(i) > 0.))
        {
            ends.push(cancel(old.target, old.target_mark.instance));
        }
        ends.push(cancel(old.target, old.indicator));
        self.target(
            source,
            old.target,
            old.recipient,
            ends,
            LockUpdate::End {
                indicator: old.indicator,
            },
        );
    }

    fn clear(&mut self, source: u32, lock: Lock) {
        self.clear_target(source, lock);
        let caster_alive = self
            .world
            .entities
            .gameplay_index(source)
            .is_some_and(|i| self.world.entities.hp(i) > 0.);
        if !caster_alive {
            return;
        }
        let mut ends = vec![cancel(source, lock.owner_mark)];
        if lock.strafe.until > self.world.tick {
            ends.push(cancel(source, lock.strafe.instance));
        }
        self.emit(source, source, ends, LockUpdate::Unconditional);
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
        let recipient = state
            .active_children
            .iter()
            .find(|c| c.mine.is_some() && c.actor_id == u32::from(wire_id(target)))
            .map_or(Recipient::Unit, |c| Recipient::Mine(c.slot));
        // The first ID also identifies the sim mark used by refresh/removal
        // events and by the generic actor snapshot on a visibility transition.
        let target_application = if refresh.is_some() {
            state.alloc_buff()
        } else {
            instance
        };
        let owner = state.alloc_buff();
        self.target(
            source,
            target,
            recipient,
            vec![apply(
                source,
                target,
                target_application,
                Def::SkyeLockedOnTarget,
                seconds,
                false,
            )],
            refresh.map_or(LockUpdate::Unconditional, |active| LockUpdate::Refresh {
                indicator: active.indicator,
                mark: instance,
                seconds,
            }),
        );
        if let Some(previous) = old.filter(|l| l.target != target) {
            self.clear_target(source, previous);
        }
        let indicator = if let Some(active) = refresh {
            active.indicator
        } else {
            let id = state.alloc_buff();
            self.target(
                source,
                target,
                recipient,
                vec![apply(
                    source,
                    target,
                    id,
                    Def::SkyeHardLockIndicator,
                    -1.,
                    false,
                )],
                LockUpdate::Unconditional,
            );
            id
        };
        let strafe = state.alloc_buff();
        // Mine grants share the hit's child delivery. On the last hit,
        // 602/601/604 must precede 0430, even in the player's staged flush.
        self.target(
            source,
            if matches!(recipient, Recipient::Mine(_)) {
                target
            } else {
                source
            },
            recipient,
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
            LockUpdate::Unconditional,
        );
        state.skye.entry(source).or_default().lock = Some(Lock {
            target,
            recipient,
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

// The 610 marker describes the straight line of landing points. It
// outlives short dashes. The 609 dash marker ends on the landing event.
const SALVO_SECONDS: f32 = 0.61;

#[derive(Clone, Copy)]
struct Strike {
    line: Timed,
    angle: f32,
    length: f32,
    dash: Timed,
    travel_seconds: f32,
    from_rest: bool,
    landed: bool,
    fired: u8,
}

impl Strike {
    fn line_message(self, source: u32, remaining: f32) -> Message {
        with_words(
            source,
            source,
            self.line.instance,
            Def::SkyeStrikeSalvo,
            remaining,
            BuffExtras {
                stacks: 1,
                words: [self.angle.to_bits(), self.length.to_bits(), 0, 0],
            },
        )
    }

    fn dash_message(self, source: u32, remaining: f32) -> Message {
        if self.from_rest {
            with_words(
                source,
                source,
                self.dash.instance,
                Def::SkyeSuriStrike,
                remaining,
                BuffExtras {
                    stacks: 1,
                    words: [0, 0, 1, 0],
                },
            )
        } else {
            apply(
                source,
                source,
                self.dash.instance,
                Def::SkyeSuriStrike,
                remaining,
                false,
            )
        }
    }
}

fn cast(frames: &mut AbilityTickFrames, source: u32, messages: Vec<Message>) {
    frames.cast_and_launch.push((
        TargetedDelivery::VisibleTo {
            source,
            target: None,
        },
        messages,
    ));
}

pub(super) fn strike_started(
    world: &World,
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
    event: &halcyon_sim::HeroAbilityEvent,
) {
    let halcyon_sim::HeroAbilityEvent::SkyeStrikeStarted {
        source,
        target,
        target_position,
        destination,
        travel_seconds,
        lock_ticks,
        from_rest,
    } = *event
    else {
        return;
    };
    let tick = world.tick;
    cast(
        frames,
        source,
        vec![apply(
            source,
            source,
            state.alloc_buff(),
            Def::Revealed,
            2.2,
            false,
        )],
    );
    frames.cast_and_launch.push((
        TargetedDelivery::VisibleTo {
            source,
            target: Some(target),
        },
        vec![apply(
            source,
            target,
            state.alloc_buff(),
            Def::SkyeLockedOnTarget,
            lock_ticks as f32 / TICK_HZ as f32,
            false,
        )],
    ));
    let perk = state.skye.entry(source).or_default();
    if let Some(lock) = perk.lock.as_mut().filter(|l| l.target == target) {
        lock.target_mark.until = tick + lock_ticks;
        if lock.strafe.until > tick {
            cast(frames, source, vec![cancel(source, lock.strafe.instance)]);
            lock.strafe.until = tick;
        }
    }
    if let Some(channel) = perk.barrage.take() {
        finish_barrage(world, frames, source, channel, true);
    }
    let dx = destination.x - target_position.x;
    let dz = destination.y - target_position.y;
    let strike = Strike {
        line: Timed {
            instance: state.alloc_buff(),
            until: tick + seconds_to_ticks(SALVO_SECONDS),
        },
        angle: dz.atan2(dx),
        length: dx.hypot(dz),
        dash: Timed {
            instance: state.alloc_buff(),
            until: tick + seconds_to_ticks(1. + travel_seconds),
        },
        travel_seconds,
        from_rest,
        landed: false,
        fired: 0,
    };
    cast(
        frames,
        source,
        vec![strike.line_message(source, SALVO_SECONDS)],
    );
    state.skye.entry(source).or_default().strike = Some(strike);
}

pub(super) fn strike_landed(
    world: &World,
    state: &mut AbilityWireState,
    frames: &mut AbilityTickFrames,
    source: u32,
) {
    let instance = state.alloc_buff();
    let Some(perk) = state.skye.get_mut(&source) else {
        return;
    };
    let Some(strike) = perk.strike.as_mut() else {
        return;
    };
    strike.landed = true;
    if let Some(lock) = perk.lock.as_mut() {
        lock.strafe = Timed {
            instance,
            until: world.tick + seconds_to_ticks(STRAFE_SECONDS),
        };
    }
    cast(
        frames,
        source,
        vec![
            cancel(source, strike.dash.instance),
            apply(
                source,
                source,
                instance,
                Def::SkyeCircleStrafing,
                STRAFE_SECONDS,
                false,
            ),
        ],
    );
}

pub(super) fn strike_projectile(
    state: &mut AbilityWireState,
    source: u32,
) -> (u32, f32, Option<Message>) {
    let strike = state.skye.get_mut(&source).and_then(|p| p.strike.as_mut());
    let mut dash = None;
    let right = if let Some(strike) = strike {
        if strike.fired == 0 {
            dash = Some(strike.dash_message(source, 1. + strike.travel_seconds));
        }
        let right = strike.fired % 2 != 0;
        strike.fired += 1;
        right
    } else {
        false
    };
    if right {
        (halcyon_data::fnv1a_32_const("RocketPod_R"), -1., dash)
    } else {
        (halcyon_data::fnv1a_32_const("RocketPod_L"), 1., dash)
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
    use halcyon_sim::HeroAbilityEvent;
    let striking = |source, target| {
        events.iter().any(|ev| {
            matches!(ev,Event::HeroAbility(
        HeroAbilityEvent::SkyeStrikeStarted{source:s,target:t,..}) if *s==source && *t==target)
        })
    };
    for event in events {
        match *event {
            Event::HeroAbility(HeroAbilityEvent::YlvaMineHit {
                source,
                mine,
                skye_lock_ticks: Some(ticks),
                ..
            }) => {
                let instance = state
                    .skye
                    .get(&source)
                    .and_then(|perk| perk.lock)
                    .filter(|l| l.target == mine && l.target_mark.until > world.tick)
                    .map_or_else(|| state.alloc_buff(), |l| l.target_mark.instance);
                projection.hit(state, source, mine, instance, ticks as f32 / TICK_HZ as f32);
            }
            Event::HeroAbility(HeroAbilityEvent::SkyeMissileHit { source, target }) => {
                projection.frames.cast_and_launch.push((
                    TargetedDelivery::VisibleTo {
                        source,
                        target: Some(target),
                    },
                    vec![apply(
                        source,
                        target,
                        state.alloc_buff(),
                        Def::SkyeMissileHit,
                        1.,
                        false,
                    )],
                ));
            }
            Event::Combat(CombatEvent::Damage {
                source,
                effect:
                    halcyon_sim::ImpactEffect::SkyeBarrage {
                        lock_refresh: Some(instance),
                        jump_jets,
                        ..
                    },
                ..
            }) => {
                let perk = state.skye.entry(source).or_default();
                if let Some(jet) = jump_jets {
                    perk.pending = None;
                    perk.jet_launch = Launch::Barrage;
                    perk.jets = Some(barrage_timer(jet, world.tick));
                } else {
                    perk.pending_launch = Launch::Barrage;
                    perk.pending = Some(barrage_timer(instance + 1, world.tick));
                }
            }
            Event::Combat(CombatEvent::BuffApplied { buff, .. })
                if buff.kind == SimBuffKind::SkyeTargetLock
                    && !striking(buff.source, buff.target) =>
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
                if let Some(source) = lock_source(state, target, instance)
                    && !striking(source, target)
                {
                    projection.hit(state, source, target, instance, seconds);
                }
            }
            Event::Combat(CombatEvent::BuffRemoved {
                target, instance, ..
            }) => {
                if let Some(source) = lock_source(state, target, instance) {
                    // The sim ends the old mark before adding a new one. In
                    // c65272bb 65.113 s the new 602 precedes both old cancels.
                    if events.iter().any(|e| matches!(e, Event::Combat(CombatEvent::BuffApplied { buff, .. })
                        if buff.kind == SimBuffKind::SkyeTargetLock && buff.source == source && buff.target != target)
                        || matches!(e, Event::HeroAbility(HeroAbilityEvent::YlvaMineHit {
                            source: attacker, skye_lock_ticks: Some(_), ..
                        }) if *attacker == source)) {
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
            .strike
            .is_some_and(|s| s.line.until <= tick && (s.landed || s.dash.until <= tick))
        {
            perk.strike = None;
        }
        if world.skye_barrage_remaining_ticks(source).is_none()
            && let Some(channel) = perk.barrage.take()
        {
            finish_barrage(world, projection.frames, source, channel, alive);
        }
        if perk.lock.is_some_and(|l| {
            !alive
                || l.target_mark.until <= tick
                || (matches!(l.recipient, Recipient::Mine(_))
                    && !world.skye_locks_mine(i, l.target))
        }) && let Some(lock) = perk.lock.take()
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
            let launch = perk.pending_launch;
            let seconds = match launch {
                Launch::Basic => pending.remaining(tick).min(JETS_MAX_SECONDS),
                Launch::Barrage => LOCKED_PENDING_SECONDS,
            };
            perk.pending = None;
            let timer = Timed {
                instance: state.alloc_buff(),
                until: tick + seconds_to_ticks(seconds),
            };
            let perk = state.skye.entry(source).or_default();
            perk.jet_launch = launch;
            perk.jets = Some(timer);
            projection.emit(
                source,
                source,
                vec![
                    cancel(source, pending.instance),
                    launch.jets(source, timer, tick, false),
                ],
                LockUpdate::Unconditional,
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
