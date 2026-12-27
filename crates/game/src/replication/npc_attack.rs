use super::{messages::wire_id, slots::tower_aggro::View};
use crate::Message;
#[cfg(test)]
use crate::{Seat, modes::aral};
use halcyon_data::{
    EntityTemplate, TemplateRole, hero_basic_attack_profile, is_valid_hero_basic_selector,
};
use halcyon_protocol::PlayTargetAbilityBody;
use halcyon_sim::{CombatEvent, HeroAbilityEvent};
use halcyon_sim::{Event, Kind, World};

mod release;
mod sight;
pub(super) use release::{Audience, Recipient, Timing};
pub(crate) use release::{Release, Releases};
pub(crate) use sight::AttackReveal;
#[cfg(test)]
pub(super) use sight::{AttackReleaseEffects, release_reveals_globally};

const GWEN_BOOMSTICK_SELECTOR: u8 = 0;
const BARON_QUICK_ATTACK_SELECTOR: u8 = 0;

/// Per-play decisions shared by the selector, the projectile and
/// the consumption of a one-shot grant. An actor can attack the same
/// target twice in one tick with different hands or damage modifiers.
#[derive(Clone, Copy)]
pub(super) enum Appearance {
    Ordinary,
    Boomstick,
    Ringo {
        attack: halcyon_data::RingoAttack,
        twirling: bool,
        double_down: Option<u32>,
    },
    Ylva(halcyon_data::YlvaAttack),
}

impl Appearance {
    pub(super) fn select(
        template: EntityTemplate,
        source: u32,
        target: u32,
        projectile: Option<halcyon_sim::ProjectileId>,
        alternate: bool,
        events: &[Event],
    ) -> Self {
        use halcyon_data::RingoAttack;
        match template {
            EntityTemplate::Ylva => Self::Ylva(ylva_attack(projectile, alternate, events)),
            EntityTemplate::Gwen if gwen_boomstick(source, target, events) => Self::Boomstick,
            EntityTemplate::Ringo => events
                .iter()
                .find_map(|event| match *event {
                    Event::HeroAbility(HeroAbilityEvent::RingoBasicShot {
                        source: shooter,
                        projectile: shot,
                        critical,
                        twirling,
                        double_down,
                        ..
                    }) if shooter == source && Some(shot) == projectile => {
                        let attack = if double_down.is_some() {
                            RingoAttack::DoubleDown
                        } else if critical {
                            RingoAttack::Critical
                        } else if alternate {
                            RingoAttack::Alternate
                        } else {
                            RingoAttack::Default
                        };
                        Some(Self::Ringo {
                            attack,
                            twirling,
                            double_down: double_down
                                .and_then(|id| id.checked_add(u32::from(wire_id(0)))),
                        })
                    }
                    _ => None,
                })
                .unwrap_or(Self::Ordinary),
            _ => Self::Ordinary,
        }
    }

    pub(super) fn double_down(self) -> Option<u32> {
        match self {
            Self::Ringo { double_down, .. } => double_down,
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Profile {
    pub actor: usize,
    pub alternate: bool,
    pub appearance: Appearance,
    pub launch: Option<halcyon_sim::BasicLaunch>,
}

impl Profile {
    #[cfg(test)]
    pub(super) fn read(
        world: &World,
        event: &Event,
        alternate: bool,
        events: &[Event],
    ) -> Option<Self> {
        Self::for_swing(world, Swing::read(event)?, alternate, events)
    }

    fn for_swing(
        world: &World,
        swing: Swing<'_>,
        alternate: bool,
        events: &[Event],
    ) -> Option<Self> {
        let actor = world.entities.gameplay_index(swing.source)?;
        let entity = &world.entities[actor];
        let appearance = if entity.kind == Kind::Hero && !swing.dry_fire {
            Appearance::select(
                EntityTemplate::from_raw(entity.type_id)?,
                swing.source,
                swing.target,
                swing.projectile,
                alternate,
                events,
            )
        } else {
            Appearance::Ordinary
        };
        Some(Self {
            actor,
            alternate,
            appearance,
            launch: world.basic_launch(actor),
        })
    }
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

fn gwen_boomstick(source: u32, target: u32, events: &[Event]) -> bool {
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
#[cfg(test)]
pub(crate) fn release_with_override(
    world: &World,
    event: &Event,
    alt_swing: bool,
    aa_override_selector: Option<u8>,
    frame_events: &[Event],
    visible: impl Fn(u32) -> bool,
) -> Option<Message> {
    let swing = Swing::read(event)?;
    if !visible(swing.source) || !visible(swing.target) {
        return None;
    }
    let profile = Profile::for_swing(world, swing, alt_swing, frame_events)?;
    Some(play(world, swing, profile, aa_override_selector, frame_events)?.encode())
}

#[derive(Clone, Copy)]
struct Swing<'a> {
    event: &'a Event,
    source: u32,
    target: u32,
    projectile: Option<halcyon_sim::ProjectileId>,
    dry_fire: bool,
}

impl<'a> Swing<'a> {
    fn read(event: &'a Event) -> Option<Self> {
        let (source, target, projectile, dry_fire) = match *event {
            Event::Combat(CombatEvent::Attack {
                source,
                target,
                projectile,
            }) => (source, target, projectile, false),
            Event::Combat(CombatEvent::CaineDryFire { source, target }) => {
                (source, target, None, true)
            }
            _ => return None,
        };
        Some(Self {
            event,
            source,
            target,
            projectile,
            dry_fire,
        })
    }
}

fn play(
    world: &World,
    swing: Swing<'_>,
    profile: Profile,
    aa_override_selector: Option<u8>,
    frame_events: &[Event],
) -> Option<PlayTargetAbilityBody> {
    let Swing {
        event,
        source,
        target,
        dry_fire,
        ..
    } = swing;
    let alt_swing = profile.alternate;
    if source == target {
        return None;
    }
    let actor = &world.entities[profile.actor];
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
                } else if matches!(profile.appearance, Appearance::Boomstick) {
                    GWEN_BOOMSTICK_SELECTOR
                } else if template == EntityTemplate::Magnus
                    && world.is_aral_lane()
                    && (world.magnus_can_consume_mark(source, target)
                        || frame_events.iter().any(|ev| matches!(*ev,
                            Event::HeroAbility(HeroAbilityEvent::MagnusPerk {
                                source: caster, target: victim, ..
                            }) if (caster, victim) == (source, target))))
                {
                    halcyon_data::MagnusAttack::Marked as u8
                } else if let Appearance::Ringo {attack, ..} = profile.appearance {
                    attack as u8
                } else if let Appearance::Ylva(attack) = profile.appearance {
                    attack as u8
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
    Some(PlayTargetAbilityBody {
        actor: u32::from(a),
        target: u32::from(b),
        selector,
    })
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

fn lane_release_position(world: &World, actor: halcyon_sim::ActorView<'_>) -> bool {
    actor.kind == Kind::Minion
        && (world.is_aral_lane() || world.uses_standard_blitz_basic_attack_phases())
        && EntityTemplate::from_raw(actor.type_id).is_some_and(EntityTemplate::is_aral_lane_minion)
}

#[cfg(test)]
pub(crate) fn release_position(room: &crate::Room, event: &Event) -> Option<Message> {
    let source = Swing::read(event)?.source;
    let pos = release_origin(room, source)?;
    Some(Message::position(wire_id(source), pos.x, pos.y))
}

fn release_origin(room: &crate::Room, source: u32) -> Option<halcyon_sim::Position> {
    let world = &room.world;
    let actor = world
        .entities
        .get_view(world.entities.gameplay_index(source)?)?;
    let wire = wire_id(source);
    if (actor.kind != Kind::Hero && !lane_release_position(world, actor)) || wire == u16::MAX {
        return None;
    }
    // The 426 hero target plays in Solo 5v5 c65272bb have no accompanying
    // hero 042E. Preserve actual movement corrections in the path projector.
    if actor.kind == Kind::Hero && actor.bot && world.is_5v5_enabled() && room.solo_scene() {
        return None;
    }
    Some(actor.position())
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
        if !view.mirror.protective_position_sync(
            id,
            pos,
            || super::messages::movement_point(world, pos)[1],
            tick,
            out,
        ) {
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

fn registered(view: &View, source: u32, target: u32) -> bool {
    view.knows(source) && view.knows(target)
}

fn catherine_pursuit_release(
    world: &World,
    source: u32,
    target: u32,
    select: u8,
) -> Option<(u32, u32)> {
    if world.blitz_state()?.variant != halcyon_sim::maps::blitz::BlitzVariant::Standard {
        return None;
    }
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

#[cfg(test)]
mod displaced;
#[cfg(test)]
mod witness;

#[cfg(test)]
mod tests {
    use halcyon_sim::{CombatEvent, Position};
    use std::collections::HashSet;

    use super::*;

    #[tokio::test]
    async fn solo_rise_stationary_turret_releases_distinguish_the_owner_from_bots() {
        // c65272bb #19254 and #26170. Tony is the local player. Replaying
        // either attacker in that seat changes the anchor policy even when
        // both scenes have been stationary for the same 25 ticks.
        for hero in ["Inara", "Varya"] {
            let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                Some(&["Tony", hero]),
                Some(halcyon_types::BotDifficulty::VeryEasy),
                None,
            );
            let mut room = shared.lock().unwrap();
            room.world.tick += 25;
            let bot = room.world.entities[1].id;
            assert!(room.world.entities[1].bot);
            assert!(
                !room.scene_views[0]
                    .mirror
                    .recent_hero_corr(bot, room.world.tick)
            );
            assert_eq!(release_origin(&room, bot), None, "{hero}");

            let (_rooms, _, shared, _rx, _) = crate::protocol_invariants_tests::confirm_solo_roster(
                "5v5_bots_solo",
                Some(&[hero]),
                Some(halcyon_types::BotDifficulty::VeryEasy),
                None,
            );
            let mut room = shared.lock().unwrap();
            room.world.tick += 25;
            let owner = &room.world.entities[0];
            assert!(!owner.bot);
            assert!(
                !room.scene_views[0]
                    .mirror
                    .recent_hero_corr(owner.id, room.world.tick)
            );
            assert_eq!(
                release_origin(&room, owner.id),
                Some(room.world.entities.position(0)),
                "{hero}"
            );
        }
    }

    fn dashing_hero() -> (World, View) {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        dashing_in(world)
    }

    fn dashing_in(mut world: World) -> (World, View) {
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
            wire_buffs: Default::default(),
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
            let attack = Release::test_play(1, 2, play.clone(), Position { x: 10., y: 0. });
            attack.seat(
                Recipient {
                    seat: &seat,
                    view: &mut view,
                    frame: &mut frames[0],
                },
                &Audience {
                    world: &world,
                    facing: &[None; aral::SEATS],
                    visible: true,
                    reveal: true,
                },
                Timing::Normal,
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
    fn aral_landing_snap_carries_the_ground_height() {
        let mut world = World::new(3, 6);
        world.use_six_human_roster().unwrap();
        world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
        world.use_aral_lane().unwrap();
        world
            .install_map_data(halcyon_data::GameData::builtin())
            .unwrap();
        let (mut world, mut view) = dashing_in(world);
        let pos = halcyon_protocol::PositionBody {
            actor: 1500,
            x: 10.,
            y: 0.,
        };
        assert!(defer_release_position(&mut view, 1, pos, world.tick));
        world.tick = 110;
        let landed = Position { x: 0., y: 4. };
        world.entities.set_position(0, landed);
        let ground = crate::replication::messages::movement_point(&world, landed);
        assert_ne!(ground[1], 0.);
        let mut out = Vec::new();
        append_landed_positions(&world, &mut view, &HashSet::from([1, 2]), &mut out);
        assert_eq!(
            out,
            [
                Message::actor_relocation(1500, ground, 0),
                Message::position(1500, landed.x, landed.y),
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
                        assert!(!registered(&view, tid, hid));
                        spawn[8..12].copy_from_slice(&u32::from(wire_id(hid)).to_be_bytes());
                        spawn[116] = 17;
                        view.declarations(&[Message::known(crate::Opcode::EntitySpawn, spawn)]);
                        assert!(registered(&view, tid, hid));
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

    fn check_npc_self_reveal(buff: &Message, actor: u32) {
        let wire = u32::from(wire_id(actor)).to_be_bytes();
        assert!(buff.is(crate::Opcode::ApplyBuffCompact));
        assert_eq!(buff.body[..4], wire);
        assert_eq!(buff.body[4..8], wire);
        assert_eq!(buff.body[8..10], [64, 102]);
        assert_eq!(buff.body[14..], [0, 61, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn aral_release_position_survives_a_second_correction_on_the_same_tick() {
        use crate::replication::{SeatTickFrame, attack_reveal_buff_message};
        // ARAL 02 #16938..16941. Actor 6438 gets the same position twice.
        let pos = Message::position(6438, -46.5, 5.5);
        let play = Message::ability_target_used(6438, 1501, 0);
        let reveal = attack_reveal_buff_message(
            6438 - u32::from(wire_id(0)),
            0x19ff,
            halcyon_protocol::BuffDefinition::Revealed,
        )
        .unwrap();
        for before in [true, false] {
            let mut frame = SeatTickFrame {
                phase3_cast_launch: vec![play.clone(), pos.clone(), reveal.clone()],
                ..SeatTickFrame::default()
            };
            if before {
                frame.phase1_declare_aoi.push(pos.clone());
            } else {
                frame.phase4_impacts_health.push(pos.clone());
            }
            assert_eq!(frame.clone().into_combined().len(), 3);
            let mut out = frame.into_combined_for_mode(true);
            assert_eq!(out.len(), 4);
            let start = usize::from(before);
            assert_eq!(&out[start], &play);
            assert_eq!(&out[start + 2], &reveal);
            for i in [start + 1, if before { 0 } else { 3 }] {
                out[i].pad_transport_body();
                assert_eq!(
                    out[i].body,
                    [0, 0, 25, 38, 194, 58, 0, 0, 64, 176, 0, 0, 0, 0]
                );
            }
        }
    }

    #[tokio::test]
    async fn aral_npc_release_keeps_its_position_and_reveal_before_the_next_attack() {
        use crate::replication::aral_tests::room_with_six_seats;
        let shared = room_with_six_seats();
        let mut room = shared.lock().unwrap();
        let tower = room
            .world
            .entities
            .iter_views()
            .find(|e| room.world.aral_structure_slot(e.id) == Some(7))
            .unwrap()
            .position();
        room.world.entities.set_position(3, tower);
        room.world.tick = halcyon_sim::ARAL_PREP_TICKS - 1;
        let mut saw_tower = false;
        let mut saw_lane = false;
        for _ in 0..35 * halcyon_sim::TICK_HZ {
            let events = room.world.step();
            let reveals = room.next_attack_reveals(&events);
            for ev in &events {
                let Event::Combat(CombatEvent::Attack { source, .. }) = *ev else {
                    continue;
                };
                let index = room.world.entities.gameplay_index(source).unwrap();
                match room.world.entities[index].kind {
                    Kind::Tower if !saw_tower => saw_tower = true,
                    Kind::Minion if !saw_lane => saw_lane = true,
                    _ => continue,
                }
                let lane = room.world.entities[index].kind == Kind::Minion;
                if lane {
                    // ARAL 00 #6265..6267, substitute the local actor and buff instance.
                    room.world
                        .entities
                        .set_position(index, Position { x: 0.5, y: 4.5 });
                }
                let wire = u32::from(wire_id(source)).to_be_bytes();
                let mut batch = vec![release(&room.world, ev, false, &events, |_| true).unwrap()];
                batch.extend(release_position(&room, ev));
                let next = Message::ability_target_used(1500, 1501, 8);
                reveals
                    .iter()
                    .find(|r| r.actor == source)
                    .unwrap()
                    .grants(None)
                    .append(true, &mut batch);
                batch.push(next.clone());
                assert_eq!(batch.len(), 3 + usize::from(lane));
                assert_eq!(batch.last(), Some(&next));
                if lane {
                    batch[1].pad_transport_body();
                    assert!(batch[1].is(crate::Opcode::MoveToCorrection));
                    assert_eq!(batch[1].body[..4], wire);
                    assert_eq!(batch[1].body[4..], [63, 0, 0, 0, 64, 144, 0, 0, 0, 0]);
                }
                check_npc_self_reveal(&batch[1 + usize::from(lane)], source);
                if saw_tower && saw_lane {
                    return;
                }
            }
        }
        panic!("missing release, tower={saw_tower} lane={saw_lane}");
    }

    #[tokio::test]
    async fn aral_lane_impacts_do_not_replay_reveals_and_a_death_has_one() {
        let shared = crate::replication::aral_tests::room_with_six_seats();
        let mut room = shared.lock().unwrap();
        room.world.tick = halcyon_sim::ARAL_PREP_TICKS - 1;
        check_lane_reveals(&mut room);
    }

    #[tokio::test]
    async fn solo_rise_lane_releases_have_no_correction_or_second_reveal_at_impact() {
        let (_rooms, _, shared, _rx, _) =
            crate::protocol_invariants_tests::confirm_solo_room("5v5_bots_solo", None, None);
        let mut room = shared.lock().unwrap();
        room.world.tick = 19 * halcyon_sim::TICK_HZ - 1;
        check_lane_reveals(&mut room);
    }

    fn check_lane_reveals(room: &mut crate::Room) {
        use crate::replication::messages;
        use halcyon_sim::{CombatFeedback, LifecycleEvent};
        let mut saw_release = false;
        let mut saw_impact = false;
        let mut saw_death = false;
        for _ in 0..45 * halcyon_sim::TICK_HZ {
            let lane = room
                .world
                .entities
                .iter()
                .filter(|e| e.kind == Kind::Minion)
                .map(|e| e.id)
                .collect::<HashSet<_>>();
            let events = room.world.step();
            let reveals = room.next_attack_reveals(&events);
            for (i, event) in events.iter().enumerate() {
                match *event {
                    Event::Combat(CombatEvent::Attack { source, .. }) if lane.contains(&source) => {
                        // c65272bb #9897..9898, with no intervening 042E.
                        let mut out = vec![release(&room.world, event, false, &events, |_| true).unwrap()];
                        out.extend(release_position(room, event));
                        reveals.iter().find(|r| r.actor == source).unwrap().grants(None).append(true,&mut out);
                        assert_eq!(out.len(), if room.world.is_solo_rise() { 2 } else { 3 });
                        check_npc_self_reveal(out.last().unwrap(), source);
                        saw_release = true;
                    }
                    Event::Combat(CombatEvent::Damage { source, .. })
                        if lane.contains(&source)
                            && !events.iter().any(|e| matches!(e,
                                Event::Combat(CombatEvent::Attack {source: id, ..}) if *id == source)) =>
                    {
                        assert!(!reveals.iter().any(|r| r.actor == source));
                        saw_impact = true;
                    }
                    Event::Lifecycle(LifecycleEvent::Death { id, .. }) if lane.contains(&id) => {
                        // ARAL 00 #6848..6849 and c65272bb #11004..11006.
                        let mut out = Vec::new();
                        for ev in &events[i + 1..] {
                            if matches!(ev, Event::Combat(CombatEvent::Feedback {
                                actor, feedback: CombatFeedback::DeathReveal { .. }
                            }) if *actor == id) {
                                messages::append_combat(&mut out, &room.world, ev, |_| true);
                            }
                        }
                        assert_eq!(out.len(), 1);
                        check_npc_self_reveal(&out[0], id);
                        saw_death = true;
                    }
                    _ => {}
                }
            }
            if saw_release && saw_impact && saw_death {
                return;
            }
        }
        panic!("missing lane event, release={saw_release} impact={saw_impact} death={saw_death}");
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
