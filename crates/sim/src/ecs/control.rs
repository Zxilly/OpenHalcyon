//! Control activation and presentation share a clock, but have different
//! lifetimes. The full-precision grant belongs on the first packet. Refresh,
//! cleanse and reconnect use the authoritative tick deadline.
use super::world::sim_buff_instance;
use crate::combat::ControlTransition;
use crate::{
    ActiveSimBuff, CombatEvent, DelayedStun, DisplacementLock, Event, Position, Room, SimBuffKind,
    TICK_HZ,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Duration {
    pub(crate) ticks: u64,
    seconds: f32,
}

impl Duration {
    pub(crate) fn ticks(ticks: u64) -> Self {
        Self {
            ticks,
            seconds: ticks as f32 / TICK_HZ as f32,
        }
    }

    pub(crate) fn precise(seconds: f32) -> Self {
        Self {
            ticks: crate::heroes::engine::seconds_to_ticks(seconds),
            seconds,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Response {
    /// The interrupted cast owns a separate cancellation event.
    Cast,
    /// Native controllers manage the windup and channel together.
    Channel,
    /// A pending cast and attack stop without changing a running channel.
    Windup,
    /// The target cannot be interrupted. Only the short-lived mark applies.
    Marker,
}

/// A lock belongs to the accepted motion, even when there is no wall
/// response. The combat clock alone sets its arrival tick.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Displacement {
    pub source: u32,
    pub lock: DisplacementLock,
    pub remaining_seconds: f32,
    destination: Position,
}

impl Room<'_> {
    /// A speed-driven arc emits Bounce but, like a dash, still owns a
    /// flight that writes positions on later ticks. An instant bounce has
    /// already placed its caster at the destination by the end of release.
    pub(crate) fn track_cast_arc(&mut self, index: usize, events: &[Event]) {
        let caster = self.entities[index].id;
        let Some(Event::Combat(CombatEvent::ForcedMove {
            kind: crate::ForcedMoveKind::Bounce,
            origin,
            destination,
            duration_seconds,
            ..
        })) = events.iter().rev().find(|e| {
            matches!(e, Event::Combat(CombatEvent::ForcedMove { actor, .. }) if *actor == caster)
        }) else {
            return;
        };
        if origin != destination && self.entities.position(index) == *origin {
            // Travel::arc takes a final partial step. Its walk lock also
            // covers that tick, but a push can only break an unfinished arc.
            let ticks = (*duration_seconds * TICK_HZ as f32).ceil() as u64;
            self.entities.combat_clock_mut(index).dashing_until = self.tick + ticks;
        }
    }

    /// ARAL pushes without a stun controller still have a flight. Commit
    /// their walk deadline before actor orders run. A later motion in this
    /// phase owns the actor even if it ends at the same point.
    pub(crate) fn hold_aral_pushes(&mut self, events: &[Event]) {
        if !self.is_aral_lane() {
            return;
        }
        for (at, event) in events.iter().enumerate() {
            let Event::Combat(CombatEvent::ForcedMove {
                actor,
                kind: crate::ForcedMoveKind::Knockback,
                destination,
                duration_seconds,
                lock: None,
                ..
            }) = *event
            else {
                continue;
            };
            if let Some(i) = self.entities.gameplay_index(actor)
                && self.entities[i].kind == crate::Kind::Hero
                && self.entities.hp(i) > 0.
                && self.entities.position(i) == destination
                && !events[at + 1..].iter().any(|e| {
                    matches!(e,
                    Event::Combat(CombatEvent::ForcedMove { actor: next, .. }) if *next == actor)
                })
            {
                self.replace_motion(i, (duration_seconds * TICK_HZ as f32).ceil() as u64);
            }
        }
    }

    /// Supersede the whole route, including any pending control, even if
    /// the next motion happens to share the destination and deadline.
    pub(crate) fn replace_motion(&mut self, index: usize, ticks: u64) {
        use crate::heroes::engine::{KitEffect, KitEffectKind};

        self.entities.status_mut(index).displacement = None;
        let tick = self.tick;
        let displaced_until = if ticks > 0 {
            tick.saturating_add(ticks)
        } else {
            0
        };
        let clock = self.entities.combat_clock_mut(index);
        let replaces_dash = ticks > 0 && clock.dashing_until != 0 && clock.dashing_until >= tick;
        clock.displaced_until = displaced_until;
        clock.dashing_until = 0;
        if replaces_dash {
            // Native pulls also enter here, without going through the kit
            // pull helper. Keep the timed dash's contacts and landing, but
            // stop it writing its old path after the displacement takes over.
            let owner = self.entities[index].id;
            let ecs = &mut self.entities.ecs;
            for mut effect in ecs.query::<&mut KitEffect>().iter_mut(ecs) {
                if effect.owner_id == owner
                    && let KitEffectKind::DashMotion { superseded, .. } = &mut effect.kind
                {
                    *superseded = true;
                }
            }
        }
    }

    pub(crate) fn displace(
        &mut self,
        index: usize,
        source: u32,
        seconds: f32,
        hold: Option<f32>,
    ) -> DisplacementLock {
        debug_assert!(seconds.is_finite() && seconds > 0.);
        let ticks = (seconds * TICK_HZ as f32).ceil() as u64;
        self.replace_motion(index, ticks);
        let instance = self.next_effect_instance();
        let stun = hold
            .filter(|s| s.is_finite() && *s > 0.)
            .map(|hold_seconds| DelayedStun {
                instance: self.next_effect_instance(),
                hold_seconds,
            });
        let lock = DisplacementLock { instance, stun };
        let active = Displacement {
            lock,
            source,
            remaining_seconds: seconds,
            destination: self.entities.position(index),
        };
        self.entities.status_mut(index).displacement = Some(Box::new(active));
        lock
    }

    /// A snapshot may shorten the precise launch duration, never extend
    /// it up to a whole tick. The pending hold itself never counts down.
    pub fn displacement(&self, actor: u32) -> Option<Displacement> {
        let index = self.entities.gameplay_index(actor)?;
        let mut active = **self.entities.status(index).displacement.as_ref()?;
        let until = self.entities.combat_clock(index).displaced_until;
        if until <= self.tick
            || self.entities.hp(index) <= 0.
            || self.entities.position(index) != active.destination
        {
            return None;
        }
        active.remaining_seconds = active
            .remaining_seconds
            .min((until - self.tick) as f32 / TICK_HZ as f32);
        Some(active)
    }

    /// Retire the lock before callbacks. Only the motion still owning
    /// this position may issue a fresh, full-length stun at arrival.
    pub(crate) fn finish_displacement(&mut self, index: usize, events: &mut Vec<Event>) {
        self.entities.combat_clock_mut(index).displaced_until = 0;
        if let Some(active) = self.entities.status_mut(index).displacement.take()
            && let Some(stun) = active.lock.stun
            && self.entities.position(index) == active.destination
        {
            self.stun_control(
                index,
                active.source,
                Duration::precise(stun.hold_seconds),
                Response::Cast,
                events,
            );
        }
    }

    pub(crate) fn remove_windup_silently(&mut self, index: usize, events: &mut Vec<Event>) {
        if let Some(cast) = self.entities.take_cast(index, self.tick)
            && self.is_5v5_enabled()
        {
            events.push(
                CombatEvent::WindupRemoved {
                    source: self.entities[index].id,
                    slot: cast.slot,
                }
                .into(),
            );
        }
    }

    /// Call after target, immunity and downgrade checks. Only the transition
    /// into a lock stops an action. The other instances remain observable.
    pub(crate) fn stun_control(
        &mut self,
        index: usize,
        source: u32,
        duration: Duration,
        response: Response,
        events: &mut Vec<Event>,
    ) {
        if duration.ticks == 0 || self.entities.hp(index) <= 0. {
            return;
        }
        let tick = self.tick;
        let until = tick.saturating_add(duration.ticks);
        let target = self.entities[index].id;
        let independent = self.is_aral_lane();
        let kind = SimBuffKind::Stun;
        let instance = if independent {
            let id = self.state.next_id;
            self.state.next_id += 1;
            id
        } else {
            sim_buff_instance(target, kind)
        };
        let buff = ActiveSimBuff {
            target,
            source,
            kind,
            instance,
            remaining_seconds: duration.seconds,
            stacks: 1,
        };
        if response == Response::Marker {
            if independent {
                events.push(CombatEvent::StunMarker { buff }.into());
            }
            return;
        }
        let status = self.entities.status_mut(index);
        let change = if independent {
            status.stun.grant(source, until, tick, instance)
        } else {
            status.stun.apply(source, until, tick)
        };
        if change == ControlTransition::Inactive {
            return;
        }
        let effective = status.stun.effective();
        if change == ControlTransition::Entered {
            match response {
                Response::Cast => events.extend(self.interrupt_cast(index)),
                Response::Channel | Response::Windup => {
                    if response == Response::Channel {
                        status.channel = 0;
                        status.channel_until = 0;
                    }
                    self.remove_windup_silently(index, events);
                }
                Response::Marker => unreachable!(),
            }
            self.entities.combat_clock_mut(index).interrupt_attack();
        }
        if independent {
            // Every ARAL grant has its own deadline. Reconciliation must not
            // mistake binary16 precision for an immediate timer extension.
            let cached = ActiveSimBuff {
                remaining_seconds: duration.ticks as f32 / TICK_HZ as f32,
                ..buff
            };
            self.state.active_buff_cache.announced(cached, tick);
            let event = if change == ControlTransition::Entered {
                CombatEvent::BuffApplied {
                    buff,
                    projectile: self.impact_projectile,
                }
            } else {
                CombatEvent::StunMarker { buff }
            };
            events.push(event.into());
        } else if response == Response::Cast {
            let cached = ActiveSimBuff {
                source: effective.source().unwrap_or(target),
                remaining_seconds: if change == ControlTransition::Entered {
                    duration.seconds
                } else {
                    effective.remaining(tick) as f32 / TICK_HZ as f32
                },
                ..buff
            };
            self.emit_sim_buff_applied(cached, events);
        }
        // ARAL 01 #6306 and 02 #9391. Close both marks and the
        // recast at this contact, before a later hit can kill the
        // victim, clear its kit and swallow the cooldown event.
        if change == ControlTransition::Entered
            && self
                .entities
                .hero_kit(index)
                .is_some_and(|kit| kit.charge_cooldown.is_some())
        {
            crate::heroes::engine::HeroKitContext::new(self, events, index).end_primary_charge();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CombatEvent, Command, Event, Position, World};

    #[test]
    fn only_an_unfinished_cast_arc_sets_the_dash_clock() {
        let mut world = World::new(3, 2);
        let origin = world.entities.position(0);
        let destination = Position {
            x: origin.x + 2.,
            ..origin
        };
        let movement = |kind| {
            Event::Combat(CombatEvent::ForcedMove {
                actor: 1,
                source: 1,
                kind,
                origin,
                destination,
                speed: 10.,
                height: 1.,
                duration_seconds: 0.2,
                lock: None,
            })
        };
        let bounce = || movement(crate::ForcedMoveKind::Bounce);
        world.entities.set_position(0, destination);
        world.track_cast_arc(0, &[bounce()]);
        assert_eq!(world.entities.combat_clock(0).dashing_until, 0);
        world.entities.set_position(0, origin);
        world.track_cast_arc(0, &[bounce(), movement(crate::ForcedMoveKind::Knockback)]);
        assert_eq!(world.entities.combat_clock(0).dashing_until, 0);
        world.track_cast_arc(0, &[bounce()]);
        assert_eq!(world.entities.combat_clock(0).dashing_until, world.tick + 4);
    }

    #[test]
    fn a_native_pull_supersedes_only_its_targets_timed_dash() {
        use crate::heroes::engine::{HeroKitContext, PrimitiveEffect, ValueSpec};
        use crate::{AbilitySlot, CastTarget};

        // ARAL 1106a106 +829. Wolf's Maw ends before Anka's original
        // dash deadline. The next tick must not return her to that route.
        let mut world = World::new(3, 2);
        world.enable_builtin_hero_kits();
        for (index, y) in [0., 6.].into_iter().enumerate() {
            world.entities[index].type_id = halcyon_data::EntityTemplate::Anka.as_raw();
            world.entities.set_position(index, Position { x: 10., y });
            let dash =
                PrimitiveEffect::dash(ValueSpec::constant(4.), ValueSpec::constant(0.6), false);
            HeroKitContext::new(&mut world, &mut Vec::new(), index).exec_primitives(
                "Ability__Anka__C",
                AbilitySlot::C,
                1,
                CastTarget::Point(Position { x: 6., y }),
                &[dash],
            );
        }
        world.step();
        assert!(world.entities.position(0).x < 10.);
        let other = world.entities.position(1);
        let landing = Position { x: 9., y: 2. };
        world.replace_motion(0, 2);
        world.place_spell_actor(0, landing, &mut Vec::new());
        for _ in 0..12 {
            world.step();
            assert_eq!(world.entities.position(0), landing);
        }
        assert!(world.entities.position(1).x < other.x);
    }

    /// Fold R1 at 595.20 s. Fortress was flung to (0.07, 1.42) for 0.30 s but
    /// walked back at once, so its next correction was 1.54 u off the landing.
    #[test]
    fn a_fold_knockback_holds_the_walk_until_the_announced_landing() {
        check_knockback_landing(World::use_halcyon_fold);
    }

    // Blitz d5736ffc. A pursuit at 30.00 s interrupted the push at 29.95 s.
    #[test]
    fn a_blitz_knockback_holds_the_walk_until_the_announced_landing() {
        check_knockback_landing(World::use_blitz);
    }

    #[test]
    fn aral_push_without_stun_holds_only_the_walk_clock() {
        check_knockback_landing(World::use_aral_lane);
    }

    fn check_knockback_landing(set_map: fn(&mut World) -> Result<(), String>) {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        set_map(&mut world).unwrap();
        world.tick += world.blitz_prep_remaining_ticks();
        let from = Position { x: -5., y: 4. };
        let origin = Position { x: -4., y: 4. };
        world.entities.set_position(0, origin);
        world.entities.set_position(1, from);
        world.command(1, Command::MoveTo(origin)).unwrap();
        let mut events = Vec::new();
        crate::heroes::engine::HeroKitContext::new(&mut world, &mut events, 1)
            .knockback(0, from, 4., 0.);
        let landing = world.entities.position(0);
        if world.is_aral_lane() {
            world.hold_aral_pushes(&events);
            assert!(world.displacement(1).is_none());
        }
        assert!(landing.x > origin.x + 1.);
        let seconds = events
            .iter()
            .find_map(|event| match event {
                Event::Combat(CombatEvent::ForcedMove {
                    actor: 1,
                    duration_seconds,
                    ..
                }) => Some(*duration_seconds),
                _ => None,
            })
            .unwrap();
        world.command(1, Command::MoveTo(origin)).unwrap();
        let flight = (seconds * crate::TICK_HZ as f32).ceil() as u64;
        assert!(flight > 1);
        for _ in 1..flight {
            world.step();
            assert_eq!(world.entities.position(0), landing);
            assert_eq!(world.entities.movement_step(0, world.tick), None);
        }
        for _ in 0..4 {
            world.step();
        }
        assert!(world.entities.position(0).x < landing.x);
    }

    #[test]
    fn displacement_keeps_the_walk_clock_separate_from_basic_attacks_and_stuns() {
        // ARAL 00 #26822..64 and 04 #66615..25. Both basic
        // plays happen before the displacement has finished.
        for stunned in [false, true] {
            let mut world = World::new(3, 10);
            world.use_solo_mid_lane().unwrap();
            let at = Position { x: 0., y: 0. };
            world.entities.set_position(0, at);
            world.entities.set_position(1, Position { x: 1., y: 0. });
            world.command(1, Command::Attack(2)).unwrap();
            world.displace(0, 2, 0.25, None);
            if stunned {
                world.stun_control(
                    0,
                    2,
                    super::Duration::ticks(2),
                    super::Response::Cast,
                    &mut Vec::new(),
                );
            }
            let attacks = world
                .step()
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        Event::Combat(CombatEvent::Attack {
                            source: 1,
                            target: 2,
                            ..
                        })
                    )
                })
                .count();
            assert_eq!(attacks, usize::from(!stunned));
            assert!(world.displacement(1).is_some());
            let redirect = Command::MoveTo(Position { x: 5., y: 0. });
            if stunned {
                assert_eq!(world.command(1, redirect), Err("stunned"));
                world.step();
            }
            world.command(1, redirect).unwrap();
            while world.tick < 4 {
                world.step();
                assert_eq!(world.entities.position(0), at);
            }
            world.step();
            assert!(world.displacement(1).is_none());
            assert_ne!(world.entities.position(0), at);
        }
    }

    #[test]
    fn control_instances_survive_rejoin_without_advancing_actor_ids() {
        let mut world = World::new(3, 4);
        let next_actor = world.next_id;
        let first = world.displace(0, 2, 0.25, Some(0.5));
        let delayed = first.stun.unwrap().instance;
        assert_ne!(first.instance, delayed);
        assert_eq!(world.displacement(1).unwrap().lock, first);
        let second = world.displace(0, 2, 0.25, None);
        assert!(![first.instance, delayed].contains(&second.instance));
        assert_eq!(world.displacement(1).unwrap().lock, second);
        assert_eq!(world.next_id, next_actor);
        world.replace_motion(0, 0);
        assert!(world.displacement(1).is_none());
        assert_ne!(world.state_digest(), World::new(3, 4).state_digest());
    }
}
