//! Resolve a basic attack once, before fan-out. The attack owns its
//! optional anchor, reveal grants and launch identity even when two
//! attacks have the same participants in the same tick.
use super::{
    Profile, Swing, View, catherine_pursuit_release, defer_release_position, play, release_origin,
    sight::Grants,
};
use crate::{
    Message, Room, Seat,
    abilities::{hero_wire::contacts, legacy::ringo},
    modes::aral,
    replication::{AttackReveal, Batch, SeatTickFrame, messages::wire_id},
};
use halcyon_data::RingoAttack;
use halcyon_sim::{BasicLaunch, CombatEvent, Event, LifecycleEvent, Position, ProjectileId, World};

#[derive(Default)]
pub(crate) struct Releases {
    ordered: Vec<(usize, Release)>,
    sight: Vec<(u32, Grants)>,
    last_shots: Vec<(usize, u32)>,
}

pub(crate) struct Release {
    pub(in crate::replication) source: u32,
    pub(in crate::replication) target: u32,
    play: Message,
    anchor: Option<Position>,
    grants: Grants,
    projectile: Option<ProjectileId>,
    pub(in crate::replication) profile: Profile,
    pursuit_stop: bool,
    double_down: Option<u32>,
}

impl Releases {
    pub(crate) fn prepare(
        room: &Room,
        plan: &contacts::Plan<'_>,
        parities: &[bool],
        reveals: &[AttackReveal],
    ) -> Self {
        let mut releases = Self::default();
        let events = plan.events();
        let world = &room.world;
        for (index, event) in events.iter().enumerate() {
            // The phase-three muzzle precedes the phase-four death, but
            // team projection drops the shooter before collecting shots.
            // Preserve only the teams that could already see the shooter.
            if let Event::Lifecycle(LifecycleEvent::Death { id, .. }) = *event
                && room.legacy_aral()
                && events[..index].iter().any(|e| {
                    matches!(e,
                    Event::Combat(CombatEvent::BasicProjectile { source, .. }) if *source == id)
                })
            {
                for (team, visible) in room.visible.iter().enumerate() {
                    if visible.contains(&id) {
                        releases.last_shots.push((team, id));
                    }
                }
            }
            let Some(swing) = Swing::read(event) else {
                continue;
            };
            let Swing {
                source,
                target,
                projectile,
                dry_fire,
                ..
            } = swing;
            let alt = parities.get(index).copied().unwrap_or_default();
            let Some(profile) = Profile::for_swing(world, swing, alt, events) else {
                continue;
            };
            let double_down = profile
                .appearance
                .double_down()
                .filter(|_| room.legacy_aral());
            let selector = if double_down.is_some() {
                Some(RingoAttack::DoubleDown as u8)
            } else if dry_fire {
                None
            } else {
                room.ability_wire.swing_selector(source)
            };
            let Some(body) = play(world, swing, profile, selector, events) else {
                continue;
            };
            let anchor = release_origin(room, source).and_then(|point| {
                // Lane attacks are assembled before the contact group. The
                // world already holds the end of a same-tick knockback.
                // Publishing it beside 0415 would snap the minion forward
                // and then back to the origin carried by 0403 + 042E.
                if world.is_aral_lane()
                    && world.entities.gameplay_index(source).is_some_and(|i| {
                        world.entities[i].kind == halcyon_sim::Kind::Minion
                            && world.entities[i].owner.is_none()
                    })
                    && displaced_to(events, source, point)
                {
                    return None;
                }
                Some(plan.at_release(index, source, point))
            });
            let pursuit_stop =
                catherine_pursuit_release(world, source, target, body.selector).is_some();
            let grants = reveals
                .iter()
                .find(|r| r.event() == Some(index) && r.actor == source)
                .map(|reveal| reveal.grants(Some(body)))
                .unwrap_or_default();
            releases.ordered.push((
                index,
                Release {
                    source,
                    target,
                    play: body.encode(),
                    anchor,
                    grants,
                    projectile,
                    profile,
                    pursuit_stop,
                    double_down,
                },
            ));
        }
        for reveal in reveals {
            if reveal
                .event()
                .and_then(|i| releases.get(i))
                .is_none_or(|r| r.source != reveal.actor)
            {
                releases.sight.push((reveal.actor, reveal.grants(None)));
            }
        }
        releases
    }

    pub(crate) fn collect_projectiles(
        mut self,
        room: &mut Room,
        events: &[Event],
        parities: &[bool],
        frames: &mut [SeatTickFrame],
    ) {
        // Keep registration, target visibility and connection generation
        // checks in the normal launch path. Only undo our own insertions.
        self.last_shots
            .retain(|&(team, id)| room.visible[team].insert(id));
        crate::replication::npc_projectile::collect_prepared(room, events, parities, &self, frames);
        for (team, id) in self.last_shots {
            room.visible[team].remove(&id);
        }
    }

    pub(crate) fn get(&self, event: usize) -> Option<&Release> {
        let i = self
            .ordered
            .binary_search_by_key(&event, |(index, _)| *index)
            .ok()?;
        Some(&self.ordered[i].1)
    }

    /// A sight extension without a matching play is still observable.
    pub(crate) fn finish(&self, visible: impl Fn(u32) -> bool, out: &mut Batch) {
        for (actor, records) in &self.sight {
            if visible(*actor) {
                records.append(false, out);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::replication) enum Timing {
    Normal,
    AfterDisplacement,
}

pub(in crate::replication) struct Recipient<'a> {
    pub seat: &'a Seat,
    pub view: &'a mut View,
    pub frame: &'a mut SeatTickFrame,
}

pub(in crate::replication) struct Audience<'a> {
    pub world: &'a World,
    pub facing: &'a [Option<u32>; aral::SEATS],
    pub visible: bool,
    pub reveal: bool,
}

impl Release {
    #[cfg(test)]
    pub(super) fn test_play(source: u32, target: u32, play: Message, anchor: Position) -> Self {
        Self {
            source,
            target,
            play,
            anchor: Some(anchor),
            grants: Grants::default(),
            projectile: None,
            profile: Profile {
                actor: 0,
                alternate: false,
                appearance: super::Appearance::Ordinary,
                launch: None,
            },
            pursuit_stop: false,
            double_down: None,
        }
    }
    fn anchor(&self, world: &World, view: &View) -> Option<Position> {
        let endpoint = self.anchor?;
        if !world.is_aral_lane() {
            return None;
        }
        view.mirror
            .get(self.source)?
            .knockback_position(world.tick, endpoint)
    }

    fn position(&self, world: &World, view: &mut View) -> Option<Message> {
        let endpoint = self.anchor?;
        let actor = wire_id(self.source);
        let tick = world.tick;
        if let Some(p) = self.anchor(world, view) {
            // 00 #26862 and 04 #66623. The origin sent with 0403 does
            // not replace the attack's own anchor, even on this same tick.
            return Some(Message::position(actor, p.x, p.y));
        }
        let position = halcyon_protocol::PositionBody {
            actor: actor.into(),
            x: endpoint.x,
            y: endpoint.y,
        };
        // The release position belongs to the attack even immediately
        // after a walk correction for all 4,193 ARAL lane attacks.
        if view.mirror.recent_hero_corr(self.source, tick)
            || defer_release_position(view, self.source, position, tick)
            // A delivered leap already predicts an airborne release in
            // every mode. A correction here would truncate the flight.
            || view
                .mirror
                .get_mut(self.source)
                .is_some_and(|actor| actor.defer_leap_release(tick, endpoint))
        {
            return None;
        }
        let message = Message::position(actor, endpoint.x, endpoint.y);
        view.mirror.observe_sent(&message, tick);
        Some(message)
    }

    pub(crate) fn observe(&self, world: &World, scene: Option<&View>, out: &mut Batch) {
        let Some(view) = scene else {
            self.grants.append(false, out);
            return;
        };
        if !view.knows(self.source) {
            return;
        }
        let witnessed = view.knows(self.target);
        if witnessed {
            out.push(self.play.clone());
            if let Some(p) = self.anchor(world, view).or(self.anchor) {
                out.push(Message::position(wire_id(self.source), p.x, p.y));
            }
        }
        self.grants.append(witnessed, out);
    }

    pub(in crate::replication) fn seat(
        &self,
        recipient: Recipient<'_>,
        audience: &Audience<'_>,
        timing: Timing,
    ) {
        let Recipient { seat, view, frame } = recipient;
        let Audience {
            world,
            facing,
            visible,
            reveal,
        } = *audience;
        let after_launch = matches!(timing, Timing::AfterDisplacement);
        let Some(peer) = seat.gameplay_peer() else {
            return;
        };
        // An override changes the selector. The same scene that receives
        // the grant and muzzle also needs the play, including on rejoin.
        let witnessed = visible
            && seat.scene_events_ready()
            && super::registered(view, self.source, self.target);
        if witnessed {
            if let Some(id) = self.projectile
                && !peer.unavailable()
            {
                // Only immediate attacks establish sight at play. Even a
                // zero-delay windup needs an actual, visible muzzle, but
                // both must follow a play moved after a displacement.
                if self.profile.launch == Some(BasicLaunch::OnPlay) {
                    view.remember_projectile(id, peer.generation);
                }
                if after_launch {
                    frame.displaced_shots.push(id);
                }
            }
            if let Some(instance) = self.double_down
                && !after_launch
            {
                ringo::face_attack_target(
                    &mut frame.phase3_cast_launch,
                    &self.play,
                    world,
                    facing,
                    &frame.phase4_impacts_health,
                    instance,
                    view,
                );
            }
        }
        let out = if after_launch {
            &mut frame.phase4_impacts_health
        } else {
            &mut frame.phase3_cast_launch
        };
        if witnessed {
            if self.pursuit_stop {
                crate::replication::slots::point_move::append_pursuit_stop(
                    world,
                    view,
                    self.source,
                    self.target,
                    out,
                );
            }
            out.push(self.play.clone());
            out.extend(self.position(world, view));
        }
        if reveal && view.knows(self.source) {
            self.grants.append(witnessed, out);
        }
    }
}

fn displaced_to(events: &[halcyon_sim::Event], source: u32, point: Position) -> bool {
    use halcyon_sim::{CombatEvent, Event, ForcedMoveKind};
    events.iter().any(|event| {
        matches!(event,
            Event::Combat(CombatEvent::ForcedMove {
                actor, origin, destination, kind: ForcedMoveKind::Knockback, ..
            }) if *actor == source && *destination == point && origin != destination
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use halcyon_protocol::{ForcedMove, ForcedMoveMode, HeroSpawnBody};
    use halcyon_sim::ForcedMoveKind;

    #[test]
    fn lane_attack_does_not_announce_the_knockback_destination_before_launch() {
        let origin = Position {
            x: -66.127716,
            y: 10.550441,
        };
        let destination = Position {
            x: -69.37,
            y: 7.880676,
        };
        let events = [halcyon_sim::Event::Combat(
            halcyon_sim::CombatEvent::ForcedMove {
                actor: 3366,
                source: 6,
                origin,
                destination,
                kind: ForcedMoveKind::Knockback,
                speed: 15.,
                height: 0.,
                duration_seconds: 0.28,
                lock: None,
            },
        )];
        assert!(displaced_to(&events, 3366, destination));
        assert!(!displaced_to(&events, 3366, origin));
        assert!(!displaced_to(&events, 3367, destination));
    }

    #[test]
    fn aral_attack_during_jump_jets_leaves_the_delivered_leap_intact() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        check_jump_jets_release(world);
    }

    #[test]
    fn blitz_attack_during_jump_jets_keeps_the_landing() {
        // Blitz 7773eff7 at 200.60 s. An attack correction mid-leap
        // left the next position 5.22 units away on the client.
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.use_blitz().unwrap();
        check_jump_jets_release(world);
    }

    fn check_jump_jets_release(mut world: World) {
        let mut view = View::default();
        let template = u32::from(halcyon_data::EntityTemplate::Baron.as_raw());
        let mut spawn = HeroSpawnBody::new(template, 0, 1500, 1, 17);
        spawn.hp = 1000.;
        spawn.max_hp = 1000.;
        view.declarations_at(&[spawn.encode()], 0);
        let end = Position { x: 6.5, y: 0. };
        view.mirror.mark_forced_move(
            1,
            ForcedMoveKind::Bounce,
            Position { x: 0., y: 0. },
            end,
            13.,
            0.5,
            100,
        );
        view.mirror.observe_sent(
            &ForcedMove {
                actor: 1500,
                speed: 13.,
                destination: [end.x, 0., end.y],
                mode: ForcedMoveMode::Knockback,
            }
            .encode_padded(),
            100,
        );
        world.tick = 102;
        let point = Position { x: 1.3, y: 0. };
        let mut attack =
            Release::test_play(1, 2, Message::ability_target_used(1500, 1501, 0), point);
        assert!(attack.position(&world, &mut view).is_none());
        assert!(view.mirror.get(1).unwrap().pending_release_position);
        world.tick = 110;
        attack.anchor = Some(end);
        assert_eq!(
            attack.position(&world, &mut view),
            Some(Message::position(1500, end.x, end.y))
        );
    }
}
