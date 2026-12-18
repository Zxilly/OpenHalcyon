use super::{messages::wire_id, slots::tower_aggro::View};
use crate::abilities::legacy::ringo;
use crate::modes::aral;
use crate::{Message, Seat};
use halcyon_data::{
    EntityTemplate, TemplateRole, hero_basic_attack_profile, is_valid_hero_basic_selector,
};
use halcyon_sim::{CombatEvent, HeroAbilityEvent};
use halcyon_sim::{Event, Kind, World};

const GWEN_BOOMSTICK_SELECTOR: u8 = 0;
const BARON_QUICK_ATTACK_SELECTOR: u8 = 0;

pub(super) fn ringo_attack(
    source: u32,
    target: u32,
    projectile: Option<halcyon_sim::ProjectileId>,
    alternate: bool,
    events: &[Event],
) -> Option<(halcyon_data::RingoAttack, bool)> {
    use halcyon_data::RingoAttack;
    let projectile = projectile?;
    let (critical, twirling) = events.iter().find_map(|event| match *event {
        Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
            source: shooter,
            projectile: shot,
            critical,
            twirling,
            ..
        }) if (shooter, shot) == (source, projectile) => Some((critical, twirling)),
        _ => None,
    })?;
    let attack = if events.iter().any(|event| matches!(*event,
        Event::HeroAbility(HeroAbilityEvent::DoubleDown { source: shooter, attack_target: Some(victim), .. })
        if (shooter, victim) == (source, target)
    )) {
        RingoAttack::DoubleDown
    } else if critical {
        RingoAttack::Critical
    } else if alternate {
        RingoAttack::Alternate
    } else {
        RingoAttack::Default
    };
    Some((attack, twirling))
}

pub(crate) fn ylva_attack(
    projectile: Option<halcyon_sim::ProjectileId>,
    alternate: bool,
    events: &[Event],
) -> halcyon_data::YlvaAttack {
    use halcyon_data::YlvaAttack;
    for event in events {
        if let Event::HeroAbility(HeroAbilityEvent::YlvaChargeShot {
            projectile: shot,
            fully_charged,
            ..
        }) = *event
            && Some(shot) == projectile
        {
            return if fully_charged {
                YlvaAttack::Charged
            } else {
                YlvaAttack::Charging
            };
        }
    }
    if alternate {
        YlvaAttack::Alternate
    } else {
        YlvaAttack::Default
    }
}

pub(super) fn gwen_boomstick(source: u32, target: u32, events: &[Event]) -> bool {
    events.iter().any(|event| {
        matches!(*event,
            Event::HeroAbility(HeroAbilityEvent::GwenBoomstick { source: shooter, target: aim })
            if (shooter, aim) == (source, target))
    })
}

/// Native releases refer to actor IDs. The projectile record has a separate slot namespace.
#[cfg(test)]
pub(crate) fn release(
    world: &World,
    event: &Event,
    alt_swing: bool,
    frame_events: &[Event],
    visible: impl Fn(u32) -> bool,
) -> Option<Message> {
    release_with_override(world, event, alt_swing, None, frame_events, visible)
}

/// Same as [`release`], honoring any active `0x041A OverrideAbility` basic-attack replacement
/// selector (e.g. Baron B `Buff_Baron_B_QuickAttackAvailable` -> `selector = 0`).
pub(crate) fn release_with_override(
    world: &World,
    event: &Event,
    alt_swing: bool,
    aa_override_selector: Option<u8>,
    frame_events: &[Event],
    visible: impl Fn(u32) -> bool,
) -> Option<Message> {
    let (source, target, projectile, dry_fire) = match *event {
        Event::Combat(CombatEvent::Attack {
            source,
            target,
            projectile,
        }) => (source, target, projectile, false),
        Event::Combat(CombatEvent::CaineDryFire { source, target }) => (source, target, None, true),
        _ => return None,
    };
    if source == target || !visible(source) || !visible(target) {
        return None;
    }
    let actor = &world.entities[world
        .entities
        .binary_search_by_key(&source, |e| e.id)
        .ok()?];
    let selector = if actor.kind == Kind::Minion
        && (crate::modes::scene::spawn_common::extra_non_hero_skin(actor.type_id).is_some()
            || actor.owner.is_some())
    {
        0
    } else {
        let template = EntityTemplate::from_raw(actor.type_id)?;
        match (actor.kind, template.role()) {
            (
                Kind::Minion,
                role @ (TemplateRole::MinionTank3v3
                | TemplateRole::MinionRanged3v3
                | TemplateRole::MinionLead3v3
                | TemplateRole::MinionRange5v5
                | TemplateRole::MinionMelee5v5
                | TemplateRole::MinionSiege5v5
                | TemplateRole::MinionCaptain5v5),
            ) => {
                use halcyon_protocol::LaneBasicSwing;
                // Verified across OBB CFF0 + 5v5 c65272bb + Blitz TSV (`#312`):
                // Melee/Tank lane minions alternate [0, 1, 2]; Ranged/Lead/Siege/Captain [0, 1].
                let swings: &[_] = if matches!(
                    role,
                    TemplateRole::MinionTank3v3 | TemplateRole::MinionMelee5v5
                ) {
                    &LaneBasicSwing::TANK
                } else {
                    &LaneBasicSwing::RANGED
                };
                // Pick once from the release identity, so spectators and both teams
                // see the same swing without consuming gameplay randomness.
                let roll =
                    crate::modes::fun_modes::splitmix64((u64::from(source) << 32) ^ world.tick);
                swings[(roll % swings.len() as u64) as usize] as u8
            }
            (Kind::Hero, TemplateRole::Hero) => {
                if dry_fire && template == EntityTemplate::Caine {
                    halcyon_data::CaineBasicAttack::NoAmmo as u8
                } else if let Some(override_sel) = aa_override_selector {
                    override_sel
                } else if template == EntityTemplate::Glaive
                    && frame_events.iter().any(|ev| matches!(*ev,
                        Event::HeroAbility(HeroAbilityEvent::GlaivePunt { source: caster, target: victim })
                        if (caster, victim) == (source, target)))
                {
                    crate::abilities::catalog::unique_recast_selector(actor.type_id, halcyon_sim::AbilitySlot::A)?
                } else if template == EntityTemplate::Baptiste
                    && super::baptiste::empowered_at_release(world, source, event, frame_events)
                {
                    halcyon_data::BaptisteBasicAttack::empowered(alt_swing) as u8
                } else if template == EntityTemplate::Baron
                    && world.is_baron_quick_attack_active(source)
                {
                    BARON_QUICK_ATTACK_SELECTOR
                } else if template == EntityTemplate::Gwen
                    && gwen_boomstick(source, target, frame_events)
                {
                    GWEN_BOOMSTICK_SELECTOR
                } else if template == EntityTemplate::Ringo
                    && let Some((attack, _)) =
                        ringo_attack(source, target, projectile, alt_swing, frame_events)
                {
                    attack as u8
                } else if template == EntityTemplate::Ylva {
                    ylva_attack(projectile, alt_swing, frame_events) as u8
                } else {
                    hero_basic_attack_profile(template)?.selector_for_swing(alt_swing)
                }
            }
            (Kind::Neutral, TemplateRole::CombatNeutral)
                if matches!(
                    template,
                    EntityTemplate::HealingTreant
                        | EntityTemplate::GoldTreant
                        | EntityTemplate::CrystalTreant
                        | EntityTemplate::BigBear
                        | EntityTemplate::SmallBear
                        | EntityTemplate::NeutralJungleMinionDefaultBig
                        | EntityTemplate::JungleMinionTreeEnt
                        | EntityTemplate::NeutralJungleMinionDefaultSmall
                ) =>
            {
                use halcyon_protocol::LaneBasicSwing;
                let roll =
                    crate::modes::fun_modes::splitmix64((u64::from(source) << 32) ^ world.tick);
                LaneBasicSwing::RANGED[(roll % LaneBasicSwing::RANGED.len() as u64) as usize] as u8
            }
            (Kind::Tower, TemplateRole::Tower3v3 | TemplateRole::Tower5v5)
            | (Kind::Crystal, TemplateRole::Crystal3v3 | TemplateRole::Crystal5v5)
            | (Kind::Neutral, TemplateRole::CombatNeutral) => 0,
            (
                Kind::Hero
                | Kind::Minion
                | Kind::Tower
                | Kind::Crystal
                | Kind::Armory
                | Kind::Neutral,
                TemplateRole::Hero
                | TemplateRole::Tower3v3
                | TemplateRole::Tower5v5
                | TemplateRole::Crystal3v3
                | TemplateRole::Crystal5v5
                | TemplateRole::MinionRanged3v3
                | TemplateRole::MinionLead3v3
                | TemplateRole::MinionTank3v3
                | TemplateRole::MinionRange5v5
                | TemplateRole::MinionMelee5v5
                | TemplateRole::MinionSiege5v5
                | TemplateRole::MinionCaptain5v5
                | TemplateRole::CombatNeutral
                | TemplateRole::VisionDevice | TemplateRole::SceneryOrShop,
            ) => return None,
        }
    };
    let (a, b) = (wire_id(source), wire_id(target));
    if a == u16::MAX || b == u16::MAX {
        return None;
    }
    Some(Message::ability_target_used(
        u32::from(a),
        u32::from(b),
        selector,
    ))
}

/// Encodes `0x043C CancelAbility` for an interrupted basic-attack windup (heroes and NPCs)
/// using the exact 0-based `AbilitySet` selector previously sent in `0x0415`.
pub(crate) fn cancel_swing(
    world: &World,
    source: u32,
    alt_swing: bool,
    aa_override_selector: Option<u8>,
) -> Option<Message> {
    let idx = world.entities.gameplay_index(source)?;
    let actor = &world.entities[idx];
    let selector = match actor.kind {
        Kind::Hero => {
            if let Some(override_sel) = aa_override_selector {
                override_sel
            } else if actor.type_id == EntityTemplate::Baptiste.as_raw()
                && world.reap_empowerment(source).is_some()
            {
                halcyon_data::BaptisteBasicAttack::empowered(alt_swing) as u8
            } else {
                let template = EntityTemplate::from_raw(actor.type_id)?;
                hero_basic_attack_profile(template)?.selector_for_swing(alt_swing)
            }
        }
        Kind::Minion | Kind::Neutral => 0,
        _ => return None,
    };
    let wire = wire_id(source);
    if wire == u16::MAX {
        return None;
    }
    Some(
        halcyon_protocol::CancelAbilityBody {
            actor: u32::from(wire),
            reference: u32::from(selector),
            is_item: 0,
            cancel_shared: 0,
        }
        .encode(),
    )
}

pub(crate) fn release_position(room: &crate::Room, event: &Event) -> Option<Message> {
    let world = &room.world;
    let source = match *event {
        Event::Combat(CombatEvent::Attack { source, .. })
        | Event::Combat(CombatEvent::CaineDryFire { source, .. })
        | Event::HeroAbility(HeroAbilityEvent::DoubleDown { source, .. }) => source,
        _ => return None,
    };
    let actor = world
        .entities
        .get_view(world.entities.gameplay_index(source)?)?;
    let wire = wire_id(source);
    let lane_release = actor.kind == Kind::Minion
        && world.uses_standard_blitz_basic_attack_phases()
        && matches!(
            EntityTemplate::from_raw(actor.type_id),
            Some(
                EntityTemplate::LeadMinion
                    | EntityTemplate::TankMinion
                    | EntityTemplate::RangedMinion
            )
        );
    if (actor.kind != Kind::Hero && !lane_release) || wire == u16::MAX {
        return None;
    }
    // The 426 hero target plays in Solo 5v5 c65272bb have no accompanying
    // hero 042E. Preserve actual movement corrections in the path projector.
    if actor.kind == Kind::Hero && actor.bot && world.is_5v5_enabled() && room.solo_scene() {
        return None;
    }
    let pos = actor.position();
    Some(Message::position(wire, pos.x, pos.y))
}

/// A release during a dash can already see its simulated endpoint. Sending that
/// exact 042E beside the play would cut the client's 0403 flight short.
fn defer_release_position(
    view: &mut View,
    actor_id: u32,
    position: halcyon_protocol::PositionBody,
    tick: u64,
) -> bool {
    let Some(actor) = view.mirror.get_mut(actor_id) else {
        return false;
    };
    if actor.is_hero
        && !actor.dead
        && actor.forced_move_until_tick.is_some_and(|end| tick < end)
        && actor
            .forced_move_dest
            .is_some_and(|end| end.x == position.x && end.y == position.y)
    {
        actor.pending_release_position = true;
        return true;
    }
    false
}

/// Resolve deferred releases even on ticks with no new attacks. The actor may
/// already be walking again, so never replay a stale forced-move destination.
pub(super) fn append_landed_positions(
    world: &World,
    view: &mut View,
    tracked: &std::collections::HashSet<u32>,
    out: &mut super::Batch,
) {
    let tick = world.tick;
    for (index, hero) in world
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == Kind::Hero)
    {
        let id = hero.id;
        let Some(actor) = view
            .mirror
            .get_mut(id)
            .filter(|m| m.pending_release_position)
        else {
            continue;
        };
        if !tracked.contains(&id) || actor.dead || world.entities.hp(index) <= 0. {
            actor.pending_release_position = false;
            continue;
        }
        if actor.forced_move_until_tick.is_some_and(|end| tick < end) {
            continue;
        }
        actor.pending_release_position = false;
        let wire = wire_id(id);
        if actor.last_corr_tick == Some(tick) {
            continue;
        }
        if let Some(anchor) = out.iter().rev().find(|m| {
            m.is(crate::Opcode::MoveToCorrection)
                && halcyon_protocol::PositionBody::read_body(&m.body)
                    .is_ok_and(|body| body.actor == u32::from(wire))
        }) {
            view.mirror.observe_sent(anchor, tick);
            continue;
        }
        let pos = world.entities.position(index);
        if !view.mirror.protective_position_sync(id, pos, tick, out) {
            let anchor = Message::position(wire, pos.x, pos.y);
            view.mirror.observe_sent(&anchor, tick);
            out.push(anchor);
        }
    }
}

pub(crate) fn actors(m: &Message) -> Option<(u32, u32)> {
    if !m.is(crate::Opcode::PlayTargetAbility) {
        return None;
    }
    let body = halcyon_protocol::PlayTargetAbilityBody::read_exact(&m.body).ok()?;
    let valid_selector = body.selector == halcyon_data::CaineBasicAttack::NoAmmo as u8
        || body.selector <= halcyon_protocol::LaneBasicSwing::TankAlternate as u8
        || is_valid_hero_basic_selector(body.selector);
    if !valid_selector
        || !(1500..65535).contains(&body.actor)
        || !(1500..65535).contains(&body.target)
        || body.actor == body.target
    {
        return None;
    }
    Some((body.actor - 1499, body.target - 1499))
}

pub(crate) fn registered(view: &View, message: &Message) -> bool {
    actors(message).is_none_or(|(a, b)| view.knows(a) && view.knows(b))
}

fn catherine_pursuit_release(world: &World, message: &Message) -> Option<(u32, u32)> {
    if world.blitz_state()?.variant != halcyon_sim::maps::blitz::BlitzVariant::Standard {
        return None;
    }
    let (source, target) = actors(message)?;
    let select = halcyon_protocol::PlayTargetAbilityBody::read_exact(&message.body)
        .ok()?
        .selector;
    let profile = hero_basic_attack_profile(EntityTemplate::Catherine)?;
    if ![
        profile.default_selector,
        profile.alt_selector,
        profile.crit_selector,
    ]
    .contains(&select)
    {
        return None;
    }
    let index = world.entities.gameplay_index(source)?;
    let actor = world.entities.get_view(index)?;
    let target_index = world.entities.gameplay_index(target)?;
    let previous_tick = world.tick.checked_sub(1)?;
    (actor.type_id == EntityTemplate::Catherine.as_raw()
        && world.entities[target_index].kind == Kind::Hero
        && world.entities.movement_step(index, world.tick).is_none()
        && world
            .entities
            .movement_step(index, previous_tick)
            .is_some_and(|(_, chased)| chased == Some(target)))
    .then_some((source, target))
}

/// Filters and appends attack release messages into each team member's Phase 3 buffer
/// without issuing a separate `peer.send()`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_into_frames(
    out: &[Message],
    seats: &[Seat],
    world: &World,
    views: &mut [View],
    team: usize,
    facing_targets: &[Option<u32>; aral::SEATS],
    events: &[Event],
    frames: &mut [super::SeatTickFrame],
) {
    // For ordinary ranged basics 0415 is the launch. Gwen and Baron
    // publish a separate projectile after their windup and are witnessed
    // by npc_projectile only if that later record reaches the connection.
    let basic_releases = events
        .iter()
        .filter_map(|event| {
            let Event::Combat(CombatEvent::Attack {
                source,
                target,
                projectile: Some(id),
            }) = *event
            else {
                return None;
            };
            let shooter = &world.entities[world.entities.gameplay_index(source)?];
            if shooter.kind != Kind::Hero
                || (shooter.type_id == EntityTemplate::Gwen.as_raw()
                    && world.uses_deferred_gwen_projectile())
                || (shooter.type_id == EntityTemplate::Baron.as_raw()
                    && world.uses_baron_rocket_impact())
            {
                return None;
            }
            Some(((source, target), id))
        })
        .collect::<Vec<_>>();
    let tracked_ringo = out.iter().any(|m| {
        matches!(
            m.opcode,
            crate::wire_opcode::ApplyBuffCompact | crate::wire_opcode::CancelBuff
        ) && ringo::references(m).is_some()
    });
    let has_catherine_stop = out
        .iter()
        .any(|m| catherine_pursuit_release(world, m).is_some());
    for (idx, ((seat, actor), view)) in seats
        .iter()
        .zip(&world.entities)
        .zip(views.iter_mut())
        .enumerate()
    {
        if usize::from(actor.team) != team {
            continue;
        }
        let (Some(frame), Some(peer)) = (frames.get_mut(idx), seat.gameplay_peer()) else {
            continue;
        };
        let ringo_ready = seat.control_events_ready() && seat.peers[1].is_none();
        let attack_ready = seat.scene_events_ready();
        for (m, guard) in guarded_releases(out) {
            if can_receive(guard, ringo_ready, attack_ready, view, actor.id)
                && (!tracked_ringo || ringo::track(view, m))
            {
                if !basic_releases.is_empty()
                    && !peer.unavailable()
                    && let Some(pair) = actors(m)
                {
                    for &(_, projectile) in basic_releases
                        .iter()
                        .filter(|(targets, _)| *targets == pair)
                    {
                        view.remember_projectile(projectile, peer.generation);
                    }
                }
                if tracked_ringo {
                    ringo::face_attack_target(
                        &mut frame.phase3_cast_launch,
                        m,
                        world,
                        facing_targets,
                        view,
                    );
                }
                if has_catherine_stop
                    && let Some((source, target)) = catherine_pursuit_release(world, m)
                {
                    super::slots::point_move::append_pursuit_stop(
                        world,
                        view,
                        source,
                        target,
                        &mut frame.phase3_cast_launch,
                    );
                }
                if m.is(crate::Opcode::MoveToCorrection)
                    && let Ok(pos_body) = halcyon_protocol::PositionBody::read_body(&m.body)
                    && let Some(actor_id) = pos_body.actor.checked_sub(1499)
                    && (view.mirror.recent_hero_corr(actor_id, world.tick)
                        // In six-player Blitz the position belongs to the
                        // lane unit's attack, even immediately after a walk correction.
                        || (view.mirror.recent_non_hero_corr(actor_id, world.tick)
                            && !(guard.is(crate::Opcode::PlayTargetAbility)
                                && world.uses_standard_blitz_basic_attack_phases()
                                && world.entities.gameplay_index(actor_id)
                                    .is_some_and(|i| world.entities[i].kind == Kind::Minion)))
                        || (guard.is(crate::Opcode::PlayTargetAbility)
                            && defer_release_position(view, actor_id, pos_body, world.tick)))
                {
                    continue;
                }
                frame.phase3_cast_launch.push(m.clone());
                if m.is(crate::Opcode::MoveToCorrection) {
                    view.mirror.observe_sent(m, world.tick);
                }
            }
        }
    }
}

/// A correction attached to a release shares its source and target visibility.
fn guarded_releases(messages: &[Message]) -> impl Iterator<Item = (&Message, &Message)> {
    messages.iter().enumerate().map(|(i, message)| {
        let guard = i.checked_sub(1).map(|j| &messages[j]).filter(|prior| {
            message.is(crate::Opcode::MoveToCorrection)
                && prior.is(crate::Opcode::PlayTargetAbility)
                && prior
                    .body
                    .get(..4)
                    .is_some_and(|actor| message.body.starts_with(actor))
        });
        (message, guard.unwrap_or(message))
    })
}

fn can_receive(
    message: &Message,
    ringo_ready: bool,
    attack_ready: bool,
    view: &View,
    viewer: u32,
) -> bool {
    if let Some((actor, target)) = ringo::references(message) {
        return ringo_ready
            && viewer != actor
            && view.knows(actor)
            && target.is_none_or(|id| view.knows(id));
    }
    actors(message)
        .is_none_or(|(source, target)| attack_ready && view.knows(source) && view.knows(target))
}

#[cfg(test)]
mod tests {
    use halcyon_sim::{CombatEvent, Position};
    use std::collections::HashSet;

    use super::*;

    fn dashing_hero() -> (World, View) {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        let origin = Position { x: 0., y: 0. };
        let end = Position { x: 10., y: 0. };
        world.entities.set_position(0, origin);
        world.tick = 100;
        let mut view = View::default();
        for index in 0..2 {
            let mut spawn = crate::replication::messages::hero_spawn_body(
                Some(&world),
                world.entities.view(index),
                &[],
                None,
            );
            spawn.slot = 14 + index as u8;
            view.declarations_at(&[spawn.encode()], world.tick - 1);
        }
        world.entities.set_position(0, end);
        view.mirror.mark_forced_move(
            1,
            halcyon_sim::ForcedMoveKind::Dash,
            origin,
            end,
            20.,
            0.,
            world.tick,
        );
        (world, view)
    }

    #[test]
    fn only_the_melee_swing_with_afterburn_uses_the_punt_selector() {
        let (mut world, _) = dashing_hero();
        world.entities[4].type_id = EntityTemplate::Glaive.as_raw();
        let attack = Event::Combat(CombatEvent::Attack {
            source: 5,
            target: 4,
            projectile: None,
        });
        let punt = |target| Event::HeroAbility(HeroAbilityEvent::GlaivePunt { source: 5, target });
        let ordinary = release(&world, &attack, false, &[], |_| true).unwrap();
        assert_eq!(
            release(&world, &attack, false, &[punt(3)], |_| true),
            Some(ordinary.clone())
        );
        assert!(release(&world, &attack, false, &[punt(4)], |id| id != 4).is_none());
        let play = release(&world, &attack, false, &[punt(4)], |_| true).unwrap();
        // b98d3255 #15345, actor 1504 targets 1503.
        assert_ne!(play, ordinary);
        assert!(play.is(crate::Opcode::PlayTargetAbility));
        assert_eq!(&play.body[..9], &[0, 0, 5, 0xe0, 0, 0, 5, 0xdf, 1]);
    }

    #[test]
    fn attack_during_flight_plays_on_time_and_anchors_once_at_landing() {
        let (mut world, mut view) = dashing_hero();
        let mut seat = Seat::default();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        seat.peers[1] = Some(crate::Peer {
            tx,
            generation: 1,
            stalled: tokio::sync::watch::channel(false).0,
        });
        let mut frames = [crate::replication::SeatTickFrame::default()];
        let play = Message::ability_target_used(1500, 1501, 0);
        let visible = HashSet::from([1, 2]);
        let mut out = Vec::new();
        // San Feng can release on launch, Baron several ticks into a jump.
        for tick in [100, 104] {
            world.tick = tick;
            append_into_frames(
                &[play.clone(), Message::position(1500, 10., 0.)],
                std::slice::from_ref(&seat),
                &world,
                std::slice::from_mut(&mut view),
                0,
                &[None; aral::SEATS],
                &[],
                &mut frames,
            );
            assert_eq!(frames[0].phase3_cast_launch, std::slice::from_ref(&play));
            frames[0].phase3_cast_launch.clear();
        }
        world.tick = 109;
        append_landed_positions(&world, &mut view, &visible, &mut out);
        assert!(out.is_empty());
        world.tick = 110;
        world.entities.set_position(0, Position { x: 10.2, y: 0. });
        append_landed_positions(&world, &mut view, &visible, &mut out);
        assert_eq!(out, [Message::position(1500, 10.2, 0.)]);
        assert_eq!(view.mirror.get(1).unwrap().last_corr_tick, Some(110));
        world.tick += 1;
        out.clear();
        append_landed_positions(&world, &mut view, &visible, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn landing_uses_an_existing_movement_correction_only_once() {
        let (mut world, mut view) = dashing_hero();
        let pos = halcyon_protocol::PositionBody {
            actor: 1500,
            x: 10.,
            y: 0.,
        };
        assert!(defer_release_position(&mut view, 1, pos, world.tick));
        world.tick = 110;
        let mut out = vec![Message::position(1500, 10., 0.)];
        append_landed_positions(&world, &mut view, &HashSet::from([1]), &mut out);
        assert_eq!(out.len(), 1);
        assert!(view.mirror.recent_hero_corr(1, world.tick));
        assert!(!view.mirror.get(1).unwrap().pending_release_position);
    }

    #[test]
    fn deferred_anchor_preserves_real_displacement_and_drops_hidden_actors() {
        let (mut world, mut view) = dashing_hero();
        let visible = HashSet::from([1, 2]);
        let mut out = Vec::new();
        let mut pos = halcyon_protocol::PositionBody {
            actor: 1500,
            x: 7.,
            y: 0.,
        };
        assert!(!defer_release_position(&mut view, 1, pos, world.tick));
        pos.x = 10.;
        assert!(defer_release_position(&mut view, 1, pos, world.tick));
        let (_, mut hidden) = dashing_hero();
        assert!(defer_release_position(&mut hidden, 1, pos, world.tick));
        append_landed_positions(&world, &mut hidden, &HashSet::new(), &mut out);
        world.tick = 110;
        world.entities.set_position(0, Position { x: 2., y: 0. });
        append_landed_positions(&world, &mut hidden, &visible, &mut out);
        assert!(out.is_empty());
        append_landed_positions(&world, &mut view, &visible, &mut out);
        assert_eq!(
            out,
            [
                Message::actor_relocation(1500, [2., 0., 0.], 0),
                Message::position(1500, 2., 0.),
            ]
        );
    }

    #[test]
    fn gwen_charge_selects_only_its_matching_basic_release() {
        let data = halcyon_data::GameData::builtin();
        let mut world = World::from_data(11, 2, data).unwrap();
        world.select_hero(0, "Gwen", data).unwrap();
        let source = world.entities[0].id;
        let target = world.entities[1].id;
        let event = CombatEvent::Attack {
            projectile: None,
            source,
            target,
        }
        .into();
        let charged = HeroAbilityEvent::GwenBoomstick { source, target }.into();
        let wrong_target = HeroAbilityEvent::GwenBoomstick {
            source,
            target: source,
        }
        .into();
        let selector = |effects: &[Event]| {
            let message = release(&world, &event, false, effects, |_| true).unwrap();
            halcyon_protocol::PlayTargetAbilityBody::read_exact(&message.body)
                .unwrap()
                .selector
        };
        assert_eq!(selector(&[charged]), GWEN_BOOMSTICK_SELECTOR);
        assert_eq!(selector(&[wrong_target]), selector(&[]));
        assert_ne!(selector(&[]), GWEN_BOOMSTICK_SELECTOR);
    }

    #[test]
    fn authoritative_tower_release_precedes_impact_and_requires_both_declared_actors() {
        let mut world = World::new(7, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        let tower = world
            .entities
            .iter_views()
            .find(|e| world.aral_structure_slot(e.id) == Some(7))
            .unwrap();
        let (tid, pos, team) = (tower.id, tower.position(), tower.team);
        let hero_idx = world
            .entities
            .iter()
            .position(|e| e.kind == Kind::Hero && e.team != team)
            .unwrap();
        let hero = world.entities.view(hero_idx);
        let hid = hero.id;
        world.entities.set_position(
            hero_idx,
            halcyon_sim::Position {
                x: pos.x + 1.,
                y: pos.y,
            },
        );
        let mut released = 0;
        let mut hit = false;
        for _ in 0..70 {
            for ev in world.step() {
                match ev {
                    Event::Combat(CombatEvent::Attack { source, target, .. })
                        if source == tid && target == hid =>
                    {
                        let frame = release(&world, &ev, false, &[], |_| true).unwrap();
                        assert_eq!(actors(&frame), Some((tid, hid)));
                        assert!(release(&world, &ev, false, &[], |id| id == tid).is_none());
                        assert!(release(&world, &ev, false, &[], |id| id == hid).is_none());
                        let mut view = View::default();
                        let mut spawn = [0; 122];
                        spawn[8..12].copy_from_slice(&u32::from(wire_id(tid)).to_be_bytes());
                        spawn[116] = 7;
                        view.declarations(&[Message::known(crate::Opcode::EntitySpawn, spawn)]);
                        assert!(!registered(&view, &frame));
                        spawn[8..12].copy_from_slice(&u32::from(wire_id(hid)).to_be_bytes());
                        spawn[116] = 17;
                        view.declarations(&[Message::known(crate::Opcode::EntitySpawn, spawn)]);
                        assert!(registered(&view, &frame));
                        released += 1;
                    }
                    Event::Combat(CombatEvent::Damage { source, target, .. })
                        if source == tid && target == hid =>
                    {
                        assert!(release(&world, &ev, false, &[], |_| true).is_none());
                        assert_eq!(released, 1);
                        hit = true;
                        break;
                    }
                    _ => {}
                }
            }
            if hit {
                break;
            }
        }
        assert!(hit);
        let hero_attack = release(
            &world,
            &Event::Combat(CombatEvent::Attack {
                source: hid,
                target: tid,
                projectile: None,
            }),
            false,
            &[],
            |_| true,
        )
        .expect("hero basic attack must emit 0x0415");
        let hero_entity = world.entities.iter_views().find(|e| e.id == hid).unwrap();
        let expected_selector = halcyon_data::hero_basic_attack_profile_by_raw(hero_entity.type_id)
            .unwrap()
            .default_selector;
        let body = halcyon_protocol::PlayTargetAbilityBody::read_exact(&hero_attack.body).unwrap();
        assert_eq!(body.selector, expected_selector);
        assert_eq!(actors(&hero_attack), Some((hid, tid)));
        assert!(
            release(
                &world,
                &Event::Combat(CombatEvent::Attack {
                    source: tid,
                    target: tid,
                    projectile: None
                }),
                false,
                &[],
                |_| true
            )
            .is_none()
        );
    }

    #[test]
    fn exhaustive_basic_attack_coverage_across_heroes_towers_crystals_minions_and_neutrals() {
        let mut world = World::new(11, 2);
        let tid_target = world.entities[1].id;

        for profile in &halcyon_data::HERO_BASIC_ATTACKS {
            world.entities[0].kind = Kind::Hero;
            world.entities[0].type_id = profile.template.as_raw();
            let primary = release(
                &world,
                &Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: tid_target,
                    projectile: None,
                }),
                false,
                &[],
                |_| true,
            )
            .expect("all 61 heroes must release 0x0415");
            let alt = release(
                &world,
                &Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: tid_target,
                    projectile: None,
                }),
                true,
                &[],
                |_| true,
            )
            .unwrap();
            let pb = halcyon_protocol::PlayTargetAbilityBody::read_exact(&primary.body).unwrap();
            let ab = halcyon_protocol::PlayTargetAbilityBody::read_exact(&alt.body).unwrap();
            assert_eq!(pb.selector, profile.default_selector);
            assert_eq!(ab.selector, profile.alt_selector);
            assert_eq!(actors(&primary), Some((1, tid_target)));
            assert_eq!(actors(&alt), Some((1, tid_target)));
        }

        for (kind, tpl) in [
            (Kind::Tower, EntityTemplate::Turret),
            (Kind::Tower, EntityTemplate::VainTurret),
            (Kind::Tower, EntityTemplate::HfOuterTurret),
            (Kind::Tower, EntityTemplate::HfMiddleTurret),
            (Kind::Tower, EntityTemplate::HfBaseTurret),
            (Kind::Tower, EntityTemplate::HfVainTurret),
            (Kind::Tower, EntityTemplate::Turret5v5),
            (Kind::Tower, EntityTemplate::OuterTurret5v5),
            (Kind::Tower, EntityTemplate::ArmoryTurret5v5),
            (Kind::Crystal, EntityTemplate::VainCrystalHome3v3),
            (Kind::Crystal, EntityTemplate::VainCrystalAway3v3),
            (Kind::Crystal, EntityTemplate::VainCrystalHome5v5),
            (Kind::Crystal, EntityTemplate::VainCrystalAway5v5),
            (Kind::Minion, EntityTemplate::RangedMinion),
            (Kind::Minion, EntityTemplate::LeadMinion),
            (Kind::Minion, EntityTemplate::TankMinion),
            (Kind::Minion, EntityTemplate::MinionRange5v5),
            (Kind::Minion, EntityTemplate::MinionMelee5v5),
            (Kind::Minion, EntityTemplate::MinionSiege5v5),
            (Kind::Minion, EntityTemplate::MinionCaptain5v5),
            (Kind::Neutral, EntityTemplate::BlitzMiddleSentry),
            (Kind::Neutral, EntityTemplate::BlitzAllySentry),
            (Kind::Neutral, EntityTemplate::HfTreant),
            (Kind::Neutral, EntityTemplate::Ghostwing),
            (Kind::Neutral, EntityTemplate::BlackclawUncaptured),
        ] {
            world.entities[0].kind = kind;
            world.entities[0].type_id = tpl.as_raw();
            let msg = release(
                &world,
                &Event::Combat(CombatEvent::Attack {
                    source: 1,
                    target: tid_target,
                    projectile: None,
                }),
                false,
                &[],
                |_| true,
            )
            .unwrap_or_else(|| panic!("missing 0x0415 release for {kind:?}/{tpl:?}"));
            let body = halcyon_protocol::PlayTargetAbilityBody::read_exact(&msg.body).unwrap();
            let max_sel = match (kind, tpl.role()) {
                (Kind::Minion, TemplateRole::MinionTank3v3 | TemplateRole::MinionMelee5v5) => 2,
                (
                    Kind::Minion,
                    TemplateRole::MinionRanged3v3
                    | TemplateRole::MinionLead3v3
                    | TemplateRole::MinionRange5v5
                    | TemplateRole::MinionSiege5v5
                    | TemplateRole::MinionCaptain5v5,
                ) => 1,
                _ => 0,
            };
            assert!(
                body.selector <= max_sel,
                "{kind:?}/{tpl:?} selector {} > {max_sel}",
                body.selector
            );
            assert_eq!(actors(&msg), Some((1, tid_target)));
        }
    }

    #[test]
    fn cancel_swing_encodes_matching_basic_attack_selector() {
        let mut world = World::new(7, 6);
        world.entities[0].kind = Kind::Hero;
        world.entities[0].type_id = EntityTemplate::Lance.as_raw();
        let profile = hero_basic_attack_profile(EntityTemplate::Lance).unwrap();
        for (alt_swing, expected_sel) in [
            (false, profile.default_selector),
            (true, profile.alt_selector),
        ] {
            let msg = cancel_swing(&world, 1, alt_swing, None).expect("0x043C");
            assert_eq!(msg.known_opcode(), Some(crate::Opcode::CancelAbility));
            let (body, tail) =
                halcyon_protocol::CancelAbilityBody::read_with_padding(&msg.body).unwrap();
            assert!(tail.iter().all(|&b| b == 0));
            assert_eq!(body.actor, u32::from(wire_id(1)));
            assert_eq!(body.reference, u32::from(expected_sel));
            assert_eq!(body.is_item, 0);
            assert_eq!(body.cancel_shared, 0);
        }
        // NPC (Minion / Neutral) basic-attack cancel emits selector 0.
        world.entities[0].kind = Kind::Minion;
        world.entities[0].type_id = EntityTemplate::TankMinion.as_raw();
        let npc_msg = cancel_swing(&world, 1, false, None).expect("NPC 0x043C");
        let (npc_body, _) =
            halcyon_protocol::CancelAbilityBody::read_with_padding(&npc_msg.body).unwrap();
        assert_eq!(npc_body.reference, 0);
    }
}
