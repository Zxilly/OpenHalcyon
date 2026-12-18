//! A room emits one copy of each recipient row (including the final spectator
//! row) on every gameplay stream. Resolve triggers once from this tick's events.
//! Rejoining clients restore state without replaying a previous announcement.
use crate::Room;
use crate::replication::messages::wire_id;
use halcyon_data::EntityTemplate;
use halcyon_protocol::{
    ActorResource, AnnouncementBody, AnnouncementKey as Key, AttributeChange, Message,
    ResourceChange,
};
use halcyon_sim::{
    Event, FIRST_BLOOD_GOLD, HeroDefeat, Kind, LifecycleEvent, ObjectiveEvent, TICK_HZ, World,
};

const NONE: u32 = AnnouncementBody::NONE;
const IMPRESSIVE: u32 = 3;

#[derive(Default)]
pub(crate) struct Announcements {
    started: bool,
    wave_started: bool,
    hero_died: bool,
    blitz_warning: Option<Key>,
    blitz_final_point: bool,
    blitz_timer_ended: bool,
}

#[derive(Clone, Copy)]
enum Anchor {
    Death(u32),
    Kill(u32),
    End,
}

#[derive(Default)]
pub(crate) struct TickAnnouncements {
    groups: Vec<(Anchor, Vec<Message>)>,
}

fn actor(id: u32) -> u32 {
    u32::from(wire_id(id))
}

fn representative(world: &World, team: u8) -> Option<u32> {
    world
        .entities
        .iter()
        .rev()
        .find(|a| a.kind == Kind::Hero && a.team == team)
        .map(|a| actor(a.id))
}

fn fanout(world: &World, key: Key, subject: Option<u32>, arg: u32) -> Vec<Message> {
    world
        .entities
        .iter()
        .rev()
        .filter(|a| a.kind == Kind::Hero)
        .map(|a| actor(a.id))
        .chain([NONE])
        .map(|recipient| {
            AnnouncementBody {
                recipient,
                subject: subject.unwrap_or(recipient),
                key,
                arg,
                param1: NONE,
                param2: NONE,
            }
            .encode()
        })
        .collect()
}

impl TickAnnouncements {
    fn global(&mut self, world: &World, key: Key) {
        self.groups
            .push((Anchor::End, fanout(world, key, None, NONE)));
    }

    fn team(&mut self, world: &World, key: Key, team: u8) {
        if let Some(subject) = representative(world, team) {
            self.groups
                .push((Anchor::End, fanout(world, key, Some(subject), NONE)));
        }
    }

    fn defeat(&mut self, world: &World, id: u32, defeat: HeroDefeat, first: bool) {
        let killer = actor(defeat.killer);
        if first {
            self.groups.push((
                Anchor::Death(actor(id)),
                fanout(world, Key::FirstBlood, Some(killer), FIRST_BLOOD_GOLD),
            ));
        }
        // 0430 itself drives the ordinary hero-killed presentation. 0435
        // names the credited killer on a streak, but the victim on shutdown.
        let mut group = Vec::new();
        if defeat.kill_streak == IMPRESSIVE {
            group.extend(fanout(world, Key::HeroKillsImpressive, Some(killer), NONE));
        }
        if defeat.victim_streak >= IMPRESSIVE {
            group.extend(fanout(world, Key::HeroKillsShutdown, Some(actor(id)), NONE));
        }
        // Consume a counter for every credited death. A silent second
        // kill can precede an announced third kill on the same tick.
        self.groups.push((Anchor::Kill(killer), group));
    }

    /// Fog and a new declaration can hide a counter on just one connection.
    /// Keep the global announcement there even if the anchor was omitted.
    pub(crate) fn append_to(&self, out: &mut Vec<Message>) {
        let mut cursor = 0;
        for (anchor, group) in &self.groups {
            let at = match *anchor {
                Anchor::Death(victim) => out[cursor..]
                    .iter()
                    .position(|m| {
                        AttributeChange::read(m).is_some_and(|row| {
                            row.actor == victim && row.index == AttributeChange::HERO_DEATHS_INDEX
                        })
                    })
                    .map(|i| cursor + i + 1),
                Anchor::Kill(killer) => out[cursor..]
                    .iter()
                    .position(|m| {
                        ResourceChange::read(m).is_some_and(|row| {
                            row.actor == killer
                                && row.resource() == ActorResource::KillStreak
                                && row.set_mode == 0
                                && row.value == 1.
                        })
                    })
                    .map(|i| {
                        let next = cursor + i + 1;
                        let cleared =
                            out.get(next)
                                .and_then(ResourceChange::read)
                                .is_some_and(|row| {
                                    row.actor == killer
                                        && row.resource() == ActorResource::DeathStreak
                                        && row.set_mode != 0
                                });
                        next + usize::from(cleared)
                    }),
                Anchor::End => None,
            };
            if group.is_empty() {
                cursor = at.unwrap_or(cursor);
                continue;
            }
            let at = at.unwrap_or(out.len());
            out.splice(at..at, group.iter().cloned());
            cursor = at + group.len();
        }
    }
}

impl Announcements {
    pub(crate) fn prepare(&mut self, world: &World, events: &[Event]) -> TickAnnouncements {
        let mut out = TickAnnouncements::default();
        if world.blitz_state().is_some() {
            self.blitz(world, events, &mut out);
            return out;
        }
        let rise = world.is_5v5_enabled();
        if rise && !self.started && world.tick == halcyon_sim::SOVEREIGNS_5V5_PREP_TICKS {
            self.started = true;
            out.global(world, Key::RiseWelcome);
        }
        for event in events {
            match *event {
                Event::Lifecycle(LifecycleEvent::Spawn { id }) => {
                    let Some(idx) = world.entities.gameplay_index(id) else {
                        continue;
                    };
                    let entity = &world.entities[idx];
                    let Some(template) = EntityTemplate::from_raw(entity.type_id) else {
                        continue;
                    };
                    match template {
                        EntityTemplate::Ghostwing => out.global(world, Key::GhostwingAvailable),
                        EntityTemplate::BlackclawUncaptured => {
                            out.global(world, Key::BlackclawAvailable)
                        }
                        EntityTemplate::KrakenJungle | EntityTemplate::HfKrakenJungle => {
                            out.global(world, Key::KrakenAwakened)
                        }
                        _ if !self.wave_started
                            && entity.kind == Kind::Minion
                            && entity.owner.is_none()
                            && if rise {
                                template.is_solo_lane_minion()
                            } else {
                                template.is_aral_lane_minion()
                            } =>
                        {
                            self.wave_started = true;
                            out.global(
                                world,
                                if rise {
                                    Key::MinionsSpawned
                                } else {
                                    Key::Welcome
                                },
                            );
                        }
                        _ => {}
                    }
                }
                Event::Lifecycle(LifecycleEvent::Death { id, killer }) => {
                    let Some(victim) = world.player_score(id) else {
                        continue;
                    };
                    if victim.death_after_crystal {
                        continue;
                    }
                    let first = !std::mem::replace(&mut self.hero_died, true);
                    if let Some(defeat) = victim.defeat {
                        out.defeat(world, id, defeat, first);
                    } else if first && killer != id && world.player_score(killer).is_some() {
                        out.groups.push((
                            Anchor::Death(actor(id)),
                            fanout(
                                world,
                                Key::FirstBlood,
                                Some(actor(killer)),
                                FIRST_BLOOD_GOLD,
                            ),
                        ));
                    }
                }
                Event::Objective(ObjectiveEvent::Ace { team }) => {
                    out.team(world, if rise { Key::RiseAce } else { Key::Ace }, team);
                }
                Event::Objective(ObjectiveEvent::GhostwingCaptured { team }) => {
                    out.team(world, Key::GhostwingCaptured, team)
                }
                Event::Objective(ObjectiveEvent::BlackclawCaptured { team }) => {
                    out.team(world, Key::BlackclawCaptured, team)
                }
                Event::Objective(ObjectiveEvent::BlackclawUnleashed { team, .. }) => {
                    out.team(world, Key::BlackclawDescending, team)
                }
                Event::Objective(ObjectiveEvent::ObjectiveCaptured { actor, team, .. })
                    if world.entities.gameplay_index(actor).is_some_and(|idx| {
                        matches!(
                            EntityTemplate::from_raw(world.entities[idx].type_id),
                            Some(EntityTemplate::KrakenCaptured | EntityTemplate::HfKrakenCaptured)
                        )
                    }) =>
                {
                    out.team(world, Key::KrakenCaptured, team)
                }
                Event::Lifecycle(LifecycleEvent::End { .. }) => break,
                _ => {}
            }
        }
        out
    }

    fn blitz(&mut self, world: &World, events: &[Event], out: &mut TickAnnouncements) {
        let Some(blitz) = world.blitz_state() else {
            return;
        };
        if world.pending_blitz_surrender().is_some() {
            return;
        }
        for event in events {
            match *event {
                Event::Objective(ObjectiveEvent::BlitzPrepEnded) if !self.started => {
                    self.started = true;
                    out.global(world, Key::BlitzMatchStart);
                }
                Event::Objective(ObjectiveEvent::BlitzSuddenDeath) if !self.blitz_timer_ended => {
                    self.blitz_timer_ended = true;
                    out.global(world, Key::BlitzOvertime);
                }
                Event::Lifecycle(LifecycleEvent::End { .. })
                    if blitz.remaining_ticks == 0
                        && !blitz.sudden_death
                        && !self.blitz_timer_ended =>
                {
                    self.blitz_timer_ended = true;
                    out.global(world, Key::BlitzTimesUp);
                }
                Event::Objective(ObjectiveEvent::BlitzPoints { total, .. })
                    if !self.blitz_final_point
                        && total.checked_add(1) == Some(blitz.target_points)
                        && !blitz.sudden_death
                        && world.winner.is_none() =>
                {
                    self.blitz_final_point = true;
                    out.global(world, Key::BlitzFinalPoint);
                }
                _ => {}
            }
        }
        if !self.started || world.winner.is_some() || self.blitz_timer_ended {
            return;
        }
        for (seconds, key) in [
            (60, Key::BlitzOneMinuteRemaining),
            (30, Key::BlitzThirtySecondsRemaining),
            (10, Key::BlitzTenSecondsRemaining),
        ] {
            if blitz.remaining_ticks == seconds * TICK_HZ && self.blitz_warning != Some(key) {
                self.blitz_warning = Some(key);
                out.global(world, key);
            }
        }
    }

    #[cfg(test)]
    fn events(&mut self, world: &World, events: &[Event]) -> Vec<Message> {
        let mut out = Vec::new();
        self.prepare(world, events).append_to(&mut out);
        out
    }
}

pub(crate) fn append_game_over(world: &World, out: &mut Vec<Message>) {
    if let Some(winner @ 0..=1) = world.winner
        && let Some(subject) = representative(world, winner)
    {
        out.extend(fanout(
            world,
            Key::GameOver,
            Some(subject),
            u32::from(winner) + 1,
        ));
    }
}

pub(crate) fn recordable(body: &[u8]) -> bool {
    let Ok((packet, padding)) = AnnouncementBody::read_with_padding(body) else {
        return false;
    };
    let hero = |id| (1500..=1509).contains(&id);
    if padding.iter().any(|&b| b != 0)
        || !(packet.recipient == NONE || hero(packet.recipient))
        || [packet.param1, packet.param2] != [NONE; 2]
    {
        return false;
    }
    match packet.key {
        Key::Welcome
        | Key::BlitzMatchStart
        | Key::BlitzOvertime
        | Key::BlitzTimesUp
        | Key::BlitzFinalPoint
        | Key::BlitzOneMinuteRemaining
        | Key::BlitzThirtySecondsRemaining
        | Key::BlitzTenSecondsRemaining
        | Key::RiseWelcome
        | Key::MinionsSpawned
        | Key::GhostwingAvailable
        | Key::BlackclawAvailable
        | Key::KrakenAwakened => packet.subject == packet.recipient && packet.arg == NONE,
        Key::FirstBlood => hero(packet.subject) && packet.arg == FIRST_BLOOD_GOLD,
        Key::HeroKillsImpressive
        | Key::HeroKillsShutdown
        | Key::Ace
        | Key::RiseAce
        | Key::GhostwingCaptured
        | Key::BlackclawCaptured
        | Key::BlackclawDescending
        | Key::KrakenCaptured => hero(packet.subject) && packet.arg == NONE,
        // GameOver is live-only. EndMatch stays the terminal replay record.
        _ => false,
    }
}

pub(crate) fn collect_into_frames(
    room: &Room,
    announcements: &TickAnnouncements,
    seat_frames: &mut [crate::replication::SeatTickFrame],
) {
    if announcements.groups.is_empty() {
        return;
    }
    for (seat, frame) in room.seats.iter().zip(seat_frames) {
        let ready = seat.scene_events_ready();
        if ready && seat.gameplay_peer().is_some() {
            announcements.append_to(&mut frame.phase4_impacts_health);
        }
    }
}

#[cfg(test)]
mod tests;
